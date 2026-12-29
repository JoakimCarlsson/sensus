//! Vectors made of a number of unit pulses, sections 4.3.4.2 and 4.3.4.3 of
//! RFC 6716.

use super::WIDEST;
use crate::opus::range::Code;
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

/// Returns the number of a vector of `pulses` pulses.
fn number(vector: &[i32], pulses: usize) -> u32 {
    let counts = &*COUNTS;
    let mut index = 0;
    let mut left = pulses;
    for (value, rest) in vector.iter().zip((1..=vector.len()).rev()) {
        if *value < 0 {
            index += count(counts, rest, left + 1);
        }
        left -= value.unsigned_abs() as usize;
        index += count(counts, rest, left);
    }
    index
}

/// Finds the vector of `pulses` pulses that is closest to the direction of some
/// values.
fn search(values: &[f32], vector: &mut [i32], pulses: usize) {
    let mut sizes = [0.0; WIDEST];
    let sizes = &mut sizes[..values.len()];
    for (size, value) in sizes.iter_mut().zip(values) {
        *size = value.abs();
    }
    let sum: f32 = sizes.iter().sum();
    let mut left = pulses;
    let (mut product, mut energy) = (0.0, 0.0);
    vector.fill(0);
    if !(sum > 1e-15 && sum < 1e15) {
        sizes.fill(0.0);
        sizes[0] = 1.0;
    } else if pulses > values.len() / 2 {
        let scale = (pulses as f32 + 0.8) / sum;
        for (pulse, size) in vector.iter_mut().zip(&*sizes) {
            *pulse = ((scale * size) as i32).min(left as i32);
            left -= *pulse as usize;
            product += *pulse as f32 * size;
            energy += (*pulse * *pulse) as f32;
        }
    }
    let mut twice = [0.0; WIDEST];
    let twice = &mut twice[..values.len()];
    for (twice, pulse) in twice.iter_mut().zip(&*vector) {
        *twice = 2.0 * *pulse as f32;
    }
    for _ in 0..left {
        energy += 1.0;
        let mut scores = [0.0; WIDEST];
        let scores = &mut scores[..values.len()];
        for ((score, size), twice) in scores.iter_mut().zip(&*sizes).zip(&*twice) {
            let sum = product + size;
            *score = sum * sum / (energy + twice);
        }
        let (mut place, mut best) = (0, -1.0);
        for (n, &score) in scores.iter().enumerate() {
            if score > best {
                (place, best) = (n, score);
            }
        }
        product += sizes[place];
        energy += twice[place];
        twice[place] += 2.0;
        vector[place] += 1;
    }
    for (pulse, value) in vector.iter_mut().zip(values) {
        if *value < 0.0 {
            *pulse = -*pulse;
        }
    }
}

/// Codes a vector of `pulses` pulses and returns the sum of its squares.
fn code<C: Code>(range: &mut C, vector: &mut [i32], pulses: usize) -> f32 {
    let counts = &*COUNTS;
    let dimensions = vector.len();
    let total =
        count(counts, dimensions, pulses).saturating_add(count(counts, dimensions, pulses + 1));
    if C::WRITES {
        range.uniform(total, number(vector, pulses));
        return vector.iter().map(|pulse| pulse * pulse).sum::<i32>() as f32;
    }
    let mut index = range.uniform(total, 0);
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

/// Spreads few pulses over their blocks, so that they do not sound like tones, or
/// undoes that.
fn spread(values: &mut [f32], blocks: usize, pulses: usize, spread: usize, undoes: bool) {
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
        if undoes {
            turn(block, 1, cos, -sin);
        }
        if stride > 0 {
            turn(block, stride, sin, if undoes { -cos } else { cos });
        }
        if !undoes {
            turn(block, 1, cos, sin);
        }
    }
}

/// Codes the shape of a band whose energy is the square of `gain`, and returns
/// a bit for each of its blocks that has pulses. What writes takes the shape from
/// `values`, which become what is read.
pub fn shape<C: Code>(
    range: &mut C,
    values: &mut [f32],
    pulses: usize,
    spreading: usize,
    blocks: usize,
    gain: f32,
) -> u32 {
    let mut vector = [0; WIDEST];
    let vector = &mut vector[..values.len()];
    if C::WRITES {
        spread(values, blocks, pulses, spreading, true);
        search(values, vector, pulses);
    }
    let scale = gain / code(range, vector, pulses).sqrt();
    for (value, &pulses) in values.iter_mut().zip(&*vector) {
        *value = pulses as f32 * scale;
    }
    spread(values, blocks, pulses, spreading, false);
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
