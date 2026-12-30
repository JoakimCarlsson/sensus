//! Smooths pixels along the edges that go through them.

use super::block::{Cell, Frame};
#[cfg(target_arch = "x86_64")]
use super::edge;
use super::store::Picture;
use super::threads;

/// The width and height of the blocks that share strengths, with two more
/// pixels on each side.
pub(super) const STRIDE: usize = 64 + 4;

/// What stands for pixels that are not there. It differs from all others by
/// so much that it does not count.
pub(super) const MISSING: i16 = 30000;

/// Pixels of a block with those around it.
pub(super) type Around = [i16; STRIDE * STRIDE];

/// How far the first and the second pixel in each of eight directions are
/// away, as places in [`Around`].
pub(super) const DIRECTIONS: [[isize; 2]; 8] = {
    const S: isize = STRIDE as isize;
    [
        [-S + 1, -2 * S + 2],
        [1, -S + 2],
        [1, 2],
        [1, S + 2],
        [S + 1, 2 * S + 2],
        [S, 2 * S + 1],
        [S, 2 * S],
        [S, 2 * S - 1],
    ]
};

/// Returns the costs of all directions in eight by eight pixels, given from a
/// place on.
pub(super) fn costs(own: &Around, start: usize, shift: u32) -> [i32; 8] {
    let mut sums = [[0i32; 16]; 8];
    for y in 0..8 {
        let row: &[i16; 8] = own[start + y * STRIDE..]
            .first_chunk()
            .expect("the block is that wide");
        let row = row.map(|own| i32::from(own >> shift) - 128);
        for (x, own) in row.into_iter().enumerate() {
            sums[0][y + x] += own;
            sums[1][y + x / 2] += own;
            sums[2][y] += own;
            sums[3][3 + y - x / 2] += own;
            sums[4][7 + y - x] += own;
            sums[5][3 - y / 2 + x] += own;
            sums[6][x] += own;
            sums[7][y / 2 + x] += own;
        }
    }
    const PARTS: [i32; 9] = [0, 840, 420, 280, 210, 168, 140, 120, 105];
    let squares = sums.map(|own| own.map(|own| own * own));
    let mut costs = [0; 8];
    for at in [2, 6] {
        costs[at] = squares[at][..8].iter().sum::<i32>() * PARTS[8];
    }
    for at in [0, 4] {
        for near in 0..7 {
            costs[at] += (squares[at][near] + squares[at][14 - near]) * PARTS[near + 1];
        }
        costs[at] += squares[at][7] * PARTS[8];
    }
    for at in [1, 3, 5, 7] {
        costs[at] = squares[at][3..8].iter().sum::<i32>() * PARTS[8];
        for near in 0..3 {
            costs[at] += (squares[at][near] + squares[at][10 - near]) * PARTS[2 * near + 2];
        }
    }
    costs
}

/// Finds the direction of the edges in eight by eight pixels, given from a
/// place on, and how clear it is.
fn find_direction(own: &Around, start: usize, shift: u32) -> (usize, i32) {
    let costs = either!(
        unsafe { edge::costs(own, start, shift) },
        costs(own, start, shift)
    );
    let mut best = 0;
    for at in 1..8 {
        if costs[at] > costs[best] {
            best = at;
        }
    }
    (best, (costs[best] - costs[(best + 4) & 7]) >> 10)
}

/// A direction, and how strongly pixels change along it: the largest change, by
/// how many bits differences are divided and the weights of both pixels.
pub(super) type Way = (usize, (i16, i16, [i16; 2]));

/// How strongly a block is smoothed.
#[derive(Clone, Copy, Debug)]
pub(super) struct Strength {
    /// The strength along edges.
    pub along: i32,
    /// The strength beside them.
    pub beside: i32,
    /// By how many bits large differences are divided.
    pub damping: i32,
    /// The direction of edges.
    pub direction: usize,
}

impl Strength {
    /// Returns how pixels change along all directions that count.
    pub fn ways(&self, depth: u32) -> [Way; 3] {
        let weights = if self.along >> (depth - 8) & 1 == 0 {
            [4, 2]
        } else {
            [3, 3]
        };
        let shift_of = |power: i32| {
            let bits = power.checked_ilog2().unwrap_or_default() as i32;
            (self.damping - bits).max(0) as i16
        };
        let along = (self.along as i16, shift_of(self.along), weights);
        let beside = (self.beside as i16, shift_of(self.beside), [2, 1]);
        [
            (self.direction, along),
            ((self.direction + 6) & 7, beside),
            ((self.direction + 2) & 7, beside),
        ]
    }
}

