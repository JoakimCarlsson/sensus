//! Decodes FLAC, from RFC 9639.

mod bits;
mod scan;
mod subframe;

pub use scan::{Frame, Frames};

use crate::pcm::prepare;
use crate::{Broken, Decode, Sound};
use bits::{Bits, crc8, crc16};
use subframe::Sample;

/// What a file says of all its frames: the content of STREAMINFO.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// The least and the most samples of a frame but the last one.
    pub blocks: (u16, u16),
    /// How many samples there are in a second.
    pub rate: u32,
    /// How many channels there are.
    pub channels: usize,
    /// How many bits a sample has.
    pub depth: u32,
    /// How many samples each channel has, or 0 if that is not known.
    pub samples: u64,
}

impl Info {
    /// Reads the block, with or without the header of the block and the mark of
    /// the file in front.
    ///
    /// # Errors
    ///
    /// Fails when it is cut off or makes no sense.
    pub fn new(data: &[u8]) -> Result<Self, Broken> {
        let data = data.strip_prefix(b"fLaC").unwrap_or(data);
        let data = match data {
            [0 | 0x80, 0, 0, 34, rest @ ..] => rest,
            _ => data,
        };
        let data: &[u8; 18] = data.first_chunk().ok_or(Broken("cut off STREAMINFO"))?;
        let mut packed = [0; 8];
        packed.copy_from_slice(&data[10..]);
        let packed = u64::from_be_bytes(packed);
        Ok(Info {
            blocks: (
                u16::from_be_bytes([data[0], data[1]]),
                u16::from_be_bytes([data[2], data[3]]),
            ),
            rate: (packed >> 44) as u32,
            channels: (packed >> 41 & 7) as usize + 1,
            depth: (packed >> 36 & 31) as u32 + 1,
            samples: packed & 0xf_ffff_ffff,
        })
    }
}

/// How the channels of a frame are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mix {
    /// As they are.
    Apart,
    /// Left, then left less right.
    LeftSide,
    /// Left less right, then right.
    SideRight,
    /// The mean, then left less right.
    MiddleSide,
}

/// The header of a frame, section 9.1 of RFC 9639.
#[derive(Clone, Copy, Debug)]
struct Header {
    /// Whether frames have different numbers of samples.
    varies: bool,
    /// The number of the first sample if they do, or else of the frame.
    number: u64,
    /// How many samples each channel has.
    samples: usize,
    /// How many samples there are in a second.
    rate: u32,
    /// How many channels there are.
    channels: usize,
    /// How channels are stored.
    mix: Mix,
    /// How many bits a sample has.
    depth: u32,
    /// How many bytes the header has.
    size: usize,
}

impl Header {
    /// Reads the header at the front of `data`. What it leaves out is taken from
    /// `info`.
    ///
    /// # Errors
    ///
    /// Fails when there is no header or its check sum is wrong.
    fn read(data: &[u8], info: Option<&Info>) -> Result<Self, Broken> {
        const NONE: Broken = Broken("no FLAC frame");
        let &[0xff, sync @ 0xf8..=0xf9, sizes, kinds, first, ..] = data else {
            return Err(NONE);
        };
        let mut at = 5;
        let ones = first.leading_ones();
        if ones == 1 || ones == 8 || kinds & 1 != 0 {
            return Err(NONE);
        }
        let mut number = u64::from(first) & (0x7f >> ones);
        let mut take = || {
            let byte = data.get(at).copied().ok_or(NONE)?;
            at += 1;
            Ok(usize::from(byte))
        };
        for _ in 1..ones {
            let byte = take()?;
            if byte >> 6 != 2 {
                return Err(NONE);
            }
            number = number << 6 | (byte as u64 & 63);
        }
        let samples = match sizes >> 4 {
            0 => return Err(NONE),
            1 => 192,
            code @ 2..=5 => 144 << code,
            6 => take()? + 1,
            7 => (take()? << 8 | take()?) + 1,
            code => 1 << code,
        };
        let rate = match sizes & 15 {
            0 => info.map(|info| info.rate).ok_or(NONE)?,
            code @ 1..=11 => [
                88200, 176_400, 192_000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000,
            ][usize::from(code) - 1],
            12 => take()? as u32 * 1000,
            13 => (take()? << 8 | take()?) as u32,
            14 => (take()? << 8 | take()?) as u32 * 10,
            _ => return Err(NONE),
        };
        let (channels, mix) = match kinds >> 4 {
            code @ 0..=7 => (usize::from(code) + 1, Mix::Apart),
            8 => (2, Mix::LeftSide),
            9 => (2, Mix::SideRight),
            10 => (2, Mix::MiddleSide),
            _ => return Err(NONE),
        };
        let depth = match kinds >> 1 & 7 {
            0 => info.map(|info| info.depth).ok_or(NONE)?,
            3 => return Err(NONE),
            code => [8, 12, 0, 16, 20, 24, 32][usize::from(code) - 1],
        };
        let sum = take()?;
        if usize::from(crc8(&data[..at - 1])) != sum {
            return Err(Broken("FLAC header with a wrong check sum"));
        }
        if rate == 0 {
            return Err(Broken("FLAC frame without a rate"));
        }
        Ok(Header {
            varies: sync == 0xf9,
            number,
            samples,
            rate,
            channels,
            mix,
            depth,
            size: at,
        })
    }

