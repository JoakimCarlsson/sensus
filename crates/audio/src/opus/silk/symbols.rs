//! What the bits of a frame of the speech layer say, sections 4.2.7.1 to
//! 4.2.7.8 of RFC 6716.

use super::lsf::MOST;
use super::tables::*;
use super::{LONGEST, SUBFRAMES};
use crate::opus::range::Range;

/// What a frame sounds like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// No voice.
    #[default]
    Inactive,
    /// Speech without a pitch.
    Unvoiced,
    /// Speech with a pitch.
    Voiced,
}

/// What a frame relies on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coding {
    /// Nothing.
    Alone,
    /// Nothing, and what came before in the packet is known.
    AloneInPacket,
    /// The frame before it.
    Relative,
}

/// The pitch of a voiced frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pitch {
    /// The distance in samples to the last period, by subframe.
    pub lags: [usize; SUBFRAMES],
    /// The taps of the filter that predicts from it in 1/16384, by subframe.
    pub taps: [[i32; 5]; SUBFRAMES],
    /// How much of what came before the frame is used, in 1/16384.
    pub scale: i32,
}

/// All a frame says.
#[derive(Clone, Debug)]
pub struct Symbols {
    /// What it sounds like.
    pub kind: Kind,
    /// What the gain of each subframe is coded as.
    pub gains: [i32; SUBFRAMES],
    /// The first stage of the frequencies.
    pub first: usize,
    /// The second stage of the frequencies.
    pub second: [i32; MOST],
    /// How many quarters of the way from the last frequencies to these the
    /// first half of the frame uses.
    pub between: i32,
    /// The pitch, if voiced.
    pub pitch: Pitch,
    /// The excitation in 1/16384 before gains are applied.
    pub excitation: [i32; LONGEST],
}

/// What parsing remembers from frame to frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    /// The last pitch lag as coded.
    lag: i32,
    /// Whether the last frame was voiced.
    voiced: bool,
}

/// Reads the two weights with which the side channel is predicted.
pub fn stereo_weights(range: &mut Range) -> [i32; 2] {
    let joint = range.symbol(&STEREO_JOINT, 8);
    let mut weight = |high: usize| {
        let at = range.symbol(&STEREO_LOW, 8) + 3 * high;
        let step = range.symbol(&STEREO_STEP, 8) as i32;
        let (low, high) = (STEREO_WEIGHTS[at], STEREO_WEIGHTS[at + 1]);
        low + (((high - low) * 6554) >> 16) * (2 * step + 1)
    };
    let first = weight(joint / 5);
    let second = weight(joint % 5);
    [first - second, second]
}

impl Memory {
    /// Reads a frame of `subframes` parts of 5 ms at `rate` thousand samples a
    /// second.
    pub fn parse(
        &mut self,
        range: &mut Range,
        active: bool,
        coding: Coding,
        rate: usize,
        subframes: usize,
    ) -> Symbols {
        let number = if active {
            range.symbol(&KIND_ACTIVE, 8) + 2
        } else {
            range.symbol(&KIND_INACTIVE, 8)
        };
        let kind = [Kind::Inactive, Kind::Unvoiced, Kind::Voiced][number / 2];
        let voiced = kind == Kind::Voiced;
        let wide = rate == 16;
        let mut gains = [0; SUBFRAMES];
        for (n, gain) in gains[..subframes].iter_mut().enumerate() {
            *gain = if n == 0 && coding != Coding::Relative {
                (range.symbol(&GAIN_HIGH[number / 2], 8) * 8 + eighth(range)) as i32
            } else {
                range.symbol(&GAIN_CHANGE, 8) as i32
            };
        }
        let first = range.symbol(&LSF_FIRST[2 * usize::from(wide) + usize::from(voiced)], 8);
        let choice: &[u8] = if wide {
            &LSF_CHOICE_WIDE[first]
        } else {
            &LSF_CHOICE_NARROW[first]
        };
        let mut second = [0; MOST];
        for (value, letter) in second.iter_mut().zip(choice) {
            *value = range.symbol(&LSF_SECOND[usize::from(letter - b'a')], 8) as i32 - 4;
            if value.abs() == 4 {
                *value += value.signum() * range.symbol(&LSF_EXTENSION, 8) as i32;
            }
        }
        let between = if subframes == SUBFRAMES {
            range.symbol(&LSF_BETWEEN, 8) as i32
        } else {
            4
        };
        let pitch = if voiced {
            self.pitch(range, coding, rate, subframes)
        } else {
            Pitch::default()
        };
        self.voiced = voiced;
        let seed = range.symbol(&[192, 128, 64, 0], 8) as u32;
        let length = subframes * rate * 5;
        Symbols {
            kind,
            gains,
            first,
            second,
            between,
            pitch,
            excitation: excitation(range, number, seed, length),
        }
    }