/// Returns how much a pixel changes by a difference.
#[inline(always)]
fn limited(difference: i16, strength: i16, shift: i16) -> i16 {
    let size = difference.abs();
    let change = size.min((strength - (size >> shift)).max(0));
    if difference < 0 { -change } else { change }
}

/// Smooths a block whose rows have `W` pixels, `G` rows at once. The product of
/// both is 16.
pub(super) fn smooth<const W: usize, const G: usize>(
    own: &Around,
    start: usize,
    ways: &[Way; 3],
    rows: usize,
    out: &mut [u16],
    stride: usize,
) {
    let load = |start: isize| -> [i16; 16] {
        let mut all = [0; 16];
        for line in 0..G {
            let from = &own[start as usize + line * STRIDE..][..W];
            all[line * W..][..W].copy_from_slice(from);
        }
        all
    };
    for y in (0..rows).step_by(G) {
        let start = (start + y * STRIDE) as isize;
        let row = load(start);
        let mut sum = [0i16; 16];
        let mut least = row;
        let mut most = row;
        for (direction, (limit, shift, weights)) in *ways {
            if limit == 0 {
                continue;
            }
            for (offset, weight) in DIRECTIONS[direction].into_iter().zip(weights) {
                for other in [load(start + offset), load(start - offset)] {
                    for x in 0..16 {
                        let own = other[x];
                        sum[x] += weight * limited(own - row[x], limit, shift);
                        least[x] = least[x].min(own);
                        most[x] = most[x].max(if own == MISSING { 0 } else { own });
                    }
                }
            }
        }
        let mut made = [0; 16];
        for x in 0..16 {
            let change = (8 + sum[x] - i16::from(sum[x] < 0)) >> 4;
            made[x] = (row[x] + change).clamp(least[x], most[x]) as u16;
        }
        for (line, made) in made.as_chunks::<W>().0.iter().enumerate() {
            out[(y + line) * stride..][..W].copy_from_slice(made);
        }
    }
}

/// Copies up to 64 by 64 pixels and those around them.
fn copy_around(
    picture: &Picture,
    plane: usize,
    [x, y]: [usize; 2],
    [width, height]: [usize; 2],
    limits: [usize; 2],
    out: &mut Around,
) {
    let first = 2 - x.min(2);
    let count = first + (x + width + 2).min(limits[0]) - (x + first - 2);
    for (line, out) in out
        .as_chunks_mut::<STRIDE>()
        .0
        .iter_mut()
        .take(height + 4)
        .enumerate()
    {
        out.fill(MISSING);
        let Some(line) = (y + line).checked_sub(2).filter(|line| *line < limits[1]) else {
            continue;
        };
        let row = &picture.row(plane, line)[x + first - 2..];
        for (to, from) in out[first..count].iter_mut().zip(row) {
            *to = *from as i16;
        }
    }
}

/// The colour planes have other directions if they have fewer pixels in only
/// one.
const WIDE_DIRECTIONS: [usize; 8] = [7, 0, 2, 4, 5, 6, 6, 6];

