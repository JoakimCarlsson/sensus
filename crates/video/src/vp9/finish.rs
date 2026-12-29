//! Puts columns of tiles together to a picture and smooths its edges.
//!
//! Each row of squares of 64 by 64 pixels is done on its own, a little behind
//! the one above it, whose last samples it changes.

use super::edges::{Block, Edges, Limit};
use super::pixel::Pixel;
use super::tile::{Canvas, NEAREST, Part, ZERO};
use crate::Plane;
use crate::vp8::motion::Target;
use crate::vp8::pool::share_out;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// How many rows of samples above an edge are read.
const REACH: usize = 8;
/// After how many squares the thread that does the next row is woken. Fewer cost
/// more than they gain.
const STEP: usize = 8;
/// How many rows of squares there are at least for each thread.
const ROWS: usize = 4;

/// How strongly blocks are smoothed by segment, reference and mode.
pub(super) type Limits = [[[Option<Limit>; 2]; 4]; 8];

/// How a picture is put together.
pub(super) struct Finish<'f> {
    /// What is known about the columns of tiles.
    pub parts: &'f [Part],
    /// Their samples.
    pub strips: &'f [Vec<Plane>],
    /// How strongly blocks are smoothed, unless none is.
    pub limits: Option<Limits>,
    /// How many times 8 pixels there are in a row and in a column.
    pub extent: (usize, usize),
    /// Whether there are half as many samples of colour to the right and
    /// downwards.
    pub halves: (bool, bool),
    /// The bits of a sample.
    pub depth: u8,
}

/// The last samples of a row of squares, which the next row changes too.
struct Tail<'t, P> {
    /// The samples of each plane.
    planes: Vec<&'t mut [P]>,
    /// How many squares are done.
    done: usize,
}

/// A tail that two threads look at, and what tells that more is done.
type Shared<'t, P> = (Mutex<Tail<'t, P>>, Condvar);

/// Copies the same columns of some rows. Both tell where the first sample is.
fn copy_rows<P: Copy>(
    (from, from_at): (&[P], usize),
    (to, to_at): (&mut [P], usize),
    stride: usize,
    width: usize,
) {
    for y in 0..REACH {
        let own = &from[from_at + y * stride..][..width];
        to[to_at + y * stride..][..width].copy_from_slice(own);
    }
}

/// Locks a tail once so many squares are done, out of `count`.
fn wait<'s, 't, P>(
    (tail, more): &'s Shared<'t, P>,
    need: usize,
    count: usize,
) -> MutexGuard<'s, Tail<'t, P>> {
    let own = tail.lock().unwrap_or_else(PoisonError::into_inner);
    if own.done >= need {
        return own;
    }
    let need = need.next_multiple_of(STEP).min(count);
    let own = more.wait_while(own, |own| own.done < need);
    own.unwrap_or_else(PoisonError::into_inner)
}

