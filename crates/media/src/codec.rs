//! What containers have to know about compressed data: how much sound a packet
//! holds and how it is made.

use crate::Codec;
use crate::file::{Bits, Fields, little};

/// The header of a frame of MP3, which is the third layer of MPEG audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mpeg {
    /// How many bytes the frame has with its header.
    pub size: u32,
    /// How many samples it holds.
    pub samples: u32,
    /// Samples in a second.
    pub rate: u32,
    /// How many channels there are.
    pub channels: u16,
    /// Where the data of a Xing header is.
    pub side: usize,
}

impl Mpeg {
    /// Reads the first four bytes of a frame.
    pub fn read(head: &[u8]) -> Option<Mpeg> {
        const FIRST: [u32; 15] = [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        const SECOND: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
        let head = head.get(..4)?;
        if head[0] != 0xff || head[1] & 0xe6 != 0xe2 {
            return None;
        }
        let version = head[1] >> 3 & 3;
        let speed = usize::from(head[2] >> 4);
        let rate = usize::from(head[2] >> 2 & 3);
        let padding = u32::from(head[2] >> 1 & 1);
        if version == 1 || speed == 0 || speed == 15 || rate == 3 {
            return None;
        }
        let is_first = version == 3;
        let shift = match version {
            3 => 0,
            2 => 1,
            _ => 2,
        };
        let rate = [44100, 48000, 32000][rate] >> shift;
        let (bits, samples) = match is_first {
            true => (FIRST[speed] * 1000, 1152),
            false => (SECOND[speed] * 1000, 576),
        };
        let is_mono = head[3] >> 6 == 3;
        Some(Mpeg {
            size: samples / 8 * bits / rate + padding,
            samples,
            rate,
            channels: if is_mono { 1 } else { 2 },
            side: match (is_first, is_mono) {
                (true, false) => 36,
                (false, true) => 13,
                _ => 21,
            },
        })
    }

    /// Reports whether two frames may belong to the same sound.
    pub fn fits(&self, other: &Mpeg) -> bool {
        (self.samples, self.rate) == (other.samples, other.rate)
    }
}

/// The rates of AAC by their number.
const AAC_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

/// How many channels the numbers of AAC stand for.
const AAC_CHANNELS: [u16; 16] = [0, 1, 2, 3, 4, 5, 6, 8, 0, 0, 0, 7, 8, 0, 8, 0];

/// What an AudioSpecificConfig or an ADTS header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aac {
    /// The number of the kind of AAC.
    pub kind: u32,
    /// Samples in a second when they are decoded.
    pub rate: u32,
    /// How many channels there are, or 0 if the data itself says it.
    pub channels: u16,
    /// How many samples a packet holds.
    pub samples: u32,
}

impl Aac {
    /// Reads an AudioSpecificConfig.
    pub fn read(setup: &[u8]) -> Option<Aac> {
        let mut bits = Bits::new(setup);
        let kind = Aac::kind(&mut bits)?;
        let base = Aac::rate(&mut bits)?;
        let channels = AAC_CHANNELS[bits.take(4)? as usize];
        let mut made = Aac {
            kind,
            rate: base,
            channels,
            samples: 1024,
        };
        let mut core = kind;
        let mut is_wide = kind == 5 || kind == 29;
        let mut is_mixed = kind == 29;
        if is_wide {
            made.rate = Aac::rate(&mut bits)?;
            core = Aac::kind(&mut bits)?;
        }
        if matches!(core, 1..=4 | 6 | 7 | 17 | 19..=23) {
            if bits.take(1)? == 1 {
                made.samples = 960;
            }
            if bits.take(1)? == 1 {
                bits.take(14)?;
            }
            bits.take(1)?;
        }
        if !is_wide && channels > 0 && bits.left() >= 17 && bits.take(11)? == 0x2b7 {
            is_wide = Aac::kind(&mut bits)? == 5 && bits.take(1)? == 1;
            if is_wide {
                made.rate = Aac::rate(&mut bits)?;
                is_mixed = bits.left() >= 12 && bits.take(11)? == 0x548 && bits.take(1)? == 1;
            }
        }
        if is_wide && made.rate == 2 * base {
            made.samples *= 2;
        }
        if is_mixed && channels == 1 {
            made.channels = 2;
        }
        (made.rate > 0).then_some(made)
    }

