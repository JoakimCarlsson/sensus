//! Reads MPEG transport streams: packets of 188 bytes, of which tables tell what
//! belongs together. What the streams in them hold is put together here.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::codec::warmup;
use crate::file::{Fields, File, Stop, big, scale};
use crate::mpeg::Frame;
use crate::scan::{Entry, Extra, Found, Header, Scan, brief, micros};
use crate::{Codec, Content, Track, size};

/// How many bytes a packet has.
const PACKET: usize = 188;
/// The byte every packet starts with.
const SYNC: u8 = 0x47;
/// How many bytes of packets are held back until all tracks are known.
const MOST_EARLY: usize = 16 << 20;
/// How many bytes a picture may have.
const MOST_PICTURE: usize = 8 << 20;
/// How many of the pictures around one tell how long it is shown.
const NEAR: usize = 5;
/// How long a picture is shown if nothing tells it, in microseconds.
const USUAL: i64 = 40_000;

/// Reports whether the first bytes of a file are those of a transport stream,
/// also if times stand before its packets.
pub fn is_start(bytes: &[u8]) -> bool {
    [(0, PACKET), (4, PACKET + 4)].iter().any(|(at, step)| {
        let marks = bytes.iter().skip(*at).step_by(*step).take(3);
        marks.filter(|byte| **byte == SYNC).count() == 3
    })
}

/// Reports whether bytes start with packets of a transport stream, of which there
/// may be few.
pub fn is_part(bytes: &[u8]) -> bool {
    let mut marks = bytes.iter().step_by(PACKET).take(3);
    !bytes.is_empty() && marks.all(|byte| *byte == SYNC)
}

/// How many bytes of a file [`is_start`] looks at.
pub const START: u64 = 4 + 2 * (PACKET as u64 + 4) + 1;

/// Makes whole numbers of times that start again after 33 bits.
#[derive(Default)]
struct Times {
    /// The last time.
    last: Option<i64>,
}

impl Times {
    /// Reports whether a time is far from the last one.
    fn is_far(&self, short: i64) -> bool {
        const FAR: i64 = 90_000;
        let whole = Times { last: self.last }.whole(short);
        self.last.is_some_and(|last| (whole - last).abs() > FAR)
    }

    /// Returns the time next to the last one that has these lowest 33 bits.
    fn whole(&mut self, short: i64) -> i64 {
        const ROUND: i64 = 1 << 33;
        let last = self.last.unwrap_or(short);
        let near = last - last.rem_euclid(ROUND) + short;
        let all = [near - ROUND, near, near + ROUND];
        let best = all.into_iter().min_by_key(|time| (time - last).abs());
        *self.last.insert(best.unwrap_or(near))
    }
}

/// Reads when a piece of a stream has to be decoded from its first bytes, in the
/// lowest 33 bits of ticks.
fn peek(content: &[u8]) -> Option<i64> {
    let has = |bit: u8| content.get(7).is_some_and(|flags| flags & bit != 0);
    let at = if has(0x40) { 14 } else { 9 };
    content.get(at..at + 5).filter(|_| has(0x80)).map(read_time)
}

/// Reads a time of 33 bits in five bytes.
fn read_time(bytes: &[u8]) -> i64 {
    let packed = big(bytes) as i64;
    packed >> 3 & 7 << 30 | packed >> 2 & 0x7fff << 15 | packed >> 1 & 0x7fff
}

/// Turns ticks of the clock of transport streams into microseconds.
fn to_micros(ticks: i64) -> i64 {
    scale(ticks, 100, 9)
}

/// A table that comes in one or more packets.
#[derive(Default)]
struct Table(Vec<u8>);

impl Table {
    /// Adds the content of a packet and returns the table once it is whole.
    fn add(&mut self, content: &[u8], is_start: bool) -> Option<Vec<u8>> {
        if is_start {
            let skip = usize::from(*content.first()?) + 1;
            self.0 = content.get(skip..)?.to_vec();
        } else if !self.0.is_empty() {
            self.0.extend_from_slice(content);
        }
        let size = 3 + (big(self.0.get(1..3)?) as usize & 0xfff);
        if self.0.len() < size {
            return None;
        }
        self.0.truncate(size);
        Some(std::mem::take(&mut self.0))
    }
}

