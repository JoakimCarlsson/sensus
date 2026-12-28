//! Reads Ogg files with Opus, Vorbis, FLAC or VP8.

use std::ops::Range;

use video::Meaning;

use crate::codec::{Clock, FlacInfo, OpusHead, Vorbis, warmup};
use crate::file::{Fields, File, Stop, little, scale};
use crate::mp4::stretch;
use crate::scan::{Entry, Extra, Found, Header, Scan, brief, join, take_cut};
use crate::{Broken, Codec, Content, Track};

/// A packet whose time is not known yet.
struct Waiting {
    /// Where its parts are.
    parts: Vec<Range<u64>>,
    /// How many samples or pictures it holds.
    count: u32,
    /// Whether it can be decoded without others.
    is_key: bool,
}

/// One of the streams that are mixed in the file.
struct Stream {
    /// Its number.
    serial: u32,
    /// What it is; nothing until its first headers are read.
    track: Option<Track>,
    /// Its headers.
    headers: Vec<Vec<u8>>,
    /// Whether all headers were read.
    is_ready: bool,
    /// Its place among the tracks that can be played.
    list: Option<usize>,
    /// How much its packets hold.
    clock: Clock,
    /// Pictures or samples in a second, as a fraction.
    rate: (u32, u32),
    /// The parts of a packet that goes on in the next page.
    partial: Vec<Range<u64>>,
    /// The packets whose time only the end of a page tells.
    waiting: Vec<Waiting>,
    /// The number of its last page.
    page: u32,
    /// Where the first packet starts, in samples.
    first: Option<i64>,
    /// Where the last packet ends, in samples.
    last: i64,
    /// How many samples of the start are still to be left out.
    left: u32,
}

impl Stream {
    /// Starts with the first page of a stream.
    fn new(serial: u32) -> Stream {
        Stream {
            serial,
            track: None,
            headers: Vec::new(),
            is_ready: false,
            list: None,
            clock: Clock::Unknown,
            rate: (1, 1),
            partial: Vec::new(),
            waiting: Vec::new(),
            page: 0,
            first: None,
            last: 0,
            left: 0,
        }
    }

    /// Takes a header. Returns nothing if the stream cannot be played.
    fn header(&mut self, packet: Vec<u8>) -> Option<()> {
        self.headers.push(packet);
        let first = &self.headers[0][..];
        let sound = |codec, setup, rate, channels, skip| Track {
            id: self.serial,
            codec,
            setup,
            content: Content::Audio { rate, channels },
            language: String::new(),
            label: String::new(),
            is_default: true,
            skip,
            warmup: warmup(codec, rate),
        };
        if first.starts_with(b"OpusHead") {
            let head = OpusHead::read(first)?;
            let setup = first.to_vec();
            self.track = Some(sound(Codec::Opus, setup, 48000, head.channels, head.skip));
            self.rate = (48000, 1);
            self.is_ready = self.headers.len() == 2;
        } else if first.starts_with(b"\x01vorbis") {
            let [first, second, third] = &self.headers[..] else {
                return Some(());
            };
            let read = Vorbis::read(first, third)?;
            let mut setup = vec![2];
            for header in [first, second] {
                setup.extend(std::iter::repeat_n(255, header.len() / 255));
                setup.push((header.len() % 255) as u8);
            }
            setup.extend(self.headers.iter().flatten());
            self.rate = (read.rate, 1);
            self.track = Some(sound(Codec::Vorbis, setup, read.rate, read.channels, 0));
            self.is_ready = true;
        } else if first.starts_with(b"\x7fFLAC") {
            let setup = first.get(17..51)?.to_vec();
            let read = FlacInfo::read(&setup)?;
            let count = usize::from(Fields(&first[7..]).short()?);
            self.track = Some(sound(Codec::Flac, setup, read.rate, read.channels, 0));
            self.rate = (read.rate, 1);
            self.is_ready = count > 0 && self.headers.len() > count;
        } else if first.starts_with(b"OVP80\x01") {
            self.track = Some(self.pictures(first)?);
            let mut fields = Fields(first.get(18..)?);
            self.rate = (fields.long()?, fields.long()?);
            self.is_ready = self.rate.0 > 0 && self.rate.1 > 0;
        } else {
            return None;
        }
        if let Some(track) = &self.track {
            self.clock = Clock::new(track.codec, &track.setup, 0);
            self.left = track.skip;
        }
        Some(())
    }

