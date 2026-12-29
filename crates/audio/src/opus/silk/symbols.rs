//! What the bits of a frame of the speech layer say, sections 4.2.7.1 to
//! 4.2.7.8 of RFC 6716.

use super::lsf::MOST;
use super::tables::*;
use super::{LONGEST, SUBFRAMES};
use crate::opus::range::Code;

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

/// The symbols of a frame as they are coded.
#[derive(Clone, Debug)]
pub struct Codes {
    /// Twice the kind, and one more if small pulses are pushed further out.
    pub number: usize,
    /// The gain of each subframe, or how it changes.
    pub gains: [i32; SUBFRAMES],
    /// The first stage of the frequencies.
    pub first: usize,
    /// The second stage of the frequencies.
    pub second: [i32; MOST],
    /// How many quarters of the way from the last frequencies to these the
    /// first half of the frame uses.
    pub between: i32,
    /// The pitch lag above the least one.
    pub lag: i32,
    /// How lags of subframes differ from that.
    pub contour: usize,
    /// The list of pitch filters.
    pub book: usize,
    /// The pitch filter of each subframe.
    pub filters: [usize; SUBFRAMES],
    /// How much of what came before the frame is used.
    pub scale: usize,
    /// Where random numbers start.
    pub seed: usize,
    /// The pulses.
    pub pulses: [i16; LONGEST],
}

impl Default for Codes {
    fn default() -> Self {
        Codes {
            number: 0,
            gains: [0; SUBFRAMES],
            first: 0,
            second: [0; MOST],
            between: 4,
            lag: 0,
            contour: 0,
            book: 0,
            filters: [0; SUBFRAMES],
            scale: 0,
            seed: 0,
            pulses: [0; LONGEST],
        }
    }
}

/// What a frame means.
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

/// What coding remembers from frame to frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    /// The last pitch lag as coded.
    lag: i32,
    /// Whether the last frame was voiced.
    voiced: bool,
}

/// Returns the weight of the side channel for the place of a pair of neighbors and
/// one of five steps between them.
pub fn stereo_weight(place: usize, step: usize) -> i32 {
    let (low, high) = (STEREO_WEIGHTS[place], STEREO_WEIGHTS[place + 1]);
    low + (((high - low) * 6554) >> 16) * (2 * step as i32 + 1)
}

/// Codes the two weights with which the side channel is predicted, each as the
/// place of a pair of neighbors and one of five steps between them.
pub fn stereo_weights(range: &mut impl Code, wanted: [(usize, usize); 2]) -> [i32; 2] {
    let joint = 5 * (wanted[0].0 / 3) + wanted[1].0 / 3;
    let joint = range.symbol(&STEREO_JOINT, 8, joint);
    let mut weight = |high: usize, wanted: (usize, usize)| {
        let place = range.symbol(&STEREO_LOW, 8, wanted.0 % 3) + 3 * high;
        stereo_weight(place, range.symbol(&STEREO_STEP, 8, wanted.1))
    };
    let first = weight(joint / 5, wanted[0]);
    let second = weight(joint % 5, wanted[1]);
    [first - second, second]
}

/// Returns how lags of subframes differ, by the number of a contour.
pub fn contours(rate: usize, subframes: usize, contour: usize) -> &'static [i8] {
    match (rate == 8, subframes == SUBFRAMES) {
        (true, false) => &CONTOUR_NARROW_SHORT[contour],
        (true, true) => &CONTOUR_NARROW[contour],
        (false, false) => &CONTOUR_SHORT[contour],
        (false, true) => &CONTOUR_LONG[contour],
    }
}

impl Codes {
    /// Returns what the frame sounds like.
    pub fn kind(&self) -> Kind {
        [Kind::Inactive, Kind::Unvoiced, Kind::Voiced][self.number / 2]
    }

    /// Finds out what the symbols of a frame of `subframes` parts of 5 ms at
    /// `rate` thousand samples a second mean.
    pub fn symbols(&self, rate: usize, subframes: usize) -> Symbols {
        Symbols {
            kind: self.kind(),
            gains: self.gains,
            first: self.first,
            second: self.second,
            between: self.between,
            pitch: match self.kind() {
                Kind::Voiced => self.pitch(rate, subframes),
                _ => Pitch::default(),
            },
            excitation: self.excitation(subframes * rate * 5),
        }
    }

    /// Returns the pitch of a voiced frame.
    pub fn pitch(&self, rate: usize, subframes: usize) -> Pitch {
        let mut pitch = Pitch::default();
        let (least, most) = (2 * rate as i32, 18 * rate as i32);
        let contour = contours(rate, subframes, self.contour);
        for (lag, &offset) in pitch.lags.iter_mut().zip(contour) {
            *lag = (least + self.lag + i32::from(offset)).clamp(least, most) as usize;
        }
        for (taps, &filter) in pitch.taps[..subframes].iter_mut().zip(&self.filters) {
            *taps = FILTERS[self.book][filter].map(|tap| i32::from(tap) << 7);
        }
        pitch.scale = [15565, 12288, 8192][self.scale];
        pitch
    }

