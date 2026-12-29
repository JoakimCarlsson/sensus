//! Writes what is said before macroblocks: parameter sets, the headers of
//! slices and NAL units, and chooses levels.

use super::put::BitWriter;
use crate::Meaning;
use crate::encode::{Rate, Settings};

/// What a level allows.
struct Level {
    /// Its `level_idc`.
    number: u8,
    /// Macroblocks a second.
    speed: u64,
    /// Macroblocks of a picture.
    size: u64,
    /// Macroblocks of the pictures that are kept.
    kept: u64,
    /// Thousands of bits a second.
    bits: u64,
}

/// Makes a level of the numbers of the table of the standard.
const fn level(number: u8, speed: u64, size: u64, kept: u64, bits: u64) -> Level {
    Level {
        number,
        speed,
        size,
        kept,
        bits,
    }
}

/// The levels from the least on, without 1b.
const LEVELS: [Level; 19] = [
    level(10, 1485, 99, 396, 64),
    level(11, 3000, 396, 900, 192),
    level(12, 6000, 396, 2376, 384),
    level(13, 11880, 396, 2376, 768),
    level(20, 11880, 396, 2376, 2000),
    level(21, 19800, 792, 4752, 4000),
    level(22, 20250, 1620, 8100, 4000),
    level(30, 40500, 1620, 8100, 10000),
    level(31, 108_000, 3600, 18000, 14000),
    level(32, 216_000, 5120, 20480, 20000),
    level(40, 245_760, 8192, 32768, 20000),
    level(41, 245_760, 8192, 32768, 50000),
    level(42, 522_240, 8704, 34816, 50000),
    level(50, 589_824, 22080, 110_400, 135_000),
    level(51, 983_040, 36864, 184_320, 240_000),
    level(52, 2_073_600, 36864, 184_320, 240_000),
    level(60, 4_177_920, 139_264, 696_320, 240_000),
    level(61, 8_355_840, 139_264, 696_320, 480_000),
    level(62, 16_711_680, 139_264, 696_320, 800_000),
];

/// The level of a stream and what follows from it.
#[derive(Clone, Copy)]
pub(super) struct Bounds {
    /// The `level_idc`.
    pub level: u8,
    /// How many pictures are kept to be referred to.
    pub kept: usize,
    /// How far vectors may go downwards, in quarters of pixels.
    pub vertical: i32,
}

/// Chooses the level of pictures of so many macroblocks across and down: the one
/// that is asked for if it fits, else the least that does. Returns nothing if
/// the pictures are too large for all.
pub(super) fn bounds(settings: &Settings, (width, height): (usize, usize)) -> Option<Bounds> {
    let (width, height) = (width as u64, height as u64);
    let size = width * height;
    let frames = if settings.frames > 0.0 {
        settings.frames.clamp(0.1, 1000.0)
    } else {
        30.0
    };
    let speed = (size as f64 * frames).ceil() as u64;
    let bits = match settings.rate {
        Rate::Even(bits) | Rate::Varied(bits) => bits / 1000,
        Rate::Quantizer => 0,
    };
    let wanted = if settings.layers >= 3 { 3 } else { 2 };
    let least = if settings.layers >= 3 { 2 } else { 1 };
    let holds = |own: &Level| {
        size <= own.size && width * width <= own.size * 8 && height * height <= own.size * 8
    };
    let is_enough = |own: &Level, frames: u64| {
        holds(own) && speed <= own.speed && bits <= own.bits && own.kept / size >= frames
    };
    let asked = LEVELS
        .iter()
        .find(|own| own.number == settings.level && is_enough(own, least));
    let own = asked
        .or_else(|| LEVELS.iter().find(|own| is_enough(own, wanted)))
        .or_else(|| LEVELS.last().filter(|own| holds(own)))?;
    let vertical = match own.number {
        ..=10 => 64,
        11..=20 => 128,
        21..=30 => 256,
        _ => 512,
    };
    Some(Bounds {
        level: own.number,
        kept: (own.kept / size).min(wanted) as usize,
        vertical: vertical * 4 - 1,
    })
}

