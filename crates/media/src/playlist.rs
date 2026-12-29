//! Reads the playlists of HTTP Live Streaming (RFC 8216 and its successor) as
//! strictly as Chrome does.

use std::ops::Range;
use std::sync::Arc;

use crate::Broken;
use crate::types::Mix;

/// The latest version that is known.
const LATEST: u64 = 12;
/// How many parts a playlist may have.
const MOST_PARTS: usize = 200_000;
/// How many bytes all addresses may have once names in them were replaced.
const MOST_TEXT: usize = 32 << 20;
/// How many seconds a part may be longer than the playlist says.
const TOLERANCE: f64 = 2.0;
/// The longest part in seconds.
const LONGEST: f64 = 1e8;

/// Names that stand for texts.
pub type Names = Vec<(String, String)>;

/// What a playlist lists.
#[derive(Clone, Debug, PartialEq)]
pub enum Playlist {
    /// Other playlists to choose from.
    Choice(Choice),
    /// Parts to play.
    Parts(Parts),
}

/// A playlist that lists others with the same content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    /// Those with all of the content, or all but the sound.
    pub variants: Vec<Variant>,
    /// Those with sound for them.
    pub sounds: Vec<Rendition>,
    /// The names that others may use.
    pub names: Names,
}

/// A playlist that a [`Choice`] offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Variant {
    /// Its address.
    pub address: String,
    /// How many bits a second takes at most.
    pub speed: u64,
    /// How much its author likes it.
    score: Option<f64>,
    /// The codecs, if they are named.
    codecs: Option<String>,
    /// The group of its sound, if that is not in it.
    sounds: Option<String>,
}

/// A playlist with the sound for variants.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendition {
    /// The group it belongs to.
    group: String,
    /// What people call it.
    pub name: String,
    /// Its language, or nothing.
    pub language: String,
    /// Its address, unless the sound is in the variant.
    pub address: Option<String>,
    /// Whether it is played when nobody chooses.
    is_default: bool,
    /// Whether it can be chosen without asking.
    is_automatic: bool,
}

/// A playlist that lists parts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts {
    /// How long parts are at most, in seconds.
    pub target: f64,
    /// Whether nothing is added anymore.
    pub is_over: bool,
    /// Whether the number of the first part is said, as it is for one that
    /// changes.
    has_number: bool,
    /// The parts.
    pub list: Vec<Part>,
}

/// A part of a stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// Its address.
    pub address: Box<str>,
    /// How long it is, in microseconds.
    pub duration: i64,
    /// Its number.
    pub number: u64,
    /// How many breaks came before it. What comes behind one has other times.
    pub era: u64,
    /// The bytes of the file it is, unless it is all of it.
    pub range: Option<Range<u64>>,
    /// What has to be read before it.
    pub start: Option<Arc<Start>>,
    /// How it is encrypted.
    pub key: Option<Arc<Key>>,
    /// Whether it is not there.
    pub is_gap: bool,
    /// When it was recorded, in milliseconds since 1970.
    pub date: Option<i64>,
}

/// What has to be read before parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    /// Its address.
    pub address: String,
    /// The bytes of the file it is, unless it is all of it.
    pub range: Option<Range<u64>>,
}

/// How parts are encrypted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// The address of the key.
    pub address: String,
    /// The block that counts as the one before the first, if it is said.
    first: Option<u128>,
    /// Whether all bytes are encrypted in a way that is known.
    pub is_known: bool,
}

impl Key {
    /// Returns the block that counts as the one before the first of a part.
    pub fn first(&self, part: &Part) -> [u8; 16] {
        let first = self.first.unwrap_or(u128::from(part.number));
        first.to_be_bytes()
    }
}

impl Parts {
    /// Returns how long all lasts in microseconds, unless more may be added.
    pub fn duration(&self) -> Option<i64> {
        let is_known = !self.has_number || (self.is_over && !self.list.is_empty());
        is_known.then(|| self.list.iter().map(|part| part.duration).sum())
    }
}

