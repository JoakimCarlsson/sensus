//! The shapes of bands, section 4.3.4 of RFC 6716.

use super::allocation::{Allocation, BIT, Shape};
use super::tables::*;
use super::{BANDS, LONGEST, WIDEST, normalize, pulses, random};
use crate::opus::range::Range;
use std::f32::consts::FRAC_1_SQRT_2;

/// The end of the last band in the longest frame.
const END: usize = EDGES[BANDS] << 3;

/// The spreading that is strong enough to not need sound of other bands.
const STRONGEST: usize = 3;

/// A bit for each block with sound, for each band and channel.
pub type Masks = [[u8; 2]; BANDS];

/// What does not change within a frame.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    /// The bands and channels.
    pub shape: Shape,
    /// How the bits are shared.
    pub allocation: &'a Allocation,
    /// How the resolution of each band changes: more in time if negative.
    pub changes: &'a [i32; BANDS],
    /// Whether there are several short blocks.
    pub transient: bool,
    /// How much pulses are spread.
    pub spread: usize,
    /// The bits of the frame.
    pub bits: i32,
}

/// Returns how many pulses an entry of a list of costs stands for.
pub fn pulses(entry: usize) -> usize {
    if entry < 8 {
        entry
    } else {
        (8 + entry % 8) << (entry / 8 - 1)
    }
}

/// Multiplies two numbers of 16 bits and keeps the high part.
fn product(a: i32, b: i32) -> i32 {
    (16384 + i32::from(a as i16) * i32::from(b as i16)) >> 15
}

/// The cosine of an angle of which 16384 are a right one, in 1/32768.
fn cosine(angle: i32) -> i32 {
    let square = (4096 + angle * angle) >> 13;
    let inner = product(square, 8277 + product(-626, square));
    1 + (32767 - square) + product(square, -7651 + inner)
}

/// The logarithm of the ratio of a sine and a cosine, in 1/2048.
fn log_ratio(sin: i32, cos: i32) -> i32 {
    let log = |x: i32| 32 - x.leading_zeros() as i32;
    let part = |x: i32| {
        let x = x << (15 - log(x));
        product(x, product(x, -2597) + 7932)
    };
    (log(sin) - log(cos)) * 2048 + part(sin) - part(cos)
}

/// Turns pairs of values `stride` apart into their sum and difference.
fn haar(values: &mut [f32], stride: usize) {
    for pair in values.chunks_exact_mut(2 * stride) {
        let (first, second) = pair.split_at_mut(stride);
        for (a, b) in first.iter_mut().zip(second) {
            let (x, y) = (*a * FRAC_1_SQRT_2, *b * FRAC_1_SQRT_2);
            (*a, *b) = (x + y, x - y);
        }
    }
}

/// Returns where the block `n` of `blocks` goes when blocks are put in the order
/// of time.
fn place(n: usize, blocks: usize, sequency: bool) -> usize {
    if sequency {
        usize::from(SEQUENCY[blocks - 2 + n])
    } else {
        n
    }
}

/// Puts the values of each block next to each other.
fn gather(values: &mut [f32], blocks: usize, sequency: bool) {
    let length = values.len() / blocks;
    let mut old = [0.0; WIDEST];
    old[..values.len()].copy_from_slice(values);
    for n in 0..blocks {
        let block = &mut values[place(n, blocks, sequency) * length..][..length];
        for (value, row) in block.iter_mut().zip(old.chunks_exact(blocks)) {
            *value = row[n];
        }
    }
}

/// Undoes [`gather`].
fn scatter(values: &mut [f32], blocks: usize, sequency: bool) {
    let length = values.len() / blocks;
    let mut old = [0.0; WIDEST];
    old[..values.len()].copy_from_slice(values);
    for n in 0..blocks {
        let block = &old[place(n, blocks, sequency) * length..][..length];
        for (value, row) in block.iter().zip(values.chunks_exact_mut(blocks)) {
            row[n] = *value;
        }
    }
}

/// Joins each two bits into one.
fn join(mask: u32) -> u32 {
    (0..8)
        .map(|n| u32::from(mask >> (2 * n) & 3 != 0) << n)
        .sum()
}

/// Doubles each bit.
fn double(mask: u32) -> u32 {
    (0..8).map(|n| ((mask >> n & 1) * 3) << (2 * n)).sum()
}

/// How a part splits into two halves, or both channels into middle and side.
struct Split {
    /// The angle between the halves, from 0 to 16384.
    angle: i32,
    /// Whether the side is negated.
    negated: bool,
    /// How many more bits the second half needs.
    lean: i32,
    /// The gain of the first half.
    first: f32,
    /// The gain of the second half.
    second: f32,
}