/// Finds the number of the packets that say what the first program is made of.
fn read_programs(table: &[u8]) -> Option<u16> {
    let list = table.get(8..table.len().checked_sub(4)?)?;
    let mut programs = list.as_chunks::<4>().0.iter();
    let found = programs.find(|own| table[0] == 0 && big(&own[..2]) != 0)?;
    Some(big(&found[2..]) as u16 & 0x1fff)
}

/// Finds the numbers of the packets with pictures and with sound, and how these
/// are compressed. Those with the lowest numbers are taken.
fn read_program(table: &[u8], wanted: &[Codec]) -> Option<[Option<(u16, Codec)>; 2]> {
    let mut fields = Fields(table.get(10..table.len().checked_sub(4)?)?);
    if table[0] != 2 {
        return None;
    }
    let skip = fields.short()? & 0xfff;
    fields.take(usize::from(skip))?;
    let mut found: [Option<(u16, Codec)>; 2] = [None; 2];
    while let Some(kind) = fields.byte() {
        let id = fields.short()? & 0x1fff;
        let skip = fields.short()? & 0xfff;
        fields.take(usize::from(skip))?;
        let (side, codec) = match kind {
            0x1b => (0, Codec::H264),
            0x0f => (1, Codec::Aac),
            3 | 4 => (1, Codec::Mp3),
            _ => continue,
        };
        let is_wanted = wanted.is_empty() || wanted.contains(&codec);
        if is_wanted && found[side].is_none_or(|own| id < own.0) {
            found[side] = Some((id, codec));
        }
    }
    Some(found)
}

/// Where a time counts from on in the bytes of a stream.
struct Mark {
    /// How many bytes come before.
    at: u64,
    /// When what starts there is shown or heard.
    time: i64,
    /// When it has to be decoded.
    order: i64,
}

/// What was read and waits to be given out.
enum Out {
    /// What the packets of a side that follow are like.
    Track(Track),
    /// A packet of a side.
    Packet(Entry, Vec<u8>),
}

/// How far the header of a piece of a stream was read.
enum Head {
    /// It is not wanted, or none came yet.
    None,
    /// These are its first bytes.
    Part(Vec<u8>),
    /// All of it. That many bytes of the piece are still to come, if that is
    /// known.
    Whole(Option<usize>),
}

/// The pictures or the sound of a transport stream.
struct Stream {
    /// The number of its packets.
    id: u16,
    /// How it is compressed.
    codec: Codec,
    /// The number and the content of the last packet, which may come twice.
    last: (u8, Vec<u8>),
    /// The header of the piece that comes.
    head: Head,
    /// The bytes that belong to nothing that was given out.
    data: Vec<u8>,
    /// How many bytes came before them.
    gone: u64,
    /// The times that were read.
    marks: VecDeque<Mark>,
    /// What it holds, once that is known.
    track: Option<Track>,
    /// Assembles pictures.
    pictures: Pictures,
    /// When the sound starts whose samples are counted, and how many there were.
    sound: Option<(i64, i64)>,
}

/// What is known about the pictures that come.
struct Pictures {
    /// Whether a picture starts with the bytes that are there.
    is_open: bool,
    /// Up to where the bytes were searched for the start of the next one.
    searched: usize,
    /// The units that decoders need before each key frame.
    sets: Vec<u8>,
    /// The pictures whose length is not known yet.
    waiting: VecDeque<(Entry, Vec<u8>)>,
    /// When the pictures were shown that were given out last.
    shown: VecDeque<i64>,
    /// How long the last one was shown.
    duration: i64,
    /// When the last one was decoded.
    order: Option<i64>,
}

/// Returns the units of a picture without what stands between them.
fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let is_mark = |own: &[u8]| own == [0, 0, 1];
    let mut rest = data;
    let find = move || {
        let start = rest.windows(3).position(is_mark)? + 3;
        rest = &rest[start..];
        let end = rest.windows(3).position(is_mark).unwrap_or(rest.len());
        Some(&rest[..end])
    };
    std::iter::from_fn(find)
}

impl Stream {
    /// Starts one.
    fn new(id: u16, codec: Codec) -> Stream {
        Stream {
            id,
            codec,
            last: (0, Vec::new()),
            head: Head::None,
            data: Vec::new(),
            gone: 0,
            marks: VecDeque::new(),
            track: None,
            pictures: Pictures {
                is_open: false,
                searched: 0,
                sets: Vec::new(),
                waiting: VecDeque::new(),
                shown: VecDeque::new(),
                duration: USUAL,
                order: None,
            },
            sound: None,
        }
    }

