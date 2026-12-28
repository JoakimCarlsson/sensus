//! Reads WebM and Matroska files.

use std::ops::Range;

use video::Meaning;

use crate::codec::{self, Aac, Clock, FlacInfo, OpusHead, Vorbis};
use crate::file::{Bytes, Fields, File, Stop, big, scale};
use crate::mp4::{stretch, stretch_to};
use crate::scan::{Entry, Extra, Found, Header, List, Scan, brief, take_cut};
use crate::{Broken, Codec, Content, Sample, Track};

/// The numbers of elements.
pub(crate) mod id {
    /// The start of a file.
    pub const EBML: u32 = 0x1a45_dfa3;
    /// The kind of the file.
    pub const DOC_TYPE: u32 = 0x4282;
    /// All that follows.
    pub const SEGMENT: u32 = 0x1853_8067;
    /// Where the parts of a segment are.
    pub const SEEK_HEAD: u32 = 0x114d_9b74;
    /// Where one part is.
    pub const SEEK: u32 = 0x4dbb;
    /// Which part it is.
    pub const SEEK_ID: u32 = 0x53ab;
    /// The place of the part.
    pub const SEEK_POSITION: u32 = 0x53ac;
    /// What is known about the whole.
    pub const INFO: u32 = 0x1549_a966;
    /// Nanoseconds in a tick.
    pub const TIMECODE_SCALE: u32 = 0x2a_d7b1;
    /// The length in ticks.
    pub const DURATION: u32 = 0x4489;
    /// All tracks.
    pub const TRACKS: u32 = 0x1654_ae6b;
    /// Places at which reading can start.
    pub const CUES: u32 = 0x1c53_bb6b;
    /// One such place.
    pub const CUE_POINT: u32 = 0xbb;
    /// Its time.
    pub const CUE_TIME: u32 = 0xb3;
    /// Where it is for a track.
    pub const CUE_PLACE: u32 = 0xb7;
    /// Where its cluster is.
    pub const CUE_CLUSTER: u32 = 0xf1;
    /// Texts about the whole.
    pub const TAGS: u32 = 0x1254_c367;
    /// Its chapters.
    pub const CHAPTERS: u32 = 0x1043_a770;
    /// Other files.
    pub const ATTACHMENTS: u32 = 0x1941_a469;
    /// Blocks that belong together.
    pub const CLUSTER: u32 = 0x1f43_b675;
    /// The time of a cluster.
    pub const TIMECODE: u32 = 0xe7;
    /// A block and nothing about it.
    pub const SIMPLE_BLOCK: u32 = 0xa3;
    /// A block and more about it.
    pub const BLOCK_GROUP: u32 = 0xa0;
    /// The block of a group.
    pub const BLOCK: u32 = 0xa1;
    /// How long it lasts.
    pub const BLOCK_DURATION: u32 = 0x9b;
    /// Another block that it needs.
    pub const REFERENCE: u32 = 0xfb;
    /// How much of its sound is not heard.
    pub const DISCARD: u32 = 0x75a2;
    /// More data.
    pub const ADDITIONS: u32 = 0x75a1;
    /// A piece of more data.
    pub const MORE: u32 = 0xa6;
    /// What the piece is.
    pub const ADD_ID: u32 = 0xee;
    /// The piece itself.
    pub const ADDITIONAL: u32 = 0xa5;
    /// Nothing.
    pub const VOID: u32 = 0xec;
    /// A sum over the data.
    pub const CRC: u32 = 0xbf;
}

/// An element with its content.
type Element<'a> = (u32, &'a [u8]);

/// Splits bytes into elements. The last one is cut if it says it is longer.
fn elements(bytes: &[u8]) -> Vec<Element<'_>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Ok(head) = Head::read(&bytes[at..]) {
        let start = at + head.length;
        let left = bytes.len() - start;
        let size = head
            .size
            .map_or(left, |size| size.min(left as u64) as usize);
        at = start + size;
        found.push((head.id, &bytes[start..at]));
        if at == bytes.len() {
            break;
        }
    }
    found
}

/// Returns the content of the first element of a kind.
fn first<'a>(inside: &[Element<'a>], id: u32) -> Option<&'a [u8]> {
    inside
        .iter()
        .find(|found| found.0 == id)
        .map(|found| found.1)
}

/// Returns the whole number in the first element of a kind.
fn whole(inside: &[Element], id: u32) -> Option<u64> {
    first(inside, id).map(number)
}

/// Reads a whole number that takes all of its element.
fn number(bytes: &[u8]) -> u64 {
    big(&bytes[..bytes.len().min(8)])
}

