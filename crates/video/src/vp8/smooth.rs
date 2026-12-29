//! Smooths the edges between the blocks of VP8.

#[cfg(target_arch = "x86_64")]
use super::row::Wide;
use super::row::{Plain, Row};

/// How the blocks of a segment are smoothed.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Strength {
    /// The largest step across an edge, or 0 to smooth nothing.
    pub edge: i32,
    /// The largest step beside it.
    pub inner: i32,
    /// Above which step it is rough.
    pub rough: i32,
}

impl Strength {
    /// Returns that of a level from 0 to 63. Key frames are smoothed less
    /// where it is rough.
    pub fn of(level: i32, sharpness: i32, is_key: bool) -> Strength {
        if level == 0 {
            return Strength::default();
        }
        let mut inner = level;
        if sharpness > 0 {
            inner >>= if sharpness > 4 { 2 } else { 1 };
            inner = inner.min(9 - sharpness);
        }
        let inner = inner.max(1);
        let bounds: &[i32] = if is_key { &[15, 40] } else { &[15, 20, 40] };
        Strength {
            edge: level * 2 + inner,
            inner,
            rough: bounds.iter().filter(|bound| level >= **bound).count() as i32,
        }
    }
}

/// A plane that is smoothed.
pub(super) struct Field<'s> {
    /// The samples.
    pub samples: &'s mut [u8],
    /// How many lie between two rows.
    pub stride: usize,
}

/// Cuts numbers to what fits into a byte with a sign.
#[inline(always)]
fn cut<R: Row<u8>>(own: R) -> R {
    own.most(R::all(-128)).least(R::all(127))
}

/// Smooths the samples across an edge that lies in the middle of them, or
/// returns nothing if none changes. `BORDER` says that it is one between blocks
/// of 16 by 16 pixels.
#[inline(always)]
fn fully<R: Row<u8>, const BORDER: bool>(own: [R; 8], how: Strength) -> Option<[R; 8]> {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = own;
    let near = p1.gap(p0).most(q1.gap(q0));
    let beside = near
        .most(p3.gap(p2))
        .most(p2.gap(p1))
        .most(q3.gap(q2))
        .most(q2.gap(q1));
    let blocked = beside
        .over(R::all(how.inner))
        .or(step(own).over(R::all(how.edge)));
    let mask = R::all(-1).without(blocked);
    if !mask.has_any() {
        return None;
    }
    let rough = near.over(R::all(how.rough));
    let ahead = q0.minus(p0);
    let ahead = ahead.plus(ahead).plus(ahead);
    let outer = cut(p1.minus(q1));
    let mut out = own;
    if BORDER {
        let sum = cut(ahead.plus(outer)).and(mask);
        let hard = sum.and(rough);
        let soft = sum.without(rough);
        let by = |weight: i32| soft.times(weight).plus(R::all(63)).shift::<7>();
        let (first, second, third) = (by(27), by(18), by(9));
        let more = cut(hard.plus(R::all(4))).shift::<3>();
        let less = cut(hard.plus(R::all(3))).shift::<3>();
        out[3] = p0.plus(first).plus(less);
        out[4] = q0.minus(first).minus(more);
        out[2] = p1.plus(second);
        out[5] = q1.minus(second);
        out[1] = p2.plus(third);
        out[6] = q2.minus(third);
    } else {
        let sum = cut(ahead.plus(outer.and(rough))).and(mask);
        let more = cut(sum.plus(R::all(4))).shift::<3>();
        let less = cut(sum.plus(R::all(3))).shift::<3>();
        let half = more.plus(R::all(1)).shift::<1>().without(rough);
        out[3] = p0.plus(less);
        out[4] = q0.minus(more);
        out[2] = p1.plus(half);
        out[5] = q1.minus(half);
    }
    Some(out)
}

/// Returns how large the step across an edge is.
#[inline(always)]
fn step<R: Row<u8>>([_, _, p1, p0, q0, q1, _, _]: [R; 8]) -> R {
    let across = p0.gap(q0);
    across.plus(across).plus(p1.gap(q1).shift::<1>())
}

/// Smooths only the two samples beside an edge.
#[inline(always)]
fn simply<R: Row<u8>>(own: [R; 8], how: Strength) -> Option<[R; 8]> {
    let mask = R::all(-1).without(step(own).over(R::all(how.edge)));
    if !mask.has_any() {
        return None;
    }
    let [_, _, p1, p0, q0, q1, _, _] = own;
    let ahead = q0.minus(p0);
    let sum = ahead.plus(ahead).plus(ahead).plus(cut(p1.minus(q1)));
    let sum = cut(sum).and(mask);
    let mut out = own;
    out[3] = p0.plus(cut(sum.plus(R::all(3))).shift::<3>());
    out[4] = q0.minus(cut(sum.plus(R::all(4))).shift::<3>());
    Some(out)
}

