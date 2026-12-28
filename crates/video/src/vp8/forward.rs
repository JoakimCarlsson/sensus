//! Turns what blocks of VP8 differ from their prediction into frequencies and
//! makes these multiples of steps.

use super::blocks::ORDER;
use super::motion::Source;
use crate::wide;

/// The most a coefficient is counted.
const MOST: i32 = 2047;

/// Turns four rows of numbers, each column by itself.
#[inline(always)]
fn turn<const COUNT: usize>(own: [[i32; COUNT]; 4]) -> [[i32; COUNT]; 4] {
    let mut out = [[0; COUNT]; 4];
    for at in 0..COUNT {
        let (outer, inner) = (own[0][at] + own[3][at], own[1][at] + own[2][at]);
        let (near, far) = (own[1][at] - own[2][at], own[0][at] - own[3][at]);
        out[0][at] = (outer + inner) * 4096;
        out[1][at] = near * 2217 + far * 5352;
        out[2][at] = (outer - inner) * 4096;
        out[3][at] = far * 2217 - near * 5352;
    }
    out
}

/// Works out the frequencies of so many small blocks beside each other.
/// `COUNT` is how many samples there are in a row of all.
#[inline(always)]
fn small_blocks<const COUNT: usize>(
    own: Source<'_, u8>,
    guess: Source<'_, u8>,
    out: &mut [[i16; 16]],
) {
    let mut rows = [[0i32; COUNT]; 4];
    for (y, row) in rows.iter_mut().enumerate() {
        let a = &own.samples[own.at + y * own.stride..][..COUNT];
        let b = &guess.samples[guess.at + y * guess.stride..][..COUNT];
        for ((place, a), b) in row.iter_mut().zip(a).zip(b) {
            *place = i32::from(*a) - i32::from(*b);
        }
    }
    let middle = turn(rows);
    let mut turned = [[0i32; COUNT]; 4];
    for (y, row) in middle.iter().enumerate() {
        for (at, value) in row.iter().enumerate() {
            turned[at % 4][at / 4 * 4 + y] = (value + 256) >> 9;
        }
    }
    let last = turn(turned);
    for (x, row) in last.iter().enumerate() {
        for (at, value) in row.iter().enumerate() {
            out[at / 4][at % 4 * 4 + x] = ((value + (1 << 15)) >> 16) as i16;
        }
    }
}

/// Works out the frequencies of what a square of 16, 8 or 4 samples on a side
/// differs from its prediction, block by block.
pub(super) fn forward(
    own: Source<'_, u8>,
    guess: Source<'_, u8>,
    side: usize,
    out: &mut [[i16; 16]],
) {
    wide(
        #[inline(always)]
        || {
            let count = side / 4;
            for (row, out) in out.chunks_exact_mut(count).take(count).enumerate() {
                let down = |from: Source<'_, u8>| from.at + row * 4 * from.stride;
                let own = Source {
                    at: down(own),
                    ..own
                };
                let guess = Source {
                    at: down(guess),
                    ..guess
                };
                match side {
                    16 => small_blocks::<16>(own, guess, out),
                    8 => small_blocks::<8>(own, guess, out),
                    _ => small_blocks::<4>(own, guess, out),
                }
            }
        },
    );
}

/// Returns the frequencies of the means of small blocks.
pub(super) fn gather(own: &[[i16; 16]]) -> [i16; 16] {
    let mut middle = [0i32; 16];
    for row in 0..4 {
        let [a, b, c, d]: [i32; 4] = std::array::from_fn(|at| own[row * 4 + at][0].into());
        let (even, odd) = (a + c, b + d);
        let (near, far) = (b - d, a - c);
        middle[row * 4] = even + odd;
        middle[row * 4 + 1] = far + near;
        middle[row * 4 + 2] = far - near;
        middle[row * 4 + 3] = even - odd;
    }
    let mut out = [0; 16];
    for x in 0..4 {
        let (even, odd) = (middle[x] + middle[x + 8], middle[x + 4] + middle[x + 12]);
        let (near, far) = (middle[x + 4] - middle[x + 12], middle[x] - middle[x + 8]);
        let round = |value: i32| ((value + 1) >> 1) as i16;
        out[x] = round(even + odd);
        out[x + 4] = round(far + near);
        out[x + 8] = round(far - near);
        out[x + 12] = round(even - odd);
    }
    out
}

/// How coefficients become multiples of a step.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Rounding {
    /// The steps, for the mean and for all others.
    steps: [i32; 2],
    /// 65536 divided by them, rounded up.
    parts: [i32; 2],
    /// What is added before they are cut.
    more: [i32; 2],
}

impl Rounding {
    /// Makes one that rounds up from a share out of 64 on.
    pub fn new(steps: [i32; 2], share: i32) -> Rounding {
        Rounding {
            steps,
            parts: steps.map(|step| (65535 + step) / step),
            more: [
                steps[0] * (64 - share.min(36)) / 64,
                steps[1] * (64 - share) / 64,
            ],
        }
    }

    /// Makes coefficients multiples of the steps from one on. Leaves what a
    /// reader gets and returns the multiples in the order they are written, with
    /// how many there are up to the last that is not zero.
    #[inline]
    pub fn round(&self, own: &mut [i16; 16], first: usize) -> ([i16; 16], usize) {
        let mut counts = [0i16; 16];
        let from = |values: [i32; 2]| {
            let mut all = [values[1]; 16];
            all[0] = values[0];
            all
        };
        let (steps, parts, more) = (from(self.steps), from(self.parts), from(self.more));
        let mut any = 0;
        for at in 0..16 {
            let value = i32::from(own[at]);
            let count = (((value.abs() + more[at]) * parts[at]) >> 16).min(MOST);
            let count = if value < 0 { -count } else { count };
            counts[at] = count as i16;
            own[at] = (count * steps[at]) as i16;
            any |= if at >= first { count } else { 0 };
        }
        let mut out = [0; 16];
        if any == 0 {
            return (out, 0);
        }
        let mut end = 0;
        for at in first..16 {
            out[at] = counts[usize::from(ORDER[at])];
            if out[at] != 0 {
                end = at + 1;
            }
        }
        (out, end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8::blocks::{add, spread};

    /// Frequencies that are not rounded lead back to the samples.
    #[test]
    fn back() {
        let own: Vec<u8> = (0..256u32).map(|at| (at * 7919 % 251) as u8).collect();
        let mut guess: Vec<u8> = (0..256u32).map(|at| (at * 104_729 % 241) as u8).collect();
        let from = |samples| Source {
            samples,
            at: 0,
            stride: 16,
        };
        let mut blocks = [[0; 16]; 16];
        forward(from(&own), from(&guess), 16, &mut blocks);
        let means = gather(&blocks);
        for (own, mean) in blocks.iter().zip(spread(&means)) {
            assert!(own[0].abs_diff(mean) <= 2);
        }
        for (at, block) in blocks.iter().enumerate() {
            add(&mut guess, 16, at / 4 * 64 + at % 4 * 4, block);
        }
        let far = own.iter().zip(&guess).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(far <= Some(1));
    }
}
