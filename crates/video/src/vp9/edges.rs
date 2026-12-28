//! Smooths the edges between blocks.

use super::pixel::Pixel;
use crate::vp8::motion::Target;
use crate::vp8::row::Row;

/// No edge is smoothed.
const NONE: u8 = 0;
/// Up to two samples on each side change.
const NARROW: u8 = 1;
/// Up to three samples on each side change.
const MIDDLE: u8 = 2;
/// Up to seven samples on each side change.
const BROAD: u8 = 3;

/// How strongly edges are smoothed.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Limit {
    /// The largest step across the edge.
    edge: i32,
    /// The largest step beside it.
    inner: i32,
    /// Above which step it is rough.
    rough: i32,
}

impl Limit {
    /// What smooths nothing.
    const NOTHING: Limit = Limit {
        edge: -1,
        inner: 0,
        rough: 0,
    };

    /// Returns the limits of a level from 0 to 63.
    pub fn of(level: i32, sharpness: i32) -> Limit {
        let shift = i32::from(sharpness > 0) + i32::from(sharpness > 4);
        let mut inner = level >> shift;
        if sharpness > 0 {
            inner = inner.min(9 - sharpness);
        }
        let inner = inner.max(1);
        Limit {
            edge: 2 * (level + 2) + inner,
            inner,
            rough: level >> 4,
        }
    }
}

/// What is smoothed at the edges of a square of 8 by 8 samples.
#[derive(Clone, Copy, Debug, Default)]
struct Cell {
    /// How the first edge is smoothed.
    first: u8,
    /// How the one in the middle is smoothed.
    inner: u8,
    /// How strong that is.
    limit: Limit,
}

/// What the edges of a block depend on.
#[derive(Clone, Copy, Debug)]
pub(super) struct Block {
    /// How many squares of 8 by 8 pixels it is wide.
    pub width: u8,
    /// How many it is high.
    pub height: u8,
    /// The power of two of the size of its transforms, less two.
    pub transform: u8,
    /// Whether nothing is smoothed inside of it.
    pub is_whole: bool,
    /// How strongly it is smoothed, or nothing.
    pub limit: Option<Limit>,
}

/// What is smoothed in a square of 64 by 64 pixels of a plane.
#[derive(Clone, Debug, Default)]
pub(super) struct Edges {
    /// The squares by row and column, those whose edges are upright and those
    /// whose edges lie.
    cells: [[[Cell; 8]; 8]; 2],
    /// How many squares there are in a row.
    across: usize,
    /// How many rows there are.
    down: usize,
}

/// A place in blocks of 8 by 8 pixels along one direction.
#[derive(Clone, Copy)]
struct Along {
    /// Where it is in the picture.
    at: usize,
    /// How many there are in the picture.
    count: usize,
    /// Whether the plane has half as many samples in that direction.
    is_half: bool,
    /// The number of the edge in the square of 64 by 64 pixels.
    edge: usize,
    /// The size of the block in that direction.
    size: u8,
}

impl Along {
    /// Returns how the two edges of a square are smoothed.
    fn kinds(self, block: &Block) -> (u8, u8) {
        let transform = block.transform;
        let size = if self.is_half {
            usize::from(self.size).max(2)
        } else {
            usize::from(self.size)
        };
        let is_between = self.at.is_multiple_of(size);
        let is_turned = self.edge.is_multiple_of(1 << transform) && !block.is_whole;
        let first = if self.at == 0 || !(is_between || is_turned) {
            NONE
        } else if transform == 0 {
            if self.edge.is_multiple_of(8) {
                MIDDLE
            } else {
                NARROW
            }
        } else if transform == 1 || self.is_half && self.at + 1 == self.count {
            MIDDLE
        } else {
            BROAD
        };
        let is_seen = !self.is_half || self.at + 1 < self.count;
        let has_inner = transform == 0 && !block.is_whole && is_seen;
        (first, if has_inner { NARROW } else { NONE })
    }
}

impl Edges {
    /// Finds out what is smoothed in a square of 64 by 64 pixels that starts
    /// at some column and row of blocks of 8 by 8 pixels. `size` is how many of
    /// them the picture has and `halves` tells whether the plane has half as
    /// many samples to the right and downwards.
    pub fn find(
        &mut self,
        (column, row): (usize, usize),
        (columns, rows): (usize, usize),
        halves: (bool, bool),
        block: impl Fn(usize, usize) -> Block,
    ) {
        let (right, below) = (usize::from(halves.0), usize::from(halves.1));
        self.across = (columns - column).min(8).div_ceil(1 << right);
        self.down = (rows - row).min(8).div_ceil(1 << below);
        for y in 0..self.down {
            for x in 0..self.across {
                let (own_x, own_y) = (column + (x << right), row + (y << below));
                let block = block(own_x, own_y);
                let [upright, lying] = &mut self.cells;
                let Some(limit) = block.limit else {
                    upright[y][x] = Cell::default();
                    lying[y][x] = Cell::default();
                    continue;
                };
                let (first, inner) = Along {
                    at: own_x,
                    count: columns,
                    is_half: halves.0,
                    edge: x * 2,
                    size: block.width,
                }
                .kinds(&block);
                upright[y][x] = Cell {
                    first,
                    inner,
                    limit,
                };
                let (first, inner) = Along {
                    at: own_y,
                    count: rows,
                    is_half: halves.1,
                    edge: y * 2,
                    size: block.height,
                }
                .kinds(&block);
                let is_cut = halves.0 && own_x + 1 == columns;
                lying[y][x] = Cell {
                    first,
                    inner: if is_cut { NONE } else { inner },
                    limit,
                };
            }
        }
    }
}