impl Split {
    /// Leaves only blocks in `fill` that have a half to fill, out of the lower
    /// `blocks` bits for the first half and as many above for the second.
    fn limit(&self, fill: u32, blocks: usize) -> u32 {
        let half = (1 << blocks) - 1;
        match self.angle {
            0 => fill & half,
            16384 => fill & half << blocks,
            _ => fill,
        }
    }

    /// Returns the bits for both halves.
    fn share(&self, bits: i32, lean: i32) -> (i32, i32) {
        let first = ((bits - lean) / 2).min(bits).max(0);
        (first, bits - first)
    }
}

/// Reads the shapes of one band.
struct Band<'r, 'd, 'a> {
    /// Where to read.
    range: &'r mut Range<'d>,
    /// What all bands have in common.
    frame: Frame<'a>,
    /// The number of the band.
    band: usize,
    /// The bits left.
    left: i32,
    /// The state of the random numbers.
    seed: &'r mut u32,
}

impl Band<'_, '_, '_> {
    /// Reads the sign of a band with one coefficient.
    fn single(&mut self, value: &mut [f32]) {
        let mut negative = false;
        if self.left >= BIT {
            negative = self.range.bits(1) == 1;
            self.left -= BIT;
        }
        value[0] = if negative { -1.0 } else { 1.0 };
    }

    /// Reads how a part splits into two of `width` values and takes the cost
    /// from `bits`.
    fn split(
        &mut self,
        width: usize,
        bits: &mut i32,
        blocks: usize,
        size: i32,
        stereo: bool,
    ) -> Split {
        let cap = LOG_WIDTH[self.band] + size * BIT;
        let width = width as i32;
        let pair = stereo && width == 2;
        let offset = (cap >> 1) - if pair { 16 } else { 4 };
        let freedom = 2 * width - 1 - i32::from(pair);
        let most = (*bits - cap - 4 * BIT)
            .min((*bits + freedom * offset) / freedom)
            .min(8 * BIT);
        let shared = stereo && self.band >= self.frame.allocation.intensity;
        let steps = if most < BIT / 2 || shared {
            1
        } else {
            let fine = [16384, 17866, 19483, 21247, 23170, 25267, 27554, 30048];
            (((fine[(most & 7) as usize] >> (14 - (most >> 3))) + 1) >> 1) << 1
        };
        let before = self.range.used_eighths();
        let (mut angle, mut negated) = (0, false);
        if steps != 1 {
            let count = steps as u32;
            let at = if stereo && width > 2 {
                self.step_angle(count)
            } else if blocks > 1 || stereo {
                self.range.uniform(count + 1)
            } else {
                self.middle_angle(count)
            };
            angle = at as i32 * 16384 / steps;
        } else if stereo && *bits > 2 * BIT && self.left > 2 * BIT {
            negated = self.range.flag(2);
        }
        let cost = self.range.used_eighths() - before;
        *bits -= cost;
        self.left -= cost;
        let (lean, first, second) = match angle {
            0 => (-16384, 32767, 0),
            16384 => (16384, 0, 32767),
            _ => {
                let (first, second) = (cosine(angle), cosine(16384 - angle));
                let lean = product((width - 1) << 7, log_ratio(second, first));
                (lean, first, second)
            }
        };
        Split {
            angle,
            negated,
            lean,
            first: first as f32 / 32768.0,
            second: second as f32 / 32768.0,
        }
    }

    /// Reads an angle of which the lower half is three times as likely.
    fn step_angle(&mut self, steps: u32) -> u32 {
        let half = steps / 2;
        let total = 3 * (half + 1) + half;
        let (place, step) = self.range.place(total);
        let edge = 3 * (half + 1);
        let (angle, low, high) = if place < edge {
            let angle = place / 3;
            (angle, 3 * angle, 3 * angle + 3)
        } else {
            (half + 1 + place - edge, place, place + 1)
        };
        self.range.take(low, high, total, step);
        angle
    }

    /// Reads an angle that is more likely the closer it is to the middle.
    fn middle_angle(&mut self, steps: u32) -> u32 {
        let half = steps / 2;
        let total = (half + 1) * (half + 1);
        let (place, step) = self.range.place(total);
        let root = |x: u32| f64::from(8 * x + 1).sqrt() as u32;
        let (angle, low, size) = if place < half * (half + 1) / 2 {
            let angle = (root(place) - 1) / 2;
            (angle, angle * (angle + 1) / 2, angle + 1)
        } else {
            let angle = (2 * (steps + 1) - root(total - place - 1)) / 2;
            let size = steps + 1 - angle;
            (angle, total - size * (size + 1) / 2, size)
        };
        self.range.take(low, low + size, total, step);
        angle
    }

    /// Reads a part of a band and returns which of its blocks have sound. `low`
    /// is what fills blocks that get no pulses but are set in `fill`.
    #[expect(clippy::too_many_arguments, reason = "each level has its own")]
    fn part(
        &mut self,
        values: &mut [f32],
        mut bits: i32,
        blocks: usize,
        low: Option<&[f32]>,
        size: i32,
        gain: f32,
        mut fill: u32,
    ) -> u32 {
        let start = COST_START[(size + 1) as usize * BANDS + self.band];
        let costs = &COSTS[start.max(0) as usize..];
        let entries = usize::from(costs[0]);
        if size == -1 || bits <= i32::from(costs[entries]) + 12 || values.len() <= 2 {
            return self.leaf(values, bits, blocks, low, costs, gain, fill);
        }
        let half = values.len() / 2;
        let size = size - 1;
        if blocks == 1 {
            fill = fill & 1 | fill << 1;
        }
        let split = self.split(half, &mut bits, blocks, size, false);
        let inner = blocks.div_ceil(2);
        fill = split.limit(fill, inner);
        let mut lean = split.lean;
        if blocks > 1 && split.angle & 0x3fff != 0 {
            if split.angle > 8192 {
                lean -= lean >> (4 - size);
            } else {
                lean = (lean + ((half as i32 * BIT) >> (5 - size))).min(0);
            }
        }
        let (mut first, mut second) = split.share(bits, lean);
        let (values, more) = values.split_at_mut(half);
        let (low, more_low) = low.map(|low| low.split_at(half)).unzip();
        let (gain, more_gain) = (gain * split.first, gain * split.second);
        let (fill, more_fill) = (fill, fill >> inner);
        let before = self.left;
        let shift = blocks >> 1;
        if first >= second {
            let mask = self.part(values, first, inner, low, size, gain, fill);
            let rest = first - (before - self.left);
            if rest > 3 * BIT && split.angle != 0 {
                second += rest - 3 * BIT;
            }
            mask | self.part(more, second, inner, more_low, size, more_gain, more_fill) << shift
        } else {
            let mask =
                self.part(more, second, inner, more_low, size, more_gain, more_fill) << shift;
            let rest = second - (before - self.left);
            if rest > 3 * BIT && split.angle != 16384 {
                first += rest - 3 * BIT;
            }
            mask | self.part(values, first, inner, low, size, gain, fill)
        }
    }

    /// Reads a part that is not split again.
    #[expect(clippy::too_many_arguments, reason = "each part has its own")]
    fn leaf(
        &mut self,
        values: &mut [f32],
        bits: i32,
        blocks: usize,
        low: Option<&[f32]>,
        costs: &[u8],
        gain: f32,
        fill: u32,
    ) -> u32 {
        let cost = |entry: usize| {
            if entry == 0 {
                0
            } else {
                i32::from(costs[entry]) + 1
            }
        };
        let (mut below, mut above) = (0, usize::from(costs[0]));
        for _ in 0..6 {
            let middle = (below + above).div_ceil(2);
            if cost(middle) >= bits {
                above = middle;
            } else {
                below = middle;
            }
        }
        let mut entry = if bits - cost(below) <= cost(above) - bits {
            below
        } else {
            above
        };
        while entry > 0 && self.left < cost(entry) {
            entry -= 1;
        }
        self.left -= cost(entry);
        if entry > 0 {
            let spread = self.frame.spread;
            return pulses::shape(self.range, values, pulses(entry), spread, blocks, gain);
        }
        let all = (1 << blocks) - 1;
        let fill = fill & all;
        if fill == 0 {
            values.fill(0.0);
            return 0;
        }
        let mask = if let Some(low) = low {
            for (value, low) in values.iter_mut().zip(low) {
                let up = random(self.seed) & 0x8000 != 0;
                *value = low + if up { 1.0 / 256.0 } else { -1.0 / 256.0 };
            }
            fill
        } else {
            for value in values.iter_mut() {
                *value = (random(self.seed).cast_signed() >> 20) as f32;
            }
            all
        };
        normalize(values, gain);
        mask
    }

    /// Reads a band of one channel, or of the middle or the side. `low` is sound
    /// of lower bands, `keep` is where to put this for higher bands.
    #[expect(clippy::too_many_arguments, reason = "each channel has its own")]
    fn channel(
        &mut self,
        values: &mut [f32],
        bits: i32,
        mut blocks: usize,
        mut low: Option<&mut [f32]>,
        keep: Option<&mut [f32]>,
        gain: f32,
        mut fill: u32,
    ) -> u32 {
        let width = values.len();
        if width == 1 {
            self.single(values);
            if let Some(keep) = keep {
                keep[0] = values[0];
            }
            return 1;
        }
        let long = blocks == 1;
        let mut change = self.frame.changes[self.band];
        let joined = change.max(0) as usize;
        for n in 0..joined {
            if let Some(low) = &mut low {
                haar(low, 1 << n);
            }
            fill = join(fill);
        }
        blocks >>= joined;
        let mut halved = 0;
        while change < 0 && (width / blocks).is_multiple_of(2) {
            if let Some(low) = &mut low {
                haar(low, blocks);
            }
            fill |= fill << blocks;
            blocks *= 2;
            halved += 1;
            change += 1;
        }
        if let (Some(low), true) = (&mut low, blocks > 1) {
            gather(low, blocks << joined, long);
        }
        let size = self.frame.shape.size as i32;
        let mut mask = self.part(values, bits, blocks, low.as_deref(), size, gain, fill);
        if blocks > 1 {
            scatter(values, blocks << joined, long);
        }
        for _ in 0..halved {
            blocks /= 2;
            mask |= mask >> blocks;
            haar(values, blocks);
        }
        for n in 0..joined {
            mask = double(mask);
            haar(values, 1 << n);
        }
        blocks <<= joined;
        if let Some(keep) = keep {
            let scale = (width as f32).sqrt();
            for (keep, value) in keep.iter_mut().zip(&*values) {
                *keep = value * scale;
            }
        }
        mask & ((1 << blocks) - 1)
    }

    /// Reads a band of two channels that are coded together.
    #[expect(clippy::too_many_arguments, reason = "each band has its own")]
    fn pair(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        mut bits: i32,
        blocks: usize,
        low: Option<&mut [f32]>,
        keep: &mut [f32],
        fill: u32,
    ) -> u32 {
        let width = left.len();
        if width == 1 {
            self.single(left);
            self.single(right);
            keep[0] = left[0];
            return 1;
        }
        let size = self.frame.shape.size as i32;
        let split = self.split(width, &mut bits, blocks, size, true);
        let mask = if width == 2 {
            self.two(left, right, &split, bits, blocks, low, keep, fill)
        } else {
            let fill = split.limit(fill, blocks);
            let (mut first, mut second) = split.share(bits, split.lean);
            let side_fill = fill >> blocks;
            let before = self.left;
            let mask = if first >= second {
                let mask = self.channel(left, first, blocks, low, Some(keep), 1.0, fill);
                let rest = first - (before - self.left);
                if rest > 3 * BIT && split.angle != 0 {
                    second += rest - 3 * BIT;
                }
                mask | self.channel(right, second, blocks, None, None, split.second, side_fill)
            } else {
                let mask = self.channel(right, second, blocks, None, None, split.second, side_fill);
                let rest = second - (before - self.left);
                if rest > 3 * BIT && split.angle != 16384 {
                    first += rest - 3 * BIT;
                }
                mask | self.channel(left, first, blocks, low, Some(keep), 1.0, fill)
            };
            unmix(left, right, split.first);
            mask
        };
        if split.negated {
            for value in right {
                *value = -*value;
            }
        }
        mask
    }

    /// Reads two coefficients of two channels: the side is at a right angle to
    /// the middle, so that its sign is enough.
    #[expect(clippy::too_many_arguments, reason = "takes over from pair")]
    fn two(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        split: &Split,
        mut bits: i32,
        blocks: usize,
        low: Option<&mut [f32]>,
        keep: &mut [f32],
        fill: u32,
    ) -> u32 {
        let mut sign = 1.0;
        if split.angle != 0 && split.angle != 16384 {
            bits -= BIT;
            self.left -= BIT;
            if self.range.bits(1) == 1 {
                sign = -1.0;
            }
        }
        let swapped = split.angle > 8192;
        let (main, other) = if swapped {
            (&mut *right, &mut *left)
        } else {
            (&mut *left, &mut *right)
        };
        let mask = self.channel(main, bits, blocks, low, Some(keep), 1.0, fill);
        other[0] = -sign * main[1];
        other[1] = sign * main[0];
        for (left, right) in left.iter_mut().zip(right) {
            let (middle, side) = (*left * split.first, *right * split.second);
            (*left, *right) = (middle - side, middle + side);
        }
        mask
    }
}