impl Variant {
    /// Tells what can be played of it: pictures, sound or both.
    fn mix(&self) -> Mix {
        self.codecs.as_deref().map_or(Mix::ALL, Mix::of)
    }

    /// Reports whether it names codecs and all of them are of sound.
    pub fn is_sound(&self) -> bool {
        self.mix() == Mix::SOUND
    }
}

impl Choice {
    /// Returns the variants that can be played, the one that takes the least
    /// first. Those without pictures only count if none has some.
    pub fn playable(&self) -> Vec<&Variant> {
        let can_play = |own: &&Variant| own.mix() != Mix::default();
        let mut found: Vec<&Variant> = self.variants.iter().filter(can_play).collect();
        if found.iter().any(|own| own.mix().has_pictures) {
            found.retain(|own| own.mix().has_pictures);
        }
        let score = |own: &Variant| own.score.unwrap_or(0.0);
        found.sort_by(|a, b| {
            let by_score = score(a).total_cmp(&score(b));
            a.speed.cmp(&b.speed).then(by_score)
        });
        found
    }

    /// Returns the sound to play with a variant, the one with a name if there is
    /// one. Returns nothing if the sound is in the variant.
    pub fn sound(&self, variant: &Variant, name: Option<&str>) -> Option<&Rendition> {
        let group = variant.sounds.as_ref()?;
        let own = || self.sounds.iter().filter(|own| own.group == *group);
        let same = own().find(|own| Some(own.name.as_str()) == name);
        let usual = own().find(|own| own.is_default);
        let usual = usual.or(own().find(|own| own.is_automatic));
        same.or(usual).or(own().next())
    }
}

/// Reads a whole number.
fn number(text: &str) -> Result<u64, Broken> {
    let is_plain = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let found = text.parse().ok().filter(|_| is_plain);
    found.ok_or(Broken("A number is broken"))
}

/// Reads a number that may have a fraction.
fn fraction(text: &str) -> Result<f64, Broken> {
    let is_plain = |byte: u8| byte.is_ascii_digit() || byte == b'.';
    let found = text.parse().ok().filter(|_| text.bytes().all(is_plain));
    found.ok_or(Broken("A number is broken"))
}

/// Reads how many bytes are meant and the first of them, if that is said.
fn range(text: &str) -> Result<(u64, Option<u64>), Broken> {
    Ok(match text.split_once('@') {
        Some((size, start)) => (number(size)?, Some(number(start)?)),
        None => (number(text)?, None),
    })
}

/// Returns some bytes from a place on.
fn span(size: u64, start: u64) -> Result<Range<u64>, Broken> {
    let end = start.checked_add(size).filter(|_| size > 0);
    Ok(start..end.ok_or(Broken("A range of bytes is broken"))?)
}