    /// Returns the excitation in 1/16384.
    fn excitation(&self, length: usize) -> [i32; LONGEST] {
        let offset = OFFSETS[self.number];
        let mut seed = self.seed as u32;
        let mut excitation = [0; LONGEST];
        for (value, &pulse) in excitation[..length].iter_mut().zip(&self.pulses) {
            let pulse = i32::from(pulse);
            let level = (pulse << 8) - pulse.signum() * 20 + offset;
            seed = next_seed(seed);
            *value = if seed >> 31 == 1 { -level } else { level } << 6;
            seed = seed.wrapping_add_signed(pulse);
        }
        excitation
    }
}

/// How far pulses are pushed out in 1/256, by the number of the kind.
pub const OFFSETS: [i32; 6] = [25, 60, 25, 60, 8, 25];

/// Returns the next random number of the excitation.
#[inline(always)]
pub fn next_seed(seed: u32) -> u32 {
    seed.wrapping_mul(196_314_165).wrapping_add(907_633_515)
}

impl Memory {
    /// Codes a frame of `subframes` parts of 5 ms at `rate` thousand samples a
    /// second.
    pub fn code(
        &mut self,
        range: &mut impl Code,
        active: bool,
        coding: Coding,
        rate: usize,
        subframes: usize,
        codes: &mut Codes,
    ) {
        codes.number = if active {
            range.symbol(&KIND_ACTIVE, 8, codes.number.max(2) - 2) + 2
        } else {
            range.symbol(&KIND_INACTIVE, 8, codes.number & 1)
        };
        let voiced = codes.kind() == Kind::Voiced;
        let wide = rate == 16;
        for (n, gain) in codes.gains[..subframes].iter_mut().enumerate() {
            let own = *gain as usize;
            *gain = if n == 0 && coding != Coding::Relative {
                let high = range.symbol(&GAIN_HIGH[codes.number / 2], 8, own / 8);
                (high * 8 + eighth(range, own % 8)) as i32
            } else {
                range.symbol(&GAIN_CHANGE, 8, own) as i32
            };
        }
        let table = &LSF_FIRST[2 * usize::from(wide) + usize::from(voiced)];
        codes.first = range.symbol(table, 8, codes.first);
        for (value, letter) in codes.second.iter_mut().zip(choice(wide, codes.first)) {
            let (own, table) = (*value, &LSF_SECOND[usize::from(letter - b'a')]);
            *value = range.symbol(table, 8, (own.clamp(-4, 4) + 4) as usize) as i32 - 4;
            if value.abs() == 4 {
                let more = (own.abs().max(4) - 4) as usize;
                *value += value.signum() * range.symbol(&LSF_EXTENSION, 8, more) as i32;
            }
        }
        codes.between = if subframes == SUBFRAMES {
            range.symbol(&LSF_BETWEEN, 8, codes.between as usize) as i32
        } else {
            4
        };
        if voiced {
            self.pitch(range, coding, rate, subframes, codes);
        }
        self.voiced = voiced;
        codes.seed = range.symbol(&[192, 128, 64, 0], 8, codes.seed);
        let length = subframes * rate * 5;
        pulses(range, codes.number, &mut codes.pulses[..length]);
    }

    /// Codes the pitch of a voiced frame.
    fn pitch(
        &mut self,
        range: &mut impl Code,
        coding: Coding,
        rate: usize,
        subframes: usize,
        codes: &mut Codes,
    ) {
        let change = if coding == Coding::Relative && self.voiced {
            let change = codes.lag - self.lag + 9;
            let change = if (1..=20).contains(&change) {
                change
            } else {
                0
            };
            range.symbol(&LAG_CHANGE, 8, change as usize) as i32
        } else {
            0
        };
        if change > 0 {
            self.lag += change - 9;
        } else {
            let own = codes.lag.max(0) as usize;
            let high = range.symbol(&LAG_HIGH, 8, 2 * own / rate) * rate / 2;
            let low = range.symbol(LAG_LOW[rate / 4 - 2], 8, own % (rate / 2));
            self.lag = (high + low) as i32;
        }
        codes.lag = self.lag;
        let table = 2 * usize::from(rate != 8) + usize::from(subframes == SUBFRAMES);
        codes.contour = range.symbol(CONTOUR[table], 8, codes.contour);
        codes.book = range.symbol(&PERIODICITY, 8, codes.book);
        for filter in &mut codes.filters[..subframes] {
            *filter = range.symbol(FILTER[codes.book], 8, *filter);
        }
        codes.scale = if coding == Coding::Alone {
            range.symbol(&SCALE, 8, codes.scale)
        } else {
            0
        };
    }
}

/// Returns which second stage each coefficient uses after a first one.
pub fn choice(wide: bool, first: usize) -> &'static [u8] {
    if wide {
        &LSF_CHOICE_WIDE[first]
    } else {
        &LSF_CHOICE_NARROW[first]
    }
}

