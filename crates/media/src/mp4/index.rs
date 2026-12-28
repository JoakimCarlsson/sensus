//! Reads the tables of the `stbl` box, which say where every packet of a track
//! is, and applies edit lists.

use std::sync::Arc;

use super::header::{Edit, Name, Own, boxes};
use crate::codec::OpusHead;
use crate::file::{Fields, big, scale};
use crate::scan::{Entry, List, brief};
use crate::{Broken, Codec, Content};

/// A length that stands for all that follows.
const FOREVER: i64 = i64::MAX / 8;

/// A packet as the tables have it. Times are in units of the track.
#[derive(Clone, Copy, Debug)]
pub struct Raw {
    /// Where it starts in the file.
    pub at: u64,
    /// When it has to be decoded.
    pub order: i64,
    /// When it is shown or heard.
    pub time: i64,
    /// How many bytes it has.
    pub size: u32,
    /// How long it lasts.
    pub duration: u32,
    /// Whether it can be decoded without others.
    pub is_key: bool,
}

/// The sizes of samples.
enum Sizes<'a> {
    /// All have the same size.
    Same(u32),
    /// Each has a size of some bits of its own.
    Each(&'a [u8], usize),
}

impl Sizes<'_> {
    /// Returns the size of a sample.
    fn get(&self, index: usize) -> Option<u32> {
        match self {
            Sizes::Same(size) => Some(*size),
            Sizes::Each(bytes, 4) => {
                let byte = bytes.get(index / 2)?;
                Some(u32::from(if index.is_multiple_of(2) {
                    byte >> 4
                } else {
                    byte & 15
                }))
            }
            Sizes::Each(bytes, bits) => {
                let size = bits / 8;
                Some(big(bytes.get(index * size..(index + 1) * size)?) as u32)
            }
        }
    }
}

/// A table whose rows say for how many samples they count.
struct Runs<'a> {
    /// The rows that are left.
    rows: Fields<'a>,
    /// How many samples the current row still counts for.
    left: u32,
    /// What the current row says.
    value: u32,
}