/// Reads a date with a time, in milliseconds since 1970.
fn date(text: &str) -> Option<i64> {
    let (day, time) = text.split_once(['T', 't', ' '])?;
    let mut day = day.splitn(3, '-').map(|own| number(own).ok());
    let (year, month) = (day.next()??, day.next()??);
    let day = day.next()??;
    let end = time.find(['Z', 'z', '+', '-']).unwrap_or(time.len());
    let (time, zone) = time.split_at(end);
    let mut time = time.splitn(3, ':');
    let (hours, minutes) = (number(time.next()?).ok()?, number(time.next()?).ok()?);
    let seconds = fraction(time.next().unwrap_or("0")).ok()?;
    let shift = match zone.get(1..).filter(|own| matches!(own.len(), 4 | 5)) {
        Some(own) => {
            let packed = number(&own.replace(':', "")).ok()? as i64;
            let shift = packed / 100 * 60 + packed % 100;
            if zone.starts_with('-') { -shift } else { shift }
        }
        None => 0,
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year > 9999 {
        return None;
    }
    let (year, month) = match month {
        1 | 2 => (year as i64 - 1, month as i64 + 9),
        _ => (year as i64, month as i64 - 3),
    };
    let days = year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    let days = days + (month * 153 + 2) / 5 + day as i64 - 719_469;
    let minutes = (hours.min(48) * 60 + minutes.min(60)) as i64 - shift;
    Some((days * 1440 + minutes) * 60_000 + (seconds.min(61.0) * 1000.0) as i64)
}

/// Reads attributes with names. Quotes stay around their values.
fn attributes(mut text: &str) -> Result<Vec<(&str, &str)>, Broken> {
    let mut found: Vec<(&str, &str)> = Vec::new();
    while !text.trim().is_empty() {
        let (name, rest) = text
            .split_once('=')
            .ok_or(Broken("Attributes are broken"))?;
        let end = match rest.strip_prefix('"') {
            Some(inner) => 2 + inner.find('"').ok_or(Broken("Quotes are missing"))?,
            None => rest.find(',').unwrap_or(rest.len()),
        };
        let (value, rest) = rest.split_at(end);
        let name = name.trim();
        if found.iter().any(|own| own.0 == name) || found.len() > 64 {
            return Err(Broken("An attribute comes twice"));
        }
        found.push((name, value.trim()));
        text = match rest.trim_start() {
            "" => "",
            rest => rest
                .strip_prefix(',')
                .ok_or(Broken("Attributes are broken"))?,
        };
    }
    Ok(found)
}

/// Notes something that may be said only once.
fn once<T>(place: &mut Option<T>, value: T) -> Result<(), Broken> {
    match place.replace(value) {
        Some(_) => Err(Broken("A tag comes twice")),
        None => Ok(()),
    }
}

/// The attributes of a tag and the names that may stand in them.
struct Tag<'t> {
    /// The attributes.
    all: Vec<(&'t str, &'t str)>,
    /// The names.
    names: &'t Names,
}

impl<'t> Tag<'t> {
    /// Reads them.
    fn new(text: &'t str, names: &'t Names) -> Result<Tag<'t>, Broken> {
        Ok(Tag {
            all: attributes(text)?,
            names,
        })
    }

    /// Returns a value as it is written.
    fn plain(&self, name: &str) -> Option<&'t str> {
        self.all.iter().find(|own| own.0 == name).map(|own| own.1)
    }

    /// Returns a text that stands in quotes.
    fn text(&self, name: &str) -> Result<Option<String>, Broken> {
        let Some(value) = self.plain(name) else {
            return Ok(None);
        };
        let inner = value
            .strip_prefix('"')
            .and_then(|own| own.strip_suffix('"'));
        let inner = inner.ok_or(Broken("Quotes are missing"))?;
        replaced(inner, self.names).map(Some)
    }

    /// Returns a text that has to be there.
    fn needed(&self, name: &str) -> Result<String, Broken> {
        self.text(name)?.ok_or(Broken("An attribute is missing"))
    }

    /// Reports whether an attribute says yes.
    fn is_set(&self, name: &str) -> bool {
        self.plain(name) == Some("YES")
    }
}

/// Replaces names in a text with what they stand for.
fn replaced(text: &str, names: &Names) -> Result<String, Broken> {
    const LONGEST: usize = 1 << 16;
    let mut made = String::new();
    let mut rest = text;
    while let Some((before, behind)) = rest.split_once("{$") {
        let (name, behind) = behind.split_once('}').ok_or(Broken("A name is broken"))?;
        let value = names.iter().find(|own| own.0 == name);
        let value = value.ok_or(Broken("A name is not known"))?;
        made.push_str(before);
        made.push_str(&value.1);
        if made.len() > LONGEST {
            return Err(Broken("A text is too long"));
        }
        rest = behind;
    }
    made.push_str(rest);
    Ok(made)
}