/// Reads a fraction that takes all of its element.
fn real(bytes: &[u8]) -> Option<f64> {
    match bytes.len() {
        4 => Some(f64::from(f32::from_bits(big(bytes) as u32))),
        8 => Some(f64::from_bits(big(bytes))),
        _ => None,
    }
}

/// Returns the text in the first element of a kind.
fn text(inside: &[Element], id: u32) -> Option<String> {
    let bytes = first(inside, id)?;
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

/// Reads a number of variable length: its value without the mark, whether all
/// its bits are set, and how many bytes it has. Fails with how many bytes are
/// needed, or 0 if it is broken.
fn variable(bytes: &[u8]) -> Result<(u64, bool, usize), usize> {
    let first = *bytes.first().ok_or(1usize)?;
    let size = first.leading_zeros() as usize + 1;
    if size > 8 {
        return Err(0);
    }
    let read = big(bytes.get(..size).ok_or(size)?);
    let most = (1 << (7 * size)) - 1;
    Ok((read & most, read & most == most, size))
}

/// What stands before the content of an element.
struct Head {
    /// Its kind.
    id: u32,
    /// How many bytes the content has, if that is known.
    size: Option<u64>,
    /// How many bytes the head itself has.
    length: usize,
}

impl Head {
    /// Reads it from some bytes. Fails with how many bytes are needed, or 0 if
    /// it is broken.
    fn read(bytes: &[u8]) -> Result<Head, usize> {
        let (_, _, own) = variable(bytes)?;
        if own > 4 {
            return Err(0);
        }
        let rest = &bytes[own..];
        let (size, is_unknown, more) = variable(rest).map_err(|need| match need {
            0 => 0,
            need => need + own,
        })?;
        Ok(Head {
            id: big(&bytes[..own]) as u32,
            size: (!is_unknown).then_some(size),
            length: own + more,
        })
    }

    /// Reads it from a place of a file.
    fn find(file: &File, at: u64) -> Result<Head, Stop> {
        let mut bytes = file.read(at, 12).or_else(|_| file.read(at, 2))?;
        loop {
            match Head::read(&bytes) {
                Ok(head) => return Ok(head),
                Err(0) => return Err(Broken("There is no element where one has to be").into()),
                Err(need) => bytes = file.read(at, need as u64)?,
            }
        }
    }
}

/// What the packets of a track need to be read.
#[derive(Clone)]
struct Own {
    /// The number of the track in blocks.
    number: u64,
    /// Its place among the tracks that can be played.
    list: usize,
    /// Samples in a second, or 0 for pictures.
    rate: u32,
    /// Whether it is AAC, for which a short last block means that the rest is
    /// not heard.
    is_aac: bool,
    /// How much sound packets hold.
    clock: Clock,
    /// How long each packet lasts, in nanoseconds, or 0.
    each: u64,
    /// How long the sound before the first that is heard is, in nanoseconds.
    delay: u64,
    /// How many samples of it are left.
    left: u32,
    /// The last packet, whose length is not known before the next one comes.
    held: Option<Entry>,
    /// The longest packet so far, in microseconds.
    typical: Option<u32>,
    /// Bytes that were left out before every packet.
    prefix: Vec<u8>,
}

impl Own {
    /// Notes how long a packet is, for those of which nobody says it.
    fn learn(&mut self, duration: u32) {
        self.typical = self.typical.max(Some(duration));
    }
}

/// A cluster that is being read.
#[derive(Clone, Copy)]
struct Cluster {
    /// Where it ends, if that is known.
    end: Option<u64>,
    /// Its time, in ticks.
    time: Option<u64>,
    /// The time of its last block.
    last: i64,
}

/// A block of a cluster.
struct Block {
    /// Where its content is.
    place: Range<u64>,
    /// How long it lasts in ticks, if it says so.
    duration: Option<u64>,
    /// Whether it can be decoded without others, if that is not said inside.
    is_key: Option<bool>,
    /// How much is not heard, in nanoseconds: at the end, or at the start if
    /// it is less than 0.
    discard: i64,
    /// Where the picture of how opaque it is lies.
    alpha: Option<Range<u64>>,
}

/// Reads a WebM file.
#[derive(Clone)]
pub struct Webm {
    /// Whether it is a stream of Media Source, for which other rules hold.
    is_source: bool,
    /// Up to where everything was read.
    at: u64,
    /// Where the content of the segment starts.
    segment: u64,
    /// Nanoseconds in a tick.
    tick: u64,
    /// How long the file says it is, in microseconds, once that was read.
    info: Option<Option<i64>>,
    /// The tracks that can be played, once they were read, until they are given
    /// out.
    tracks: Option<Vec<Track>>,
    /// What packets need to be read.
    owns: Vec<Own>,
    /// The numbers of the tracks that are left out.
    others: Vec<u64>,
    /// Whether the header was given out.
    is_started: bool,
    /// The cluster that is being read.
    cluster: Option<Cluster>,
    /// Where reading can start.
    jumps: Vec<(i64, u64)>,
    /// Where the element with such places is.
    cues: Option<u64>,
}

impl Webm {
    /// Starts to read a file, or a stream of Media Source.
    pub fn new(is_source: bool) -> Webm {
        Webm {
            is_source,
            at: 0,
            segment: 0,
            tick: 1_000_000,
            info: None,
            tracks: None,
            owns: Vec::new(),
            others: Vec::new(),
            is_started: false,
            cluster: None,
            jumps: Vec::new(),
            cues: None,
        }
    }

    /// Turns ticks into microseconds: for Media Source without a rest, else to
    /// the nearest.
    fn micros(&self, ticks: i64) -> i64 {
        let tick = i64::try_from(self.tick).unwrap_or(i64::MAX);
        match self.is_source {
            true => (i128::from(ticks) * i128::from(tick) / 1000)
                .clamp(i128::from(i64::MIN / 4), i128::from(i64::MAX / 4))
                as i64,
            false => scale(ticks, tick, 1000),
        }
    }

    /// Reads what is known about the whole.
    fn info(&mut self, bytes: &[u8]) {
        let inside = elements(bytes);
        self.tick = whole(&inside, id::TIMECODE_SCALE)
            .filter(|tick| *tick > 0)
            .unwrap_or(1_000_000);
        let ticks = first(&inside, id::DURATION).and_then(real);
        let length = ticks.map(|ticks| (ticks * self.tick as f64 / 1000.0).round() as i64);
        self.info = Some(length.filter(|length| *length > 0));
    }

    /// Reads the tracks.
    ///
    /// # Errors
    ///
    /// Fails when one of a stream of Media Source cannot be played.
    fn tracks(&mut self, bytes: &[u8]) -> Result<(), Broken> {
        self.owns.clear();
        self.others.clear();
        let mut tracks = Vec::new();
        for (id, content) in elements(bytes) {
            if id != 0xae {
                continue;
            }
            let inside = elements(content);
            let number = whole(&inside, 0xd7).unwrap_or(0);
            let kind = whole(&inside, 0x83);
            match track(&inside, self.is_source) {
                Some((track, mut own)) => {
                    own.list = tracks.len();
                    own.number = number;
                    if self.is_source {
                        own.left = 0;
                    }
                    tracks.push(track);
                    self.owns.push(own);
                }
                None if self.is_source && matches!(kind, Some(1 | 2)) => {
                    return Err(Broken("A track is compressed in a way that is not known"));
                }
                None => self.others.push(number),
            }
        }
        if tracks.is_empty() {
            return Err(Broken("There is no track that can be played"));
        }
        self.tracks = Some(tracks);
        Ok(())
    }

    /// Reads the places at which reading can start.
    fn cues(&mut self, bytes: &[u8]) {
        for (id, content) in elements(bytes) {
            if id != id::CUE_POINT {
                continue;
            }
            let inside = elements(content);
            let time = whole(&inside, id::CUE_TIME).unwrap_or(0);
            let time = self.micros(i64::try_from(time).unwrap_or(i64::MAX));
            let places = first(&inside, id::CUE_PLACE).map(elements);
            let Some(place) = places.and_then(|places| whole(&places, id::CUE_CLUSTER)) else {
                continue;
            };
            let at = self.segment.saturating_add(place);
            if self
                .jumps
                .last()
                .is_none_or(|last| last.0 < time && last.1 < at)
            {
                self.jumps.push((time, at));
            }
        }
    }

    /// Finds where the places at which reading can start are.
    fn seek_head(&mut self, bytes: &[u8]) {
        for (id, content) in elements(bytes) {
            let inside = elements(content);
            if id == id::SEEK && whole(&inside, id::SEEK_ID) == Some(u64::from(id::CUES)) {
                let place = whole(&inside, id::SEEK_POSITION);
                self.cues = place.map(|place| self.segment.saturating_add(place));
            }
        }
    }

    /// Gives out what is known before the packets.
    fn start(&mut self, found: &mut Found) {
        let Some(tracks) = self.tracks.take() else {
            return;
        };
        found.start(Header {
            tracks,
            duration: self.info.flatten(),
        });
        for own in &self.owns {
            found.lists[own.list].prefix = own.prefix.clone();
        }
        self.is_started = true;
    }

    /// Reads a group with a block.
    fn group(&mut self, bytes: &Bytes, at: u64, found: &mut Found) -> Result<(), Stop> {
        let inside = elements(bytes);
        let place = |content: &[u8]| {
            let start = at + (content.as_ptr() as usize - bytes.as_ptr() as usize) as u64;
            start..start + content.len() as u64
        };
        let Some(content) = first(&inside, id::BLOCK) else {
            return Ok(());
        };
        let alpha = first(&inside, id::ADDITIONS).and_then(|content| {
            let more = elements(content);
            more.iter()
                .filter(|more| more.0 == id::MORE)
                .find_map(|more| {
                    let inner = elements(more.1);
                    match whole(&inner, id::ADD_ID).unwrap_or(1) {
                        1 => first(&inner, id::ADDITIONAL).map(place),
                        _ => None,
                    }
                })
        });
        let discard = first(&inside, id::DISCARD).map_or(0, |content| {
            let shift = 64 - 8 * content.len().clamp(1, 8) as u32;
            (number(content) as i64) << shift >> shift
        });
        let head = &content[..content.len().min(Webm::HEAD)];
        let block = Block {
            place: place(content),
            duration: whole(&inside, id::BLOCK_DURATION),
            is_key: Some(first(&inside, id::REFERENCE).is_none()),
            discard,
            alpha,
        };
        match is_laced(head) {
            true => self.block(content, block, found),
            false => self.block(head, block, found),
        }
    }

    /// How many bytes of a block are enough if it holds a single packet.
    const HEAD: usize = 32;

    /// Reads a block of which the first bytes are given, or all if it holds
    /// several packets.
    fn block(&mut self, bytes: &[u8], block: Block, found: &mut Found) -> Result<(), Stop> {
        const CUT: Broken = Broken("A block is cut");
        let (number, _, size) = variable(bytes).map_err(|_| CUT)?;
        let mut fields = Fields(&bytes[size..]);
        let wait = i64::from(fields.short().ok_or(CUT)? as i16);
        let flags = fields.byte().ok_or(CUT)?;
        let cluster = self.cluster.as_mut().ok_or(CUT)?;
        let Some(time) = cluster.time else {
            return Err(Broken("A block comes before the time of its cluster").into());
        };
        if self.is_source && wait < cluster.last {
            return Err(Broken("A block comes before the one that stands before it").into());
        }
        cluster.last = wait;
        let ticks = i64::try_from(time)
            .unwrap_or(i64::MAX / 2)
            .min(i64::MAX / 2)
            + wait;
        let Some(index) = self.owns.iter().position(|own| own.number == number) else {
            return match self.is_source && !self.others.contains(&number) {
                true => Err(Broken("A block is of a track nobody knows").into()),
                false => Ok(()),
            };
        };
        if self.is_source && ticks < 0 {
            return Err(Broken("A block lies before the start").into());
        }
        let whole = block.place.end - block.place.start;
        let laces = match flags >> 1 & 3 {
            0 => None,
            lacing => Some(laces(&mut fields, lacing).ok_or(CUT)?),
        };
        let head = (bytes.len() - fields.0.len()) as u64;
        let laces = match laces {
            Some(laces) => laces,
            None => vec![u32::try_from(whole - head).map_err(|_| CUT)?],
        };
        let tick = i64::try_from(self.tick).unwrap_or(i64::MAX);
        let moved = match self.is_source {
            true => 0,
            false => scale(self.owns[index].delay as i64, 1, tick),
        };
        let start = self.micros(ticks - moved);
        let count = laces.len() as i64;
        let said = block.duration.map(|ticks| {
            let ticks = i64::try_from(ticks).unwrap_or(i64::MAX);
            self.micros(ticks) / count
        });
        let is_source = self.is_source;
        let own = &mut self.owns[index];
        let list = &mut found.lists[own.list];
        let is_key = block.is_key.unwrap_or(flags & 0x80 != 0) || own.rate > 0;
        let mut at = block.place.start + head;
        let mut time = start;
        for (lace, size) in laces.iter().enumerate() {
            let packet = fields
                .take((*size as usize).min(fields.0.len()))
                .unwrap_or(&[]);
            let samples = own.clock.samples(packet, *size);
            let mut entry = Entry {
                at,
                time,
                order: time,
                size: *size,
                is_key,
                ..Entry::default()
            };
            at += u64::from(*size);
            entry.cut.0 = take_cut(&mut own.left, samples);
            if lace + 1 == laces.len() && block.discard != 0 && own.rate > 0 {
                let nanos = block.discard.unsigned_abs() as i64;
                let cut = brief(scale(nanos, i64::from(own.rate), 1_000_000_000));
                match block.discard > 0 {
                    true => entry.cut.1 = cut,
                    false => entry.cut.0 = entry.cut.0.max(cut),
                }
            }
            let played = crate::scan::micros(i64::from(samples), own.rate);
            if let Some(said) = said.filter(|said| own.is_aac && !is_source && *said < played) {
                let heard = brief(scale(said, i64::from(own.rate), 1_000_000));
                entry.cut.1 = entry.cut.1.max(samples.saturating_sub(heard));
            }
            let is_told = is_source && matches!(own.clock, Clock::Opus) && played > 0;
            let known = match (said, own.each) {
                _ if is_told => Some(played),
                (Some(said), _) if said > 0 => Some(said),
                (_, 0) if played > 0 && !is_source => {
                    Some(played - crate::scan::micros(i64::from(entry.cut.1), own.rate))
                }
                (_, 0) => None,
                (_, each) if is_source => Some((each - each % self.tick) as i64 / 1000),
                (_, each) => Some(each as i64 / 1000),
            };
            Webm::settle(own, list, time);
            entry.duration = known.map_or(0, brief);
            time += i64::from(entry.duration);
            if let Some(alpha) = &block.alpha {
                let extra = Extra {
                    bytes: None,
                    parts: Vec::new(),
                    alpha: Some(alpha.clone()),
                };
                list.extras.push((entry.at, extra));
            }
            match known {
                Some(_) => {
                    own.learn(entry.duration);
                    list.entries.push(entry);
                }
                None => own.held = Some(entry),
            }
        }
        Ok(())
    }

    /// Gives out the packet that waits for the next one, which is at `time`.
    fn settle(own: &mut Own, list: &mut List, time: i64) {
        if let Some(mut held) = own.held.take() {
            held.duration = brief(time - held.time);
            if held.duration > 0 {
                own.learn(held.duration);
            }
            list.entries.push(held);
        }
    }

    /// Ends the cluster: nothing tells how long its last packets are, so they
    /// are taken to be like others.
    fn close(&mut self, found: &mut Found) {
        self.cluster = None;
        if !self.is_source {
            return;
        }
        self.release(found);
    }

    /// Gives out the packets that wait for the next ones.
    fn release(&mut self, found: &mut Found) {
        for own in &mut self.owns {
            if let Some(held) = own.held.take() {
                let other = if own.rate > 0 { 23_000 } else { 63_000 };
                let duration = own.typical.unwrap_or(other);
                let list = &mut found.lists[own.list];
                list.entries.push(Entry { duration, ..held });
            }
        }
    }

    /// Goes to the next cluster after broken data.
    fn recover(&mut self, file: &File) -> Result<(), Stop> {
        self.cluster = None;
        self.at += 1;
        file.search(&mut self.at, id::CLUSTER.to_be_bytes())
    }
}

/// Reports whether a block holds several packets.
fn is_laced(bytes: &[u8]) -> bool {
    let head = variable(bytes).map_or(0, |found| found.2);
    bytes.get(head + 2).is_some_and(|flags| flags >> 1 & 3 != 0)
}

/// Reads the sizes of the packets of a block and leaves the packets.
fn laces(fields: &mut Fields, lacing: u8) -> Option<Vec<u32>> {
    let count = usize::from(fields.byte()?) + 1;
    let mut sizes = Vec::with_capacity(count);
    let mut sum = 0usize;
    match lacing {
        1 => {
            for _ in 1..count {
                let mut size = 0;
                loop {
                    let byte = fields.byte()?;
                    size += u32::from(byte);
                    if byte < 255 {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
        3 => {
            let mut size = 0i64;
            for index in 1..count {
                let (value, _, own) = variable(fields.0).ok()?;
                fields.take(own)?;
                size = match index {
                    1 => value as i64,
                    _ => size + value as i64 - ((1 << (7 * own - 1)) - 1),
                };
                sizes.push(u32::try_from(size).ok()?);
            }
        }
        _ => {
            if !fields.0.len().is_multiple_of(count) {
                return None;
            }
            sizes.resize(count - 1, (fields.0.len() / count) as u32);
        }
    }
    for size in &sizes {
        sum = sum.checked_add(*size as usize)?;
    }
    sizes.push(fields.0.len().checked_sub(sum)? as u32);
    Some(sizes)
}

/// Reads a track. Returns nothing if it cannot be played.
fn track(inside: &[Element], is_source: bool) -> Option<(Track, Own)> {
    let kind = text(inside, 0x86)?;
    let private = first(inside, 0x63a2).unwrap_or(&[]);
    let prefix = prefix(inside)?;
    let mut own = Own {
        number: 0,
        list: 0,
        rate: 0,
        is_aac: kind.starts_with("A_AAC"),
        clock: Clock::Unknown,
        each: whole(inside, 0x23_e383).unwrap_or(0).min(1 << 40),
        delay: 0,
        left: 0,
        held: None,
        typical: None,
        prefix,
    };
    let (codec, setup, content) = match whole(inside, 0x83)? {
        1 => {
            let (codec, setup) = match kind.as_str() {
                "V_VP8" => (Codec::Vp8, Vec::new()),
                "V_VP9" => (Codec::Vp9, private.to_vec()),
                "V_AV1" => (Codec::Av1, private.to_vec()),
                "V_MPEG4/ISO/AVC" if !private.is_empty() => (Codec::H264, private.to_vec()),
                _ => return None,
            };
            (codec, setup, picture(first(inside, 0xe0)?, is_source)?)
        }
        2 => {
            let sound = elements(first(inside, 0xe1).unwrap_or(&[]));
            let (codec, setup, rate, channels, frame) = self::sound(&kind, private, &sound)?;
            let channels = u16::try_from(channels).ok().filter(|count| *count > 0)?;
            own.rate = rate;
            own.clock = Clock::new(codec, &setup, frame);
            (codec, setup, Content::Audio { rate, channels })
        }
        _ => return None,
    };
    if own.rate > 0 {
        own.delay = whole(inside, 0x56aa).unwrap_or(0).min(1 << 40);
        own.left = brief(scale(own.delay as i64, i64::from(own.rate), 1_000_000_000));
        if codec == Codec::Opus {
            own.left = OpusHead::read(&setup)?.skip;
        }
    }
    let language = text(inside, 0x22_b59d).or(text(inside, 0x22_b59c));
    let roll = whole(inside, 0x56bb).unwrap_or(0).min(1 << 40) as i64 / 1000;
    let made = Track {
        id: whole(inside, 0xd7)? as u32,
        codec,
        setup,
        content,
        language: match language.as_deref() {
            None => String::from("eng"),
            Some("und") => String::new(),
            Some(language) => language.to_string(),
        },
        label: text(inside, 0x536e).unwrap_or_default(),
        is_default: whole(inside, 0x88) != Some(0) && whole(inside, 0xb9) != Some(0),
        skip: own.left,
        warmup: match own.rate {
            0 => 0,
            rate => codec::warmup(codec, rate).max(roll),
        },
    };
    Some((made, own))
}

/// Returns the bytes that were left out before every packet. Returns nothing if
/// the packets are changed in another way.
fn prefix(inside: &[Element]) -> Option<Vec<u8>> {
    let Some(encodings) = first(inside, 0x6d80) else {
        return Some(Vec::new());
    };
    let encodings = elements(encodings);
    let [(0x6240, encoding)] = encodings[..] else {
        return None;
    };
    let encoding = elements(encoding);
    let packed = elements(first(&encoding, 0x5034)?);
    match (whole(&encoding, 0x5033), whole(&packed, 0x4254)) {
        (None | Some(0), Some(3)) => Some(first(&packed, 0x4255).unwrap_or(&[]).to_vec()),
        _ => None,
    }
}

/// Reads what is known about pictures.
fn picture(bytes: &[u8], is_source: bool) -> Option<Content> {
    let inside = elements(bytes);
    let read = |id| whole(&inside, id).unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    let width = read(0xb0).checked_sub(read(0x54cc).checked_add(read(0x54dd))?)?;
    let height = read(0xba).checked_sub(read(0x54aa).checked_add(read(0x54bb))?)?;
    if width == 0 || height == 0 {
        return None;
    }
    let shown = (read(0x54b0), read(0x54ba));
    let (width, height) = match read(0x54b2) {
        0 if is_source && shown.0 > 0 && shown.1 > 0 => shown,
        0 => stretch_to((width, height), shown),
        3 if shown.0 > 0 && shown.1 > 0 => {
            stretch((width, height), stretch_ratio((width, height), shown))
        }
        _ => (width, height),
    };
    let colour = elements(first(&inside, 0x55b0).unwrap_or(&[]));
    let said = |id| whole(&colour, id).map_or(2, |value| value.min(255) as u8);
    let projection = elements(first(&inside, 0x7670).unwrap_or(&[]));
    let roll = first(&projection, 0x7675).and_then(real).unwrap_or(0.0);
    let turns = match roll.is_finite() {
        true => (-roll / 90.0).round().rem_euclid(4.0) as u8,
        false => 0,
    };
    let (width, height) = match turns % 2 {
        1 => (height, width),
        _ => (width, height),
    };
    Some(Content::Video {
        width,
        height,
        turns,
        meaning: Meaning {
            primaries: said(0x55bb),
            transfer: said(0x55ba),
            matrix: said(0x55b1),
            is_full: whole(&colour, 0x55b9) == Some(2),
        },
    })
}

/// Returns the proportion of pixels that gives a size another proportion.
fn stretch_ratio(size: (u32, u32), shown: (u32, u32)) -> (u32, u32) {
    let wide = u64::from(shown.0) * u64::from(size.1);
    let high = u64::from(shown.1) * u64::from(size.0);
    let shift = (64 - wide.max(high).leading_zeros()).saturating_sub(32);
    (
        ((wide >> shift) as u32).max(1),
        ((high >> shift) as u32).max(1),
    )
}

/// Finds out how sound is compressed: the codec, what the decoder has to know,
/// samples in a second, channels and how many bytes a sample of all channels
/// has.
fn sound(
    kind: &str,
    private: &[u8],
    inside: &[Element],
) -> Option<(Codec, Vec<u8>, u32, u32, u32)> {
    let rate = first(inside, 0xb5).and_then(real).unwrap_or(8000.0) as u32;
    let channels = whole(inside, 0x9f).unwrap_or(1).min(255) as u32;
    let depth = whole(inside, 0x6264).unwrap_or(0);
    let own = private.to_vec();
    let plain = |sample, size| {
        let made = (
            Codec::Pcm(sample),
            Vec::new(),
            rate,
            channels,
            channels * size,
        );
        (rate > 0).then_some(made)
    };
    match kind {
        "A_OPUS" => {
            let head = OpusHead::read(private)?;
            Some((Codec::Opus, own, 48000, u32::from(head.channels), 0))
        }
        "A_VORBIS" => {
            let read = Vorbis::from_setup(private)?;
            Some((Codec::Vorbis, own, read.rate, u32::from(read.channels), 0))
        }
        "A_FLAC" => {
            let content = private.strip_prefix(b"fLaC")?.get(4..38)?;
            let read = FlacInfo::read(content)?;
            let channels = u32::from(read.channels);
            Some((Codec::Flac, content.to_vec(), read.rate, channels, 0))
        }
        "A_MPEG/L3" => (rate > 0).then_some((Codec::Mp3, Vec::new(), rate, channels, 0)),
        "A_PCM/INT/LIT" => match depth {
            8 => plain(Sample::U8, 1),
            16 => plain(Sample::I16, 2),
            24 => plain(Sample::I24, 3),
            32 => plain(Sample::I32, 4),
            _ => None,
        },
        "A_PCM/FLOAT/IEEE" => match depth {
            32 => plain(Sample::F32, 4),
            64 => plain(Sample::F64, 8),
            _ => None,
        },
        _ if kind.starts_with("A_AAC") && !private.is_empty() => {
            let read = Aac::read(private)?;
            let channels = match read.channels {
                0 => channels,
                count => u32::from(count),
            };
            Some((Codec::Aac, own, read.rate, channels, 0))
        }
        _ => None,
    }
}

impl Scan for Webm {
    /// Reads the next element.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        if self
            .cluster
            .is_some_and(|own| own.end.is_some_and(|end| self.at >= end))
        {
            self.close(found);
        }
        let head = match Head::find(file, self.at) {
            Err(Stop::Broken(_)) if !self.is_source && self.is_started => {
                return self.recover(file);
            }
            head => head?,
        };
        let start = self.at + head.length as u64;
        let end = head.size.map(|size| start.saturating_add(size));
        let read = |file: &File| match head.size {
            Some(size) => file.read(start, size),
            None => Err(Broken("An element has no end").into()),
        };
        let is_outer = matches!(
            head.id,
            id::EBML
                | id::SEGMENT
                | id::SEEK_HEAD
                | id::INFO
                | id::TRACKS
                | id::CUES
                | id::TAGS
                | id::CHAPTERS
                | id::ATTACHMENTS
                | id::CLUSTER
        );
        if is_outer && self.cluster.is_some() {
            self.close(found);
        }
        match head.id {
            id::EBML => {
                if self.is_started && !self.is_source {
                    return Err(Stop::End);
                }
                let bytes = read(file)?;
                let kind = text(&elements(&bytes), id::DOC_TYPE);
                if !matches!(kind.as_deref(), None | Some("webm" | "matroska")) {
                    return Err(Broken("This kind of EBML is not known").into());
                }
                *self = Webm {
                    at: self.at,
                    ..Webm::new(self.is_source)
                };
            }
            id::SEGMENT => {
                self.segment = start;
                self.at = start;
                return Ok(());
            }
            id::CLUSTER => {
                self.start(found);
                if !self.is_started || (self.is_source && self.info.is_none()) {
                    return Err(Broken("A cluster comes before the tracks").into());
                }
                self.cluster = Some(Cluster {
                    end,
                    time: None,
                    last: i64::MIN,
                });
                self.at = start;
                return Ok(());
            }
            id::INFO if !self.is_started => self.info(&read(file)?),
            id::TRACKS if !self.is_started => {
                let bytes = read(file)?;
                self.tracks(&bytes)?;
            }
            id::CUES if !self.is_source && self.jumps.is_empty() => {
                let bytes = read(file)?;
                self.cues(&bytes);
            }
            id::SEEK_HEAD if !self.is_source => self.seek_head(&read(file)?),
            id::TIMECODE if self.is_source && !matches!(head.size, Some(1..=8)) => {
                return Err(Broken("The time of a cluster is no number").into());
            }
            id::TIMECODE if self.cluster.is_some() => {
                let time = number(&read(file)?);
                if let Some(cluster) = &mut self.cluster {
                    cluster.time = Some(time);
                }
            }
            id::SIMPLE_BLOCK if self.cluster.is_some() => {
                let size = head.size.unwrap_or(0);
                file.check(start..start.saturating_add(size))?;
                let mut bytes = file.read(start, size.min(Webm::HEAD as u64))?;
                if is_laced(&bytes) {
                    bytes = file.read(start, size)?;
                }
                let block = Block {
                    place: start..start + size,
                    duration: None,
                    is_key: None,
                    discard: 0,
                    alpha: None,
                };
                let result = self.block(&bytes, block, found);
                self.tolerate(result)?;
            }
            id::BLOCK_GROUP if self.cluster.is_some() => {
                let bytes = read(file)?;
                let result = self.group(&bytes, start, found);
                self.tolerate(result)?;
            }
            id::VOID
            | id::CRC
            | id::SEEK_HEAD
            | id::CUES
            | id::TAGS
            | id::CHAPTERS
            | id::ATTACHMENTS
            | id::INFO
            | id::TRACKS => {}
            _ if self.is_source && self.cluster.is_none() => {
                return Err(Broken("There is an element that has no place here").into());
            }
            _ => {}
        }
        let Some(end) = end else {
            return Err(Broken("An element has no end").into());
        };
        if self.info.is_some() && self.tracks.is_some() {
            self.start(found);
        }
        self.at = end;
        Ok(())
    }

    /// Returns the place up to which everything was read.
    fn at(&self) -> u64 {
        self.at
    }

    /// Returns where the first packet starts whose length is not known yet.
    fn oldest(&self) -> u64 {
        let held = self.owns.iter().filter_map(|own| own.held.as_ref());
        held.map(|held| held.at).fold(self.at, u64::min)
    }

    /// Gives out the last packets.
    fn finish(&mut self, _: &File, found: &mut Found) {
        if !found.lists.is_empty() {
            self.release(found);
        }
    }

    /// Reports that the length is known only if the file says it.
    fn is_measured(&self) -> bool {
        false
    }

    /// Starts again at a new element.
    fn reset(&mut self, at: u64) {
        self.at = at;
        self.cluster = None;
        for own in &mut self.owns {
            own.held = None;
        }
    }

    /// Reports whether a cluster is being read.
    fn is_inside(&self, end: u64) -> bool {
        self.cluster.is_some() || self.at > end
    }

    /// Returns the clusters that can be found without reading all before them.
    fn jumps(&self) -> &[(i64, u64)] {
        &self.jumps
    }

    /// Reads where the clusters are from the end of the file.
    fn learn(&mut self, file: &File) -> Result<(), Stop> {
        let Some(at) = self.cues.take_if(|_| self.jumps.is_empty()) else {
            return Ok(());
        };
        let bytes = Head::find(file, at).and_then(|head| match (head.id, head.size) {
            (id::CUES, Some(size)) => file.read(at + head.length as u64, size),
            _ => Err(Stop::End),
        });
        match bytes {
            Ok(bytes) => self.cues(&bytes),
            Err(Stop::Needs(range)) => {
                self.cues = Some(at);
                return Err(Stop::Needs(range));
            }
            Err(_) => {}
        }
        Ok(())
    }

    /// Makes one that reads on at a cluster.
    fn fork(&self, at: u64) -> Option<Box<dyn Scan>> {
        let mut made = self.clone();
        made.reset(at);
        for own in &mut made.owns {
            own.left = 0;
        }
        Some(Box::new(made))
    }
}

impl Webm {
    /// Goes on after a broken block in a file, but not in a stream of Media
    /// Source.
    fn tolerate(&self, result: Result<(), Stop>) -> Result<(), Stop> {
        match result {
            Err(Stop::Broken(_)) if !self.is_source => Ok(()),
            result => result,
        }
    }
}
