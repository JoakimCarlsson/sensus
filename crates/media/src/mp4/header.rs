//! Reads the `moov` box: which tracks there are and how they are compressed.

use video::Meaning;

use crate::codec::{self, Aac, FlacInfo, OpusHead, Vorbis};
use crate::file::{Fields, scale};
use crate::{Broken, Codec, Content, Sample, Track};

/// The kind of a box.
pub type Name = [u8; 4];

/// Splits bytes into boxes: their kinds and contents. A last box that says it
/// is longer than what holds it is cut, or is an error if `is_strict`.
///
/// # Errors
///
/// Fails when a box is shorter than its own head.
pub fn boxes(bytes: &[u8], is_strict: bool) -> Result<Vec<(Name, &[u8])>, Broken> {
    let mut found = Vec::new();
    let mut fields = Fields(bytes);
    while fields.0.len() >= 8 {
        let whole = fields.0;
        let size = u64::from(fields.long().unwrap_or(0));
        let name = fields
            .big(4)
            .map_or([0; 4], |name| (name as u32).to_be_bytes());
        let size = match size {
            0 => whole.len() as u64,
            1 => fields.big(8).unwrap_or(0),
            size => size,
        };
        let head = whole.len() - fields.0.len();
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        if size < head {
            match is_strict {
                true => return Err(Broken("A box is shorter than its head")),
                false => break,
            }
        }
        if size > whole.len() && is_strict {
            return Err(Broken("A box is longer than what holds it"));
        }
        let end = size.min(whole.len());
        found.push((name, &whole[head..end]));
        fields.0 = &whole[end..];
    }
    Ok(found)
}

/// A part of the media that is played, in the units of the movie and of the
/// track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    /// How long it lasts, in units of the movie.
    pub duration: u64,
    /// Where it starts in the track, or -1 for nothing at all.
    pub start: i64,
}

/// What fragments leave out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Defaults {
    /// The number of the description, from 1.
    pub description: u32,
    /// How long samples last.
    pub duration: u32,
    /// How many bytes samples have.
    pub size: u32,
    /// Their flags.
    pub flags: u32,
}

/// How a track is compressed, by one of its descriptions.
#[derive(Clone, Debug, PartialEq)]
pub struct Description {
    /// The codec.
    pub codec: Codec,
    /// What the decoder has to know first.
    pub setup: Vec<u8>,
    /// What it holds.
    pub content: Content,
    /// How many bytes a sample has if its highest byte comes first.
    pub swapped: Option<usize>,
    /// How many bytes a sample of all channels has if it is not compressed.
    pub frame: u32,
}

/// A track of the `moov` box.
#[derive(Clone, Debug)]
pub struct Own {
    /// Its number.
    pub id: u32,
    /// What pages see of it, if it can be played.
    pub track: Option<Track>,
    /// Units in a second.
    pub scale: u32,
    /// How long the `mdhd` box says it is, in its units, or 0.
    pub length: u64,
    /// The parts of it that are played.
    pub edits: Vec<Edit>,
    /// Its descriptions; nothing stands for one that cannot be played.
    pub descriptions: Vec<Option<Description>>,
    /// What fragments leave out.
    pub defaults: Defaults,
}

/// The `moov` box.
pub struct Moov<'a> {
    /// Units in a second.
    pub scale: u32,
    /// How long it is, in its units, if that is known.
    pub duration: Option<u64>,
    /// Whether fragments follow.
    pub is_fragmented: bool,
    /// Its tracks, with the content of their `stbl` boxes.
    pub tracks: Vec<(Own, &'a [u8])>,
}