/// Codes one of eight numbers that are as likely.
fn eighth(range: &mut impl Code, number: usize) -> usize {
    range.symbol(&[224, 192, 160, 128, 96, 64, 32, 0], 8, number)
}

/// The most pulses of a block that do not need low bits of their own.
const FULL: usize = 16;

/// Returns how many bits a symbol of a table for `1 << 8` costs.
pub fn cost(above: &[u8], symbol: usize) -> f32 {
    let top = if symbol == 0 {
        256
    } else {
        i32::from(above[symbol - 1])
    };
    8.0 - ((top - i32::from(above[symbol])).max(1) as f32).log2()
}

/// Returns the pulses of a block without their signs and lowest bits, how many
/// there are, and how many of the lowest bits are left out.
fn high_part(block: &[i16; 16]) -> ([i16; 16], usize, usize) {
    let mut high = block.map(|pulse| pulse.unsigned_abs() as i16);
    let mut low_bits = 0;
    loop {
        let count: usize = high.iter().map(|&pulse| pulse as usize).sum();
        if count <= FULL {
            return (high, count, low_bits);
        }
        high = high.map(|pulse| pulse >> 1);
        low_bits += 1;
    }
}

/// Codes the pulses of a frame, whose signal type and offset are `kind`.
fn pulses<C: Code>(range: &mut C, kind: usize, pulses: &mut [i16]) {
    let mut whole = [0i16; LONGEST];
    whole[..pulses.len()].copy_from_slice(pulses);
    let (whole, _) = whole.as_chunks::<16>();
    let whole = &whole[..pulses.len().div_ceil(16)];
    let mut blocks = [([0i16; 16], 0, 0); LONGEST / 16];
    let blocks = &mut blocks[..whole.len()];
    let mut level = 0;
    if C::WRITES {
        for (block, whole) in blocks.iter_mut().zip(whole) {
            *block = high_part(whole);
        }
        level = rate_level(
            kind,
            blocks.iter().map(|own| if own.2 > 0 { 17 } else { own.1 }),
        );
    }
    let level = range.symbol(&RATE_LEVEL[kind / 4], 8, level);
    for (_, count, low_bits) in &mut *blocks {
        let (wanted, wanted_bits) = (*count, *low_bits);
        let next = |low_bits: usize| if low_bits < wanted_bits { 17 } else { wanted };
        *low_bits = 0;
        *count = range.symbol(PULSES[level], 8, next(0));
        while *count == 17 {
            *low_bits += 1;
            let table = PULSES[if *low_bits == 10 { 10 } else { 9 }];
            *count = range.symbol(table, 8, next(*low_bits));
        }
    }
    for (block, count, _) in &mut *blocks {
        split(range, 0, *count, block);
    }
    for ((block, _, low_bits), whole) in blocks.iter_mut().zip(whole) {
        if *low_bits > 0 {
            for (pulse, whole) in block.iter_mut().zip(whole) {
                for bit in (0..*low_bits).rev() {
                    let own = whole.unsigned_abs() >> bit & 1;
                    *pulse = *pulse * 2 + range.symbol(&LOW_BIT, 8, own.into()) as i16;
                }
            }
        }
    }
    for ((block, count, _), whole) in blocks.iter_mut().zip(whole) {
        let negative = SIGN[kind][(*count).min(6)];
        for (pulse, whole) in block
            .iter_mut()
            .zip(whole)
            .filter(|(pulse, _)| **pulse != 0)
        {
            if range.symbol(&[negative.wrapping_neg(), 0], 8, usize::from(*whole > 0)) == 0 {
                *pulse = -*pulse;
            }
        }
    }
    for (pulse, own) in pulses.iter_mut().zip(blocks.iter().flat_map(|own| &own.0)) {
        *pulse = *own;
    }
}

/// Finds the level that makes some counts of pulses cheapest.
fn rate_level(kind: usize, counts: impl Iterator<Item = usize> + Clone) -> usize {
    let cost = |level: &usize| {
        let own = cost(&RATE_LEVEL[kind / 4], *level);
        own + counts
            .clone()
            .map(|count| cost(PULSES[*level], count))
            .sum::<f32>()
    };
    let better = |a: &usize, b: &usize| cost(a).total_cmp(&cost(b));
    (0..9).min_by(better).unwrap_or(0)
}

/// Codes where `count` pulses fall in a part of a block: `level` is how often
/// the block was cut in half.
fn split<C: Code>(range: &mut C, level: usize, count: usize, part: &mut [i16]) {
    if count == 0 {
        return;
    }
    if let [pulse] = part {
        *pulse = count as i16;
        return;
    }
    let start = (count - 1) * (count + 2) / 2;
    let (before, after) = part.split_at_mut(part.len() / 2);
    let wanted = match C::WRITES {
        true => before.iter().map(|&pulse| pulse as usize).sum(),
        false => 0,
    };
    let left = range.symbol(&SPLIT[level][start..=start + count], 8, wanted);
    split(range, level + 1, left, before);
    split(range, level + 1, count - left, after);
}