    /// Reads the content of a packet, which has a number.
    fn add(
        &mut self,
        (number, content): (u8, &[u8]),
        is_start: bool,
        times: &mut Times,
        out: &mut Vec<Out>,
    ) {
        if self.last.0 == number && self.last.1 == content {
            return;
        }
        self.last.0 = number;
        content.clone_into(&mut self.last.1);
        if is_start {
            self.head = Head::Part(Vec::new());
        }
        let mut body = content;
        if let Head::Part(head) = &mut self.head {
            head.extend_from_slice(content);
            let Some(size) = head.get(8).map(|size| 9 + usize::from(*size)) else {
                return;
            };
            if head.len() < size {
                return;
            }
            body = &content[content.len() - (head.len() - size)..];
            let head = std::mem::take(head);
            self.head = self.begin(&head[..size], times, out);
        }
        let Head::Whole(left) = &mut self.head else {
            return;
        };
        if let Some(left) = left {
            body = &body[..body.len().min(*left)];
            *left -= body.len();
        }
        self.data.extend_from_slice(body);
        match self.codec {
            Codec::H264 => self.read_pictures(out),
            _ => self.read_sound(out),
        }
    }

    /// Reads the header of a piece.
    fn begin(&mut self, head: &[u8], times: &mut Times, out: &mut Vec<Out>) -> Head {
        if head[..3] != [0, 0, 1] || head[6] >> 6 != 2 {
            return Head::None;
        }
        let size = big(&head[4..6]) as usize;
        let left = (size > 0).then(|| size.saturating_sub(head.len() - 6));
        let has = |bit: u8| head[7] & bit != 0;
        if let Some(own) = head.get(9..14).filter(|_| has(0x80)) {
            let late = head.get(14..19).filter(|_| has(0x40)).map(read_time);
            let time = read_time(own);
            let order = times.whole(late.unwrap_or(time));
            let time = match late {
                Some(_) => times.whole(time),
                None => order,
            };
            if self.codec == Codec::H264 && !self.is_marked() {
                self.end_picture(self.data.len(), out);
                self.pictures.is_open = true;
            }
            self.marks.push_back(Mark {
                at: self.gone + self.data.len() as u64,
                time: to_micros(time),
                order: to_micros(order),
            });
        }
        Head::Whole(left)
    }

    /// Returns the last time that was read up to some byte, and forgets it and
    /// those before.
    fn mark(&mut self, at: usize) -> Option<Mark> {
        let at = self.gone + at as u64;
        let count = self.marks.partition_point(|mark| mark.at <= at);
        self.marks.drain(..count).next_back()
    }

    /// Forgets the first bytes.
    fn drop(&mut self, count: usize) {
        self.data.drain(..count);
        self.gone += count as u64;
    }

    /// Notes what the packets that follow are like.
    fn tell(&mut self, track: Track, out: &mut Vec<Out>) {
        if self.track.as_ref() != Some(&track) {
            self.track = Some(track.clone());
            out.push(Out::Track(track));
        }
    }

    /// Takes the frames of sound that are whole.
    fn read_sound(&mut self, out: &mut Vec<Out>) {
        let mut at = 0;
        while let Some(rest) = self.data.get(at..).filter(|rest| rest.len() >= 7) {
            let Some(frame) = Frame::read(rest, Some(self.codec)) else {
                at += 1;
                continue;
            };
            let (size, head) = frame.size();
            let (size, head) = (size as usize, head as usize);
            if rest.len() < size {
                break;
            }
            let next = rest.get(size..size + 2);
            if next.is_some_and(|next| next[0] != 0xff || next[1] & 0xe0 != 0xe0) {
                at += 1;
                continue;
            }
            let content = rest[head..size].to_vec();
            if let Some(mark) = self.mark(at) {
                self.sound = Some((mark.time, 0));
            }
            at += size;
            let Some((start, count)) = self.sound else {
                continue;
            };
            let (samples, rate, _) = frame.sound();
            let track = Track {
                id: 2,
                ..frame.track(0)
            };
            self.tell(track, out);
            let time = start + micros(count, rate);
            self.sound = Some((start, count + i64::from(samples)));
            let entry = Entry {
                time,
                order: time,
                size: content.len() as u32,
                duration: brief(micros(i64::from(samples), rate)),
                is_key: true,
                ..Entry::default()
            };
            out.push(Out::Packet(entry, content));
        }
        self.drop(at);
    }

