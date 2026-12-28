//! Reads FLAC files, which are a header and frames that follow one another.

use crate::codec::{FlacFrame, FlacInfo};
use crate::file::{File, Stop, big};
use crate::scan::{Entry, Found, Header, Scan, brief, micros};
use crate::{Broken, Codec, Content, Track};

/// A frame that was found and whose end is searched.
#[derive(Clone, Copy)]
struct Open {
    /// Where it starts.
    at: u64,
    /// The number of its first sample.
    sample: u64,
    /// How many samples it holds.
    samples: u32,
}

/// Reads a FLAC file.
#[derive(Default)]
pub struct Flac {
    /// Up to where everything was read.
    at: u64,
    /// What the header says, once it was read.
    info: Option<FlacInfo>,
    /// Whether the frames started.
    is_started: bool,
    /// The frame whose end is searched.
    open: Option<Open>,
}

impl Flac {
    /// Starts to read a file whose mark is at a place.
    pub fn new(at: u64) -> Flac {
        Flac {
            at,
            ..Flac::default()
        }
    }

    /// Reads the mark and the first block, which has to say how the sound is
    /// made.
    ///
    /// # Errors
    ///
    /// Fails when it is not there yet or does not say so.
    fn start(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        let bytes = file.read(self.at, 42)?;
        let info = FlacInfo::read(&bytes[8..]).filter(|_| bytes[4] & 0x7f == 0);
        let info = info.ok_or(Broken("The FLAC file has no header"))?;
        self.info = Some(info);
        self.is_started = bytes[4] & 0x80 != 0;
        self.at += 8 + big(&bytes[5..8]);
        found.start(Header {
            tracks: vec![Track {
                id: 1,
                codec: Codec::Flac,
                setup: bytes[8..42].to_vec(),
                content: Content::Audio {
                    rate: info.rate,
                    channels: info.channels,
                },
                language: String::new(),
                label: String::new(),
                is_default: true,
                skip: 0,
                warmup: 0,
            }],
            duration: (info.samples > 0).then(|| micros(info.samples as i64, info.rate)),
        });
        Ok(())
    }

    /// Finds the next frame that goes on after `sample`, or any if that is not
    /// known. The place up to which all was searched is moved.
    ///
    /// # Errors
    ///
    /// Fails when there is none in what is there.
    fn next(&mut self, file: &File, info: FlacInfo) -> Result<Open, Stop> {
        const STEP: u64 = 1 << 16;
        let after = self.open.map(|open| open.sample + u64::from(open.samples));
        loop {
            let there = file.end_from(self.at) - self.at;
            let size = there.clamp(2, STEP);
            let bytes = file.read(self.at, size)?;
            let places = bytes.windows(2).enumerate();
            let marks = places.filter(|(_, pair)| pair[0] == 0xff && pair[1] & 0xfe == 0xf8);
            for (place, _) in marks {
                let at = self.at + place as u64;
                let head = match bytes.get(place..place + FlacFrame::MOST) {
                    Some(head) => FlacFrame::read(head),
                    None => match file.read_most(at, FlacFrame::MOST as u64) {
                        Ok(head) => FlacFrame::read(&head),
                        Err(stop) => {
                            self.at = at;
                            return Err(stop);
                        }
                    },
                };
                let Some(head) = head else {
                    continue;
                };
                let sample = match head.is_variable {
                    true => head.number,
                    false => head.number.saturating_mul(u64::from(info.block.max(1))),
                };
                if after.is_none_or(|after| after == sample) {
                    self.at = at;
                    return Ok(Open {
                        at,
                        sample,
                        samples: head.samples,
                    });
                }
            }
            self.at += size - 1;
        }
    }

    /// Gives out the frame that was found last.
    fn settle(&mut self, end: u64, info: FlacInfo, found: &mut Found) {
        let Some(open) = self.open.take() else {
            return;
        };
        let Some(list) = found.lists.first_mut() else {
            return;
        };
        let time = micros(i64::try_from(open.sample).unwrap_or(0), info.rate);
        list.entries.push(Entry {
            at: open.at,
            time,
            order: time,
            size: u32::try_from(end - open.at).unwrap_or(0),
            duration: brief(micros(i64::from(open.samples), info.rate)),
            is_key: true,
            ..Entry::default()
        });
    }
}

impl Scan for Flac {
    /// Reads the next block of the header, or finds the next frame.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop> {
        let Some(info) = self.info else {
            return self.start(file, found);
        };
        if !self.is_started {
            let head = file.read(self.at, 4)?;
            self.is_started = head[0] & 0x80 != 0;
            self.at += 4 + big(&head[1..4]);
            return Ok(());
        }
        let next = self.next(file, info)?;
        self.settle(next.at, info, found);
        self.open = Some(next);
        self.at = next.at + 2;
        Ok(())
    }

    /// Returns the place up to which everything was read.
    fn at(&self) -> u64 {
        self.at
    }

    /// Gives out the last frame.
    fn finish(&mut self, file: &File, found: &mut Found) {
        let (Some(info), Some(open)) = (self.info, self.open) else {
            return;
        };
        self.settle(file.end_from(open.at), info, found);
    }

    /// Starts again at a frame.
    fn reset(&mut self, at: u64) {
        self.at = at;
        self.open = None;
    }
}