impl<'a> Runs<'a> {
    /// Starts to read the rows of a table.
    fn new(rows: &'a [u8]) -> Runs<'a> {
        Runs {
            rows: Fields(rows),
            left: 0,
            value: 0,
        }
    }

    /// Returns what counts for the next sample, or what counted last if there
    /// are no more rows.
    fn next(&mut self) -> u32 {
        self.fill();
        self.left = self.left.saturating_sub(1);
        self.value
    }

    /// Returns what counts for the next sample, or 0 if there are no more rows.
    fn next_or_none(&mut self) -> u32 {
        self.fill();
        if self.left == 0 {
            return 0;
        }
        self.next()
    }

    /// Goes on to the next row if the current one is used up.
    fn fill(&mut self) {
        while self.left == 0 {
            let (Some(count), Some(value)) = (self.rows.long(), self.rows.long()) else {
                break;
            };
            (self.left, self.value) = (count, value);
        }
    }

    /// Goes over some samples and returns the sum of what counts for them.
    fn skip(&mut self, mut count: u32) -> i64 {
        let mut sum = 0;
        while count > 0 {
            self.fill();
            let step = if self.left == 0 {
                count
            } else {
                self.left.min(count)
            };
            sum += i64::from(step) * i64::from(self.value);
            self.left = self.left.saturating_sub(step);
            count -= step;
        }
        sum
    }
}

/// Reads the tables of a track that can be played. At most `most` packets are
/// made and none that starts behind `length`. `units` is how many units the
/// movie has in a second. Returns also when the track ends, in microseconds.
///
/// # Errors
///
/// Fails when a table is missing.
pub fn index(
    own: &mut Own,
    tables: &[u8],
    units: u32,
    length: Option<u64>,
    most: usize,
) -> Result<(List, Option<i64>), Broken> {
    let mut list = List::default();
    let raws = raws(own, tables, length.unwrap_or(u64::MAX), most, &mut list)?;
    let end;
    (list.entries, end) = arrange(own, &raws, units);
    Ok((list, end))
}

/// Reads the packets from the tables, in the order in which they are decoded,
/// and adds what decoders have to know to the list if it changes.
///
/// # Errors
///
/// Fails when a table is missing.
fn raws(
    own: &Own,
    tables: &[u8],
    length: u64,
    most: usize,
    list: &mut List,
) -> Result<Vec<Raw>, Broken> {
    let inside = boxes(tables, false)?;
    let table = |name: &Name| {
        let content = inside.iter().find(|found| found.0 == *name)?.1;
        content.get(8..)
    };
    let steps = table(b"stsc").ok_or(Broken("There is no stsc box"))?;
    let (offsets, wide) = match (table(b"stco"), table(b"co64")) {
        (Some(offsets), _) => (offsets, 4),
        (_, Some(offsets)) => (offsets, 8),
        _ => return Err(Broken("There is no stco box")),
    };
    let (sizes, count) = match (table(b"stsz"), table(b"stz2")) {
        (Some(content), _) => {
            let count = big(content.get(..4).unwrap_or(&[]));
            let whole = inside.iter().find(|found| found.0 == *b"stsz");
            let same = whole.and_then(|found| found.1.get(4..8)).map_or(0, big) as u32;
            match same {
                0 => (Sizes::Each(content.get(4..).unwrap_or(&[]), 32), count),
                same => (Sizes::Same(same), count),
            }
        }
        (_, Some(content)) => {
            let count = big(content.get(..4).unwrap_or(&[]));
            let whole = inside.iter().find(|found| found.0 == *b"stz2");
            let bits = whole.and_then(|found| found.1.get(7)).copied().unwrap_or(0);
            if !matches!(bits, 4 | 8 | 16) {
                return Err(Broken("The stz2 box has no such size"));
            }
            let each = content.get(4..).unwrap_or(&[]);
            (Sizes::Each(each, usize::from(bits)), count)
        }
        _ => return Err(Broken("There is no stsz box")),
    };
    let mut times = Runs::new(table(b"stts").unwrap_or(&[]));
    let mut waits = Runs::new(table(b"ctts").unwrap_or(&[]));
    let mut keys = table(b"stss").map(Fields);
    let mut key = keys.as_mut().and_then(Fields::long);
    let mut points = Runs::new(points(&inside).unwrap_or(&[]));
    let is_sound = own.is_sound();
    let mut steps = Fields(steps);
    let mut step = (0, 0, 0);
    let mut next = steps.long();
    let mut raws: Vec<Raw> = Vec::new();
    let mut number = 0;
    let mut time = 0i64;
    let mut description = None;
    for (chunk, place) in offsets.chunks_exact(wide).enumerate() {
        while let Some(first) = next.filter(|first| *first as usize <= chunk + 1) {
            let (Some(samples), Some(kind)) = (steps.long(), steps.long()) else {
                break;
            };
            step = (first, samples, kind);
            next = steps.long();
        }
        let kind = (step.2 as usize).saturating_sub(1);
        let Some(described) = own.descriptions.get(kind).and_then(Option::as_ref) else {
            let skipped = u64::from(step.1).min(count.saturating_sub(number));
            number += skipped;
            time = time.saturating_add(times.skip(skipped as u32));
            waits.skip(skipped as u32);
            points.skip(skipped as u32);
            continue;
        };
        if description.is_some_and(|last| last != kind) || (description.is_none() && kind > 0) {
            if list.setups.is_empty() && !raws.is_empty() {
                let first = own.track.as_ref().map_or(&[][..], |track| &track.setup);
                list.setups.push((0, first.into()));
            }
            list.setups
                .push((raws.len(), Arc::from(&described.setup[..])));
        }
        description = Some(kind);
        let mut at = big(place);
        let end = count.min(number + u64::from(step.1));
        while number < end {
            if at >= length || raws.len() >= most {
                return Ok(raws);
            }
            if described.frame > 0 {
                let samples = (end - number).min(1024) as u32;
                let duration = samples.saturating_mul(times.next().max(1));
                let size = samples.saturating_mul(described.frame);
                raws.push(Raw {
                    at,
                    order: time,
                    time,
                    size,
                    duration,
                    is_key: true,
                });
                number += u64::from(samples);
                time += i64::from(duration);
                at += u64::from(size);
                continue;
            }
            let Some(size) = sizes.get(number as usize) else {
                return Ok(raws);
            };
            let duration = times.next();
            number += 1;
            while key.is_some_and(|key| u64::from(key) < number) {
                key = keys.as_mut().and_then(Fields::long);
            }
            let is_marked = keys.is_none() || key.is_some_and(|key| u64::from(key) == number);
            let is_point = points.next_or_none() > 0;
            raws.push(Raw {
                at,
                order: time,
                time: time + i64::from(waits.next_or_none() as i32),
                size,
                duration,
                is_key: is_sound || is_marked || is_point,
            });
            time += i64::from(duration);
            at = at.saturating_add(u64::from(size));
        }
    }
    Ok(raws)
}

/// Returns the rows that say which samples are points at which decoding can
/// start though they are no key frames.
fn points<'a>(tables: &[(Name, &'a [u8])]) -> Option<&'a [u8]> {
    let of = |name: &Name| {
        tables
            .iter()
            .find(|found| found.0 == *name && found.1.get(4..8) == Some(b"rap "))
    };
    of(b"sgpd")?;
    let content = of(b"sbgp")?.1;
    let head = if content[0] == 1 { 16 } else { 12 };
    content.get(head..)
}

