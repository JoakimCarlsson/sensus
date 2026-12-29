//! Reads MPEG audio and AAC in ADTS frames, which have no container.

use crate::codec::{Adts, Mpeg, warmup};
use crate::file::{Bytes, File, Stop, big};
use crate::scan::{Entry, Found, Header, Scan, brief, micros, take_cut};
use crate::{Broken, Codec, Content, Track};

/// The header of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// MPEG audio.
    Mpeg(Mpeg),
    /// AAC.
    Adts(Adts),
}

impl Frame {
    /// How many bytes the longest header has.
    const HEAD: u64 = 7;

    /// Reads a header of a codec, or of any.
    pub fn read(bytes: &[u8], wanted: Option<Codec>) -> Option<Frame> {
        let mpeg = || Mpeg::read(bytes).map(Frame::Mpeg);
        let adts = || Adts::read(bytes).map(Frame::Adts);
        match wanted {
            Some(Codec::Mp3) => mpeg(),
            Some(_) => adts(),
            None => mpeg().or_else(adts),
        }
    }

    /// Returns how many bytes the frame has, and how many of them its packet
    /// leaves out at the start.
    pub fn size(&self) -> (u32, u32) {
        match self {
            Frame::Mpeg(own) => (own.size, 0),
            Frame::Adts(own) => (own.size, own.head),
        }
    }

    /// Returns the samples it holds, samples in a second and channels.
    pub fn sound(&self) -> (u32, u32, u16) {
        match self {
            Frame::Mpeg(own) => (own.samples, own.rate, own.channels),
            Frame::Adts(own) => (own.samples, own.rate, own.channels),
        }
    }

    /// Reports whether another frame may follow this one.
    fn fits(&self, other: &Frame) -> bool {
        match (self, other) {
            (Frame::Mpeg(own), Frame::Mpeg(other)) => own.fits(other),
            (Frame::Adts(own), Frame::Adts(other)) => own.setup == other.setup,
            _ => false,
        }
    }

    /// Returns the track that starts with this frame.
    pub fn track(&self, skip: u32) -> Track {
        let (_, rate, channels) = self.sound();
        let (codec, setup) = match self {
            Frame::Mpeg(_) => (Codec::Mp3, Vec::new()),
            Frame::Adts(own) => (Codec::Aac, own.setup.to_vec()),
        };
        Track {
            id: 1,
            codec,
            setup,
            content: Content::Audio { rate, channels },
            language: String::new(),
            label: String::new(),
            is_default: true,
            skip,
            warmup: warmup(codec, rate),
        }
    }
}

/// What the first frame of MPEG audio says about the others instead of sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Summary {
    /// How many frames follow, if it is said.
    frames: Option<u32>,
    /// How many samples the encoder put before the sound and after it.
    around: Option<(u32, u32)>,
}

impl Summary {
    /// How many samples every decoder is late.
    const LATE: u32 = 529;

    /// Reads it from a whole frame. Returns nothing if it holds sound.
    fn read(bytes: &[u8], frame: &Mpeg) -> Option<Summary> {
        if bytes.get(36..40) == Some(b"VBRI") {
            let frames = bytes.get(50..54).map(|count| big(count) as u32);
            return Some(Summary {
                frames,
                around: None,
            });
        }
        let own = bytes.get(frame.side..)?;
        if !own.starts_with(b"Xing") && !own.starts_with(b"Info") {
            return None;
        }
        let flags = big(own.get(4..8)?);
        let frames = match flags & 1 {
            1 => own.get(8..12).map(|count| big(count) as u32),
            _ => None,
        };
        let sizes = [4, 4, 100, 4].iter().enumerate();
        let before: usize = sizes
            .map(|(bit, size)| (flags as usize >> bit & 1) * size)
            .sum();
        let tag = own.get(8 + before..).unwrap_or(&[]);
        let is_known = [&b"LAME"[..], b"Lavf", b"Lavc"]
            .iter()
            .any(|name| tag.starts_with(name));
        let around = tag.get(21..24).filter(|_| is_known).map(|packed| {
            let packed = big(packed) as u32;
            (packed >> 12, packed & 0xfff)
        });
        Some(Summary { frames, around })
    }
}