    /// Reads the header of VP8.
    fn pictures(&self, header: &[u8]) -> Option<Track> {
        let mut fields = Fields(header.get(8..)?);
        let size = (u32::from(fields.short()?), u32::from(fields.short()?));
        let aspect = (fields.big(3)? as u32, fields.big(3)? as u32);
        let (width, height) = match aspect {
            (0, _) | (_, 0) => size,
            _ => stretch(size, aspect),
        };
        Some(Track {
            id: self.serial,
            codec: Codec::Vp8,
            setup: Vec::new(),
            content: Content::Video {
                width,
                height,
                turns: 0,
                meaning: Meaning::UNKNOWN,
            },
            language: String::new(),
            label: String::new(),
            is_default: true,
            skip: 0,
            warmup: 0,
        })
    }

    /// Reports whether the stream has pictures.
    fn is_video(&self) -> bool {
        matches!(&self.track, Some(track) if track.codec == Codec::Vp8)
    }

    /// Turns samples or pictures into microseconds.
    fn micros(&self, count: i64) -> i64 {
        let over = i64::from(self.rate.0);
        scale(count, 1_000_000 * i64::from(self.rate.1), over)
    }

    /// Takes a packet that is not a header.
    fn packet(&mut self, parts: Vec<Range<u64>>, file: &File) -> Result<(), Stop> {
        let size: u64 = parts.iter().map(|part| part.end - part.start).sum();
        if size == 0 {
            return Ok(());
        }
        let part = parts.iter().find(|part| part.end > part.start);
        let part = part.cloned().unwrap_or_default();
        let head = file.read(part.start, (part.end - part.start).min(16))?;
        let is_video = self.is_video();
        if is_video && head.starts_with(b"OVP80") {
            return Ok(());
        }
        self.waiting.push(Waiting {
            count: match is_video {
                true => u32::from(head[0] >> 4 & 1),
                false => self.clock.samples(&head, size as u32),
            },
            is_key: !is_video || head[0] & 1 == 0,
            parts,
        });
        Ok(())
    }

    /// Gives times to the packets that wait, as the page on which they end says
    /// where they end. `base` is when this part of the file starts.
    fn settle(&mut self, end: u64, is_last: bool, is_next: bool, base: i64, found: &mut Found) {
        let Some(list) = self.list.and_then(|list| found.lists.get_mut(list)) else {
            self.waiting.clear();
            return;
        };
        let end = match self.is_video() {
            true => (end >> 32) as i64,
            false => i64::try_from(end).unwrap_or(0).min(i64::MAX / 8),
        };
        let sum: i64 = self
            .waiting
            .iter()
            .map(|packet| i64::from(packet.count))
            .sum();
        let mut start = match self.first {
            None if is_last => (end - sum).max(0),
            None => end - sum,
            Some(_) if is_next || is_last => self.last,
            Some(_) => (end - sum).max(self.last),
        };
        let skip = self.track.as_ref().map_or(0, |track| track.skip);
        if self.first.is_none() && !self.waiting.is_empty() {
            self.first = Some(start);
            self.left = self.left.saturating_add(brief(-start));
        }
        let mut excess = if is_last {
            (start + sum - end).max(0)
        } else {
            0
        };
        self.last = start + sum - excess;
        let from = list.entries.len();
        for packet in self.waiting.drain(..) {
            let size: u64 = packet.parts.iter().map(|part| part.end - part.start).sum();
            let time = start - i64::from(skip);
            let rate = i64::from(self.rate.0);
            let micros = |count: i64| scale(count, 1_000_000 * i64::from(self.rate.1), rate);
            let at = packet.parts.first().map_or(0, |part| part.start);
            list.entries.push(Entry {
                at,
                time: base + micros(time),
                order: base + micros(time),
                size: size as u32,
                duration: packet.count,
                cut: (take_cut(&mut self.left, packet.count), 0),
                is_key: packet.is_key,
                is_hidden: false,
            });
            if packet.parts.len() > 1 {
                let extra = Extra {
                    bytes: None,
                    parts: packet.parts,
                    alpha: None,
                };
                list.extras.push((at, extra));
            }
            start += i64::from(packet.count);
        }
        for entry in list.entries[from..].iter_mut().rev() {
            let cut = excess.min(i64::from(entry.duration));
            excess -= cut;
            entry.cut.1 = cut as u32;
            let heard = i64::from(entry.duration) - cut;
            let over = i64::from(self.rate.0);
            entry.duration = brief(scale(heard, 1_000_000 * i64::from(self.rate.1), over));
        }
    }
}

