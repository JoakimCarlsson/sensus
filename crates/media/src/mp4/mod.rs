//! Reads MP4 and QuickTime files, whole or in fragments.

mod header;
mod index;

use self::header::{Defaults, Name, Own, boxes};
use crate::Broken;
use crate::file::{Fields, File, Stop, scale};
use crate::scan::{Entry, Found, Header, Scan, brief};

pub use self::header::{stretch, stretch_to};

/// How many packets a file may have beyond one for each of its bytes.
const SPARE: usize = 1 << 20;

/// A track and what fragments need to know of it.
struct Part {
    /// What the `moov` box says.
    own: Own,
    /// Its place among the tracks that can be played.
    list: Option<usize>,
    /// When the next packet is decoded, in units of the track.
    next: i64,
    /// By how much the edits move it, in units of the track.
    moved: i64,
    /// By how much later packets are shown so that none is before it is decoded,
    /// in units of the track.
    shift: i64,
    /// How long the last packet was, in units of the track.
    last: u32,
    /// How long two packets in a row were, in units of the track.
    usual: u32,
}

/// Reads an MP4 file.
pub struct Mp4 {
    /// Whether it is a stream of Media Source, for which other rules hold.
    is_source: bool,
    /// Whether edits that start with an empty one do not count, as for Chrome in
    /// what playlists name.
    ignores_waits: bool,
    /// Up to where everything was read.
    at: u64,
    /// The tracks, once the `moov` box was read.
    parts: Option<Vec<Part>>,
    /// Whether the packets come in fragments.
    is_fragmented: bool,
    /// How many packets of fragments may still be made without a word of their
    /// own.
    spare: usize,
    /// Whether a fragment said where its packets are and they did not come yet.
    is_open: bool,
}

impl Mp4 {
    /// Starts to read a file, or a stream of Media Source.
    pub fn new(is_source: bool) -> Mp4 {
        Mp4 {
            is_source,
            ignores_waits: false,
            at: 0,
            parts: None,
            is_fragmented: true,
            spare: SPARE,
            is_open: false,
        }
    }

    /// Starts to read what a playlist names.
    pub fn part() -> Mp4 {
        Mp4 {
            ignores_waits: true,
            ..Mp4::new(true)
        }
    }

    /// Reads the `moov` box.
    fn start(&mut self, bytes: &[u8], file: &File, found: &mut Found) -> Result<(), Broken> {
        let moov = header::read(bytes, self.is_source)?;
        if self.is_source && !moov.is_fragmented {
            return Err(Broken("Media Source needs an MP4 file in fragments"));
        }
        self.is_fragmented = moov.is_fragmented;
        let mut parts = Vec::new();
        let mut tracks = Vec::new();
        let mut lists = Vec::new();
        let mut read = None;
        for (mut own, tables) in moov.tracks {
            let mut list = None;
            if own.track.is_some() {
                let most = file.length.unwrap_or(0).max(bytes.len() as u64) as usize;
                let made = match self.is_source {
                    true => Default::default(),
                    false => {
                        let most = most.saturating_add(SPARE);
                        let (list, end) =
                            index::index(&mut own, tables, moov.scale, file.length, most)?;
                        let end = end.or(list.entries.iter().map(Entry::end).max());
                        read = read.max(end);
                        list
                    }
                };
                list = Some(tracks.len());
                if self.is_source || moov.is_fragmented {
                    own.set_skip(moov.scale, self.is_source);
                }
                tracks.extend(own.track.clone());
                lists.push(made);
            }
            parts.push(Part {
                next: 0,
                shift: 0,
                last: 0,
                usual: 0,
                moved: match self.ignores_waits && own.has_wait() {
                    true => 0,
                    false => own.moved(moov.scale, self.is_source),
                },
                own,
                list,
            });
        }
        if tracks.is_empty() {
            return Err(Broken("There is no track that can be played"));
        }
        let said = moov.duration.map(|length| {
            let length = i64::try_from(length).unwrap_or(i64::MAX);
            self.micros(length, moov.scale)
        });
        found.start(Header {
            tracks,
            duration: if moov.is_fragmented {
                said
            } else {
                read.or(said)
            },
        });
        for (list, made) in found.lists.iter_mut().zip(lists) {
            *list = made;
        }
        let swaps = parts.iter().filter(|part| part.list.is_some());
        for (list, part) in found.lists.iter_mut().zip(swaps) {
            list.swapped = part
                .own
                .descriptions
                .iter()
                .flatten()
                .next()
                .and_then(|own| own.swapped);
        }
        self.parts = Some(parts);
        Ok(())
    }