/// Applies the edit list of a track to its packets and turns their times into
/// microseconds. Returns also when the track ends.
fn arrange(own: &mut Own, raws: &[Raw], units: u32) -> (Vec<Entry>, Option<i64>) {
    let shift = raws
        .iter()
        .map(|raw| raw.order - raw.time)
        .max()
        .unwrap_or(0)
        .max(0);
    let media = match i64::try_from(own.length) {
        Ok(0) | Err(_) => FOREVER,
        Ok(length) => length.min(FOREVER),
    };
    let is_sound = own.is_sound();
    let warmup = own.track.as_ref().map_or(0, |track| track.warmup);
    let warmup = scale(warmup, i64::from(own.scale), 1_000_000);
    let (edits, has_edits) = own.edits();
    let mut entries: Vec<Entry> = Vec::new();
    let mut clock = 0i64;
    let mut empty = 0i64;
    let mut played = 0i64;
    let is_mp3 = matches!(&own.track, Some(track) if track.codec == Codec::Mp3);
    for edit in edits {
        let duration = i64::try_from(edit.duration).unwrap_or(FOREVER);
        let duration = scale(duration, i64::from(own.scale), i64::from(units));
        if edit.start < 0 {
            clock = clock.saturating_add(duration).min(FOREVER);
            empty = empty.saturating_add(duration).min(FOREVER);
            continue;
        }
        let start = edit.start.min(FOREVER);
        let end = match duration {
            0 => FOREVER,
            _ => start.saturating_add(duration),
        };
        let begin = match is_sound {
            true => {
                raws.partition_point(|raw| raw.order <= start - warmup)
                    .max(1)
                    - 1
            }
            false => raws
                .iter()
                .rposition(|raw| raw.is_key && raw.time <= start)
                .unwrap_or(0),
        };
        if raws.len() - begin.min(raws.len()) + entries.len() > 2 * raws.len() + 1024 {
            break;
        }
        let first = entries.len();
        for raw in raws.get(begin..).unwrap_or(&[]) {
            let is_late = if is_sound {
                raw.time
            } else {
                raw.order - shift
            } >= end;
            if is_late {
                break;
            }
            let until = raw.time + i64::from(raw.duration);
            let is_early = match is_sound {
                true => has_edits && until <= start && raw.time < start,
                false => has_edits && raw.time < start,
            };
            let mut entry = own.entry(raw, clock - start, shift);
            entry.is_hidden = is_early || raw.time >= end;
            if is_sound && has_edits && !is_early {
                if raw.time < start {
                    entry.cut.0 = own.samples(start - raw.time);
                }
                if until > end && !is_mp3 {
                    entry.cut.1 = own.samples(until - end);
                    entry.duration = brief(own.micros(end - raw.time));
                }
            }
            entries.push(entry);
        }
        let shown = entries.iter().rposition(|entry| !entry.is_hidden);
        entries.truncate(shown.map_or(first, |shown| shown + 1).max(first));
        if is_sound && first == 0 {
            let before = raws.get(begin).map_or(0, |raw| start - raw.time);
            let skip = own.samples(before);
            if let Some(track) = &mut own.track {
                track.skip = skip;
            }
        }
        played = played.saturating_add(end - start).min(FOREVER);
        clock = clock.saturating_add(end - start).min(FOREVER);
    }
    if let ([.., before, last], Some(end)) = (raws, entries.last_mut())
        && own.is_padded()
        && last.at == end.at
        && last.duration > 0
        && last.duration < before.duration
    {
        end.cut.1 += own.samples(i64::from(before.duration - last.duration));
    }
    if !is_sound {
        close_gap(&mut entries, own.micros(empty));
    }
    let shown = entries.iter().filter(|entry| !entry.is_hidden);
    let first = shown.map(|entry| entry.time).min().unwrap_or(0).max(0);
    let length = played.min(media);
    let end = (length < FOREVER).then(|| own.micros(length) + first);
    (entries, end)
}

