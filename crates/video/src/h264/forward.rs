//! Turns differences of samples into levels, and levels back into samples.

use super::sets::{small_kind, wide_kind};
use super::tables::{REQUANTIZERS, ZIGZAG, ZIGZAG_WIDE};

/// What the frequencies of a block of eight by eight are multiplied with, by the
/// remainder of the quantizer and the kind of place.
const WIDE_FACTORS: [[i32; 6]; 6] = [
    [13107, 11428, 20972, 12222, 16777, 15481],
    [11916, 10826, 19174, 11058, 14980, 14290],
    [10082, 8943, 15978, 9675, 12710, 11985],
    [9362, 8228, 14913, 8931, 11984, 11259],
    [8192, 7346, 13159, 7740, 10486, 9777],
    [7282, 6428, 11570, 6830, 9118, 8640],
];

/// The largest level that is written.
const MOST_LEVEL: i32 = 2000;

/// Returns a level for a frequency: `(|value| * factor + rounding) >> shift`
/// with the sign of the value.
#[inline(always)]
fn level(value: i32, factor: i32, rounding: i64, shift: u32) -> i16 {
    let size = (i64::from(value.unsigned_abs()) * i64::from(factor) + rounding) >> shift;
    let size = size.min(i64::from(MOST_LEVEL)) as i16;
    if value < 0 { -size } else { size }
}

/// Returns how much is added before the shift: a third of a step within pictures
/// and a sixth between them.
#[inline(always)]
fn rounding(shift: u32, is_intra: bool) -> i64 {
    (1i64 << shift) / if is_intra { 3 } else { 6 }
}

/// Returns the levels of the frequencies of a block of four by four in the order
/// they are scanned. Without `has_first` the first one is left out.
#[inline(always)]
pub(super) fn quantize(
    frequencies: &[i32; 16],
    quantizer: usize,
    is_intra: bool,
    has_first: bool,
) -> [i16; 16] {
    let shift = 15 + quantizer as u32 / 6;
    let rounding = rounding(shift, is_intra);
    let factors = &REQUANTIZERS[quantizer % 6];
    let mut out = [0; 16];
    for (out, &place) in out.iter_mut().zip(&ZIGZAG).skip(usize::from(!has_first)) {
        let place = usize::from(place);
        *out = level(
            frequencies[place],
            factors[small_kind(place)],
            rounding,
            shift,
        );
    }
    out
}

/// Returns the levels of the frequencies of a block of eight by eight in the
/// order they are scanned.
#[inline(always)]
pub(super) fn quantize_wide(
    frequencies: &[i32; 64],
    quantizer: usize,
    is_intra: bool,
) -> [i16; 64] {
    let shift = 16 + quantizer as u32 / 6;
    let rounding = rounding(shift, is_intra);
    let factors = &WIDE_FACTORS[quantizer % 6];
    let mut out = [0; 64];
    for (out, &place) in out.iter_mut().zip(&ZIGZAG_WIDE) {
        let place = usize::from(place);
        *out = level(
            frequencies[place],
            factors[wide_kind(place)],
            rounding,
            shift,
        );
    }
    out
}

/// Returns the level of an average that was transformed with those of the other
/// blocks, `value`.
#[inline(always)]
pub(super) fn quantize_average(value: i32, quantizer: usize, is_intra: bool) -> i16 {
    let shift = 16 + quantizer as u32 / 6;
    let factor = REQUANTIZERS[quantizer % 6][0];
    level(value, factor, rounding(shift, is_intra), shift)
}

/// Returns the levels of a block of four by four, given in the order they are
/// scanned, as the decoder transforms them.
#[inline(always)]
pub(super) fn scaled(levels: &[i16; 16], scale: &[i32; 16]) -> [i16; 16] {
    let mut out = [0; 16];
    for (&level, &place) in levels.iter().zip(&ZIGZAG) {
        let place = usize::from(place);
        out[place] = (i32::from(level).wrapping_mul(scale[place]).wrapping_add(8) >> 4) as i16;
    }
    out
}

/// Returns the levels of a block of eight by eight, given in the order they are
/// scanned, as the decoder transforms them.
#[inline(always)]
pub(super) fn scaled_wide(levels: &[i16; 64], scale: &[i32; 64]) -> [i16; 64] {
    let mut out = [0; 64];
    for (&level, &place) in levels.iter().zip(&ZIGZAG_WIDE) {
        let place = usize::from(place);
        out[place] = (i32::from(level).wrapping_mul(scale[place]).wrapping_add(32) >> 6) as i16;
    }
    out
}

/// Turns eight differences into frequencies.
#[inline(always)]
fn turn_eight(s: [i32; 8]) -> [i32; 8] {
    let (a0, a1, a2, a3) = (s[0] + s[7], s[1] + s[6], s[2] + s[5], s[3] + s[4]);
    let (a4, a5, a6, a7) = (s[0] - s[7], s[1] - s[6], s[2] - s[5], s[3] - s[4]);
    let (b0, b1, b2, b3) = (a0 + a3, a1 + a2, a0 - a3, a1 - a2);
    let b4 = a5 + a6 + ((a4 >> 1) + a4);
    let b5 = a4 - a7 - ((a6 >> 1) + a6);
    let b6 = a4 + a7 - ((a5 >> 1) + a5);
    let b7 = a5 - a6 + ((a7 >> 1) + a7);
    [
        b0 + b1,
        b4 + (b7 >> 2),
        b2 + (b3 >> 1),
        b5 + (b6 >> 2),
        b0 - b1,
        b6 - (b5 >> 2),
        (b2 >> 1) - b3,
        (b4 >> 2) - b7,
    ]
}

/// Turns the differences of a block of eight by eight into frequencies.
#[inline(always)]
pub(super) fn forward_wide(mut block: [i32; 64]) -> [i32; 64] {
    for row in block.as_chunks_mut::<8>().0 {
        *row = turn_eight(*row);
    }
    for x in 0..8 {
        let column = turn_eight(std::array::from_fn(|y| block[y * 8 + x]));
        for (y, value) in column.into_iter().enumerate() {
            block[y * 8 + x] = value;
        }
    }
    block
}

/// Tells how much the levels of a block are worth that are all at most one: few
/// when they are far apart. A larger one is worth keeping in any case.
#[inline(always)]
pub(super) fn worth(levels: &[i16]) -> u32 {
    /// What a level of one is worth that follows so many zeros.
    const RUNS: [u32; 6] = [3, 2, 2, 1, 1, 1];
    let width = levels.len() / 16;
    let (mut sum, mut run) = (0, 0);
    for &level in levels {
        match level.unsigned_abs() {
            0 => run += 1,
            1 => {
                sum += RUNS.get(run / width.max(1)).copied().unwrap_or(0);
                run = 0;
            }
            _ => return 100,
        }
    }
    sum
}
