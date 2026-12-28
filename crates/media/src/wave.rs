//! Reads WAVE files.

use crate::codec::warmup;
use crate::file::{Fields, File, Stop};
use crate::mpeg::Frames;
use crate::scan::{Entry, Found, Header, Scan, brief, micros};
use crate::{Broken, Codec, Content, Sample, Track};

/// The `fmt ` chunk.
struct Format {
    /// How the samples are compressed.
    codec: Codec,
    /// Samples in a second.
    rate: u32,
    /// How many channels there are.
    channels: u16,
    /// How many bytes a sample of all channels has.
    frame: u32,
}

impl Format {
    /// Reads the content of the chunk.
    fn read(bytes: &[u8]) -> Option<Format> {
        let mut fields = Fields(bytes);
        let mut tag = fields.little(2)?;
        let channels = fields.little(2)? as u16;
        let rate = fields.little(4)? as u32;
        fields.take(4)?;
        let frame = fields.little(2)? as u32;
        if tag == 0xfffe {
            tag = Fields(bytes.get(24..)?).little(2)?;
        }
        if channels == 0 || rate == 0 {
            return None;
        }
        let codec = match (tag, frame / u32::from(channels)) {
            (0x55, _) => Codec::Mp3,
            (1, 1) => Codec::Pcm(Sample::U8),
            (1, 2) => Codec::Pcm(Sample::I16),
            (1, 3) => Codec::Pcm(Sample::I24),
            (1, 4) => Codec::Pcm(Sample::I32),
            (3, 4) => Codec::Pcm(Sample::F32),
            (3, 8) => Codec::Pcm(Sample::F64),
            (6, 1) => Codec::Pcm(Sample::ALaw),
            (7, 1) => Codec::Pcm(Sample::MuLaw),
            _ => return None,
        };
        let is_even = codec == Codec::Mp3 || frame.is_multiple_of(u32::from(channels));
        is_even.then_some(Format {
            codec,
            rate,
            channels,
            frame: frame.max(1),
        })
    }
}

/// Reads a WAVE file.
#[derive(Default)]
pub struct Wave {
    /// Up to where everything was read.
    at: u64,
    /// The size of the samples if the file is too long for 32 bits.
    long: Option<u64>,
    /// The format, once it was read.
    format: Option<Format>,
    /// Where the samples start and end, once that was found.
    data: Option<(u64, Option<u64>)>,
    /// Reads the samples if they are MPEG audio.
    frames: Option<Frames>,
}

impl Wave {
    /// Gives out the header when the samples are found.
    ///
    /// # Errors
    ///
    /// Fails when nothing was said about the samples.
    fn start(&mut self, end: Option<u64>, found: &mut Found) -> Result<(), Broken> {
        let format = self
            .format
            .as_ref()
            .ok_or(Broken("The samples come before their format"))?;
        self.data = Some((self.at, end));
        if format.codec == Codec::Mp3 {
            self.frames = Some(Frames::inside(self.at, end));
            return Ok(());
        }
        let duration = end.map(|end| {
            let frames = (end - self.at) / u64::from(format.frame);
            micros(i64::try_from(frames).unwrap_or(i64::MAX), format.rate)
        });
        found.start(Header {
            tracks: vec![Track {
                id: 1,
                codec: format.codec,
                setup: Vec::new(),
                content: Content::Audio {
                    rate: format.rate,
                    channels: format.channels,
                },
                language: String::new(),
                label: String::new(),
                is_default: true,
                skip: 0,
                warmup: warmup(format.codec, format.rate),
            }],
            duration,
        });
        Ok(())
    }

    /// Reads the next chunk before the samples.
    fn chunk(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        let head = file.read(self.at, 8)?;
        let size = Fields(&head[4..]).little(4).unwrap_or(0);
        let start = self.at + 8;
        match &head[..4] {
            b"ds64" => self.long = Fields(&file.read(start + 8, 8)?).little(8),
            b"fmt " => {
                let format = Format::read(&file.read(start, size)?);
                self.format = Some(format.ok_or(Broken("Samples of this format are not known"))?);
            }
            b"data" => {
                let size = match (size, self.long) {
                    (0xffff_ffff, long) => long,
                    (0, _) => None,
                    (size, _) => Some(size),
                };
                let end = size.map(|size| start.saturating_add(size));
                let end = match (end, file.length) {
                    (Some(end), Some(length)) => Some(end.min(length)),
                    (end, length) => end.or(length),
                };
                self.at = start;
                return Ok(self.start(end, found)?);
            }
            _ => {}
        }
        self.at = start + size + (size & 1);
        Ok(())
    }
}

impl Scan for Wave {
    /// Reads the next chunk, or some samples.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        if let Some(frames) = &mut self.frames {
            return frames.step(file, found);
        }
        if self.at == 0 {
            file.check(0..12)?;
            self.at = 12;
        }
        let (Some((start, end)), Some(format)) = (self.data, &self.format) else {
            return self.chunk(file, found);
        };
        let most = 1 << (format.rate / 10).max(1).ilog2();
        let mut frames = most.min((1 << 24) / format.frame).max(1);
        let end = end.into_iter().chain(file.length).min();
        if let Some(end) = end {
            let left = end.saturating_sub(self.at) / u64::from(format.frame);
            frames = u64::from(frames).min(left) as u32;
        }
        if frames == 0 {
            return Err(Stop::End);
        }
        let size = frames * format.frame;
        if file.length.is_none() {
            file.check(self.at..self.at + u64::from(size))?;
        }
        let before = (self.at - start) / u64::from(format.frame);
        let time = micros(before as i64, format.rate);
        let list = found.lists.first_mut().ok_or(Stop::End)?;
        list.entries.push(Entry {
            at: self.at,
            time,
            order: time,
            size,
            duration: brief(micros(i64::from(frames), format.rate)),
            is_key: true,
            ..Entry::default()
        });
        self.at += u64::from(size);
        Ok(())
    }

    /// Returns the place up to which everything was read.
    fn at(&self) -> u64 {
        self.frames.as_ref().map_or(self.at, |frames| frames.at())
    }

    /// Says how long the file is if it was cut.
    fn finish(&mut self, _: &File, found: &mut Found) {
        let entries = found.lists.iter().filter_map(|list| list.entries.last());
        let end = entries.map(Entry::end).next();
        if let Some(header) = &mut found.header {
            header.duration = end.or(header.duration);
        }
    }

    /// Starts again at a place.
    fn reset(&mut self, at: u64) {
        self.at = at;
    }
}

/// Reports whether a file starts like one of this format.
pub fn is_start(bytes: &[u8]) -> bool {
    (bytes.starts_with(b"RIFF") || bytes.starts_with(b"RF64")) && bytes.get(8..12) == Some(b"WAVE")
}