    /// Reports whether the picture that is there starts with a unit that stands
    /// before each picture, so that the next one does so too.
    fn is_marked(&self) -> bool {
        let is_mark = |own: &[u8]| own.len() > 3 && own[..3] == [0, 0, 1] && own[3] & 31 == 9;
        self.pictures.is_open && (is_mark(&self.data) || self.data.get(1..).is_some_and(is_mark))
    }

    /// Takes the pictures that are whole.
    fn read_pictures(&mut self, out: &mut Vec<Out>) {
        loop {
            let from = self.pictures.searched;
            let mut starts = self.data[from..].windows(4);
            let is_start = |own: &[u8]| own[..3] == [0, 0, 1] && own[3] & 31 == 9;
            let Some(found) = starts.position(is_start) else {
                break;
            };
            let end = from + found;
            self.end_picture(end, out);
            self.pictures.is_open = true;
            self.pictures.searched = 4;
        }
        self.pictures.searched = self
            .data
            .len()
            .saturating_sub(3)
            .max(self.pictures.searched);
        if self.data.len() > MOST_PICTURE || !self.pictures.is_open {
            self.pictures.is_open = false;
            self.drop(self.pictures.searched.min(self.data.len()));
            self.pictures.searched = 0;
        }
    }

    /// Takes the picture that ends with some byte, if there is one, and forgets
    /// the bytes before that.
    fn end_picture(&mut self, end: usize, out: &mut Vec<Out>) {
        if self.pictures.is_open {
            self.take_picture(end, out);
        }
        self.drop(end);
        self.pictures.searched = self.pictures.searched.saturating_sub(end);
    }

    /// Takes the picture that the bytes before some place hold. Those before the
    /// first key frame are left out.
    fn take_picture(&mut self, end: usize, out: &mut Vec<Out>) {
        let data = &self.data[..end];
        let (mut has_slice, mut is_key) = (false, false);
        let mut sets = Vec::new();
        let mut found = None;
        for unit in units(data) {
            match unit.first().map(|first| first & 31) {
                Some(1 | 2) => has_slice = true,
                Some(5) => (has_slice, is_key) = (true, true),
                Some(7) => found = found.or(size::shown(unit)),
                _ => {}
            }
            if matches!(unit.first().map(|first| first & 31), Some(7 | 8)) {
                sets.extend_from_slice(&[0, 0, 1]);
                sets.extend_from_slice(unit);
            }
        }
        if !has_slice {
            return;
        }
        let mut content = Vec::new();
        match found {
            Some(_) => self.pictures.sets = sets,
            None if is_key => content.clone_from(&self.pictures.sets),
            None => {}
        }
        content.extend_from_slice(data);
        let mark = self.mark(0);
        let guess = self
            .pictures
            .order
            .map(|last| last + self.pictures.duration);
        let mark = mark.map(|mark| (mark.time, mark.order));
        let Some((time, order)) = mark.or(guess.map(|guess| (guess, guess))) else {
            return;
        };
        if let Some((width, height)) = found {
            let track = Track {
                id: 1,
                codec: Codec::H264,
                setup: Vec::new(),
                content: Content::Video {
                    width,
                    height,
                    turns: 0,
                    meaning: video::Meaning::UNKNOWN,
                },
                language: String::new(),
                label: String::new(),
                is_default: true,
                skip: 0,
                warmup: warmup(Codec::H264, 1),
            };
            if self.track.as_ref() != Some(&track) {
                self.give_pictures(0, out);
            }
            self.tell(track, out);
        }
        if self.track.is_none() || (self.pictures.order.is_none() && !is_key) {
            return;
        }
        self.pictures.order = Some(order);
        let entry = Entry {
            time,
            order,
            size: content.len() as u32,
            is_key,
            ..Entry::default()
        };
        self.pictures.waiting.push_back((entry, content));
        self.give_pictures(NEAR, out);
    }