/// Smooths the pixels of a row of blocks of 64 by 64 pixels.
fn smooth_row(
    frame: &Frame,
    cells: &[Cell],
    strengths: &[i8],
    picture: &Picture,
    row: usize,
    out: &mut [(&mut [u16], usize)],
    around: &mut Around,
) {
    let cdef = &frame.header.cdef;
    let depth = frame.sequence.depth;
    let scale = depth - 8;
    let across_blocks = frame.columns.div_ceil(16);
    for block in 0..across_blocks {
        let index = strengths[row * across_blocks + block];
        if index < 0 {
            continue;
        }
        let light = cdef.light[index as usize];
        let colour = cdef.colour[index as usize];
        if light == [0; 2] && (colour == [0; 2] || out.len() == 1) {
            continue;
        }
        let rows = (frame.rows - row * 16).min(16);
        let columns = (frame.columns - block * 16).min(16);
        let mut found = [[None; 8]; 8];
        for (plane, (out, stride)) in out.iter_mut().enumerate() {
            let [along, beside] = if plane == 0 { light } else { colour }.map(|own| own << scale);
            if plane > 0 && along == 0 && beside == 0 {
                break;
            }
            let (across, down) = frame.shifts(plane);
            let limits = [(frame.columns * 4) >> across, (frame.rows * 4) >> down];
            let place = [(block * 64) >> across, (row * 64) >> down];
            let size = [(columns * 4) >> across, (rows * 4) >> down];
            copy_around(picture, plane, place, size, limits, around);
            for (y, found) in found.iter_mut().enumerate().take(rows / 2) {
                for (x, found) in found.iter_mut().enumerate().take(columns / 2) {
                    let start = (2 + ((y * 8) >> down)) * STRIDE + 2 + ((x * 8) >> across);
                    if plane == 0 {
                        let first = (row * 16 + y * 2) * frame.columns + block * 16 + x * 2;
                        let below = first + frame.columns;
                        let near = [first, first + 1, below, below + 1];
                        if near.iter().all(|at| cells[*at].is(Cell::SKIP)) {
                            continue;
                        }
                        *found = Some(find_direction(around, start, scale));
                    }
                    let Some((direction, clarity)) = *found else {
                        continue;
                    };
                    let strength = if plane == 0 {
                        let bits = (clarity >> 6).checked_ilog2().unwrap_or_default().min(12);
                        let own = (along * (4 + bits as i32) + 8) >> 4;
                        Strength {
                            along: if clarity > 0 { own } else { 0 },
                            beside,
                            damping: cdef.damping + scale as i32,
                            direction: if along > 0 { direction } else { 0 },
                        }
                    } else {
                        let direction = if across > down {
                            WIDE_DIRECTIONS[direction]
                        } else {
                            direction
                        };
                        Strength {
                            along,
                            beside,
                            damping: cdef.damping + scale as i32 - 1,
                            direction: if along > 0 { direction } else { 0 },
                        }
                    };
                    if strength.along == 0 && beside == 0 {
                        continue;
                    }
                    let to = ((y * 8) >> down) * *stride + place[0] + ((x * 8) >> across);
                    let out = &mut out[to..];
                    let (ways, rows) = (strength.ways(depth), 8 >> down);
                    match across == 0 {
                        true => either!(
                            unsafe {
                                edge::smooth::<8>(around, start, &ways, rows, out, *stride);
                            },
                            smooth::<8, 2>(around, start, &ways, rows, out, *stride)
                        ),
                        false => either!(
                            unsafe {
                                edge::smooth::<4>(around, start, &ways, rows, out, *stride);
                            },
                            smooth::<4, 4>(around, start, &ways, rows, out, *stride)
                        ),
                    }
                }
            }
        }
    }
}

thread_local! {
    /// The pixels around a block, for a thread that smooths nothing now.
    static AROUND: threads::Home<Box<[i16; STRIDE * STRIDE]>> = const { threads::Home::new(None) };
}

/// Smooths a frame into another, whose planes are copies of those of the
/// first.
pub(super) fn run(
    frame: &Frame,
    cells: &[Cell],
    strengths: &[i8],
    picture: &Picture,
    out: &mut Picture,
    threads: usize,
) {
    let planes = frame.sequence.planes();
    let mut jobs: Vec<Vec<(&mut [u16], usize)>> = Vec::new();
    jobs.resize_with(frame.rows.div_ceil(16), || Vec::with_capacity(planes));
    let all = out.planes.iter_mut().zip(out.strides);
    for (plane, (pixels, stride)) in all.take(planes).enumerate() {
        let (_, down) = frame.shifts(plane);
        let parts = pixels.chunks_mut((64 >> down) * stride);
        for (job, part) in jobs.iter_mut().zip(parts) {
            job.push((part, stride));
        }
    }
    threads::each(
        jobs.into_iter().enumerate().collect(),
        threads,
        || threads::kept(&AROUND, |_| true, || Box::new([0; STRIDE * STRIDE])),
        |around, (row, mut out)| {
            for (plane, (out, stride)) in out.iter_mut().enumerate() {
                let start = ((row * 64) >> frame.shifts(plane).1) * *stride;
                out.copy_from_slice(&picture.planes[plane][start..start + out.len()]);
            }
            smooth_row(frame, cells, strengths, picture, row, &mut out, around);
        },
    );
}