/// Reads frames that follow one another.
pub struct Frames {
    /// Whether it is a stream of Media Source, for which other rules hold.
    is_source: bool,
    /// The only codec there may be, if that is known.
    wanted: Option<Codec>,
    /// Up to where everything was read.
    at: u64,
    /// Where the frames end if that is before the end of the file.
    end: Option<u64>,
    /// Where the search for the first frame started.
    origin: u64,
    /// Whether the next frame is expected right here.
    is_synced: bool,
    /// The first frame, once it was read.
    first: Option<Frame>,
    /// How many samples were read.
    samples: i64,
    /// How many samples come before the first that is heard.
    skip: u32,
    /// How many of them were not left out yet.
    left: u32,
    /// Between which samples the sound that is not heard at the end lies.
    tail: Option<(i64, i64)>,
}

impl Frames {
    /// How far to search for the first frame.
    const FAR: u64 = 1 << 20;

    /// Starts to read a file.
    pub fn new() -> Frames {
        Frames {
            is_source: false,
            wanted: None,
            at: 0,
            end: None,
            origin: 0,
            is_synced: false,
            first: None,
            samples: 0,
            skip: 0,
            left: 0,
            tail: None,
        }
    }

    /// Starts to read a stream of Media Source with one codec.
    pub fn source(codec: Codec) -> Frames {
        Frames {
            is_source: true,
            wanted: Some(codec),
            is_synced: true,
            ..Frames::new()
        }
    }

    /// Starts to read MPEG audio that lies inside of a file.
    pub fn inside(start: u64, end: Option<u64>) -> Frames {
        Frames {
            wanted: Some(Codec::Mp3),
            at: start,
            origin: start,
            end,
            ..Frames::new()
        }
    }

    /// Reads bytes that have to lie before the end of the frames.
    ///
    /// # Errors
    ///
    /// Fails when they are not there yet or lie behind the end.
    fn read(&self, file: &File, at: u64, size: u64) -> Result<Bytes, Stop> {
        if self.end.is_some_and(|end| at.saturating_add(size) > end) {
            return Err(Stop::End);
        }
        file.read(at, size)
    }

    /// Reads the header of a frame, whose last bytes may lie behind the end.
    /// Returns nothing if there is none.
    ///
    /// # Errors
    ///
    /// Fails when it is not there yet.
    fn frame(&self, file: &File, at: u64) -> Result<Option<Frame>, Stop> {
        let bytes = match self.read(file, at, Frame::HEAD) {
            Err(Stop::End) => self.read(file, at, 4)?,
            bytes => bytes?,
        };
        Ok(Frame::read(&bytes, self.wanted))
    }

    /// Reports whether other frames follow one that was found by a search.
    ///
    /// # Errors
    ///
    /// Fails when they are not there yet.
    fn is_followed(&self, file: &File, found: &Frame) -> Result<bool, Stop> {
        if self.first.is_some_and(|first| !first.fits(found)) {
            return Ok(false);
        }
        let mut at = self.at + u64::from(found.size().0);
        for count in 0..3 {
            match self.frame(file, at) {
                Ok(Some(next)) if next.fits(found) => at += u64::from(next.size().0),
                Ok(Some(_) | None) => {
                    let is_tag = self
                        .read(file, at, 3)
                        .is_ok_and(|bytes| matches!(&bytes[..], b"TAG" | b"ID3" | b"APE"));
                    return Ok(is_tag && (count > 0 || self.at == self.origin));
                }
                Err(Stop::End) => {
                    return Ok(count > 0 || self.at == self.origin || self.first.is_some());
                }
                Err(stop) => return Err(stop),
            }
        }
        Ok(true)
    }