    /// Turns a time into microseconds: for Media Source without a rest, else to
    /// the nearest.
    fn micros(&self, time: i64, units: u32) -> i64 {
        match self.is_source {
            true => {
                let time = i128::from(time) * 1_000_000 / i128::from(units);
                time.clamp(i128::from(i64::MIN / 4), i128::from(i64::MAX / 4)) as i64
            }
            false => scale(time, 1_000_000, i64::from(units)),
        }
    }

    /// Reads a `moof` box that starts at `at`.
    fn fragment(&mut self, bytes: &[u8], at: u64, found: &mut Found) -> Result<(), Broken> {
        let inside = boxes(bytes, self.is_source)?;
        let Some(mut parts) = self.parts.take() else {
            return Err(Broken("A fragment comes before the moov box"));
        };
        let mut result = Ok(());
        let mut end = at;
        for (name, content) in inside {
            if &name == b"traf" && result.is_ok() {
                result = self.traf(content, at, &mut end, &mut parts, found);
            }
        }
        self.parts = Some(parts);
        self.is_open = true;
        result
    }

    /// Reads a `traf` box. `moof` is where the fragment starts and `end` where
    /// the packets read last end.
    fn traf(
        &mut self,
        bytes: &[u8],
        moof: u64,
        end: &mut u64,
        parts: &mut [Part],
        found: &mut Found,
    ) -> Result<(), Broken> {
        let inside = boxes(bytes, self.is_source)?;
        let first = |name: &Name| inside.iter().find(|found| found.0 == *name);
        let head = first(b"tfhd").ok_or(Broken("There is no tfhd box"))?.1;
        let head = Head::read(head).ok_or(Broken("The tfhd box is cut"))?;
        let Some(part) = parts.iter_mut().find(|part| part.own.id == head.id) else {
            return match self.is_source {
                true => Err(Broken("A fragment is of a track nobody knows")),
                false => Ok(()),
            };
        };
        if self.is_source && head.base.is_some() {
            return Err(Broken("Media Source does not allow places from the start"));
        }
        let is_relative = head.flags & 0x2_0000 != 0 || self.is_source;
        let base = match head.base {
            Some(base) => base,
            None if is_relative => moof,
            None => *end,
        };
        let defaults = head.defaults(&part.own.defaults);
        let time = first(b"tfdt").and_then(|found| {
            let mut fields = Fields(found.1);
            let is_long = fields.long()? >> 24 == 1;
            fields.big(if is_long { 8 } else { 4 })
        });
        if let Some(time) = time {
            part.next = i64::try_from(time).unwrap_or(i64::MAX).min(i64::MAX / 8);
        }
        *end = base;
        for (name, content) in &inside {
            if name == b"trun" {
                let shift = part.shift;
                let made = self
                    .trun(content, base, end, defaults, part)
                    .ok_or(Broken("The trun box is broken"))?;
                if let Some(list) = part.list {
                    let entries = &mut found.lists[list].entries;
                    let more = self.micros(part.shift - shift, part.own.scale);
                    entries.iter_mut().for_each(|entry| entry.time += more);
                    entries.extend(made);
                }
            }
        }
        Ok(())
    }