/// Moves pictures to the front so that the first one is shown at the time
/// `start`, if it would come later.
fn close_gap(entries: &mut [Entry], start: i64) {
    let shown = entries.iter().filter(|entry| !entry.is_hidden);
    let gap = shown.map(|entry| entry.time).min().unwrap_or(start) - start;
    if gap > 0 && entries.iter().any(|entry| entry.is_hidden) {
        for entry in entries {
            entry.time -= gap;
            entry.order -= gap;
        }
    }
}

impl Own {
    /// Returns the edits to apply and whether they leave something out. Opus
    /// without any leaves out what its header says.
    fn edits(&self) -> (Vec<Edit>, bool) {
        let mut edits = self.edits.clone();
        if edits.iter().any(|edit| edit.start >= 0) {
            return (edits, true);
        }
        let track = self.track.as_ref();
        let head = track
            .filter(|track| track.codec == Codec::Opus)
            .and_then(|track| OpusHead::read(&track.setup));
        let start = head.map_or(0, |head| {
            scale(i64::from(head.skip), i64::from(self.scale), 48000)
        });
        edits.push(Edit { duration: 0, start });
        (edits, start > 0)
    }

    /// Reports whether the first edit is empty.
    pub fn has_wait(&self) -> bool {
        self.edits.first().is_some_and(|edit| edit.start < 0)
    }

    /// Returns by how many of its units the edits move the track when it comes
    /// in fragments. `units` is how many units the movie has in a second.
    pub fn moved(&self, units: u32, is_source: bool) -> i64 {
        let edits = match is_source {
            true => self.edits.clone(),
            false => self.edits().0,
        };
        let mut wait = 0i64;
        for edit in edits {
            if edit.start >= 0 {
                return wait - edit.start.min(FOREVER);
            }
            let duration = i64::try_from(edit.duration).unwrap_or(FOREVER);
            let duration = scale(duration, i64::from(self.scale), i64::from(units));
            wait = wait.saturating_add(duration).min(FOREVER);
        }
        wait
    }

    /// Says how much sound comes before the first that is heard if the packets
    /// come in fragments. For Media Source only Opus knows it.
    pub fn set_skip(&mut self, units: u32, is_source: bool) {
        let head = self
            .track
            .as_ref()
            .filter(|track| track.codec == Codec::Opus)
            .and_then(|track| OpusHead::read(&track.setup));
        let skip = match is_source {
            true => head.map_or(0, |head| head.skip),
            false => self.samples(-self.moved(units, false)),
        };
        if let Some(track) = &mut self.track {
            track.skip = skip;
        }
    }

    /// Reports whether the track is sound.
    pub fn is_sound(&self) -> bool {
        let content = self.track.as_ref().map(|track| track.content);
        matches!(content, Some(Content::Audio { .. }))
    }

    /// Reports whether all packets hold the same number of samples and one that
    /// says it is shorter has to be cut. For MP3 Chrome does not do that.
    pub fn is_padded(&self) -> bool {
        let codec = self.track.as_ref().map(|track| track.codec);
        matches!(codec, Some(Codec::Aac | Codec::Opus))
    }

    /// Turns a length in units of the track into samples.
    pub fn samples(&self, length: i64) -> u32 {
        let content = self.track.as_ref().map(|track| track.content);
        let Some(Content::Audio { rate, .. }) = content else {
            return 0;
        };
        brief(scale(length, i64::from(rate), i64::from(self.scale)))
    }

    /// Turns a time in units of the track into microseconds.
    fn micros(&self, time: i64) -> i64 {
        scale(time, 1_000_000, i64::from(self.scale))
    }

    /// Makes an entry of a packet whose times are moved. What has to be
    /// decoded comes `shift` earlier.
    fn entry(&self, raw: &Raw, moved: i64, shift: i64) -> Entry {
        Entry {
            at: raw.at,
            time: self.micros(raw.time + moved),
            order: self.micros(raw.order - shift + moved),
            size: raw.size,
            duration: brief(self.micros(i64::from(raw.duration))),
            cut: (0, 0),
            is_key: raw.is_key,
            is_hidden: false,
        }
    }
}