/// Reads the `moov` box. Boxes have to fit if `is_strict`.
///
/// # Errors
///
/// Fails when something needed is missing.
pub fn read(bytes: &[u8], is_strict: bool) -> Result<Moov<'_>, Broken> {
    let inside = boxes(bytes, is_strict)?;
    let first = |name: &Name| inside.iter().find(|found| found.0 == *name);
    let head = first(b"mvhd").ok_or(Broken("There is no mvhd box"))?.1;
    let (scale, length) = lengths(head).ok_or(Broken("The mvhd box is cut"))?;
    let turned = match head.first() {
        Some(1) => head.get(48..),
        _ => head.get(36..),
    };
    let turned = turned.and_then(matrix).unwrap_or(STRAIGHT);
    let mut made = Moov {
        scale: scale.max(1),
        duration: (length > 0).then_some(length),
        is_fragmented: false,
        tracks: Vec::new(),
    };
    let mut defaults = Vec::new();
    if let Some((_, more)) = first(b"mvex") {
        made.is_fragmented = true;
        for (name, content) in boxes(more, is_strict)? {
            let mut fields = Fields(content);
            match &name {
                b"trex" => defaults.extend(trex(fields)),
                b"mehd" => {
                    let is_long = fields.long().is_some_and(|head| head >> 24 == 1);
                    let length = fields.big(if is_long { 8 } else { 4 }).unwrap_or(0);
                    made.duration = (length > 0).then_some(length).or(made.duration);
                }
                _ => {}
            }
        }
    }
    for (name, content) in &inside {
        if name != b"trak" {
            continue;
        }
        let Some((mut own, tables)) = trak(content, turned, is_strict)? else {
            continue;
        };
        let found = defaults.iter().find(|found| found.0 == own.id);
        own.defaults = found.map_or(Defaults::default(), |found| found.1);
        made.tracks.push((own, tables));
    }
    Ok(made)
}

/// Reads a `trex` box: the number of the track and its defaults.
fn trex(mut fields: Fields) -> Option<(u32, Defaults)> {
    fields.long()?;
    Some((
        fields.long()?,
        Defaults {
            description: fields.long()?,
            duration: fields.long()?,
            size: fields.long()?,
            flags: fields.long()?,
        },
    ))
}

/// Reads the units in a second and the length from `mvhd` or `mdhd`.
fn lengths(head: &[u8]) -> Option<(u32, u64)> {
    let mut fields = Fields(head);
    match fields.long()? >> 24 {
        1 => {
            fields.take(16)?;
            let scale = fields.long()?;
            let length = fields.big(8)?;
            Some((scale, if length == u64::MAX { 0 } else { length }))
        }
        _ => {
            fields.take(8)?;
            let scale = fields.long()?;
            let length = fields.long()?;
            Some((
                scale,
                if length == u32::MAX {
                    0
                } else {
                    u64::from(length)
                },
            ))
        }
    }
}

/// The part of a matrix that turns and scales.
type Matrix = [i64; 4];

/// The matrix that changes nothing.
const STRAIGHT: Matrix = [1 << 16, 0, 0, 1 << 16];

/// Reads a matrix.
fn matrix(bytes: &[u8]) -> Option<Matrix> {
    let number = |at: usize| Some(Fields(bytes.get(at..)?).long()? as i32 as i64);
    Some([number(0)?, number(4)?, number(12)?, number(16)?])
}

/// Returns by how many quarters to the right a matrix turns.
fn turns(own: Matrix, all: Matrix) -> u8 {
    let mixed = |row: usize, column: usize| {
        (own[row * 2] * all[column] + own[row * 2 + 1] * all[2 + column]) >> 16
    };
    let (a, b, c, d) = (mixed(0, 0), mixed(0, 1), mixed(1, 0), mixed(1, 1));
    match (a.signum(), b.signum(), c.signum(), d.signum()) {
        (0, 1, -1, 0) => 1,
        (-1, 0, 0, -1) => 2,
        (0, -1, 1, 0) => 3,
        _ => 0,
    }
}