/// Reads a playlist from the first line to the last.
#[derive(Default)]
struct Reader<'n> {
    /// The names of the playlist this one comes from.
    outer: Option<&'n Names>,
    /// The names of this one.
    names: Names,
    /// Whether it lists others, once that is known.
    is_choice: Option<bool>,
    /// What it offers if so.
    choice: Choice,
    /// The variant whose address comes next.
    variant: Option<Variant>,
    /// The parts.
    parts: Vec<Part>,
    /// How long parts are at most.
    target: Option<u64>,
    /// The number of the first part.
    first: Option<u64>,
    /// How many breaks came before the first part.
    first_era: Option<u64>,
    /// How many breaks came before the next part.
    era: u64,
    /// Whether nothing is added anymore.
    end: Option<()>,
    /// Whether the kind of playlist was said.
    kind: Option<()>,
    /// The duration of the next part in seconds.
    duration: Option<f64>,
    /// The bytes the next part is.
    range: Option<(u64, Option<u64>)>,
    /// Whether the next part is not there.
    gap: Option<()>,
    /// What has to be read before the next parts.
    start: Option<Arc<Start>>,
    /// How the next parts are encrypted.
    key: Option<Arc<Key>>,
    /// When the next part was recorded.
    date: Option<i64>,
    /// How many bytes all addresses have.
    text: usize,
}