/// Only the two samples beside an edge change.
const SIMPLE: u8 = 0;
/// It is an edge between small blocks.
const INNER: u8 = 1;
/// It is an edge between blocks of 16 by 16 pixels.
const BORDER: u8 = 2;

/// Smooths the samples across an edge of one of these kinds.
#[inline(always)]
fn smoothed<R: Row<u8>, const KIND: u8>(own: [R; 8], how: Strength) -> Option<[R; 8]> {
    match KIND {
        SIMPLE => simply(own, how),
        BORDER => fully::<R, true>(own, how),
        _ => fully::<R, false>(own, how),
    }
}

impl Field<'_> {
    /// Smooths an upright edge of 8 or 16 samples.
    #[inline(always)]
    fn upright<R: Row<u8>, const KIND: u8>(&mut self, at: usize, size: usize, how: Strength) {
        let at = [at - 4, at - 4 + (size - 8) * self.stride];
        let own = R::read_columns(self.samples, at, self.stride);
        if let Some(own) = smoothed::<R, KIND>(own, how) {
            R::write_columns(own, self.samples, at, self.stride);
        }
    }

    /// Smooths a lying edge of 8 or 16 samples.
    #[inline(always)]
    fn lying<R: Row<u8>, const KIND: u8>(&mut self, at: usize, size: usize, how: Strength) {
        let first = at - 4 * self.stride;
        let mut own = [R::all(0); 8];
        for (row, own) in own.iter_mut().enumerate() {
            let at = first + row * self.stride;
            *own = R::read(self.samples, [at, at + size - 8]);
        }
        if let Some(own) = smoothed::<R, KIND>(own, how) {
            for (row, own) in own.into_iter().enumerate().take(7).skip(1) {
                let at = first + row * self.stride;
                own.write(self.samples, [at, at + size - 8]);
            }
        }
    }

    /// Smooths the edges of a square of 8 or 16 samples of a block. The kinds
    /// are those of its borders and of the edges inside.
    #[inline(always)]
    fn square<R: Row<u8>, const OUTER: u8, const KIND: u8>(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        how: Strength,
        is_inner: bool,
    ) {
        let at = y * size * self.stride + x * size;
        let border = Strength {
            edge: how.edge + 4,
            ..how
        };
        if x > 0 {
            self.upright::<R, OUTER>(at, size, border);
        }
        if is_inner {
            for near in (4..size).step_by(4) {
                self.upright::<R, KIND>(at + near, size, how);
            }
        }
        if y > 0 {
            self.lying::<R, OUTER>(at, size, border);
        }
        if is_inner {
            for near in (4..size).step_by(4) {
                self.lying::<R, KIND>(at + near * self.stride, size, how);
            }
        }
    }
}

/// Smooths the edges of all blocks, which are given row by row with how strongly
/// and whether also inside of them. The simple way leaves the colour as it is.
#[inline(always)]
fn smooth_all<R: Row<u8>>(
    fields: &mut [Field<'_>; 3],
    blocks: &[(Strength, bool)],
    across: usize,
    is_simple: bool,
) {
    for (y, row) in blocks.chunks_exact(across).enumerate() {
        for (x, (how, is_inner)) in row.iter().enumerate() {
            if how.edge == 0 {
                continue;
            }
            let [bright, tints @ ..] = &mut *fields;
            if is_simple {
                bright.square::<R, SIMPLE, SIMPLE>((x, y), 16, *how, *is_inner);
                continue;
            }
            bright.square::<R, BORDER, INNER>((x, y), 16, *how, *is_inner);
            for tint in tints {
                tint.square::<R, BORDER, INNER>((x, y), 8, *how, *is_inner);
            }
        }
    }
}

/// The same for processors with wide instructions.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
fn smooth_wide(
    fields: &mut [Field<'_>; 3],
    blocks: &[(Strength, bool)],
    across: usize,
    is_simple: bool,
) {
    smooth_all::<Wide>(fields, blocks, across, is_simple);
}

/// Smooths the edges of all blocks of a frame.
pub(super) fn smooth(
    mut fields: [Field<'_>; 3],
    blocks: &[(Strength, bool)],
    across: usize,
    is_simple: bool,
) {
    either!(
        unsafe { smooth_wide(&mut fields, blocks, across, is_simple) },
        smooth_all::<Plain>(&mut fields, blocks, across, is_simple)
    );
}