    /// Reads the number of a kind of AAC.
    fn kind(bits: &mut Bits) -> Option<u32> {
        match bits.take(5)? {
            31 => Some(32 + bits.take(6)?),
            kind => Some(kind),
        }
    }

    /// Reads a rate.
    fn rate(bits: &mut Bits) -> Option<u32> {
        match bits.take(4)? {
            15 => bits.take(24),
            index => AAC_RATES.get(index as usize).copied(),
        }
    }
}

/// What the header of an ADTS frame says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adts {
    /// How many bytes the header has.
    pub head: u32,
    /// How many bytes the frame has with its header.
    pub size: u32,
    /// How many samples it holds.
    pub samples: u32,
    /// Samples in a second.
    pub rate: u32,
    /// How many channels there are.
    pub channels: u16,
    /// The AudioSpecificConfig that says the same.
    pub setup: [u8; 2],
}

impl Adts {
    /// Reads the first seven bytes of a frame.
    pub fn read(head: &[u8]) -> Option<Adts> {
        let head = head.get(..7)?;
        if head[0] != 0xff || head[1] & 0xf6 != 0xf0 {
            return None;
        }
        let kind = head[2] >> 6;
        let rate = head[2] >> 2 & 15;
        let channels = (head[2] & 1) << 2 | head[3] >> 6;
        let size = u32::from(head[3] & 3) << 11 | u32::from(head[4]) << 3 | u32::from(head[5] >> 5);
        let own = if head[1] & 1 == 1 { 7 } else { 9 };
        if size <= own {
            return None;
        }
        let setup = u16::from(kind + 1) << 11 | u16::from(rate) << 7 | u16::from(channels) << 3;
        Some(Adts {
            head: own,
            size,
            samples: 1024 * (u32::from(head[6] & 3) + 1),
            rate: *AAC_RATES.get(usize::from(rate))?,
            channels: AAC_CHANNELS[usize::from(channels)],
            setup: setup.to_be_bytes(),
        })
    }
}

/// Reads the header of an ADTS frame. Returns the AudioSpecificConfig that says
/// the same, and the data behind the header.
pub fn adts(bytes: &[u8]) -> Option<([u8; 2], &[u8])> {
    let head = Adts::read(bytes)?;
    let end = (head.size as usize).min(bytes.len());
    Some((head.setup, bytes.get(head.head as usize..end)?))
}

/// What STREAMINFO says about a FLAC stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlacInfo {
    /// Samples in a second.
    pub rate: u32,
    /// How many channels there are.
    pub channels: u16,
    /// How many samples there are, or 0 if nobody knows.
    pub samples: u64,
    /// How many samples a frame holds if all have the same number.
    pub block: u32,
}

impl FlacInfo {
    /// Reads the content of STREAMINFO.
    pub fn read(bytes: &[u8]) -> Option<FlacInfo> {
        let mut fields = Fields(bytes.get(..34)?);
        fields.take(2)?;
        let block = u32::from(fields.short()?);
        fields.take(6)?;
        let packed = fields.big(8)?;
        let rate = (packed >> 44) as u32;
        (rate > 0).then_some(FlacInfo {
            rate,
            channels: (packed >> 41 & 7) as u16 + 1,
            samples: packed & 0xf_ffff_ffff,
            block,
        })
    }
}

/// What the header of a FLAC frame says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlacFrame {
    /// How many samples it holds.
    pub samples: u32,
    /// The number of its first sample, or of the frame if all hold the same
    /// number of samples.
    pub number: u64,
    /// Whether `number` counts samples.
    pub is_variable: bool,
}

impl FlacFrame {
    /// How many bytes the header has at most.
    pub const MOST: usize = 16;