/// How two times eight samples along an edge are smoothed.
#[derive(Clone, Copy)]
struct Pair {
    /// The kinds.
    kinds: [u8; 2],
    /// The limits.
    limits: [Limit; 2],
}

/// Returns how the first or the inner edge of a square is smoothed.
#[inline(always)]
fn kind_of(cell: Option<&Cell>, is_inner: bool) -> (u8, Limit) {
    match cell {
        Some(cell) if is_inner && cell.inner != NONE => (cell.inner, cell.limit),
        Some(cell) if !is_inner && cell.first != NONE => (cell.first, cell.limit),
        _ => (NONE, Limit::NOTHING),
    }
}

impl Pair {
    /// Joins the edges of two squares, or returns nothing if none is smoothed.
    #[inline(always)]
    fn of(cells: [Option<&Cell>; 2], is_inner: bool) -> Option<Pair> {
        let first = kind_of(cells[0], is_inner);
        let last = kind_of(cells[1], is_inner);
        if first.0 == NONE && last.0 == NONE {
            return None;
        }
        Some(Pair {
            kinds: [first.0, last.0],
            limits: [first.1, last.1],
        })
    }

    /// Reports for all samples whether their kind is at least another.
    #[inline(always)]
    fn at_least<P, R: Row<P>>(self, kind: u8) -> R {
        let [first, last] = self.kinds;
        R::halves(-i32::from(first >= kind), -i32::from(last >= kind))
    }
}

/// Returns the mean of the samples around each one between both ends of a flat
/// place. `HALF` is how many samples there are on a side.
#[inline(always)]
fn means<P, R: Row<P>, const HALF: usize, const COUNT: usize>(
    own: &[R; COUNT],
    chosen: R,
) -> [R; COUNT] {
    let first = COUNT / 2 - HALF;
    let last = 2 * HALF - 1;
    let reach = HALF - 1;
    let mut sum = R::all(HALF as i32);
    for _ in 1..reach {
        sum = sum.plus(own[first]);
    }
    for near in 0..=HALF {
        sum = sum.plus(own[first + near]);
    }
    let mut out = *own;
    for place in 1..=2 * reach {
        let index = first + place;
        let mean = sum.plus(own[index]);
        let mean = if HALF == 4 {
            mean.shift::<3>()
        } else {
            mean.shift::<4>()
        };
        out[index] = own[index].or_where(chosen, mean);
        let next = own[first + (place + HALF).min(last)];
        sum = sum
            .plus(next)
            .minus(own[first + place.saturating_sub(reach)]);
    }
    out
}

/// Cuts numbers to what fits into a sample with a sign, which has `more` bits
/// than a byte.
#[inline(always)]
fn cut<P, R: Row<P>>(own: R, more: i32) -> R {
    own.most(R::all(-128 << more))
        .least(R::all((128 << more) - 1))
}