    /// Goes on searching at the next place that may be a frame.
    ///
    /// # Errors
    ///
    /// Fails when there is none in what is there.
    fn search(&mut self, file: &File) -> Result<(), Stop> {
        const STEP: u64 = 1 << 12;
        self.is_synced = false;
        self.at += 1;
        loop {
            if self.first.is_none() && !self.is_source && self.at - self.origin > Frames::FAR {
                return Err(Broken("This kind of file is not known").into());
            }
            let there = file.end_from(self.at).min(self.end.unwrap_or(u64::MAX));
            let size = there.saturating_sub(self.at).clamp(1, STEP);
            let bytes = self.read(file, self.at, size)?;
            if let Some(place) = bytes.iter().position(|byte| matches!(byte, 0xff | b'I')) {
                self.at += place as u64;
                return Ok(());
            }
            self.at += size;
        }
    }

    /// Takes the first frame: gives out the header and reports whether the
    /// frame holds no sound itself.
    fn start(&mut self, frame: Frame, bytes: &[u8], found: &mut Found) -> bool {
        self.first = Some(frame);
        let summary = match &frame {
            Frame::Mpeg(own) => Summary::read(bytes, own),
            Frame::Adts(_) => None,
        };
        let (each, rate, _) = frame.sound();
        let mut duration = None;
        if let Some(summary) = summary.filter(|_| !self.is_source) {
            let (before, after) = summary.around.unwrap_or((0, 0));
            if summary.around.is_some() {
                self.skip = before + Summary::LATE;
                self.left = self.skip;
            }
            if let Some(frames) = summary.frames.filter(|frames| *frames > 0) {
                let end = i64::from(frames) * i64::from(each);
                let heard = end - i64::from(after.saturating_sub(Summary::LATE));
                self.tail = Some((heard, end));
                let all = end - i64::from(before) - i64::from(after);
                duration = Some(micros(all, rate).max(0));
            }
        }
        found.start(Header {
            tracks: vec![frame.track(self.skip)],
            duration,
        });
        summary.is_some()
    }
}

impl Scan for Frames {
    /// Reads the next frame, or what stands between frames.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        let mark = self.read(file, self.at, 4)?;
        if mark.starts_with(b"ID3") {
            let head = self.read(file, self.at, 10)?;
            let size = head[6..]
                .iter()
                .fold(0, |sum, byte| sum << 7 | u64::from(byte & 0x7f));
            let is_double = head[5] & 0x10 != 0;
            self.at += 10 + size + if is_double { 10 } else { 0 };
            self.origin = self.at;
            return Ok(());
        }
        if mark.starts_with(b"TAG") {
            self.at += 128;
            return Ok(());
        }
        let Some(frame) = self.frame(file, self.at)? else {
            return self.search(file);
        };
        let is_other = self.first.is_some_and(|first| !first.fits(&frame));
        if is_other && !self.is_source {
            return self.search(file);
        }
        if !self.is_synced && !self.is_followed(file, &frame)? {
            return self.search(file);
        }
        let (size, head) = frame.size();
        let bytes = self.read(file, self.at, u64::from(size))?;
        self.is_synced = true;
        let is_silent = match self.first.is_none() || is_other {
            true => self.start(frame, &bytes, found),
            false => false,
        };
        if is_silent {
            self.at += u64::from(size);
            return Ok(());
        }
        let (samples, rate, _) = frame.sound();
        let time = micros(self.samples - i64::from(self.skip), rate);
        let after = self.samples + i64::from(samples);
        let cut = match self.tail {
            Some((heard, end)) if self.samples < end => {
                (after - heard).clamp(0, i64::from(samples))
            }
            _ => 0,
        };
        let list = found.lists.first_mut().ok_or(Stop::End)?;
        list.entries.push(Entry {
            at: self.at + u64::from(head),
            time,
            order: time,
            size: size - head,
            duration: brief(micros(i64::from(samples) - cut, rate)),
            cut: (take_cut(&mut self.left, samples), cut as u32),
            is_key: true,
            is_hidden: false,
        });
        self.samples = after;
        self.at += u64::from(size);
        Ok(())
    }

    /// Returns the place up to which everything was read.
    fn at(&self) -> u64 {
        self.at
    }

    /// Reports whether a frame is there in part. Tags do not count.
    fn is_inside(&self, end: u64) -> bool {
        self.at < end
    }

    /// Starts again with a new frame at the time 0.
    fn reset(&mut self, at: u64) {
        self.at = at;
        self.origin = at;
        self.samples = 0;
        self.is_synced = true;
    }
}