    /// Reads the header at the start of some bytes and checks its sum.
    pub fn read(bytes: &[u8]) -> Option<FlacFrame> {
        let mut fields = Fields(bytes);
        let sync = fields.short()?;
        if sync & 0xfffe != 0xfff8 {
            return None;
        }
        let sizes = fields.byte()?;
        let kinds = fields.byte()?;
        let (size, rate) = (sizes >> 4, sizes & 15);
        if size == 0 || rate == 15 || kinds >> 4 > 10 || kinds & 1 == 1 {
            return None;
        }
        let first = fields.byte()?;
        let more = first.leading_ones();
        let mut number = match more {
            0 => u64::from(first),
            2..=7 => u64::from(first & (0x7f >> more)),
            _ => return None,
        };
        for _ in 1..more {
            let next = fields.byte()?;
            if next & 0xc0 != 0x80 {
                return None;
            }
            number = number << 6 | u64::from(next & 0x3f);
        }
        let samples = match size {
            1 => 192,
            2..=5 => 144 << size,
            6 => fields.big(1)? as u32 + 1,
            7 => fields.big(2)? as u32 + 1,
            _ => 1 << size,
        };
        fields.take(match rate {
            12 => 1,
            13 | 14 => 2,
            _ => 0,
        })?;
        let length = bytes.len() - fields.0.len();
        let sum = bytes[..length].iter().fold(0u8, |sum, byte| {
            (0..8).fold(sum ^ byte, |sum, _| {
                sum << 1 ^ if sum & 0x80 != 0 { 7 } else { 0 }
            })
        });
        (fields.byte()? == sum).then_some(FlacFrame {
            samples,
            number,
            is_variable: sync & 1 == 1,
        })
    }
}

/// What `OpusHead` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpusHead {
    /// How many channels there are.
    pub channels: u16,
    /// How many samples to leave out at the start.
    pub skip: u32,
}

impl OpusHead {
    /// Reads the header packet.
    pub fn read(bytes: &[u8]) -> Option<OpusHead> {
        if !bytes.starts_with(b"OpusHead") || bytes.len() < 19 || bytes[9] == 0 {
            return None;
        }
        Some(OpusHead {
            channels: u16::from(bytes[9]),
            skip: little(&bytes[10..12]) as u32,
        })
    }
}

/// Returns how many samples at 48000 a second an Opus packet holds.
fn opus_samples(packet: &[u8]) -> u32 {
    let Some(first) = packet.first() else {
        return 0;
    };
    let kind = first >> 3;
    let frame = match kind {
        0..=11 => [480, 960, 1920, 2880][usize::from(kind & 3)],
        12..=15 => [480, 960][usize::from(kind & 1)],
        _ => 120 << (kind & 3),
    };
    let count = match first & 3 {
        0 => 1,
        3 => u32::from(packet.get(1).map_or(0, |count| count & 63)),
        _ => 2,
    };
    (frame * count).min(5760)
}

/// How long the packets of a Vorbis stream are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vorbis {
    /// Samples in a second.
    pub rate: u32,
    /// How many channels there are.
    pub channels: u16,
    /// The sizes of short and long blocks.
    blocks: [u32; 2],
    /// Whether the blocks of each mode are long.
    modes: Vec<bool>,
    /// The size of the block before.
    last: u32,
}

impl Vorbis {
    /// Reads the first and the third header packet.
    pub fn read(first: &[u8], third: &[u8]) -> Option<Vorbis> {
        let mut fields = Fields(first);
        if fields.take(7)? != b"\x01vorbis" || !third.starts_with(b"\x05vorbis") {
            return None;
        }
        fields.take(4)?;
        let channels = u16::from(fields.byte()?);
        let rate = fields.little(4)? as u32;
        fields.take(12)?;
        let sizes = fields.byte()?;
        let blocks = [1 << (sizes & 15), 1 << (sizes >> 4)];
        let modes = Vorbis::modes(&third[7..])?;
        if channels == 0 || rate == 0 {
            return None;
        }
        let last = blocks[usize::from(modes[0])];
        Some(Vorbis {
            rate,
            channels,
            blocks,
            modes,
            last,
        })
    }

    /// Reads headers in Xiph lacing.
    pub fn from_setup(setup: &[u8]) -> Option<Vorbis> {
        let (count, mut rest) = setup.split_first()?;
        let mut sizes = [0; 2];
        for size in &mut sizes {
            loop {
                let (byte, more) = rest.split_first()?;
                rest = more;
                *size += usize::from(*byte);
                if *byte < 255 {
                    break;
                }
            }
        }
        let third = rest.get(sizes[0].checked_add(sizes[1])?..)?;
        (*count == 2)
            .then(|| Vorbis::read(&rest[..sizes[0]], third))
            .flatten()
    }