/// Smooths the samples across an edge that lies in the middle of them. Returns
/// nothing if none changes.
#[inline(always)]
fn smoothed<P, R: Row<P>, const COUNT: usize>(
    own: [R; COUNT],
    pair: Pair,
    depth: u8,
) -> Option<[R; COUNT]> {
    let more = i32::from(depth) - 8;
    let half = COUNT / 2;
    let [p0, p1, p2, p3] = [own[half - 1], own[half - 2], own[half - 3], own[half - 4]];
    let [q0, q1, q2, q3] = [own[half], own[half + 1], own[half + 2], own[half + 3]];
    let [first, last] = pair.limits;
    let near = p1.gap(p0).most(q1.gap(q0));
    let beside = near
        .most(p3.gap(p2))
        .most(p2.gap(p1))
        .most(q3.gap(q2))
        .most(q2.gap(q1));
    let across = p0.gap(q0);
    let across = across.plus(across).plus(p1.gap(q1).shift::<1>());
    let blocked = beside
        .over(R::halves(first.inner << more, last.inner << more))
        .or(across.over(R::halves(first.edge << more, last.edge << more)));
    let mask = R::all(-1).without(blocked);
    if !mask.has_any() {
        return None;
    }
    let mut out = own;
    let mut flat = R::all(0);
    let one = R::all(1 << more);
    if pair.kinds[0].max(pair.kinds[1]) >= MIDDLE {
        let far = near
            .most(p2.gap(p0))
            .most(q2.gap(q0))
            .most(p3.gap(p0))
            .most(q3.gap(q0));
        flat = mask.and(pair.at_least(MIDDLE)).without(far.over(one));
    }
    let rest = mask.without(flat);
    if rest.has_any() {
        let rough = near.over(R::halves(first.rough << more, last.rough << more));
        let base = R::all(128 << more);
        let (s1, s0) = (p1.minus(base), p0.minus(base));
        let (r0, r1) = (q0.minus(base), q1.minus(base));
        let step = r0.minus(s0);
        let outer = cut::<P, R>(s1.minus(r1), more).and(rough);
        let sum = outer.plus(step).plus(step).plus(step);
        let sum = cut::<P, R>(sum, more).and(rest);
        let first = cut::<P, R>(sum.plus(R::all(4)), more).shift::<3>();
        let second = cut::<P, R>(sum.plus(R::all(3)), more).shift::<3>();
        let third = first.plus(R::all(1)).shift::<1>().without(rough);
        out[half] = cut::<P, R>(r0.minus(first), more).plus(base);
        out[half - 1] = cut::<P, R>(s0.plus(second), more).plus(base);
        out[half + 1] = cut::<P, R>(r1.minus(third), more).plus(base);
        out[half - 2] = cut::<P, R>(s1.plus(third), more).plus(base);
    }
    if flat.has_any() {
        let new = means::<P, R, 4, COUNT>(&own, flat);
        let first = COUNT / 2 - 4;
        for at in first..first + 8 {
            out[at] = out[at].or_where(flat, new[at]);
        }
        if COUNT == 16 && pair.kinds[0].max(pair.kinds[1]) == BROAD {
            let mut far = R::all(0);
            for at in 4..8 {
                far = far
                    .most(own[half - 1 - at].gap(p0))
                    .most(own[half + at].gap(q0));
            }
            let flat = flat.and(pair.at_least(BROAD)).without(far.over(one));
            if flat.has_any() {
                let new = means::<P, R, 8, COUNT>(&own, flat);
                for (out, new) in out.iter_mut().zip(new) {
                    *out = out.or_where(flat, new);
                }
            }
        }
    }
    Some(out)
}

/// Smooths two times eight samples of an upright edge.
#[inline(always)]
fn smooth_upright<P: Pixel, R: Row<P>, const COUNT: usize>(
    samples: &mut [P],
    at: [usize; 2],
    stride: usize,
    pair: Pair,
    depth: u8,
) {
    let at = [at[0] - COUNT / 2, at[1] - COUNT / 2];
    let own: [R; COUNT] = R::read_columns(samples, at, stride);
    if let Some(own) = smoothed(own, pair, depth) {
        R::write_columns(own, samples, at, stride);
    }
}

/// Smooths two times eight samples of a lying edge.
#[inline(always)]
fn smooth_lying<P: Pixel, R: Row<P>, const COUNT: usize>(
    samples: &mut [P],
    at: [usize; 2],
    stride: usize,
    pair: Pair,
    depth: u8,
) {
    let above = COUNT / 2 * stride;
    let at = [at[0] - above, at[1] - above];
    let mut own = [R::all(0); COUNT];
    for (row, own) in own.iter_mut().enumerate() {
        *own = R::read(samples, [at[0] + row * stride, at[1] + row * stride]);
    }
    if let Some(own) = smoothed(own, pair, depth) {
        for (row, own) in own.into_iter().enumerate().take(COUNT - 1).skip(1) {
            own.write(samples, [at[0] + row * stride, at[1] + row * stride]);
        }
    }
}

/// Smooths the edges of a square of 64 by 64 pixels, first the upright ones.
#[inline(always)]
pub(super) fn smooth<P: Pixel, R: Row<P>>(to: Target<'_, P>, edges: &Edges, depth: u8) {
    let [upright, lying] = &edges.cells;
    let stride = to.stride;
    for y in (0..edges.down).step_by(2) {
        for x in 0..edges.across {
            let below = (y + 1 < edges.down).then(|| &upright[y + 1][x]);
            let cells = [Some(&upright[y][x]), below];
            for is_inner in [false, true] {
                let Some(pair) = Pair::of(cells, is_inner) else {
                    continue;
                };
                let at = to.at + y * 8 * stride + x * 8 + usize::from(is_inner) * 4;
                let at = [at, if below.is_some() { at + 8 * stride } else { at }];
                if pair.kinds.contains(&BROAD) {
                    smooth_upright::<P, R, 16>(to.samples, at, stride, pair, depth);
                } else {
                    smooth_upright::<P, R, 8>(to.samples, at, stride, pair, depth);
                }
            }
        }
    }
    for (y, row) in lying.iter().enumerate().take(edges.down) {
        for is_inner in [false, true] {
            for x in (0..edges.across).step_by(2) {
                let beside = (x + 1 < edges.across).then(|| &row[x + 1]);
                let Some(pair) = Pair::of([Some(&row[x]), beside], is_inner) else {
                    continue;
                };
                let at = to.at + (y * 8 + usize::from(is_inner) * 4) * stride + x * 8;
                let at = [at, if beside.is_some() { at + 8 } else { at }];
                if pair.kinds.contains(&BROAD) {
                    smooth_lying::<P, R, 16>(to.samples, at, stride, pair, depth);
                } else {
                    smooth_lying::<P, R, 8>(to.samples, at, stride, pair, depth);
                }
            }
        }
    }
}