impl Finish<'_> {
    /// Returns by how many bits places in a plane are smaller.
    fn shifts(&self, plane: usize) -> (usize, usize) {
        if plane == 0 {
            (0, 0)
        } else {
            (usize::from(self.halves.0), usize::from(self.halves.1))
        }
    }

    /// Writes the picture with so many threads.
    pub fn run<P: Pixel>(&self, to: &mut [Plane], threads: usize) {
        let count = self.extent.1.div_ceil(8);
        let strides: Vec<usize> = to.iter().map(|plane| plane.stride).collect();
        let mut rows: Vec<Vec<&mut [P]>> = (0..count).map(|_| Vec::new()).collect();
        let mut tails: Vec<Vec<&mut [P]>> = (0..count).map(|_| Vec::new()).collect();
        for (at, plane) in to.iter_mut().enumerate() {
            let (stride, side) = (plane.stride, 64 >> self.shifts(at).1);
            let squares = P::of_mut(&mut plane.samples).chunks_exact_mut(stride * side);
            for ((row, tail), own) in rows.iter_mut().zip(&mut tails).zip(squares) {
                let (first, last) = own.split_at_mut(stride * (side - REACH));
                row.push(first);
                tail.push(last);
            }
        }
        let tails = tails.into_iter().map(|planes| {
            let tail = Tail { planes, done: 0 };
            (Mutex::new(tail), Condvar::new())
        });
        let tails: Vec<Shared<'_, P>> = tails.collect();
        share_out(
            threads.min(count.div_ceil(ROWS)),
            rows.into_iter().enumerate(),
            || {
                let mut edges = Edges::default();
                let mut room: Vec<Vec<P>> = strides
                    .iter()
                    .map(|stride| vec![P::default(); stride * (64 + REACH)])
                    .collect();
                let (strides, tails) = (&strides, &tails);
                move |(row, to)| {
                    self.gather(row, &mut room, strides);
                    self.finish_row(row, (&mut room, strides), tails, &mut edges);
                    for ((to, room), stride) in to.into_iter().zip(&room).zip(strides) {
                        to.copy_from_slice(&room[REACH * stride..][..to.len()]);
                    }
                }
            },
        );
    }

    /// Copies a row of squares out of the columns of tiles, below some rows of
    /// samples that are left free.
    fn gather<P: Pixel>(&self, row: usize, room: &mut [Vec<P>], strides: &[usize]) {
        for (at, (room, stride)) in room.iter_mut().zip(strides).enumerate() {
            let (right, below) = self.shifts(at);
            let side = 64 >> below;
            for (part, strip) in self.parts.iter().zip(self.strips) {
                let strip = &strip[at];
                let first = (part.first * 8) >> right;
                let from =
                    P::of(&strip.samples)[row * side * strip.stride..].chunks_exact(strip.stride);
                let to = room[REACH * stride..].chunks_exact_mut(*stride);
                for (to, from) in to.zip(from).take(side) {
                    to[first..first + strip.stride].copy_from_slice(from);
                }
            }
        }
    }

    /// Smooths a row of squares and the last samples above it, and hands out
    /// its own last samples.
    fn finish_row<P: Pixel>(
        &self,
        row: usize,
        (room, strides): (&mut [Vec<P>], &[usize]),
        tails: &[Shared<'_, P>],
        edges: &mut Edges,
    ) {
        let count = self.extent.0.div_ceil(8);
        let above = row.checked_sub(1).filter(|_| self.limits.is_some());
        for column in 0..count {
            if let Some(above) = above {
                let own = wait(&tails[above], (column + 2).min(count), count);
                for (at, (room, stride)) in room.iter_mut().zip(strides).enumerate() {
                    let width = 64 >> self.shifts(at).0;
                    let x = column * width;
                    copy_rows((&*own.planes[at], x), (room, x), *stride, width);
                }
            }
            if let Some(limits) = &self.limits {
                self.smooth_square((column * 8, row * 8), (room, strides), limits, edges);
            }
            if let Some(above) = above {
                let own = tails[above].0.lock();
                let mut own = own.unwrap_or_else(PoisonError::into_inner);
                for (at, (room, stride)) in room.iter().zip(strides).enumerate() {
                    let width = 64 >> self.shifts(at).0;
                    let x = column * width;
                    copy_rows((room, x), (&mut *own.planes[at], x), *stride, width);
                }
            }
            let (tail, more) = &tails[row];
            let mut own = tail.lock().unwrap_or_else(PoisonError::into_inner);
            for (at, (room, stride)) in room.iter().zip(strides).enumerate() {
                let (right, below) = self.shifts(at);
                let width = 64 >> right;
                let first = (column * width).saturating_sub(REACH);
                let end = (column + 1) * width;
                let from = (&room[(64 >> below) * stride..], first);
                copy_rows(from, (&mut *own.planes[at], first), *stride, end - first);
            }
            own.done = column + 1;
            drop(own);
            if (column + 1).is_multiple_of(STEP) || column + 1 == count {
                more.notify_one();
            }
        }
    }

    /// Smooths the edges of a square of 64 by 64 pixels of all planes. Its
    /// place is counted in 8 pixels.
    fn smooth_square<P: Pixel>(
        &self,
        (column, row): (usize, usize),
        (room, strides): (&mut [Vec<P>], &[usize]),
        limits: &Limits,
        edges: &mut Edges,
    ) {
        let is_here = |part: &&Part| (part.first..part.first + part.columns).contains(&column);
        let Some(part) = self.parts.iter().find(is_here) else {
            return;
        };
        for (at, (room, stride)) in room.iter_mut().zip(strides).enumerate() {
            let halves = if at == 0 { (false, false) } else { self.halves };
            if at < 2 {
                edges.find((column, row), self.extent, halves, |column, row| {
                    let info = &part.infos[row * part.columns + column - part.first];
                    let (width, height) = info.extent();
                    let is_inter = info.references[0] > 0;
                    let has_mode = info.mode >= NEAREST && info.mode != ZERO;
                    let limits = &limits[usize::from(info.segment)];
                    Block {
                        width,
                        height,
                        transform: if at == 0 {
                            info.transform
                        } else {
                            info.tint_transform(halves)
                        },
                        is_whole: info.is_skipped && is_inter,
                        limit: limits[usize::from(info.references[0])][usize::from(has_mode)],
                    }
                });
            }
            let to = Target {
                at: REACH * stride + ((column * 8) >> self.shifts(at).0),
                samples: room,
                stride: *stride,
            };
            P::smooth(to, edges, self.depth);
        }
    }
}

/// Makes room for the samples of columns of tiles. Those that have the right
/// size are used again.
pub(super) fn make_strips<P: Pixel>(
    strips: &mut Vec<Vec<Plane>>,
    widths: impl Iterator<Item = usize>,
    height: usize,
    halves: (bool, bool),
) {
    let mut old = std::mem::take(strips).into_iter();
    for width in widths {
        let mut own = old.next().unwrap_or_default();
        let sizes = [(false, false), halves, halves].map(|(right, below)| {
            let stride = (width.next_multiple_of(8) * 8) >> u32::from(right);
            let rows = (height.next_multiple_of(8) * 8) >> u32::from(below);
            (stride, stride * rows)
        });
        let is_alike = own.len() == 3
            && own.iter().zip(sizes).all(|(own, (stride, count))| {
                own.stride == stride && P::of(&own.samples).len() == count
            });
        if !is_alike {
            own = sizes
                .map(|(stride, count)| Plane {
                    samples: P::pack(vec![P::default(); count]),
                    stride,
                })
                .into();
        }
        strips.push(own);
    }
}

/// Returns the planes of a column of tiles to be written.
pub(super) fn canvases<P: Pixel>(strip: &mut [Plane]) -> Option<[Canvas<'_, P>; 3]> {
    let [bright, blue, red] = strip else {
        return None;
    };
    Some([bright, blue, red].map(|plane| Canvas {
        stride: plane.stride,
        samples: P::of_mut(&mut plane.samples),
    }))
}
