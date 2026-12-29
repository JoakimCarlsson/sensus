//! The filter banks: from lines to subbands and from subbands to samples.

use super::tables::WINDOW;
use std::f64::consts::PI;
use std::ops::Range;
use std::sync::LazyLock;

/// One sample of each subband.
pub type Slot = [f32; 32];

/// How many slots back the synthesis looks.
const BACK: usize = 15;

/// The numbers that the filter banks multiply with.
struct Factors {
    /// The cosine transform of the fourth kind of 18 lines.
    long: [[f32; 18]; 18],
    /// The one of 6 lines.
    short: [[f32; 6]; 6],
    /// The windows of the four kinds of blocks, of which that of short blocks
    /// has 12 numbers.
    windows: [[f32; 36]; 4],
    /// The even outputs of the cosine transform of the second kind of 32
    /// subbands, by input.
    even: [[f32; 16]; 16],
    /// The odd outputs.
    odd: [[f32; 16]; 16],
    /// The window of the synthesis.
    window: [[f32; 32]; 16],
}

/// The factors, once they are needed.
static FACTORS: LazyLock<Factors> = LazyLock::new(Factors::new);

/// Returns the cosine transform of the fourth kind of some lines.
fn cosines<const SIZE: usize>() -> [[f32; SIZE]; SIZE] {
    let middle = |at| at as f64 + 0.5;
    let factor = |n, k| (PI / SIZE as f64 * middle(n) * middle(k)).cos() as f32;
    std::array::from_fn(|n| std::array::from_fn(|k| factor(n, k)))
}

impl Factors {
    /// Computes them.
    fn new() -> Self {
        let sine = |at: usize, size: f64| (PI / size * (at as f64 + 0.5)).sin() as f32;
        let start = |at: usize| match at {
            0..18 => sine(at, 36.0),
            18..24 => 1.0,
            24..30 => sine(at - 18, 12.0),
            _ => 0.0,
        };
        let second = |out: usize, k: usize| (PI / 64.0 * (out * (2 * k + 1)) as f64).cos() as f32;
        let window = |at: usize| match at {
            0..=256 => WINDOW[at],
            _ if at.is_multiple_of(64) => WINDOW[512 - at],
            _ => -WINDOW[512 - at],
        };
        Self {
            long: cosines(),
            short: cosines(),
            windows: [
                std::array::from_fn(|at| sine(at, 36.0)),
                std::array::from_fn(start),
                std::array::from_fn(|at| if at < 12 { sine(at, 12.0) } else { 0.0 }),
                std::array::from_fn(|at| start(35 - at)),
            ],
            even: std::array::from_fn(|k| std::array::from_fn(|out| second(2 * out, k))),
            odd: std::array::from_fn(|k| std::array::from_fn(|out| second(2 * out + 1, k))),
            window: std::array::from_fn(|row| {
                std::array::from_fn(|at| window(32 * row + at) as f32 / 65536.0)
            }),
        }
    }
}

/// Transforms every `SIZE` lines of some subbands and spreads them over twice as
/// many slots, times a window. `line` gives the place of a line in its subband.
#[inline(always)]
fn spread<const SIZE: usize>(
    lines: &[f32; 576],
    line: impl Fn(usize) -> usize,
    (cosines, window): (&[[f32; SIZE]; SIZE], &[f32; 36]),
    subbands: Range<usize>,
    block: &mut [Slot],
) {
    if subbands.is_empty() {
        return;
    }
    let mut turned = [[0.0; 32]; SIZE];
    for (k, row) in turned.iter_mut().enumerate() {
        for subband in subbands.clone() {
            row[subband] = lines[18 * subband + line(k)];
        }
    }
    for (n, factors) in cosines.iter().enumerate() {
        let mut sum = [0.0; 32];
        for k in 0..SIZE {
            add(&mut sum, &turned[k], factors[k]);
        }
        let half = SIZE / 2;
        let places = if n < half {
            [(half + SIZE - 1 - n, -1.0), (half + SIZE + n, -1.0)]
        } else {
            [(n - half, 1.0), (half + SIZE - 1 - n, -1.0)]
        };
        for (place, sign) in places {
            add(&mut block[place], &sum, sign * window[place]);
        }
    }
}

/// Adds numbers times a factor to others.
#[inline(always)]
fn add<const SIZE: usize>(to: &mut [f32; SIZE], from: &[f32; SIZE], factor: f32) {
    for at in 0..SIZE {
        to[at] += factor * from[at];
    }
}

/// Turns the lines of a granule into 18 slots. `kind` is the one of its blocks;
/// if they are `mixed` the first two subbands have plain long ones. Subbands from
/// `limit` on have no lines. `past` is what the granule before left over.
pub fn blend(
    lines: &[f32; 576],
    kind: (usize, bool),
    limit: usize,
    past: &mut [Slot; 18],
    slots: &mut [Slot],
) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        unsafe { blend_wide(lines, kind, limit, past, slots) };
        return;
    }
    blend_any(lines, kind, limit, past, slots);
}

/// Does what [`blend`] does with the wide registers of AVX2, to the same bits.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn blend_wide(
    lines: &[f32; 576],
    kind: (usize, bool),
    limit: usize,
    past: &mut [Slot; 18],
    slots: &mut [Slot],
) {
    blend_any(lines, kind, limit, past, slots);
}