/// Reads an Ogg file.
#[derive(Default)]
pub struct Ogg {
    /// Up to where everything was read.
    at: u64,
    /// The streams of the part that is being read.
    streams: Vec<Stream>,
    /// Whether the first pages of all streams were read.
    is_mixed: bool,
    /// Whether the header was given out.
    is_started: bool,
    /// When the part that is being read starts, in microseconds.
    base: i64,
    /// How long all parts are, in microseconds.
    length: i64,
}

/// A page of a file.
struct Page {
    /// Whether it goes on with a packet of the page before.
    is_continued: bool,
    /// Whether it is the first of a stream.
    is_first: bool,
    /// Whether it is the last of a stream.
    is_last: bool,
    /// Where the packets end that end in it, in samples.
    end: u64,
    /// The number of the stream.
    serial: u32,
    /// Its number in the stream.
    number: u32,
    /// The parts of packets in it, and whether they are the last of a packet.
    parts: Vec<(Range<u64>, bool)>,
    /// Where the next page starts.
    next: u64,
}

impl Page {
    /// Reads a page. Returns nothing if there is none at the place.
    ///
    /// # Errors
    ///
    /// Fails when the page is not there as a whole.
    fn read(file: &File, at: u64) -> Result<Option<Page>, Stop> {
        let head = file.read(at, 27)?;
        if !head.starts_with(b"OggS\0") {
            return Ok(None);
        }
        let sizes = file.read(at + 27, u64::from(head[26]))?;
        let mut parts = Vec::new();
        let mut start = at + 27 + sizes.len() as u64;
        let mut end = start;
        for size in sizes.iter() {
            end += u64::from(*size);
            if *size < 255 {
                parts.push((start..end, true));
                start = end;
            }
        }
        if end > start {
            parts.push((start..end, false));
        }
        file.check(at..end)?;
        Ok(Some(Page {
            is_continued: head[5] & 1 != 0,
            is_first: head[5] & 2 != 0,
            is_last: head[5] & 4 != 0,
            end: little(&head[6..14]),
            serial: little(&head[14..18]) as u32,
            number: little(&head[18..22]) as u32,
            parts,
            next: end,
        }))
    }
}

impl Ogg {
    /// Gives out what is known before the packets, or connects the streams of
    /// a further part with those of the first.
    ///
    /// # Errors
    ///
    /// Fails when there is nothing to play, and ends when a further part is of
    /// another kind.
    fn start(&mut self, found: &mut Found) -> Result<(), Stop> {
        self.streams.retain(|stream| stream.is_ready);
        let tracks = self
            .streams
            .iter()
            .filter_map(|stream| stream.track.clone());
        let tracks: Vec<Track> = tracks.collect();
        for (index, stream) in self.streams.iter_mut().enumerate() {
            stream.list = Some(index);
        }
        if tracks.is_empty() {
            return Err(Broken("There is no track that can be played").into());
        }
        let Some(header) = &found.header else {
            found.start(Header {
                tracks,
                duration: None,
            });
            return Ok(());
        };
        let is_same = header.tracks.len() == tracks.len()
            && header
                .tracks
                .iter()
                .zip(&tracks)
                .all(|(a, b)| (a.codec, a.content) == (b.codec, b.content));
        if !is_same {
            return Err(Stop::End);
        }
        for ((track, first), list) in tracks.iter().zip(&header.tracks).zip(&mut found.lists) {
            let last = list.setups.last().map_or(&first.setup[..], |last| &last.1);
            if last != track.setup {
                if list.setups.is_empty() {
                    list.setups.push((0, first.setup.as_slice().into()));
                }
                list.setups
                    .push((list.entries.len(), track.setup.as_slice().into()));
            }
        }
        Ok(())
    }