/// Turns middle and side into left and right with the same energy each.
/// `middle` is the gain the middle still needs.
fn unmix(left: &mut [f32], right: &mut [f32], middle: f32) {
    let (mut both, mut side) = (0.0, 0.0);
    for (a, b) in left.iter().zip(&*right) {
        both += a * b;
        side += b * b;
    }
    let sum = middle * middle + side;
    let (low, high) = (sum - 2.0 * middle * both, sum + 2.0 * middle * both);
    if low < 6e-4 || high < 6e-4 {
        right.copy_from_slice(left);
        return;
    }
    let (low, high) = (1.0 / low.sqrt(), 1.0 / high.sqrt());
    for (left, right) in left.iter_mut().zip(right) {
        let middle = *left * middle;
        (*left, *right) = ((middle - *right) * low, (middle + *right) * high);
    }
}

/// Reads the shapes of all bands to the start of `out` for each channel.
pub fn read(
    range: &mut Range,
    frame: Frame,
    seed: &mut u32,
    out: &mut [[f32; LONGEST]; 2],
) -> Masks {
    let Shape {
        start,
        end,
        channels,
        size,
    } = frame.shape;
    let allocation = frame.allocation;
    let blocks = if frame.transient { 1 << size } else { 1 };
    let all = (1 << blocks) - 1;
    let edge = |band: usize| EDGES[band] << size;
    let mut kept = [[0.0; END]; 2];
    let mut masks = Masks::default();
    let mut balance = allocation.balance;
    let mut dual = allocation.dual;
    let mut source = 0;
    let mut deep = true;
    let mut reader = Band {
        range,
        frame,
        band: start,
        left: 0,
        seed,
    };
    for band in start..end {
        let (from, to) = (edge(band), edge(band + 1));
        let width = to - from;
        let used = reader.range.used_eighths();
        if band != start {
            balance -= used;
        }
        reader.band = band;
        reader.left = frame.bits - used - 1;
        let bits = if band < allocation.coded {
            let more = balance / (allocation.coded - band).min(3) as i32;
            (allocation.shape[band] + more)
                .min(reader.left + 1)
                .clamp(0, 16383)
        } else {
            0
        };
        if (from - edge(start) >= width || band == start + 1) && (deep || source == 0) {
            source = band;
        }
        if band == start + 1 {
            let first = from - edge(start);
            for kept in &mut kept {
                kept.copy_within(from + first - width..from, from);
            }
        }
        if dual && band == allocation.intensity {
            dual = false;
            let [left, right] = &mut kept;
            for (left, right) in left[edge(start)..from]
                .iter_mut()
                .zip(&right[edge(start)..])
            {
                *left = 0.5 * (*left + right);
            }
        }
        let change = frame.changes[band];
        let folds = source != 0 && (frame.spread != STRONGEST || blocks > 1 || change < 0);
        let mut fills = [all; 2];
        let mut lows = [[0.0; WIDEST]; 2];
        if folds {
            let low = edge(source).saturating_sub(width).max(edge(start));
            let first = (0..source).rev().find(|&n| edge(n) <= low).unwrap_or(0);
            let last = (source..band)
                .find(|&n| edge(n) >= low + width)
                .unwrap_or(band);
            for (channel, fill) in fills.iter_mut().enumerate() {
                *fill = masks[first..last]
                    .iter()
                    .fold(0, |fill, mask| fill | u32::from(mask[channel]));
            }
            for (low_values, kept) in lows.iter_mut().zip(&kept) {
                low_values[..width].copy_from_slice(&kept[low..low + width]);
            }
        }
        let [low, more_low] = &mut lows;
        let low = folds.then_some(&mut low[..width]);
        let [left, right] = &mut *out;
        let (left, right) = (&mut left[from..to], &mut right[from..to]);
        let [keep, more_keep] = &mut kept;
        let keep = &mut keep[from..to];
        let found = if dual {
            let more_low = folds.then_some(&mut more_low[..width]);
            let more_keep = &mut more_keep[from..to];
            [
                reader.channel(left, bits / 2, blocks, low, Some(keep), 1.0, fills[0]),
                reader.channel(
                    right,
                    bits / 2,
                    blocks,
                    more_low,
                    Some(more_keep),
                    1.0,
                    fills[1],
                ),
            ]
        } else if channels == 2 {
            let fill = fills[0] | fills[1];
            [reader.pair(left, right, bits, blocks, low, keep, fill); 2]
        } else {
            [reader.channel(left, bits, blocks, low, Some(keep), 1.0, fills[0]); 2]
        };
        masks[band] = found.map(|mask| mask as u8);
        balance += allocation.shape[band] + used;
        deep = bits > (width as i32) * BIT;
    }
    masks
}