/// Reads a `trak` box. Returns nothing for one that is neither sound nor
/// pictures.
///
/// # Errors
///
/// Fails when something needed is missing.
fn trak(bytes: &[u8], all: Matrix, is_strict: bool) -> Result<Option<(Own, &[u8])>, Broken> {
    let inside = boxes(bytes, is_strict)?;
    let first = |name: &Name| inside.iter().find(|found| found.0 == *name);
    let head = first(b"tkhd").ok_or(Broken("There is no tkhd box"))?.1;
    let (id, is_default, own, size) = tkhd(head).ok_or(Broken("The tkhd box is cut"))?;
    let turns = turns(own, all);
    let media = boxes(
        first(b"mdia").ok_or(Broken("There is no mdia box"))?.1,
        is_strict,
    )?;
    let first = |name: &Name| media.iter().find(|found| found.0 == *name);
    let head = first(b"mdhd").ok_or(Broken("There is no mdhd box"))?.1;
    let (scale, length) = lengths(head).ok_or(Broken("The mdhd box is cut"))?;
    if scale == 0 {
        return Err(Broken("A track has no units of time"));
    }
    let language = head.get(if head[0] == 1 { 32.. } else { 20.. });
    let handler = first(b"hdlr").and_then(|found| found.1.get(8..12));
    let is_video = match handler {
        Some(b"vide") => true,
        Some(b"soun") => false,
        _ => return Ok(None),
    };
    let inner = boxes(
        first(b"minf").ok_or(Broken("There is no minf box"))?.1,
        is_strict,
    )?;
    let tables = inner.iter().find(|found| found.0 == *b"stbl");
    let tables = tables.ok_or(Broken("There is no stbl box"))?.1;
    let inner = boxes(tables, is_strict)?;
    let described = inner.iter().find(|found| found.0 == *b"stsd");
    let described = described.ok_or(Broken("There is no stsd box"))?.1;
    let shown = Shown { size, turns };
    let descriptions = descriptions(described, is_video, shown, is_strict)?;
    let main = descriptions.iter().flatten().next();
    let edits = inside
        .iter()
        .filter(|found| found.0 == *b"edts")
        .find_map(|found| {
            let inner = boxes(found.1, false).ok()?;
            inner
                .iter()
                .find(|found| found.0 == *b"elst")
                .map(|found| elst(found.1))
        });
    let track = main.map(|main| Track {
        id,
        codec: main.codec,
        setup: main.setup.clone(),
        content: main.content,
        language: language.map_or(String::new(), self::language),
        label: label(&inside, &media),
        is_default,
        skip: 0,
        warmup: match main.content {
            Content::Audio { rate, .. } => {
                codec::warmup(main.codec, rate).max(warmup(&inner, scale))
            }
            Content::Video { .. } => 0,
        },
    });
    let own = Own {
        id,
        track,
        scale,
        length,
        edits: edits.unwrap_or_default(),
        descriptions,
        defaults: Defaults::default(),
    };
    Ok(Some((own, tables)))
}

/// Reads a `tkhd` box: the number, whether the track is enabled, how it is
/// turned and the size at which it is shown.
fn tkhd(bytes: &[u8]) -> Option<(u32, bool, Matrix, (u32, u32))> {
    let mut fields = Fields(bytes);
    let head = fields.long()?;
    let is_long = head >> 24 == 1;
    fields.take(if is_long { 16 } else { 8 })?;
    let id = fields.long()?;
    fields.take(if is_long { 28 } else { 24 })?;
    let own = matrix(fields.take(36)?)?;
    Some((id, head & 1 == 1, own, (fields.long()?, fields.long()?)))
}

/// Reads the language of an `mdhd` box.
fn language(bytes: &[u8]) -> String {
    let packed = Fields(bytes).short().unwrap_or(0);
    let letters = [packed >> 10 & 31, packed >> 5 & 31, packed & 31];
    let read: String = letters
        .iter()
        .map(|letter| char::from(*letter as u8 + 0x60))
        .collect();
    let is_known = read != "und" && read.bytes().all(|letter| letter.is_ascii_lowercase());
    if is_known { read } else { String::new() }
}