    /// Reads a `trun` box. Its packets follow `end` if it does not say where
    /// they are.
    fn trun(
        &mut self,
        bytes: &[u8],
        base: u64,
        end: &mut u64,
        defaults: Defaults,
        part: &mut Part,
    ) -> Option<Vec<Entry>> {
        let mut fields = Fields(bytes);
        let head = fields.long()?;
        let has = |flag: u32| head & flag != 0;
        let count = fields.long()? as usize;
        if has(1) {
            let offset = i64::from(fields.long()? as i32);
            *end = base.checked_add_signed(offset)?;
        }
        let first = if has(4) { Some(fields.long()?) } else { None };
        let row = [0x100, 0x200, 0x400, 0x800]
            .iter()
            .filter(|flag| has(**flag))
            .count()
            * 4;
        match row {
            0 => self.spare = self.spare.checked_sub(count)?,
            row if fields.0.len() / row < count => return None,
            _ => {}
        }
        let is_sound = part.own.is_sound();
        let units = part.own.scale;
        if has(0x800) && !self.is_source {
            let waits = fields.0.chunks_exact(row).take(count);
            let waits = waits.filter_map(|row| Fields(&row[row.len() - 4..]).long());
            let least = waits.map(|wait| i64::from(wait as i32)).min().unwrap_or(0);
            part.shift = part.shift.max(-least);
        }
        let is_padded = part.own.is_padded() && !self.is_source;
        let mut made = Vec::with_capacity(count);
        for index in 0..count {
            let mut next = |flag: u32, other: u32| match has(flag) {
                true => fields.long(),
                false => Some(other),
            };
            let duration = next(0x100, defaults.duration)?;
            let size = next(0x200, defaults.size)?;
            let own = match (index, first) {
                (0, Some(first)) => next(0x400, first)?,
                _ => next(0x400, defaults.flags)?,
            };
            let wait = next(0x800, 0)?;
            let wait = match head >> 24 {
                0 if self.is_source => i64::from(wait),
                _ => i64::from(wait as i32),
            };
            let order = part.next + part.moved;
            let time = order + wait + part.shift;
            let until = time + i64::from(duration);
            let mut entry = Entry {
                at: *end,
                time: self.micros(time, units),
                order: self.micros(order, units),
                size,
                duration: brief(self.micros(i64::from(duration), units)),
                cut: (0, 0),
                is_key: is_sound || own & 0x101_0000 == 0,
                is_hidden: false,
            };
            if !self.is_source && time < 0 {
                match is_sound && until > 0 {
                    true => entry.cut.0 = part.own.samples(-time),
                    false => entry.is_hidden = part.moved < 0,
                }
            }
            if is_padded && duration > 0 && duration < part.usual {
                entry.cut.1 = part.own.samples(i64::from(part.usual - duration));
            }
            if duration == part.last {
                part.usual = duration;
            }
            part.last = duration;
            made.push(entry);
            part.next = part
                .next
                .saturating_add(i64::from(duration))
                .min(i64::MAX / 4);
            *end = end.checked_add(u64::from(size))?;
        }
        Some(made)
    }
}

/// The `tfhd` box: what a fragment says of its track.
struct Head {
    /// Which of the values are there.
    flags: u32,
    /// The number of the track.
    id: u32,
    /// The place of the file from which places are counted.
    base: Option<u64>,
    /// The values that go before those of the `trex` box.
    own: [Option<u32>; 4],
}

impl Head {
    /// Reads the box.
    fn read(bytes: &[u8]) -> Option<Head> {
        let mut fields = Fields(bytes);
        let flags = fields.long()?;
        let id = fields.long()?;
        let base = match flags & 1 {
            1 => Some(fields.big(8)?),
            _ => None,
        };
        let mut own = [None; 4];
        for (value, flag) in own.iter_mut().zip([2, 8, 16, 32]) {
            if flags & flag != 0 {
                *value = Some(fields.long()?);
            }
        }
        Some(Head {
            flags,
            id,
            base,
            own,
        })
    }

    /// Returns what counts for the packets of the fragment.
    fn defaults(&self, other: &Defaults) -> Defaults {
        let [description, duration, size, flags] = self.own;
        Defaults {
            description: description.unwrap_or(other.description),
            duration: duration.unwrap_or(other.duration),
            size: size.unwrap_or(other.size),
            flags: flags.unwrap_or(other.flags),
        }
    }
}