/// Does what [`blend`] does with the registers there are.
#[inline(always)]
fn blend_any(
    lines: &[f32; 576],
    (kind, mixed): (usize, bool),
    limit: usize,
    past: &mut [Slot; 18],
    slots: &mut [Slot],
) {
    let factors = &*FACTORS;
    let mut block = [[0.0; 32]; 36];
    let plain = if mixed { limit.min(2) } else { 0 };
    let long = (&factors.long, &factors.windows[0]);
    spread(lines, |k| k, long, 0..plain, &mut block);
    if kind == 2 {
        for window in 0..3 {
            let short = (&factors.short, &factors.windows[2]);
            let part = &mut block[6 + 6 * window..];
            spread(lines, |k| 3 * k + window, short, plain..limit, part);
        }
    } else {
        let long = (&factors.long, &factors.windows[kind]);
        spread(lines, |k| k, long, plain..limit, &mut block);
    }
    let (now, later) = block.split_at(18);
    for (at, slot) in slots.iter_mut().enumerate() {
        for subband in 0..32 {
            slot[subband] = now[at][subband] + past[at][subband];
        }
        if at % 2 == 1 {
            for pair in slot.as_chunks_mut::<2>().0 {
                pair[1] = -pair[1];
            }
        }
    }
    past.copy_from_slice(later);
}

/// The synthesis of a channel from its subbands.
pub struct Bank {
    /// The turned slots, of which the last are kept.
    past: Vec<[f32; 64]>,
}

impl Bank {
    /// Starts with silence.
    pub fn new() -> Self {
        Self {
            past: vec![[0.0; 64]; BACK],
        }
    }

    /// Adds the 32 samples of each slot to `out`.
    pub fn run(&mut self, slots: &[Slot], out: &mut Vec<f32>) {
        let factors = &*FACTORS;
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            unsafe { synthesize_wide(&mut self.past, slots, factors, out) };
            return;
        }
        synthesize(&mut self.past, slots, factors, out);
    }
}

/// Runs a [`Bank`] with the wide registers of AVX2, to the same bits.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn synthesize_wide(
    past: &mut Vec<[f32; 64]>,
    slots: &[Slot],
    factors: &Factors,
    out: &mut Vec<f32>,
) {
    synthesize(past, slots, factors, out);
}

/// Runs a [`Bank`] with the registers there are.
#[inline(always)]
fn synthesize(past: &mut Vec<[f32; 64]>, slots: &[Slot], factors: &Factors, out: &mut Vec<f32>) {
    for slot in slots {
        past.push(turn(slot, factors));
    }
    for last in BACK..past.len() {
        let mut sum = [0.0; 32];
        for row in 0..8 {
            let now = &past[last - 2 * row];
            let before = &past[last - 2 * row - 1];
            let (first, second) = (&factors.window[2 * row], &factors.window[2 * row + 1]);
            for at in 0..32 {
                sum[at] += now[at] * first[at] + before[32 + at] * second[at];
            }
        }
        out.extend_from_slice(&sum);
    }
    past.drain(..slots.len());
}

/// Turns a slot into the 64 values that the window is laid over.
#[inline(always)]
fn turn(slot: &Slot, factors: &Factors) -> [f32; 64] {
    let mut even = [0.0; 16];
    let mut odd = [0.0; 16];
    for k in 0..16 {
        let (sum, difference) = (slot[k] + slot[31 - k], slot[k] - slot[31 - k]);
        add(&mut even, &factors.even[k], sum);
        add(&mut odd, &factors.odd[k], difference);
    }
    let mut all = [0.0; 32];
    for at in 0..16 {
        all[2 * at] = even[at];
        all[2 * at + 1] = odd[at];
    }
    let mut turned = [0.0; 64];
    turned[..16].copy_from_slice(&all[16..]);
    for at in 0..32 {
        turned[48 - at] = -all[at];
    }
    for at in 1..16 {
        turned[48 + at] = -all[at];
    }
    turned
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Slots become the samples that the formulas of the standard give.
    #[test]
    fn synthesis() {
        let slots: Vec<Slot> = (0..40)
            .map(|slot| std::array::from_fn(|k| ((slot * 32 + k) as f32 * 1.7).sin()))
            .collect();
        let mut out = Vec::new();
        let mut bank = Bank::new();
        bank.run(&slots[..18], &mut out);
        bank.run(&slots[18..], &mut out);
        assert_eq!(out.len(), 1280);
        let value = |slot: usize, at: usize| -> f64 {
            let turn = |k| (PI / 64.0 * ((16 + at) * (2 * k + 1)) as f64).cos();
            (0..32).map(|k| f64::from(slots[slot][k]) * turn(k)).sum()
        };
        for slot in [15, 20, 39] {
            for at in [0, 1, 16, 17, 31] {
                let sum: f64 = (0..16)
                    .map(|row| {
                        let place = at + 32 * (row % 2);
                        value(slot - row, place) * f64::from(FACTORS.window[row][at])
                    })
                    .sum();
                let sample = f64::from(out[slot * 32 + at]);
                assert!((sum - sample).abs() < 1e-5, "{slot} {at}: {sum} {sample}");
            }
        }
    }
}