impl Reader<'_> {
    /// Notes what the playlist lists, which must stay the same. Returns whether
    /// that is what a tag is about.
    ///
    /// # Errors
    ///
    /// Fails when a playlist of parts offers others.
    fn settle(&mut self, is_choice: bool) -> Result<bool, Broken> {
        match *self.is_choice.get_or_insert(is_choice) {
            false if is_choice => Err(Broken("A playlist of parts offers others")),
            known => Ok(known == is_choice),
        }
    }

    /// Reads a tag that others are named in.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    fn read_offer(&mut self, name: &str, text: &str) -> Result<(), Broken> {
        let tag = Tag::new(text, &self.names)?;
        match name {
            "STREAM-INF" => {
                let score = tag.plain("SCORE").map(fraction).transpose()?;
                let speed = tag.plain("BANDWIDTH");
                self.variant = Some(Variant {
                    address: String::new(),
                    speed: number(speed.ok_or(Broken("A variant has no bandwidth"))?)?,
                    score,
                    codecs: tag.text("CODECS")?,
                    sounds: tag.text("AUDIO")?,
                });
            }
            "MEDIA" => {
                let made = Rendition {
                    group: tag.needed("GROUP-ID")?,
                    name: tag.needed("NAME")?,
                    language: tag.text("LANGUAGE")?.unwrap_or_default(),
                    address: tag.text("URI")?,
                    is_default: tag.is_set("DEFAULT"),
                    is_automatic: tag.is_set("AUTOSELECT"),
                };
                match tag.plain("TYPE") {
                    Some("AUDIO") => self.choice.sounds.push(made),
                    Some("VIDEO" | "SUBTITLES" | "CLOSED-CAPTIONS") => {}
                    _ => return Err(Broken("A rendition has no known type")),
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Reads a tag about parts.
    ///
    /// # Errors
    ///
    /// Fails when it is broken or stands at the wrong place.
    fn read_detail(&mut self, name: &str, text: &str) -> Result<(), Broken> {
        match name {
            "EXTINF" => {
                let duration = text.split(',').next().unwrap_or_default();
                let duration = fraction(duration.trim())?;
                if duration > LONGEST {
                    return Err(Broken("A part is too long"));
                }
                once(&mut self.duration, duration)?;
            }
            "BYTERANGE" => once(&mut self.range, range(text)?)?,
            "DISCONTINUITY" => self.era = self.era.saturating_add(1),
            "GAP" => once(&mut self.gap, ())?,
            "ENDLIST" => once(&mut self.end, ())?,
            "TARGETDURATION" => once(&mut self.target, number(text)?)?,
            "PLAYLIST-TYPE" if matches!(text, "EVENT" | "VOD") => once(&mut self.kind, ())?,
            "PLAYLIST-TYPE" => return Err(Broken("The type of the playlist is not known")),
            "MEDIA-SEQUENCE" if self.parts.is_empty() => once(&mut self.first, number(text)?)?,
            "DISCONTINUITY-SEQUENCE" if self.parts.is_empty() && self.era == 0 => {
                let era = number(text)?;
                once(&mut self.first_era, era)?;
                self.era = era;
            }
            "MEDIA-SEQUENCE" | "DISCONTINUITY-SEQUENCE" => {
                return Err(Broken("A number stands behind what it is for"));
            }
            "SKIP" => return Err(Broken("Parts were left out")),
            "PROGRAM-DATE-TIME" => self.date = date(text),
            "MAP" => {
                let tag = Tag::new(text, &self.names)?;
                let bytes = match tag.text("BYTERANGE")? {
                    Some(own) => {
                        let (size, start) = range(&own)?;
                        Some(span(size, start.unwrap_or(0))?)
                    }
                    None => None,
                };
                self.start = Some(Arc::new(Start {
                    address: tag.needed("URI")?,
                    range: bytes,
                }));
            }
            "KEY" => {
                let tag = Tag::new(text, &self.names)?;
                let method = tag.plain("METHOD").ok_or(Broken("A key has no method"))?;
                self.key = match method {
                    "NONE" => None,
                    _ => Some(Arc::new(read_key(method, &tag)?)),
                };
            }
            _ => {}
        }
        Ok(())
    }

    /// Reads a name that stands for a text.
    ///
    /// # Errors
    ///
    /// Fails when it is not known where it should be, or known already.
    fn define(&mut self, text: &str) -> Result<(), Broken> {
        let nothing = Names::new();
        let tag = Tag::new(text, &nothing)?;
        let made = match (tag.text("NAME")?, tag.text("IMPORT")?) {
            (Some(name), _) => (name, tag.needed("VALUE")?),
            (None, Some(name)) => {
                let outer = self.outer.unwrap_or(&nothing);
                let known = outer.iter().find(|own| own.0 == name);
                known.ok_or(Broken("A name is not known"))?.clone()
            }
            (None, None) => return Ok(()),
        };
        if self.names.iter().any(|own| own.0 == made.0) || self.names.len() > 1000 {
            return Err(Broken("A name is defined twice"));
        }
        self.names.push(made);
        Ok(())
    }

    /// Reads a line with an address.
    ///
    /// # Errors
    ///
    /// Fails when nothing was said about what is there.
    fn read_address(&mut self, line: &str) -> Result<(), Broken> {
        let address = replaced(line, &self.names)?;
        self.text += address.len();
        if self.text > MOST_TEXT || self.parts.len() >= MOST_PARTS {
            return Err(Broken("The playlist is too long"));
        }
        if self.is_choice == Some(true) {
            let variant = self.variant.take();
            let variant = variant.ok_or(Broken("Nothing is said about a variant"))?;
            self.choice.variants.push(Variant { address, ..variant });
            return Ok(());
        }
        let duration = self.duration.take();
        let duration = duration.ok_or(Broken("Nothing is said about a part"))?;
        let duration = (duration * 1e6).round() as i64;
        let bytes = match self.range.take() {
            Some((size, Some(start))) => Some(span(size, start)?),
            Some((size, None)) => {
                let last = self.parts.last().filter(|last| *last.address == *address);
                let last = last.and_then(|last| last.range.as_ref());
                let last = last.ok_or(Broken("A range of bytes has no start"))?;
                Some(span(size, last.end)?)
            }
            None => None,
        };
        let count = self.parts.len() as u64;
        self.parts.push(Part {
            address: address.into(),
            duration,
            number: self.first.unwrap_or(0).saturating_add(count),
            era: self.era,
            range: bytes,
            start: self.start.clone(),
            key: self.key.clone(),
            is_gap: self.gap.take().is_some(),
            date: self.date,
        });
        self.date = self.date.map(|date| date + duration / 1000);
        Ok(())
    }

    /// Reads a line.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    fn read(&mut self, line: &str) -> Result<(), Broken> {
        let Some(tag) = line.strip_prefix("#EXT") else {
            return match line.is_empty() || line.starts_with('#') {
                true => Ok(()),
                false => self.read_address(line),
            };
        };
        if self.variant.is_some() {
            return Err(Broken("A variant has no address"));
        }
        let (name, text) = tag.split_once(':').unwrap_or((tag, ""));
        if name == "INF" {
            return match self.settle(false)? {
                true => self.read_detail("EXTINF", text),
                false => Ok(()),
            };
        }
        match name.strip_prefix("-X-").unwrap_or_default() {
            "VERSION" if !(1..=LATEST).contains(&number(text)?) => {
                Err(Broken("The version of the playlist is not known"))
            }
            "DEFINE" => self.define(text),
            name @ ("STREAM-INF" | "MEDIA" | "I-FRAME-STREAM-INF" | "SESSION-DATA"
            | "SESSION-KEY" | "CONTENT-STEERING") => {
                self.settle(true)?;
                self.read_offer(name, text)
            }
            name @ ("BYTERANGE"
            | "DISCONTINUITY"
            | "KEY"
            | "MAP"
            | "PROGRAM-DATE-TIME"
            | "GAP"
            | "BITRATE"
            | "TARGETDURATION"
            | "MEDIA-SEQUENCE"
            | "DISCONTINUITY-SEQUENCE"
            | "ENDLIST"
            | "PLAYLIST-TYPE"
            | "I-FRAMES-ONLY"
            | "PART"
            | "PART-INF"
            | "SERVER-CONTROL"
            | "SKIP"
            | "PRELOAD-HINT"
            | "RENDITION-REPORT"
            | "DATERANGE") => match self.settle(false)? {
                true => self.read_detail(name, text.trim()),
                false => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Returns what was read.
    ///
    /// # Errors
    ///
    /// Fails when something is missing.
    fn finish(mut self) -> Result<Playlist, Broken> {
        if self.is_choice != Some(false) {
            let groups = self.choice.variants.iter();
            let mut groups = groups.filter_map(|own| own.sounds.as_ref());
            let sounds = &self.choice.sounds;
            if !groups.all(|group| sounds.iter().any(|own| own.group == *group)) {
                return Err(Broken("A group of renditions is missing"));
            }
            if self.variant.is_some() || self.choice.variants.is_empty() {
                return Err(Broken("A variant is missing"));
            }
            self.choice.names = self.names;
            return Ok(Playlist::Choice(self.choice));
        }
        let target = self
            .target
            .ok_or(Broken("The longest duration is missing"))?;
        let target = (target as f64).min(LONGEST);
        let longest = self.parts.iter().map(|part| part.duration).max();
        if (longest.unwrap_or(0) as f64 / 1e6).round() > target + TOLERANCE {
            return Err(Broken("A part is longer than the playlist says"));
        }
        Ok(Playlist::Parts(Parts {
            target,
            is_over: self.end.is_some(),
            has_number: self.first.is_some(),
            list: self.parts,
        }))
    }
}

/// Reads how parts are encrypted.
///
/// # Errors
///
/// Fails when no key is named or its first block is broken.
fn read_key(method: &str, tag: &Tag) -> Result<Key, Broken> {
    let first = tag.plain("IV").map(|text| {
        let digits = text.strip_prefix("0x").or(text.strip_prefix("0X"));
        let first = digits.and_then(|digits| u128::from_str_radix(digits, 16).ok());
        first.ok_or(Broken("The first block of a key is broken"))
    });
    let format = tag.text("KEYFORMAT")?;
    let is_plain = format.is_none_or(|format| format == "identity");
    Ok(Key {
        address: tag.needed("URI")?,
        first: first.transpose()?,
        is_known: is_plain && matches!(method, "AES-128" | "AES-256"),
    })
}

/// Reads a playlist. `outer` are the names of the one that led to it.
///
/// # Errors
///
/// Fails when it is broken in a way in which Chrome does not play it.
pub fn read(text: &str, outer: Option<&Names>) -> Result<Playlist, Broken> {
    let mut lines = text.split('\n').map(|line| line.trim_end());
    if lines.next() != Some("#EXTM3U") {
        return Err(Broken("This is no playlist"));
    }
    let mut reader = Reader {
        outer,
        ..Reader::default()
    };
    for line in lines {
        reader.read(line)?;
    }
    reader.finish()
}