impl Scan for Mp4 {
    /// Reads the next box.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        if self.parts.is_some() && !self.is_fragmented {
            return Err(Stop::End);
        }
        let mut fields_of = file.read(self.at, 8)?;
        let mut size = u64::from(Fields(&fields_of).long().unwrap_or(0));
        let mut name: Name = [0; 4];
        name.copy_from_slice(&fields_of[4..8]);
        if self.is_source && !is_known(&name) {
            return Err(Broken("There is a box that Media Source does not know").into());
        }
        let mut head = 8;
        if size == 1 {
            fields_of = file.read(self.at, 16)?;
            size = crate::file::big(&fields_of[8..]);
            head = 16;
        } else if size == 0 {
            if self.is_source {
                return Err(Broken("A box has no end").into());
            }
            size = match (file.length, &name) {
                (Some(length), _) => length - self.at,
                (None, b"moov" | b"moof") => {
                    let end = file.end_from(self.at);
                    return Err(Stop::Needs(end..end + 1));
                }
                _ => return Err(Stop::End),
            };
        }
        if size < head {
            return Err(Broken("A box is shorter than its head").into());
        }
        let is_moov = &name == b"moov";
        if is_moov || &name == b"moof" {
            let is_waiting = found.lists.iter().any(|list| !list.entries.is_empty());
            if self.is_source && is_waiting {
                return Err(Broken("Packets do not lie in the mdat box that follows").into());
            }
            if self.is_source || self.parts.is_none() || !is_moov {
                let whole = file.read(self.at, size)?;
                let content = &whole[head as usize..];
                match is_moov {
                    true => self.start(content, file, found)?,
                    false => self.fragment(content, self.at, found)?,
                }
            }
        }
        if &name == b"mdat" {
            self.is_open = false;
            let more = usize::try_from(size).unwrap_or(SPARE);
            self.spare = self.spare.saturating_add(more).min(SPARE);
        }
        self.at = self.at.checked_add(size).ok_or(Stop::End)?;
        Ok(())
    }

    /// Returns the place up to which everything was read.
    fn at(&self) -> u64 {
        self.at
    }

    /// Starts again at a new box.
    fn reset(&mut self, at: u64) {
        self.at = at;
        self.is_open = false;
    }

    /// Says how long the packets of fragments last together.
    fn finish(&mut self, _: &File, found: &mut Found) {
        let entries = found.lists.iter().flat_map(|list| &list.entries);
        let end = entries.map(Entry::end).max();
        if let Some(header) = found.header.as_mut().filter(|_| self.is_fragmented) {
            header.duration = end.or(header.duration);
        }
    }

    /// Reports whether the packets of a fragment were announced and are not all
    /// there.
    fn is_inside(&self, end: u64) -> bool {
        self.is_open || self.at > end
    }
}

/// Reports whether a box may stand in a stream of Media Source outside of all
/// others.
fn is_known(name: &Name) -> bool {
    const KNOWN: [&Name; 17] = [
        b"ftyp", b"pdin", b"bloc", b"moov", b"moof", b"mfra", b"mdat", b"free", b"skip", b"meta",
        b"meco", b"styp", b"sidx", b"ssix", b"prft", b"uuid", b"emsg",
    ];
    KNOWN.contains(&name)
}

/// Reports whether bytes start like a part of a stream of Media Source.
pub fn is_part(bytes: &[u8]) -> bool {
    let name = bytes.get(4..8).and_then(|name| name.try_into().ok());
    name.is_some_and(is_known)
}

/// Reports whether a file starts like one of this format.
pub fn is_start(bytes: &[u8]) -> bool {
    const KNOWN: [&Name; 8] = [
        b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip", b"pnot", b"moof",
    ];
    bytes
        .get(4..8)
        .is_some_and(|name| KNOWN.iter().any(|known| &known[..] == name))
}