    /// Gives out pictures until only some are left. They are shown until the next
    /// one is that is known.
    fn give_pictures(&mut self, most: usize, out: &mut Vec<Out>) {
        let own = &mut self.pictures;
        while own.waiting.len() > most
            && let Some((mut entry, content)) = own.waiting.pop_front()
        {
            let later = own.waiting.iter().map(|next| next.0.time);
            let all = later.chain(own.shown.iter().copied());
            let next = all.filter(|time| *time > entry.time).min();
            own.duration = next.map_or(own.duration, |next| next - entry.time);
            entry.duration = brief(own.duration);
            own.shown.push_back(entry.time);
            if own.shown.len() > NEAR {
                own.shown.pop_front();
            }
            out.push(Out::Packet(entry, content));
        }
    }

    /// Gives out what was held back, as nothing more comes.
    fn finish(&mut self, out: &mut Vec<Out>) {
        if self.codec == Codec::H264 {
            self.end_picture(self.data.len(), out);
            self.give_pictures(0, out);
        }
    }
}

/// Reads a transport stream as Media Source does. Its packets are copied, as they
/// are cut into pieces and what is not needed takes room.
pub struct Transport {
    /// The codecs that are wanted, or nothing for all.
    wanted: Vec<Codec>,
    /// Up to where everything was read.
    at: u64,
    /// The table of programs.
    programs: Table,
    /// The number of the packets with the table of the program, and that.
    program: Option<(u16, Table)>,
    /// Pictures and sound.
    streams: [Option<Stream>; 2],
    /// Makes whole numbers of times.
    times: Times,
    /// What was read and is not given out, by its side.
    queue: VecDeque<(usize, Out)>,
    /// How many bytes of packets that is.
    held: usize,
    /// The tracks that were announced, by side, once they were.
    tracks: Option<[Option<Track>; 2]>,
}

impl Transport {
    /// Starts to read a stream with some codecs, or with any.
    pub fn new(wanted: Vec<Codec>) -> Transport {
        Transport {
            wanted,
            at: 0,
            programs: Table::default(),
            program: None,
            streams: [None, None],
            times: Times::default(),
            queue: VecDeque::new(),
            held: 0,
            tracks: None,
        }
    }

    /// Puts what a side gave to the rest.
    fn hold(&mut self, side: usize, all: Vec<Out>) {
        for out in all {
            if let Out::Packet(_, content) = &out {
                self.held += content.len();
            }
            self.queue.push_back((side, out));
        }
    }

    /// Announces the tracks if all of them are known, or those that are if
    /// nothing else can be waited for. Returns whether there are any.
    fn announce(&mut self, is_last: bool, found: &mut Found) -> bool {
        if self.tracks.is_some() {
            return true;
        }
        let first = |side: usize| {
            self.queue.iter().find_map(|(own, out)| match out {
                Out::Track(track) if *own == side => Some(track.clone()),
                _ => None,
            })
        };
        let tracks = [first(0), first(1)];
        let is_missing = |side: usize| self.streams[side].is_some() && tracks[side].is_none();
        let is_waiting = is_missing(0) || is_missing(1);
        let is_known = tracks.iter().any(Option::is_some);
        if !is_known || (is_waiting && !is_last && self.held < MOST_EARLY) {
            return false;
        }
        for (stream, track) in self.streams.iter_mut().zip(&tracks) {
            stream.take_if(|_| track.is_none());
        }
        self.tell(tracks, found);
        true
    }

    /// Announces tracks.
    fn tell(&mut self, tracks: [Option<Track>; 2], found: &mut Found) {
        found.start(Header {
            tracks: tracks.iter().flatten().cloned().collect(),
            duration: None,
        });
        self.tracks = Some(tracks);
    }

    /// Gives out the next thing that waits. Returns whether there was one.
    fn give(&mut self, is_last: bool, found: &mut Found) -> bool {
        if self.queue.is_empty() || !self.announce(is_last, found) {
            return false;
        }
        let Some((side, out)) = self.queue.pop_front() else {
            return false;
        };
        let Some(tracks) = &self.tracks else {
            return false;
        };
        match out {
            Out::Track(track) if tracks[side].as_ref() != Some(&track) => {
                let mut tracks = tracks.clone();
                tracks[side] = Some(track);
                self.tell(tracks, found);
            }
            Out::Track(_) => {}
            Out::Packet(entry, content) => {
                self.held -= content.len();
                let place = side * usize::from(tracks[0].is_some());
                let at = self.at;
                if let Some(list) = found.lists.get_mut(place) {
                    list.extras.clear();
                    let extra = Extra {
                        bytes: Some(Arc::from(content)),
                        ..Extra::default()
                    };
                    list.extras.push((at, extra));
                    list.entries.push(Entry { at, ..entry });
                }
            }
        }
        true
    }