    /// Returns a number of bytes that no sane frame has more of: twice those of
    /// samples that are stored as they are.
    fn most_bytes(&self) -> usize {
        256 + self.samples * self.channels * (self.depth as usize + 1) / 4
    }
}

/// Decodes the packets of one track, each of which is a frame.
#[derive(Clone, Debug)]
pub struct Decoder {
    /// What the file says of all frames.
    info: Info,
    /// The samples of the channels, one after the other.
    samples: Vec<i32>,
    /// The difference of channels of 32 bits.
    side: Vec<i64>,
}

impl Decoder {
    /// Starts to decode a track that is described by a STREAMINFO.
    ///
    /// # Errors
    ///
    /// Fails when that is broken.
    pub fn new(setup: &[u8]) -> Result<Self, Broken> {
        Info::new(setup).map(Self::with)
    }

    /// Starts to decode a track.
    fn with(info: Info) -> Self {
        Decoder {
            info,
            samples: Vec::new(),
            side: Vec::new(),
        }
    }

    /// Decodes the frame at the front of `data` and returns its length in bytes.
    ///
    /// # Errors
    ///
    /// Fails when the frame is broken.
    fn measure(&mut self, data: &[u8]) -> Result<usize, Broken> {
        self.read(data).map(|(_, length)| length)
    }

    /// Decodes the frame at the front of `data` to `samples`, and returns its
    /// header and its length in bytes.
    ///
    /// # Errors
    ///
    /// Fails when the frame is broken or its check sum is wrong.
    fn read(&mut self, data: &[u8]) -> Result<(Header, usize), Broken> {
        let header = Header::read(data, Some(&self.info))?;
        let Header {
            samples: length,
            channels,
            mix,
            depth,
            ..
        } = header;
        let mut bits = Bits::new(&data[header.size..]);
        self.samples.clear();
        self.samples.resize(length * channels, 0);
        let side = match mix {
            Mix::Apart => None,
            Mix::SideRight => Some(0),
            Mix::LeftSide | Mix::MiddleSide => Some(1),
        };
        for (n, samples) in self.samples.chunks_exact_mut(length).enumerate() {
            if side == Some(n) && depth == 32 {
                self.side.clear();
                self.side.resize(length, 0);
                subframe::read(&mut bits, 33, &mut self.side)?;
            } else {
                let depth = depth + u32::from(side == Some(n));
                subframe::read(&mut bits, depth, samples)?;
            }
        }
        let end = header.size + bits.position();
        let sum = data.get(end..end + 2).ok_or(Broken("cut off FLAC frame"))?;
        if crc16(0, &data[..end]) != u16::from_be_bytes([sum[0], sum[1]]) {
            return Err(Broken("FLAC frame with a wrong check sum"));
        }
        if mix != Mix::Apart {
            let (first, second) = self.samples.split_at_mut(length);
            if depth == 32 {
                unmix(mix, first, second, |n, _, _| self.side[n]);
            } else {
                unmix(mix, first, second, |_, first, second| {
                    if mix == Mix::SideRight { first } else { second }.into()
                });
            }
        }
        Ok((header, end + 2))
    }
}

/// Brings back left and right. `side` returns their difference from the number
/// of a sample and what is stored for it.
#[inline(always)]
fn unmix(mix: Mix, first: &mut [i32], second: &mut [i32], side: impl Fn(usize, i32, i32) -> i64) {
    for (n, (first, second)) in first.iter_mut().zip(second).enumerate() {
        let side = side(n, *first, *second);
        let (left, right) = match mix {
            Mix::Apart => return,
            Mix::LeftSide => (first.wide(), first.wide() - side),
            Mix::SideRight => (second.wide().wrapping_add(side), second.wide()),
            Mix::MiddleSide => {
                let both = first.wide() << 1 | side & 1;
                ((both + side) >> 1, (both - side) >> 1)
            }
        };
        (*first, *second) = (left as i32, right as i32);
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], out: &mut Sound) -> Result<(), Broken> {
        let (header, _) = self.read(data)?;
        prepare(out, header.rate, header.channels)?;
        let scale = 1.0 / (1u32 << (header.depth - 1)) as f32;
        let samples = self.samples.chunks_exact(header.samples);
        for (channel, samples) in out.channels.iter_mut().zip(samples) {
            channel.extend(samples.iter().map(|&sample| sample as f32 * scale));
        }
        Ok(())
    }

    fn reset(&mut self) {}
}
