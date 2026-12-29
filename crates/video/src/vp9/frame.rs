//! Decodes a frame from its tiles.

use super::Decoder;
use super::chances::{Chances, Counts};
use super::edges::Limit;
use super::finish::{Finish, Limits, canvases, make_strips};
use super::header::{ANY_FILTER, ANY_SIZE, Header, Kept};
use super::pixel::Pixel;
use super::tables::{FIRST_STEPS, STEPS};
use super::tile::{Part, Plan, Tile};
use crate::vp8::pool::share_out;
use crate::vp8::reference::{Layer, Reference};
use crate::{Broken, Frame, Layout};
use std::sync::Arc;

/// From how many squares of 8 by 8 pixels on more than one thread is used.
const MANY: usize = 640 * 360 / 64;

/// A picture that frames may refer to.
#[derive(Clone, Debug)]
pub(super) struct Slot {
    /// The picture. Its layout is not right if there are only half as many
    /// samples of colour downwards.
    pub frame: Arc<Frame>,
    /// Whether there are half as many samples of colour to the right and
    /// downwards.
    halves: (bool, bool),
}

impl Slot {
    /// Returns the picture as it is shown at some time. There is no layout for
    /// samples of colour that are only halved downwards, so their rows are
    /// repeated.
    pub fn show(self, time: i64) -> Arc<Frame> {
        if self.halves != (false, true) {
            if self.frame.time == time {
                return self.frame;
            }
            return Arc::new(Frame {
                time,
                ..(*self.frame).clone()
            });
        }
        let height = self.frame.height as usize;
        let mut planes = self.frame.planes.clone();
        for plane in &mut planes[1..] {
            let stride = plane.stride;
            match &mut plane.samples {
                crate::Samples::Bytes(samples) => *samples = doubled(samples, stride, height),
                crate::Samples::Words(samples) => *samples = doubled(samples, stride, height),
            }
        }
        Arc::new(Frame {
            time,
            planes,
            ..*self.frame
        })
    }
}

/// Repeats every row.
fn doubled<T: Copy>(samples: &[T], stride: usize, height: usize) -> Vec<T> {
    let rows = (0..height).flat_map(|y| &samples[y / 2 * stride..][..stride]);
    rows.copied().collect()
}

/// What is known about the last frame.
#[derive(Debug)]
pub(super) struct Last {
    /// Its size.
    size: (u32, u32),
    /// Whether it was shown.
    pub is_shown: bool,
    /// Whether it was a key frame.
    is_key: bool,
    /// Its blocks.
    parts: Vec<Part>,
}

/// Returns where a tile starts, in 8 pixels.
fn bound(at: usize, power: u32, count: usize) -> usize {
    (((at * count.div_ceil(8)) >> power) * 8).min(count)
}

/// Splits what follows the chances into tiles, row by row.
fn split_tiles(mut data: &[u8], count: usize) -> Result<Vec<&[u8]>, Broken> {
    /// Why the tiles cannot be split.
    const DAMAGED: Broken = Broken("a tile is cut off");
    let mut out = Vec::with_capacity(count);
    for _ in 1..count {
        let (size, rest) = data.split_first_chunk().ok_or(DAMAGED)?;
        let size = u32::from_be_bytes(*size) as usize;
        let (own, rest) = rest.split_at_checked(size).ok_or(DAMAGED)?;
        out.push(own);
        data = rest;
    }
    out.push(data);
    Ok(out)
}

/// Returns the chances after a frame that adapts them: `old` are those it
/// started from, `chances` what it was read with, and `was_key` tells whether
/// the frame before was a key frame.
pub(super) fn adapted(
    old: &Chances,
    mut chances: Chances,
    counts: &Counts,
    header: &Header,
    size: u8,
    was_key: bool,
) -> Chances {
    let change = if was_key && !header.is_intra {
        128
    } else {
        112
    };
    let mut new = old.clone();
    new.adapt_tokens(counts, change);
    if header.is_intra {
        chances.coefficients = new.coefficients;
        return chances;
    }
    new.adapt_rest(
        counts,
        header.filter == ANY_FILTER,
        size == ANY_SIZE,
        header.has_fine_vectors,
    );
    new
}