    /// Reads a packet.
    fn read(&mut self, packet: &[u8]) {
        let (first, id) = (packet[1], big(&packet[1..3]) as u16 & 0x1fff);
        let flags = packet[3];
        let start = match flags & 0x20 {
            0 => 4,
            _ => 5 + usize::from(packet[4]),
        };
        let content = packet.get(start..).unwrap_or_default();
        let is_usable = first & 0x80 == 0 && flags & 0xc0 == 0 && flags & 0x10 != 0;
        if !is_usable || content.is_empty() {
            return;
        }
        let is_start = first & 0x40 != 0;
        if id == 0 {
            let table = self.programs.add(content, is_start);
            let next = table.and_then(|table| read_programs(&table));
            if let Some(next) =
                next.filter(|id| self.program.as_ref().map(|own| own.0) != Some(*id))
            {
                self.program = Some((next, Table::default()));
            }
            return;
        }
        if let Some((_, table)) = self.program.as_mut().filter(|own| own.0 == id) {
            let table = table.add(content, is_start);
            if let Some(found) = table.and_then(|table| read_program(&table, &self.wanted)) {
                self.choose(found);
            }
            return;
        }
        let is_ours = self.streams.iter().flatten().any(|own| own.id == id);
        if is_ours && is_start && peek(content).is_some_and(|time| self.times.is_far(time)) {
            self.end_pieces();
        }
        for side in 0..2 {
            let own = self.streams[side].as_mut().filter(|own| own.id == id);
            if let Some(stream) = own {
                let mut out = Vec::new();
                let own = (flags & 15, content);
                stream.add(own, is_start, &mut self.times, &mut out);
                self.hold(side, out);
            }
        }
    }

    /// Takes what streams held back, as nothing more belongs to that.
    fn end_pieces(&mut self) {
        for side in 0..2 {
            let mut out = Vec::new();
            if let Some(stream) = &mut self.streams[side] {
                stream.finish(&mut out);
            }
            self.hold(side, out);
        }
    }

    /// Follows the streams a table names. Once tracks were announced there can be
    /// no others.
    fn choose(&mut self, found: [Option<(u16, Codec)>; 2]) {
        for side in 0..2 {
            let known = self.streams[side].as_ref().map(|own| (own.id, own.codec));
            let is_free = match &self.tracks {
                Some(tracks) => tracks[side].is_some(),
                None => true,
            };
            if let Some((id, codec)) = found[side].filter(|own| is_free && known != Some(*own)) {
                let mut out = Vec::new();
                if let Some(mut old) = self.streams[side].take() {
                    old.finish(&mut out);
                }
                self.hold(side, out);
                self.streams[side] = Some(Stream::new(id, codec));
            }
        }
    }
}

impl Scan for Transport {
    /// Gives out a packet or reads the next one of the stream.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        if self.give(false, found) {
            return Ok(());
        }
        let packet = file.read(self.at, PACKET as u64)?;
        if packet[0] == SYNC {
            self.read(&packet);
            self.at += PACKET as u64;
            return Ok(());
        }
        let next = packet.iter().position(|byte| *byte == SYNC);
        self.at += next.unwrap_or(PACKET) as u64;
        Ok(())
    }

    /// Returns the place up to which everything was read.
    fn at(&self) -> u64 {
        self.at
    }

    /// Gives out what was held back for the steps that follow.
    fn finish(&mut self, _: &File, found: &mut Found) {
        self.end_pieces();
        self.announce(true, found);
    }

    /// Forgets all but the codecs, so that something new can start at a place.
    fn reset(&mut self, at: u64) {
        *self = Transport {
            at,
            ..Transport::new(std::mem::take(&mut self.wanted))
        };
    }

    /// Reports whether packets were given out, after which others may always
    /// follow.
    fn is_inside(&self, _: u64) -> bool {
        self.tracks.is_some()
    }
}