/// Finds the name of a track.
fn label(track: &[(Name, &[u8])], media: &[(Name, &[u8])]) -> String {
    let named = track
        .iter()
        .filter(|found| found.0 == *b"udta")
        .filter_map(|found| boxes(found.1, false).ok())
        .flatten()
        .find(|found| found.0 == *b"name")
        .map(|found| found.1);
    let handler = media.iter().find(|found| found.0 == *b"hdlr");
    let handler = || {
        let bytes = handler?.1.get(24..)?;
        match bytes.split_first() {
            Some((size, rest)) if usize::from(*size) == rest.len() => Some(rest),
            _ => Some(bytes),
        }
    };
    let bytes = named.or_else(handler).unwrap_or(&[]);
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Reads an `elst` box.
fn elst(bytes: &[u8]) -> Vec<Edit> {
    let mut fields = Fields(bytes);
    let is_long = fields.long().is_some_and(|head| head >> 24 == 1);
    let count = fields.long().unwrap_or(0);
    let mut edits = Vec::new();
    let mut read = || match is_long {
        true => {
            let own = (fields.big(8)?, fields.big(8)? as i64);
            fields.take(4).map(|_| own)
        }
        false => {
            let own = (fields.big(4)?, i64::from(fields.long()? as i32));
            fields.take(4).map(|_| own)
        }
    };
    for _ in 0..count {
        let Some((duration, start)) = read() else {
            break;
        };
        edits.push(Edit { duration, start });
    }
    edits
}

/// Returns how long before a place decoding has to begin, as `sgpd` says it.
fn warmup(tables: &[(Name, &[u8])], units: u32) -> i64 {
    let read = |bytes: &[u8]| {
        let mut fields = Fields(bytes);
        let version = fields.long()? >> 24;
        if fields.take(4)? != b"roll" {
            return None;
        }
        if version > 0 {
            fields.take(4)?;
        }
        fields.long()?;
        fields.short().map(|distance| i64::from(distance as i16))
    };
    let distance = tables
        .iter()
        .filter(|found| found.0 == *b"sgpd")
        .find_map(|found| read(found.1))
        .unwrap_or(0);
    let each = tables
        .iter()
        .find(|found| found.0 == *b"stts")
        .and_then(|found| Fields(found.1.get(12..)?).long())
        .unwrap_or(0);
    scale(
        distance.unsigned_abs() as i64 * i64::from(each),
        1_000_000,
        i64::from(units),
    )
}

/// How the `tkhd` box shows a track.
#[derive(Clone, Copy)]
struct Shown {
    /// The width and height, in parts of 65536.
    size: (u32, u32),
    /// By how many quarters it is turned.
    turns: u8,
}

/// Reads the descriptions of an `stsd` box.
///
/// # Errors
///
/// Fails when one is broken, or cannot be played and `is_strict`.
fn descriptions(
    bytes: &[u8],
    is_video: bool,
    shown: Shown,
    is_strict: bool,
) -> Result<Vec<Option<Description>>, Broken> {
    let version = bytes.first().copied().unwrap_or(0);
    let entries = boxes(bytes.get(8..).unwrap_or(&[]), is_strict)?;
    let mut found = Vec::new();
    for (name, content) in entries {
        let made = match is_video {
            true => picture(&name, content, shown),
            false => sound(&name, content, version),
        };
        if made.is_none() && is_strict {
            return Err(Broken("A track is compressed in a way that is not known"));
        }
        found.push(made);
    }
    Ok(found)
}

/// Reads the description of a track of pictures.
fn picture(name: &Name, bytes: &[u8], shown: Shown) -> Option<Description> {
    let (codec, holder): (Codec, &Name) = match name {
        b"avc1" | b"avc3" => (Codec::H264, b"avcC"),
        b"av01" => (Codec::Av1, b"av1C"),
        b"vp09" => (Codec::Vp9, b"vpcC"),
        b"vp08" => (Codec::Vp8, b"vpcC"),
        _ => return None,
    };
    let mut fields = Fields(bytes);
    fields.take(24)?;
    let (width, height) = (u32::from(fields.short()?), u32::from(fields.short()?));
    fields.take(50)?;
    let inside = boxes(fields.0, false).ok()?;
    let first = |name: &Name| inside.iter().find(|found| found.0 == *name);
    let setup = match first(holder) {
        Some(found) => found.1.to_vec(),
        None if codec == Codec::H264 => return None,
        None => Vec::new(),
    };
    let aspect = first(b"pasp").and_then(|found| {
        let mut fields = Fields(found.1);
        Some((fields.long()?, fields.long()?))
    });
    let aspect = aspect.filter(|aspect| aspect.0 > 0 && aspect.1 > 0);
    let size = match aspect {
        Some(aspect) => stretch((width, height), aspect),
        None => stretch_to((width, height), shown.size),
    };
    let meaning = inside
        .iter()
        .filter(|found| found.0 == *b"colr")
        .find_map(|found| colr(found.1))
        .or_else(|| match codec {
            Codec::Vp9 | Codec::Vp8 => vpcc(&setup),
            _ => None,
        });
    let (width, height) = match shown.turns % 2 {
        1 => (size.1, size.0),
        _ => size,
    };
    Some(Description {
        codec,
        setup,
        content: Content::Video {
            width,
            height,
            turns: shown.turns,
            meaning: meaning.unwrap_or(Meaning::UNKNOWN),
        },
        swapped: None,
        frame: 0,
    })
}

/// Makes a size wider or higher so that its pixels get the given proportion.
pub fn stretch(size: (u32, u32), aspect: (u32, u32)) -> (u32, u32) {
    let longer = |side: u32, by: u32, over: u32| {
        let side = u64::from(side) * u64::from(by) + u64::from(over / 2);
        (side / u64::from(over)).min(u64::from(u32::MAX)) as u32
    };
    match aspect.0 >= aspect.1 {
        true => (longer(size.0, aspect.0, aspect.1), size.1),
        false => (size.0, longer(size.1, aspect.1, aspect.0)),
    }
}

/// Makes a size wider or higher so that it gets the proportion of another.
pub fn stretch_to(size: (u32, u32), other: (u32, u32)) -> (u32, u32) {
    let wide = u64::from(other.0) * u64::from(size.1);
    let high = u64::from(other.1) * u64::from(size.0);
    if wide == 0 || high == 0 || wide.abs_diff(high) <= wide / 1000 {
        return size;
    }
    let shift = (64 - wide.max(high).leading_zeros()).saturating_sub(32);
    let aspect = ((wide >> shift) as u32, (high >> shift) as u32);
    match aspect {
        (0, _) | (_, 0) => size,
        _ => stretch(size, aspect),
    }
}

/// Reads what colours mean from a `colr` box.
fn colr(bytes: &[u8]) -> Option<Meaning> {
    let mut fields = Fields(bytes);
    let kind = fields.take(4)?;
    if kind != b"nclx" && kind != b"nclc" {
        return None;
    }
    Some(Meaning {
        primaries: fields.short()? as u8,
        transfer: fields.short()? as u8,
        matrix: fields.short()? as u8,
        is_full: fields.byte().is_some_and(|flags| flags >> 7 == 1),
    })
}

/// Reads what colours mean from a `vpcC` box.
fn vpcc(bytes: &[u8]) -> Option<Meaning> {
    let packed = *bytes.get(6)?;
    Some(Meaning {
        primaries: *bytes.get(7)?,
        transfer: *bytes.get(8)?,
        matrix: *bytes.get(9)?,
        is_full: packed & 1 == 1,
    })
}

/// Reads the description of a track of sound. `version` is that of the box
/// that holds it.
fn sound(name: &Name, bytes: &[u8], version: u8) -> Option<Description> {
    let mut fields = Fields(bytes);
    fields.take(8)?;
    let kind = fields.short()?;
    fields.take(6)?;
    let mut channels = u32::from(fields.short()?);
    let mut depth = u32::from(fields.short()?);
    fields.take(4)?;
    let mut rate = fields.long()? >> 16;
    let mut flags = None;
    if version == 0 && kind == 1 {
        fields.take(16)?;
    }
    if version == 0 && kind == 2 {
        fields.take(4)?;
        rate = f64::from_bits(fields.big(8)?) as u32;
        channels = fields.long()?;
        fields.take(4)?;
        depth = fields.long()?;
        flags = Some(fields.long()?);
        fields.take(8)?;
    }
    let mut inside = boxes(fields.0, false).ok()?;
    if let Some(wave) = inside.iter().find(|found| found.0 == *b"wave") {
        inside.extend(boxes(wave.1, false).ok()?);
    }
    let first = |name: &Name| {
        inside
            .iter()
            .find(|found| found.0 == *name)
            .map(|found| found.1)
    };
    if let Some(exact) = first(b"srat").and_then(|content| Fields(content.get(4..)?).long()) {
        rate = exact;
    }
    let is_little = first(b"enda").is_some_and(|content| content.ends_with(&[1]));
    let whole = |depth: u32, is_little: bool| {
        let (sample, size) = match depth {
            16 => (Sample::I16, 2),
            24 => (Sample::I24, 3),
            32 => (Sample::I32, 4),
            _ => return None,
        };
        Some((sample, size, !is_little))
    };
    let real = |depth: u32, is_little: bool| match depth {
        32 => Some((Sample::F32, 4, !is_little)),
        64 => Some((Sample::F64, 8, !is_little)),
        _ => None,
    };
    let plain = match name {
        b"sowt" => whole(depth.max(16), true),
        b"twos" => whole(depth.max(16), false),
        b"in24" => whole(24, is_little),
        b"in32" => whole(32, is_little),
        b"fl32" => real(32, is_little),
        b"fl64" => real(64, is_little),
        b"raw " => Some((Sample::U8, 1, false)),
        b"alaw" => Some((Sample::ALaw, 1, false)),
        b"ulaw" => Some((Sample::MuLaw, 1, false)),
        b"lpcm" => {
            let flags = flags?;
            match flags & 1 {
                1 => real(depth, flags & 2 == 0),
                _ => whole(depth, flags & 2 == 0),
            }
        }
        b"ipcm" | b"fpcm" => {
            let own = first(b"pcmC").and_then(|content| content.get(4..6))?;
            match name {
                b"ipcm" => whole(u32::from(own[1]), own[0] & 1 == 1),
                _ => real(u32::from(own[1]), own[0] & 1 == 1),
            }
        }
        _ => None,
    };
    let make = |codec, setup: Vec<u8>, rate: u32, channels: u32| {
        let channels = u16::try_from(channels).ok().filter(|count| *count > 0)?;
        (rate > 0).then_some(Description {
            codec,
            setup,
            content: Content::Audio { rate, channels },
            swapped: None,
            frame: 0,
        })
    };
    if let Some((sample, size, is_swapped)) = plain {
        let mut made = make(Codec::Pcm(sample), Vec::new(), rate, channels)?;
        made.frame = channels * size;
        made.swapped = (is_swapped && size > 1).then_some(size as usize);
        return Some(made);
    }
    match name {
        b"mp4a" => {
            let (kind, setup) = esds(first(b"esds")?)?;
            let codec = match kind {
                0x40 | 0x66..=0x68 => Codec::Aac,
                0x69 | 0x6b => return make(Codec::Mp3, Vec::new(), rate, channels),
                0xdd => Codec::Vorbis,
                _ => return None,
            };
            if codec == Codec::Vorbis {
                let own = Vorbis::from_setup(setup)?;
                return make(codec, setup.to_vec(), own.rate, u32::from(own.channels));
            }
            let own = Aac::read(setup)?;
            if matches!(own.kind, 32..=34 | 42) {
                return None;
            }
            let channels = match own.channels {
                0 => channels,
                count => u32::from(count),
            };
            make(codec, setup.to_vec(), own.rate, channels)
        }
        b".mp3" => make(Codec::Mp3, Vec::new(), rate, channels),
        b"Opus" => {
            let setup = opus(first(b"dOps")?)?;
            let head = OpusHead::read(&setup)?;
            make(Codec::Opus, setup, 48000, u32::from(head.channels))
        }
        b"fLaC" => {
            let setup = first(b"dfLa")?.get(8..42)?;
            let info = FlacInfo::read(setup)?;
            make(
                Codec::Flac,
                setup.to_vec(),
                info.rate,
                u32::from(info.channels),
            )
        }
        _ => None,
    }
}

/// Makes the header packet of Opus from a `dOps` box, which has its highest
/// bytes first and no name.
fn opus(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 11 || bytes[0] != 0 {
        return None;
    }
    let mut made = b"OpusHead\x01".to_vec();
    made.push(bytes[1]);
    made.extend([bytes[3], bytes[2]]);
    made.extend([bytes[7], bytes[6], bytes[5], bytes[4]]);
    made.extend([bytes[9], bytes[8]]);
    made.extend(&bytes[10..]);
    Some(made)
}

/// Reads an `esds` box: the kind of the data and what the decoder has to know.
fn esds(bytes: &[u8]) -> Option<(u8, &[u8])> {
    let mut fields = Fields(bytes.get(4..)?);
    let mut kind = None;
    while let Some((tag, content)) = descriptor(&mut fields) {
        let mut inner = Fields(content);
        match tag {
            3 => {
                inner.take(2)?;
                let flags = inner.byte()?;
                if flags & 0x80 != 0 {
                    inner.take(2)?;
                }
                if flags & 0x40 != 0 {
                    let size = inner.byte()?;
                    inner.take(usize::from(size))?;
                }
                if flags & 0x20 != 0 {
                    inner.take(2)?;
                }
                fields = inner;
            }
            4 => {
                kind = Some(inner.byte()?);
                inner.take(12)?;
                fields = inner;
            }
            5 => return Some((kind?, content)),
            _ => {}
        }
    }
    Some((kind?, &[]))
}

/// Reads a descriptor of an `esds` box: its tag and its content.
fn descriptor<'a>(fields: &mut Fields<'a>) -> Option<(u8, &'a [u8])> {
    let tag = fields.byte()?;
    let mut size = 0;
    for _ in 0..4 {
        let byte = fields.byte()?;
        size = size << 7 | usize::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            break;
        }
    }
    let size = size.min(fields.0.len());
    Some((tag, fields.take(size)?))
}
