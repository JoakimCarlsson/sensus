//! Vectors made of a number of unit pulses, sections 4.3.4.2 and 4.3.4.3 of
//! RFC 6716.

use super::WIDEST;
use crate::opus::range::Range;
use std::f32::consts::FRAC_PI_4;
use std::sync::LazyLock;

/// The most dimensions or pulses of a vector, plus two.
const MOST: usize = WIDEST + 2;

/// Where both dimensions and pulses are at least this many, numbers of vectors
/// no longer fit in 32 bits, so that no frame asks for them.
const LEAST: usize = 15;

/// How many vectors there are with the first index as dimensions and fewer
/// pulses than the second one, but for a negative first dimension. It is the
/// same with the indices swapped, so that only small first ones are kept.
static COUNTS: LazyLock<[[u32; MOST]; LEAST]> = LazyLock::new(|| {
    let mut counts = [[0u32; MOST]; LEAST];
    counts[0][0] = 1;
    for a in 1..LEAST {
        for b in 1..MOST {
            counts[a][b] = counts[a - 1][b]
                .saturating_add(counts[a][b - 1])
                .saturating_add(counts[a - 1][b - 1]);
        }
    }
    counts
});

/// Looks up a number of vectors.
#[inline(always)]
fn count(counts: &[[u32; MOST]; LEAST], a: usize, b: usize) -> u32 {
    let (small, large) = (a.min(b), a.max(b));
    counts
        .get(small)
        .map_or(u32::MAX, |row| row[large.min(MOST - 1)])
}

/// Reads a vector of `pulses` pulses and returns the sum of its squares.
fn read(range: &mut Range, vector: &mut [i32], pulses: usize) -> f32 {
    let counts = &*COUNTS;
    let dimensions = vector.len();
    let total =
        count(counts, dimensions, pulses).saturating_add(count(counts, dimensions, pulses + 1));
    let mut index = range.uniform(total);
    let mut left = pulses;
    let mut energy = 0;
    for (value, rest) in vector.iter_mut().zip((1..=dimensions).rev()) {
        let positive = count(counts, rest, left + 1);
        let negative = index >= positive;
        if negative {
            index -= positive;
        }
        let before = left;
        let mut below = count(counts, rest, left);
        while below > index {
            left -= 1;
            below = count(counts, rest, left);
        }
        index -= below;
        let size = (before - left) as i32;
        *value = if negative { -size } else { size };
        energy += size * size;
    }
    energy as f32
}

/// Turns pairs of values `stride` apart, going up and down again.
fn turn(values: &mut [f32], stride: usize, cos: f32, sin: f32) {
    let pairs = values.len().saturating_sub(stride);
    for n in (0..pairs).chain((0..pairs.saturating_sub(stride)).rev()) {
        let (a, b) = (values[n], values[n + stride]);
        values[n] = cos * a - sin * b;
        values[n + stride] = cos * b + sin * a;
    }
}

/// Spreads few pulses over their blocks, so that they do not sound like tones.
fn spread(values: &mut [f32], blocks: usize, pulses: usize, spread: usize) {
    let length = values.len();
    if spread == 0 || 2 * pulses >= length {
        return;
    }
    let factor = [15, 10, 5][spread - 1];
    let gain = length as f32 / (length + factor * pulses) as f32;
    let (sin, cos) = (FRAC_PI_4 * gain * gain).sin_cos();
    let mut stride = 0;
    if length >= 8 * blocks {
        stride = 1;
        while (stride * stride + stride) * blocks + (blocks >> 2) < length {
            stride += 1;
        }
    }
    for block in values.chunks_exact_mut(length / blocks) {
        if stride > 0 {
            turn(block, stride, sin, cos);
        }
        turn(block, 1, cos, sin);
    }
}

/// Reads the shape of a band whose energy is the square of `gain`, and returns
/// a bit for each of its blocks that has pulses.
pub fn shape(
    range: &mut Range,
    values: &mut [f32],
    pulses: usize,
    spreading: usize,
    blocks: usize,
    gain: f32,
) -> u32 {
    let mut vector = [0; WIDEST];
    let vector = &mut vector[..values.len()];
    let scale = gain / read(range, vector, pulses).sqrt();
    for (value, &pulses) in values.iter_mut().zip(&*vector) {
        *value = pulses as f32 * scale;
    }
    spread(values, blocks, pulses, spreading);
    if blocks == 1 {
        return 1;
    }
    let mut mask = 0;
    for (n, block) in vector.chunks_exact(values.len() / blocks).enumerate() {
        mask |= u32::from(block.iter().any(|&pulses| pulses != 0)) << n;
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opus::celt::BANDS;
    use crate::opus::celt::bands::pulses;
    use crate::opus::celt::tables::{COST_START, COSTS, EDGES};

    /// Every vector a frame can ask for has a number of 32 bits.
    #[test]
    fn numbers_fit() {
        for (n, &start) in COST_START.iter().enumerate() {
            let (size, band) = (n / BANDS, n % BANDS);
            let width = ((EDGES[band + 1] - EDGES[band]) << size) / 2;
            if start < 0 || width < 2 {
                continue;
            }
            let most = pulses(usize::from(COSTS[start as usize]));
            let total =
                u64::from(count(&COUNTS, width, most)) + u64::from(count(&COUNTS, width, most + 1));
            assert!(total < u64::from(u32::MAX), "{width} {most}");
        }
    }
}