/// What parameter sets say.
pub(super) struct Sets {
    /// 66, 77 or 100.
    pub profile: u8,
    /// Level and what follows from it.
    pub bounds: Bounds,
    /// Pixels in a row and rows that are shown.
    pub size: (usize, usize),
    /// Pictures a second, or 0 if not known.
    pub frames: f64,
    /// What the samples mean.
    pub meaning: Meaning,
    /// Whether frame numbers may be left out.
    pub has_gaps: bool,
}

/// How many bits the number of a frame has.
pub(super) const NUMBER_BITS: u32 = 8;

impl Sets {
    /// Returns the flags that tell which profiles a decoder may have.
    pub fn constraints(&self) -> u8 {
        if self.profile == 66 { 0xc0 } else { 0 }
    }

    /// Returns the sequence parameter set without the byte of its unit.
    pub fn sequence(&self) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.put(self.profile.into(), 8);
        bits.put(self.constraints().into(), 8);
        bits.put(self.bounds.level.into(), 8);
        bits.number(0);
        if self.profile == 100 {
            bits.number(1);
            bits.number(0);
            bits.number(0);
            bits.put(0, 2);
        }
        bits.number(NUMBER_BITS - 4);
        bits.number(2);
        bits.number(self.bounds.kept as u32);
        bits.flag(self.has_gaps);
        let (width, height) = self.size;
        let (across, down) = (width.div_ceil(16), height.div_ceil(16));
        bits.number(across as u32 - 1);
        bits.number(down as u32 - 1);
        bits.flag(true);
        bits.flag(true);
        let cut = (across * 16 - width, down * 16 - height);
        bits.flag(cut != (0, 0));
        if cut != (0, 0) {
            bits.number(0);
            bits.number(cut.0 as u32 / 2);
            bits.number(0);
            bits.number(cut.1 as u32 / 2);
        }
        bits.flag(true);
        self.usage(&mut bits);
        bits.finish()
    }

    /// Writes `vui_parameters`.
    fn usage(&self, bits: &mut BitWriter) {
        bits.put(0, 2);
        let own = self.meaning;
        let is_described = (own.primaries, own.transfer, own.matrix) != (2, 2, 2);
        bits.flag(is_described || own.is_full);
        if is_described || own.is_full {
            bits.put(5, 3);
            bits.flag(own.is_full);
            bits.flag(is_described);
            if is_described {
                bits.put(own.primaries.into(), 8);
                bits.put(own.transfer.into(), 8);
                bits.put(own.matrix.into(), 8);
            }
        }
        bits.flag(false);
        let has_timing = self.frames > 0.0;
        bits.flag(has_timing);
        if has_timing {
            let scale = (self.frames.clamp(0.1, 1000.0) * 2000.0).round() as u32;
            bits.put(1000, 32);
            bits.put(scale, 32);
            bits.flag(false);
        }
        bits.put(0, 3);
        bits.flag(true);
        bits.flag(true);
        bits.number(0);
        bits.number(0);
        bits.number(15);
        bits.number(15);
        bits.number(0);
        bits.number(self.bounds.kept as u32);
    }

    /// Returns the picture parameter set without the byte of its unit.
    pub fn picture(&self) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.number(0);
        bits.number(0);
        bits.flag(self.profile != 66);
        bits.flag(false);
        bits.number(0);
        bits.number(0);
        bits.number(0);
        bits.put(0, 3);
        bits.signed(0);
        bits.signed(0);
        bits.signed(0);
        bits.put(0, 3);
        if self.profile == 100 {
            bits.flag(true);
            bits.flag(false);
            bits.signed(0);
        }
        bits.finish()
    }

    /// Returns the content of an `avcC` box.
    pub fn setup(&self) -> Vec<u8> {
        let mut out = vec![1, self.profile, self.constraints(), self.bounds.level, 0xff];
        for (count, head, data) in [(0xe1, 0x67, self.sequence()), (1, 0x68, self.picture())] {
            let mut unit = vec![head];
            escape(&data, &mut unit);
            out.push(count);
            out.extend((unit.len() as u16).to_be_bytes());
            out.extend(unit);
        }
        if self.profile == 100 {
            out.extend([0xfd, 0xf8, 0xf8, 0]);
        }
        out
    }
}