    /// Finds the modes, which are the last thing in the third header. What
    /// comes before them is hard to skip, so they are read from the end: each
    /// takes 41 bits of which 32 are zero, and their number stands before them.
    fn modes(bytes: &[u8]) -> Option<Vec<bool>> {
        let bit = |at: usize| bytes[at / 8] >> (at % 8) & 1 == 1;
        let number = |at: usize, count: usize| {
            (0..count).fold(0, |sum, index| sum | usize::from(bit(at + index)) << index)
        };
        let mut end = bytes.len() * 8;
        while end > 0 && !bit(end - 1) {
            end -= 1;
        }
        end = end.checked_sub(1)?;
        let mut found = None;
        for count in 1..=64 {
            let Some(start) = end.checked_sub(count * 41 + 6) else {
                break;
            };
            if number(start + 7, 32) != 0 {
                break;
            }
            if number(start, 6) + 1 == count {
                found = Some((start, count));
            }
        }
        let (start, count) = found?;
        Some((0..count).map(|mode| bit(start + 6 + mode * 41)).collect())
    }

    /// Returns how many samples a packet adds to what came before.
    fn samples(&mut self, packet: &[u8]) -> u32 {
        let Some(first) = packet.first().filter(|first| *first & 1 == 0) else {
            return 0;
        };
        let bits = usize::BITS - (self.modes.len() - 1).leading_zeros();
        let mode = usize::from(first >> 1) & ((1 << bits) - 1);
        let is_long = self.modes.get(mode).copied().unwrap_or(false);
        let block = self.blocks[usize::from(is_long)];
        let samples = (self.last + block) / 4;
        self.last = block;
        samples
    }
}

/// Returns how long before a place, in microseconds, the decoder of a codec has
/// to begin so that nothing is wrong at the place.
pub fn warmup(codec: Codec, rate: u32) -> i64 {
    let samples = match codec {
        Codec::Opus => return 80_000,
        Codec::Aac => 2048,
        Codec::Mp3 => 11520,
        Codec::Vorbis => 8192,
        _ => 0,
    };
    crate::scan::micros(samples, rate)
}

/// Tells how much sound packets hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clock {
    /// Every packet holds the same number of samples.
    Same(u32),
    /// Opus says it itself.
    Opus,
    /// Vorbis needs its headers.
    Vorbis(Vorbis),
    /// MPEG audio says it itself.
    Mpeg,
    /// FLAC says it itself.
    Flac,
    /// Samples of some bytes for all channels together.
    Pcm(u32),
    /// Nobody knows.
    Unknown,
}

impl Clock {
    /// Returns what tells the time of a codec that was set up in some way.
    /// Sound that is not compressed has frames of `frame` bytes.
    pub fn new(codec: Codec, setup: &[u8], frame: u32) -> Clock {
        match codec {
            Codec::Aac => {
                Aac::read(setup).map_or(Clock::Same(1024), |aac| Clock::Same(aac.samples))
            }
            Codec::Opus => Clock::Opus,
            Codec::Vorbis => Vorbis::from_setup(setup).map_or(Clock::Unknown, Clock::Vorbis),
            Codec::Mp3 => Clock::Mpeg,
            Codec::Flac => Clock::Flac,
            Codec::Pcm(_) => Clock::Pcm(frame.max(1)),
            _ => Clock::Unknown,
        }
    }

    /// Returns how many samples a packet holds, or 0 if nobody knows. Its
    /// first bytes are enough, but `size` is that of all.
    pub fn samples(&mut self, head: &[u8], size: u32) -> u32 {
        match self {
            Clock::Same(samples) => *samples,
            Clock::Opus => opus_samples(head),
            Clock::Vorbis(vorbis) => vorbis.samples(head),
            Clock::Mpeg => Mpeg::read(head).map_or(0, |frame| frame.samples),
            Clock::Flac => FlacFrame::read(head).map_or(0, |frame| frame.samples),
            Clock::Pcm(frame) => size / *frame,
            Clock::Unknown => 0,
        }
    }
}
