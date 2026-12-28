//! Predicts blocks from the samples around them.

use crate::vp8::motion::Target;
use crate::vp8::sample::{Sample, has_wide};

/// Predicts the mean.
pub(super) const MEAN: u8 = 0;
/// Predicts from above.
pub(super) const ABOVE: u8 = 1;
/// Predicts from the left.
pub(super) const LEFT: u8 = 2;
/// Predicts from above to the right, half a turn being 180 degrees.
const TURN_45: u8 = 3;
/// Predicts from above to the left.
pub(super) const TURN_135: u8 = 4;
/// Predicts from above and a little to the left.
pub(super) const TURN_117: u8 = 5;
/// Predicts from the left and a little above.
pub(super) const TURN_153: u8 = 6;
/// Predicts from the left and a little below.
pub(super) const TURN_207: u8 = 7;
/// Predicts from above and a little to the right.
pub(super) const TURN_63: u8 = 8;

/// The samples around a block.
#[derive(Clone, Debug)]
pub(super) struct Around<P> {
    /// Those above it and as many to the right of them.
    pub above: [P; 64],
    /// Those to the left of it.
    pub left: [P; 32],
    /// The one above and to the left of it.
    pub corner: P,
    /// Whether there are samples above.
    pub has_above: bool,
    /// Whether there are samples to the left.
    pub has_left: bool,
}

/// Returns the mean of two samples.
#[inline(always)]
fn two<P: Sample>(a: P, b: P) -> P {
    P::cut((a.into() + b.into() + 1) >> 1, i32::from(u16::MAX))
}

/// Returns the mean of three samples, of which the middle one counts twice.
#[inline(always)]
fn three<P: Sample>(a: P, b: P, c: P) -> P {
    P::cut(
        (a.into() + 2 * b.into() + c.into() + 2) >> 2,
        i32::from(u16::MAX),
    )
}

/// Predicts a square of some power of two of samples, of which `size` is two
/// less.
pub(super) fn predict<P: Sample>(
    to: Target<'_, P>,
    size: usize,
    mode: u8,
    around: &Around<P>,
    most: i32,
) {
    if has_wide() {
        unsafe { predict_wide(to, size, mode, around, most) };
    } else {
        predict_any(to, size, mode, around, most);
    }
}

/// The same for processors that [`has_wide`] tells of.
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
fn predict_wide<P: Sample>(
    to: Target<'_, P>,
    size: usize,
    mode: u8,
    around: &Around<P>,
    most: i32,
) {
    predict_any(to, size, mode, around, most);
}

/// Predicts a square of any size.
#[inline(always)]
fn predict_any<P: Sample>(to: Target<'_, P>, size: usize, mode: u8, around: &Around<P>, most: i32) {
    match size {
        0 => predict_square::<P, 4>(to, mode, around, most),
        1 => predict_square::<P, 8>(to, mode, around, most),
        2 => predict_square::<P, 16>(to, mode, around, most),
        _ => predict_square::<P, 32>(to, mode, around, most),
    }
}

/// Returns the means of three of the samples that go around the block from
/// the lower left to the upper right.
#[inline(always)]
fn bend<P: Sample, const SIDE: usize>(around: &Around<P>) -> [P; 64] {
    let mut line = [around.corner; 65];
    for at in 0..SIDE {
        line[SIDE - 1 - at] = around.left[at];
        line[SIDE + 1 + at] = around.above[at];
    }
    let mut out = [around.corner; 64];
    for at in 1..2 * SIDE {
        out[at] = three(line[at - 1], line[at], line[at + 1]);
    }
    out
}

/// Predicts a square with sides of `SIDE` samples.
#[inline(always)]
fn predict_square<P: Sample, const SIDE: usize>(
    to: Target<'_, P>,
    mode: u8,
    around: &Around<P>,
    most: i32,
) {
    let Around {
        above,
        left,
        corner,
        ..
    } = around;
    let (at, stride) = (to.at, to.stride);
    let samples = to.samples;
    let mut put = |y: usize, own: &[P]| {
        samples[at + y * stride..][..SIDE].copy_from_slice(&own[..SIDE]);
    };
    match mode {
        MEAN => {
            let total = |own: &[P]| own[..SIDE].iter().map(|own| (*own).into()).sum::<i32>();
            let side = SIDE as i32;
            let mean = match (around.has_above, around.has_left) {
                (true, true) => (total(above) + total(left) + side) / (2 * side),
                (true, false) => (total(above) + side / 2) / side,
                (false, true) => (total(left) + side / 2) / side,
                (false, false) => (most + 1) / 2,
            };
            let row = [P::cut(mean, most); SIDE];
            (0..SIDE).for_each(|y| put(y, &row));
        }
        ABOVE => (0..SIDE).for_each(|y| put(y, above)),
        LEFT => (0..SIDE).for_each(|y| put(y, &[left[y]; SIDE])),
        TURN_45 => {
            let mut row = [above[2 * SIDE - 1]; 64];
            for x in 0..2 * SIDE - 2 {
                row[x] = three(above[x], above[x + 1], above[x + 2]);
            }
            (0..SIDE).for_each(|y| put(y, &row[y..]));
        }
        TURN_63 => {
            let mut rows = [[above[0]; 64]; 2];
            for x in 0..2 * SIDE - 2 {
                rows[0][x] = two(above[x], above[x + 1]);
                rows[1][x] = three(above[x], above[x + 1], above[x + 2]);
            }
            (0..SIDE).for_each(|y| put(y, &rows[y % 2][y / 2..]));
        }
        TURN_135 => {
            let line = bend::<P, SIDE>(around);
            (0..SIDE).for_each(|y| put(y, &line[SIDE - y..]));
        }
        TURN_117 => {
            let line = bend::<P, SIDE>(around);
            let mut rows = [[*corner; SIDE]; 2];
            for x in 0..SIDE {
                let before = if x == 0 { *corner } else { above[x - 1] };
                rows[0][x] = two(before, above[x]);
                rows[1][x] = line[SIDE + x];
            }
            for y in 0..SIDE {
                let row = &mut rows[y % 2];
                if y > 1 {
                    row.copy_within(..SIDE - 1, 1);
                    row[0] = line[SIDE + 1 - y];
                }
                put(y, row);
            }
        }
        TURN_153 => {
            let line = bend::<P, SIDE>(around);
            let mut row = [*corner; SIDE];
            row[2..].copy_from_slice(&line[SIDE + 1..][..SIDE - 2]);
            for y in 0..SIDE {
                if y > 0 {
                    row.copy_within(..SIDE - 2, 2);
                }
                let before = if y == 0 { *corner } else { left[y - 1] };
                row[0] = two(before, left[y]);
                row[1] = line[SIDE - y];
                put(y, &row);
            }
        }
        TURN_207 => {
            let last = left[SIDE - 1];
            let mut line = [last; 96];
            for y in 0..SIDE - 1 {
                let next = if y + 2 < SIDE { left[y + 2] } else { last };
                line[y * 2] = two(left[y], left[y + 1]);
                line[y * 2 + 1] = three(left[y], left[y + 1], next);
            }
            (0..SIDE).for_each(|y| put(y, &line[y * 2..]));
        }
        _ => {
            for (y, left) in left[..SIDE].iter().enumerate() {
                let base = (*left).into() - (*corner).into();
                let mut row = [*corner; SIDE];
                for (place, above) in row.iter_mut().zip(above) {
                    *place = P::cut(base + (*above).into(), most);
                }
                put(y, &row);
            }
        }
    }
}