    /// Reads the pitch of a voiced frame.
    fn pitch(&mut self, range: &mut Range, coding: Coding, rate: usize, subframes: usize) -> Pitch {
        let change = if coding == Coding::Relative && self.voiced {
            range.symbol(&LAG_CHANGE, 8) as i32
        } else {
            0
        };
        if change > 0 {
            self.lag += change - 9;
        } else {
            let high = range.symbol(&LAG_HIGH, 8) * rate / 2;
            self.lag = (high + range.symbol(LAG_LOW[rate / 4 - 2], 8)) as i32;
        }
        let long = subframes == SUBFRAMES;
        let narrow = rate == 8;
        let contour = range.symbol(CONTOUR[2 * usize::from(!narrow) + usize::from(long)], 8);
        let contour: &[i8] = match (narrow, long) {
            (true, false) => &CONTOUR_NARROW_SHORT[contour],
            (true, true) => &CONTOUR_NARROW[contour],
            (false, false) => &CONTOUR_SHORT[contour],
            (false, true) => &CONTOUR_LONG[contour],
        };
        let mut pitch = Pitch::default();
        let (least, most) = (2 * rate as i32, 18 * rate as i32);
        for (lag, &offset) in pitch.lags.iter_mut().zip(contour) {
            *lag = (least + self.lag + i32::from(offset)).clamp(least, most) as usize;
        }
        let book = range.symbol(&PERIODICITY, 8);
        for taps in &mut pitch.taps[..subframes] {
            let filter = FILTERS[book][range.symbol(FILTER[book], 8)];
            *taps = filter.map(|tap| i32::from(tap) << 7);
        }
        let scale = if coding == Coding::Alone {
            range.symbol(&SCALE, 8)
        } else {
            0
        };
        pitch.scale = [15565, 12288, 8192][scale];
        pitch
    }
}

/// Reads one of eight numbers that are as likely.
fn eighth(range: &mut Range) -> usize {
    range.symbol(&[224, 192, 160, 128, 96, 64, 32, 0], 8)
}

/// Reads the excitation of a frame, whose signal type and offset are `kind`.
fn excitation(range: &mut Range, kind: usize, seed: u32, length: usize) -> [i32; LONGEST] {
    let blocks = length.div_ceil(16);
    let level = range.symbol(&RATE_LEVEL[kind / 4], 8);
    let mut counts = [(0, 0); LONGEST / 16];
    for (count, low_bits) in &mut counts[..blocks] {
        *count = range.symbol(PULSES[level], 8);
        while *count == 17 {
            *low_bits += 1;
            *count = range.symbol(PULSES[if *low_bits == 10 { 10 } else { 9 }], 8);
        }
    }
    let mut pulses = [0i16; LONGEST];
    for (block, &(count, _)) in pulses
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .zip(&counts[..blocks])
    {
        split(range, 0, count, block);
    }
    for (block, &(_, low_bits)) in pulses
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .zip(&counts[..blocks])
    {
        if low_bits > 0 {
            for pulse in block {
                for _ in 0..low_bits {
                    *pulse = *pulse * 2 + range.symbol(&LOW_BIT, 8) as i16;
                }
            }
        }
    }
    for (block, &(count, _)) in pulses
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .zip(&counts[..blocks])
    {
        let negative = SIGN[kind][count.min(6)];
        for pulse in block.iter_mut().filter(|pulse| **pulse != 0) {
            if range.symbol(&[negative.wrapping_neg(), 0], 8) == 0 {
                *pulse = -*pulse;
            }
        }
    }
    let offset = [25, 60, 25, 60, 8, 25][kind];
    let mut seed = seed;
    let mut excitation = [0; LONGEST];
    for (value, &pulse) in excitation[..length].iter_mut().zip(&pulses) {
        let pulse = i32::from(pulse);
        let level = (pulse << 8) - pulse.signum() * 20 + offset;
        seed = seed.wrapping_mul(196_314_165).wrapping_add(907_633_515);
        *value = if seed >> 31 == 1 { -level } else { level } << 6;
        seed = seed.wrapping_add_signed(pulse);
    }
    excitation
}

/// Reads where `count` pulses fall in a part of a block: `level` is how often
/// the block was cut in half.
fn split(range: &mut Range, level: usize, count: usize, part: &mut [i16]) {
    if count == 0 {
        return;
    }
    if let [pulse] = part {
        *pulse = count as i16;
        return;
    }
    let start = (count - 1) * (count + 2) / 2;
    let left = range.symbol(&SPLIT[level][start..=start + count], 8);
    let (before, after) = part.split_at_mut(part.len() / 2);
    split(range, level + 1, left, before);
    split(range, level + 1, count - left, after);
}