/// Finds out how strongly blocks are smoothed.
pub(super) fn limits(header: &Header, kept: &Kept) -> Limits {
    std::array::from_fn(|segment| {
        std::array::from_fn(|reference| {
            std::array::from_fn(|mode| {
                let level = header.level_of(kept, segment, reference, mode == 1);
                (level > 0).then(|| Limit::of(level, header.sharpness))
            })
        })
    })
}

impl Decoder {
    /// Returns the pictures that a frame refers to.
    fn references<'f, P: Pixel>(
        slots: &'f [Option<Slot>; 8],
        header: &Header,
        kept: &Kept,
        most: i32,
    ) -> Result<[Option<Reference<'f, P>>; 3], Broken> {
        let mut out = [None; 3];
        if header.is_intra {
            return Ok(out);
        }
        for (out, slot) in out.iter_mut().zip(header.references) {
            let Some(slot) = &slots[slot] else {
                continue;
            };
            let frame = &*slot.frame;
            if (frame.depth, slot.halves) != (kept.format.depth, kept.format.halves) {
                return Err(Broken("a reference has other samples"));
            }
            let (width, height) = (frame.width, frame.height);
            let can_be = 2 * header.width >= width
                && 2 * header.height >= height
                && header.width <= 16 * width
                && header.height <= 16 * height;
            if !can_be {
                continue;
            }
            let layers = std::array::from_fn(|at| {
                let plane = &frame.planes[at];
                let halves = if at == 0 { (false, false) } else { slot.halves };
                Layer {
                    samples: P::of(&plane.samples),
                    stride: plane.stride,
                    width: width.div_ceil(1 << u32::from(halves.0)) as usize,
                    height: height.div_ceil(1 << u32::from(halves.1)) as usize,
                }
            });
            let scale = |own: u32, other: u32| (i64::from(other) << 14) / i64::from(own);
            *out = Some(Reference {
                layers,
                scale: ((width, height) != (header.width, header.height))
                    .then(|| (scale(header.width, width), scale(header.height, height))),
                most,
            });
        }
        if out.iter().all(Option::is_none) {
            return Err(Broken("no reference has a size that can be used"));
        }
        Ok(out)
    }

    /// Decodes a frame that is not shown again.
    pub(super) fn new_frame<P: Pixel>(
        &mut self,
        header: &Header,
        data: &[u8],
        time: i64,
    ) -> Result<Slot, Broken> {
        let format = self.kept.format;
        let most = (1 << format.depth) - 1;
        let references = Self::references::<P>(&self.slots, header, &self.kept, most)?;
        let mut own = header.chances;
        if header.is_intra || header.is_resilient {
            if header.is_key || header.is_resilient || header.resets == 3 {
                self.saved = Default::default();
            } else if header.resets == 2 {
                self.saved[own] = Default::default();
            }
            own = 0;
        }
        let mut chances = self.saved[own].clone();
        let (head, body) = data
            .get(header.start..)
            .and_then(|rest| rest.split_at_checked(header.size))
            .ok_or(Broken("the chances are cut off"))?;
        let (size, pairs) = header.read_chances(head, &mut chances)?;
        let extent = (
            header.width.div_ceil(8) as usize,
            header.height.div_ceil(8) as usize,
        );
        let last = self.last.take();
        let is_alike = |last: &Last| last.size == (header.width, header.height);
        let has_size = last.as_ref().is_some_and(is_alike);
        if !has_size || header.is_intra || header.is_resilient {
            self.segments.clear();
            self.segments.resize(extent.0 * extent.1, 0);
        }
        let has_last = has_size && !header.is_resilient;
        let kept = &self.kept;
        let depth = usize::from(format.depth - 8) / 2;
        let steps = std::array::from_fn(|segment| {
            let own = header.coarseness_of(kept, segment);
            let at = |more: i32| (own + more).clamp(0, 255) as usize;
            let [first, tint_first, tint] = header.coarser.map(at);
            [
                [FIRST_STEPS[depth][first], STEPS[depth][at(0)]].map(i32::from),
                [FIRST_STEPS[depth][tint_first], STEPS[depth][tint]].map(i32::from),
            ]
        });
        let plan = Plan {
            header,
            kept,
            chances: &chances,
            extent,
            size,
            pairs,
            steps,
            references,
            last: last
                .as_ref()
                .filter(|last| has_last && last.is_shown)
                .map(|last| &last.parts[..]),
            segments: &self.segments,
            most,
        };
        let (columns, rows) = (1 << header.tiles.0, 1 << header.tiles.1);
        let tiles = split_tiles(body, columns * rows)?;
        let like = Frame {
            width: header.width,
            height: header.height,
            depth: format.depth,
            layout: match format.halves {
                (true, true) => Layout::Half,
                (true, false) => Layout::HalfWide,
                (false, _) => Layout::Full,
            },
            meaning: format.meaning,
            planes: Vec::new(),
            time,
        };
        let mut frame = self.pool.take::<P>(like, format.halves);
        let threads = if extent.0 * extent.1 < MANY {
            1
        } else {
            self.threads
        };
        let bounds = (0..columns).map(|column| {
            let first = bound(column, header.tiles.0, extent.0);
            (first, bound(column + 1, header.tiles.0, extent.0) - first)
        });
        let widths = bounds.clone().map(|(_, columns)| columns);
        make_strips::<P>(&mut self.strips, widths, extent.1, format.halves);
        let mut done: Vec<_> = (0..columns).map(|_| None).collect();
        let jobs = self
            .strips
            .iter_mut()
            .zip(bounds)
            .zip(&mut done)
            .enumerate();
        share_out(threads.min(columns), jobs, || {
            |(column, ((strip, (first, count)), done))| {
                let part = Part {
                    first,
                    columns: count,
                    infos: Vec::new(),
                };
                *done = canvases::<P>(strip).and_then(|planes| {
                    let mut tile = Tile::new(&plan, planes, part);
                    for row in 0..rows {
                        let height = |at: usize| bound(at, header.tiles.1, extent.1);
                        let own = height(row)..height(row + 1);
                        tile.decode(tiles[row * columns + column], own);
                    }
                    tile.finish()
                });
            }
        });
        let mut counts = Box::<Counts>::default();
        let mut parts = Vec::with_capacity(columns);
        for done in done {
            let (part, own) = done.ok_or(Broken("a tile is damaged"))?;
            counts.add(&own);
            parts.push(part);
        }
        let finish = Finish {
            parts: &parts,
            strips: &self.strips,
            limits: (header.level > 0).then(|| limits(header, kept)),
            extent,
            halves: format.halves,
            depth: format.depth,
        };
        finish.run::<P>(&mut frame.planes, threads);
        if !header.is_resilient && !header.is_parallel {
            let was_key = last.as_ref().is_some_and(|last| last.is_key);
            let old = &self.saved[own];
            chances = adapted(old, chances, &counts, header, size, was_key);
        }
        if header.keeps_chances {
            self.saved[own] = chances;
        }
        if header.map.is_some() {
            for part in &parts {
                let rows = self.segments.chunks_exact_mut(extent.0);
                for (own, infos) in rows.zip(part.infos.chunks_exact(part.columns)) {
                    let own = &mut own[part.first..part.first + part.columns];
                    for (own, info) in own.iter_mut().zip(infos) {
                        *own = info.segment;
                    }
                }
            }
        }
        self.last = Some(Last {
            size: (header.width, header.height),
            is_shown: header.is_shown,
            is_key: header.is_key,
            parts,
        });
        let frame = self.pool.share(frame);
        let slot = Slot {
            frame,
            halves: format.halves,
        };
        for (at, own) in self.slots.iter_mut().enumerate() {
            if header.refreshes >> at & 1 == 1 {
                *own = Some(slot.clone());
            }
        }
        Ok(slot)
    }
}