    /// Takes the packets of a page.
    fn page(&mut self, page: Page, file: &File, found: &mut Found) -> Result<(), Stop> {
        if page.is_first {
            if self.is_mixed {
                (self.base, self.length) = self.ends();
                self.streams.clear();
                self.is_mixed = false;
                self.is_started = false;
            }
            self.streams.push(Stream::new(page.serial));
        } else {
            self.is_mixed = true;
        }
        let same = |stream: &Stream| stream.serial == page.serial;
        let Some(mut index) = self.streams.iter().rposition(same) else {
            return Ok(());
        };
        let stream = &mut self.streams[index];
        if !stream.is_ready
            && let Some((part, _)) = page.parts.first()
            && matches!(&stream.track, Some(track) if track.codec == Codec::Flac)
        {
            let head = file.read(part.start, (part.end - part.start).min(1))?;
            stream.is_ready = head.first() == Some(&0xff);
        }
        if stream.is_ready && !self.is_started && !page.is_first {
            self.is_started = true;
            self.start(found)?;
            index = self.streams.iter().rposition(same).unwrap_or(0);
        }
        let stream = &mut self.streams[index];
        let is_next = page.number == stream.page.wrapping_add(1);
        stream.page = page.number;
        if !page.is_continued || !is_next {
            stream.partial.clear();
        }
        let mut is_torn = page.is_continued && stream.partial.is_empty();
        for (part, is_end) in page.parts {
            stream.partial.push(part);
            if !is_end {
                break;
            }
            let parts = std::mem::take(&mut stream.partial);
            if std::mem::take(&mut is_torn) {
                continue;
            }
            if stream.is_ready {
                stream.packet(parts, file)?;
                continue;
            }
            let (bytes, range) = join(file, &parts)?;
            if stream.header(bytes[range].to_vec()).is_none() {
                self.streams.remove(index);
                break;
            }
        }
        if let Some(stream) = self.streams.get_mut(index).filter(|stream| same(stream))
            && page.end != u64::MAX
            && self.is_started
        {
            stream.settle(page.end, page.is_last, is_next, self.base, found);
        }
        let is_ready = self.streams.iter().all(|stream| stream.is_ready);
        if !self.is_started && self.is_mixed && is_ready {
            self.is_started = true;
            self.start(found)?;
        }
        Ok(())
    }

    /// Returns when the part that is being read ends, and what Chrome takes for
    /// that: it counts the sound that is left out at the start.
    fn ends(&self) -> (i64, i64) {
        let streams = self.streams.iter();
        streams.fold((self.base, self.length), |(end, length), stream| {
            let first = stream.first.unwrap_or(0).max(0);
            let skip = stream.track.as_ref().map_or(0, |track| track.skip);
            let own = stream.micros(stream.last - i64::from(skip));
            (
                end.max(self.base + own),
                length.max(self.base + stream.micros(stream.last - first)),
            )
        })
    }
}

impl Scan for Ogg {
    /// Reads the next page.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        match Page::read(file, self.at)? {
            Some(page) => {
                let next = page.next;
                self.page(page, file, found)?;
                self.at = next;
                Ok(())
            }
            None => {
                self.at += 1;
                file.search(&mut self.at, *b"OggS")
            }
        }
    }

    /// Returns the place up to which everything was read.
    fn at(&self) -> u64 {
        self.at
    }

    /// Says how long the file is.
    fn finish(&mut self, _: &File, found: &mut Found) {
        let length = self.ends().1;
        if let Some(header) = &mut found.header {
            header.duration = Some(length);
        }
    }

    /// Starts again at a new page.
    fn reset(&mut self, at: u64) {
        self.at = at;
    }
}