/// Adds the bytes of a unit, with a byte of 3 wherever they would look like the
/// start of one.
fn escape(data: &[u8], out: &mut Vec<u8>) {
    let mut zeros = 0;
    for &byte in data {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
}

/// Adds a NAL unit with its length in four bytes in front. `head` is its first
/// byte.
pub(super) fn put_unit(head: u8, data: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    out.extend([0; 4]);
    out.push(head);
    escape(data, out);
    let length = (out.len() - start - 4) as u32;
    out[start..start + 4].copy_from_slice(&length.to_be_bytes());
}

/// What happens to the pictures that are kept after one was decoded.
#[derive(Clone, Copy, Default)]
pub(super) enum Marking {
    /// Nothing comes from it.
    #[default]
    None,
    /// Nothing is needed before it; it is kept long under 0.
    Key,
    /// It is kept for a short time.
    Short,
    /// It is kept long under a number.
    Long {
        /// The number it gets.
        index: u32,
    },
}

/// A picture of the list a slice refers to.
#[derive(Clone, Copy)]
pub(super) enum Entry {
    /// One that is kept long, under its number.
    Long(u32),
    /// One that is kept for a short time, by the number of its frame.
    Short(u32),
}

/// What the headers of the slices of a picture say.
pub(super) struct Picture {
    /// Whether it needs no others.
    pub is_key: bool,
    /// The number of its frame.
    pub number: u32,
    /// The number of the key frame, so that two after each other differ.
    pub key_number: u32,
    /// The pictures it refers to.
    pub list: Vec<Entry>,
    /// What becomes of it.
    pub marking: Marking,
    /// The quantizer of all macroblocks.
    pub quantizer: u8,
    /// Whether levels are coded arithmetically.
    pub is_arithmetic: bool,
}

impl Picture {
    /// Returns the first byte of the units of its slices.
    pub fn unit(&self) -> u8 {
        match (self.is_key, self.marking) {
            (true, _) => 0x65,
            (false, Marking::None) => 0x01,
            (false, _) => 0x41,
        }
    }

    /// Writes the header of a slice that starts at a macroblock.
    pub fn head(&self, first: usize) -> BitWriter {
        let mut bits = BitWriter::default();
        bits.number(first as u32);
        bits.number(if self.is_key { 7 } else { 5 });
        bits.number(0);
        bits.put(self.number, NUMBER_BITS);
        if self.is_key {
            bits.number(self.key_number);
        } else {
            bits.flag(true);
            bits.number(self.list.len() as u32 - 1);
            bits.flag(true);
            let mut expected = self.number;
            for entry in &self.list {
                match *entry {
                    Entry::Long(index) => {
                        bits.number(2);
                        bits.number(index);
                    }
                    Entry::Short(number) => {
                        let back = expected.wrapping_sub(number) % (1 << NUMBER_BITS);
                        bits.number(0);
                        bits.number(back - 1);
                        expected = number;
                    }
                }
            }
            bits.number(3);
        }
        match self.marking {
            Marking::None => {}
            Marking::Key => bits.put(1, 2),
            Marking::Short => bits.flag(false),
            Marking::Long { index } => {
                bits.flag(true);
                bits.number(4);
                bits.number(2);
                bits.number(6);
                bits.number(index);
                bits.number(0);
            }
        }
        if self.is_arithmetic && !self.is_key {
            bits.number(0);
        }
        bits.signed(i32::from(self.quantizer) - 26);
        bits
    }
}
