//! The transforms of VP9 and AV1 that lead to coefficients, the inverses of
//! those of the decoders up to a factor.

use crate::vp9::{SINE_COLUMNS, SINE_ROWS};
use crate::wide;
use std::f64::consts::PI;
use std::sync::LazyLock;

/// Returns the rows of a transform of `side` numbers, all of length 1: the
/// cosine transform or the sine one, which is of type VII for 4 numbers and of
/// type IV for more.
fn basis(side: usize, is_sine: bool) -> Vec<f32> {
    let count = side as f64;
    let value = |at: usize| {
        let (k, n) = ((at / side) as f64, (at % side) as f64);
        match (is_sine, side) {
            (false, _) if at < side => (1.0 / count).sqrt(),
            (false, _) => (2.0 / count).sqrt() * (PI * (2.0 * n + 1.0) * k / (2.0 * count)).cos(),
            (true, 4) => 2.0 / 3.0 * (PI * (n + 1.0) * (2.0 * k + 1.0) / 9.0).sin(),
            (true, _) => {
                let turn = PI * (2.0 * n + 1.0) * (2.0 * k + 1.0) / (4.0 * count);
                (2.0 / count).sqrt() * turn.sin()
            }
        }
    };
    (0..side * side).map(|at| value(at) as f32).collect()
}

/// The rows of the transforms of 4, 8, 16 and 32 numbers, the cosine one and the
/// sine one, which there is not for 32.
static BASES: LazyLock<[[Vec<f32>; 2]; 4]> = LazyLock::new(|| {
    std::array::from_fn(|size| [false, true].map(|is_sine| basis(4 << size, is_sine)))
});

/// Turns each column of `from` with the rows of a transform. `BESIDE` tells
/// whether the numbers of a column of the result are written beside each other
/// or below, `FOLDED` whether the rows are those of the cosine transform, which
/// are alike or opposite from both ends and so need half of the work.
#[inline(always)]
fn turn<const SIDE: usize, const BESIDE: bool, const FOLDED: bool>(
    by: &[f32],
    from: &[f32],
    to: &mut [f32],
) {
    let rows = from.as_chunks::<SIDE>().0;
    let mut folded = [[[0.0f32; SIDE]; 16]; 2];
    if FOLDED {
        for at in 0..SIDE / 2 {
            for column in 0..SIDE {
                let (one, other) = (rows[at][column], rows[SIDE - 1 - at][column]);
                folded[0][at][column] = one + other;
                folded[1][at][column] = one - other;
            }
        }
    }
    for (number, factors) in by.as_chunks::<SIDE>().0.iter().enumerate().take(SIDE) {
        let (factors, rows) = if FOLDED {
            (&factors[..SIDE / 2], &folded[number % 2][..SIDE / 2])
        } else {
            (&factors[..], rows)
        };
        let mut sums = [0.0f32; SIDE];
        for (factor, row) in factors.iter().zip(rows) {
            for (sum, value) in sums.iter_mut().zip(row) {
                *sum += factor * value;
            }
        }
        for (column, sum) in sums.iter().enumerate() {
            let at = if BESIDE {
                column * SIDE + number
            } else {
                number * SIDE + column
            };
            to[at] = *sum;
        }
    }
}

/// Turns a square with both directions. `kind` tells which of them are turned
/// with the sine transform.
#[inline(always)]
fn square<const SIDE: usize>(across: &[f32], down: &[f32], kind: u8, from: &[f32], to: &mut [f32]) {
    let mut middle = [0.0f32; 1024];
    if kind & SINE_COLUMNS != 0 {
        turn::<SIDE, true, false>(down, from, &mut middle);
    } else {
        turn::<SIDE, true, true>(down, from, &mut middle);
    }
    if kind & SINE_ROWS != 0 {
        turn::<SIDE, false, false>(across, &middle[..SIDE * SIDE], to);
    } else {
        turn::<SIDE, false, true>(across, &middle[..SIDE * SIDE], to);
    }
}

/// Works out the frequencies of the differences of a square of `4 << size`
/// samples on a side, which lie row by row. Those of a transform that keeps
/// lengths are written column by column, as a decoder keeps coefficients. `kind`
/// tells which directions are turned with the sine transform.
pub(crate) fn forward(size: usize, kind: u8, from: &[f32], to: &mut [f32]) {
    let bases = &BASES[size];
    let across = &bases[usize::from(kind & SINE_ROWS != 0)];
    let down = &bases[usize::from(kind & SINE_COLUMNS != 0)];
    wide(
        #[inline(always)]
        || match size {
            0 => square::<4>(across, down, kind, from, to),
            1 => square::<8>(across, down, kind, from, to),
            2 => square::<16>(across, down, kind, from, to),
            _ => square::<32>(across, down, kind, from, to),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All rows have the length 1 and are at right angles.
    #[test]
    fn even() {
        for (size, bases) in BASES.iter().enumerate() {
            let side = 4 << size;
            for own in bases {
                for at in 0..side * side {
                    let (one, other) = (&own[at / side * side..], &own[at % side * side..]);
                    let pairs = one[..side].iter().zip(&other[..side]);
                    let sum: f32 = pairs.map(|(a, b)| a * b).sum();
                    let wanted = if at / side == at % side { 1.0 } else { 0.0 };
                    assert!((sum - wanted).abs() < 1e-4, "{side} {at} {sum}");
                }
            }
        }
    }
}
