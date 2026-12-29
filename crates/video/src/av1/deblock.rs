//! Smooths the edges between transforms.

use super::area::Area;
use super::block::{Cell, Frame, ITSELF};
use super::shape::Shape;
use super::store::Picture;
use super::threads;

/// How many pixels on each side of an edge are looked at at most.
const REACH: usize = 7;

/// How strongly an edge is smoothed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Strength {
    /// How much pixels next to each other may differ.
    limit: i32,
    /// How much both sides may differ.
    edge_limit: i32,
    /// How much pixels next to the edge may differ to change two pixels.
    high_limit: i32,
    /// How many pixels are looked at: 4, 6, 8 or 16.
    length: usize,
}

impl Strength {
    /// Finds out the strength for a level.
    fn new(level: u8, sharpness: i32, depth: u32, length: usize) -> Strength {
        let level = i32::from(level);
        let shift = i32::from(sharpness > 0) + i32::from(sharpness > 4);
        let most = if sharpness > 0 { 9 - sharpness } else { 63 };
        let limit = (level >> shift).clamp(1, most);
        let scale = depth - 8;
        Strength {
            limit: limit << scale,
            edge_limit: (2 * (level + 2) + limit) << scale,
            high_limit: (level >> 4) << scale,
            length,
        }
    }
}

/// Pixels of `L` lines across an edge, which lies in the middle.
type Lines<const L: usize> = [[i32; L]; 2 * REACH];

/// Smooths pixels.
#[inline(always)]
fn smooth<const L: usize>(lines: &mut Lines<L>, strength: &Strength, depth: u32) {
    let own = *lines;
    let q = |at: usize| &own[REACH + at];
    let p = |at: usize| &own[REACH - 1 - at];
    let length = strength.length;
    let mut is_on = [false; L];
    let mut is_high = [false; L];
    let mut is_flat = [false; L];
    let mut is_very_flat = [false; L];
    let flat_limit = 1 << (depth - 8);
    for lane in 0..L {
        let differ = |one: &[i32; L], other: &[i32; L]| (one[lane] - other[lane]).abs();
        let near = differ(p(1), p(0)).max(differ(q(1), q(0)));
        let mut far = near;
        let mut from_edge = near.max(differ(p(2), p(0))).max(differ(q(2), q(0)));
        if length >= 6 {
            far = far.max(differ(p(2), p(1))).max(differ(q(2), q(1)));
        }
        if length >= 8 {
            far = far.max(differ(p(3), p(2))).max(differ(q(3), q(2)));
            from_edge = from_edge.max(differ(p(3), p(0))).max(differ(q(3), q(0)));
        }
        let across = differ(p(0), q(0)) * 2 + differ(p(1), q(1)) / 2;
        is_on[lane] = far <= strength.limit && across <= strength.edge_limit;
        is_high[lane] = near > strength.high_limit;
        is_flat[lane] = length >= 6 && from_edge <= flat_limit;
        let mut farthest = 0;
        for at in 4..7 {
            farthest = farthest.max(differ(p(at), p(0))).max(differ(q(at), q(0)));
        }
        is_very_flat[lane] = length == 16 && farthest <= flat_limit;
    }
    if !is_on.contains(&true) {
        return;
    }
    let most = (1i32 << (depth - 1)) - 1;
    let least = -most - 1;
    let half = 1 << (depth - 1);
    for lane in 0..L {
        let [p1, p0, q0, q1] = [p(1), p(0), q(0), q(1)].map(|own| own[lane] - half);
        let start = if is_high[lane] {
            (p1 - q1).clamp(least, most)
        } else {
            0
        };
        let change = (start + 3 * (q0 - p0)).clamp(least, most);
        let one = (change + 4).clamp(least, most) >> 3;
        let two = (change + 3).clamp(least, most) >> 3;
        let outer = if is_high[lane] { 0 } else { (one + 1) >> 1 };
        let new = [
            (p1 + outer).clamp(least, most) + half,
            (p0 + two).clamp(least, most) + half,
            (q0 - one).clamp(least, most) + half,
            (q1 - outer).clamp(least, most) + half,
        ];
        let is_on = is_on[lane] && !is_flat[lane];
        for (at, new) in new.into_iter().enumerate() {
            let to = &mut lines[REACH - 2 + at][lane];
            *to = if is_on { new } else { *to };
        }
    }
    if !(0..L).any(|lane| is_on[lane] && is_flat[lane]) {
        return;
    }
    match length {
        6 => {
            let mask = std::array::from_fn(|lane| is_on[lane] && is_flat[lane]);
            wide::<L, 2, 1>(&own, &mask, 3, lines);
        }
        _ => {
            let mask =
                std::array::from_fn(|lane| is_on[lane] && is_flat[lane] && !is_very_flat[lane]);
            wide::<L, 3, 0>(&own, &mask, 3, lines);
            let mask: [bool; L] =
                std::array::from_fn(|lane| is_on[lane] && is_flat[lane] && is_very_flat[lane]);
            if mask.contains(&true) {
                wide::<L, 6, 1>(&own, &mask, 4, lines);
            }
        }
    }
}

/// Replaces `N` pixels on both sides by means of `2 * N + 1` around them. The
/// `D` nearest ones on both sides count twice, as does the pixel itself.
#[inline(always)]
fn wide<const L: usize, const N: usize, const D: usize>(
    own: &Lines<L>,
    mask: &[bool; L],
    bits: u32,
    lines: &mut Lines<L>,
) {
    let first = REACH - N - 1;
    let last = REACH + N;
    let pixel = |at: usize| &own[at.clamp(first, last)];
    let changed = lines.iter_mut().enumerate();
    for (to, line) in changed.take(REACH + N).skip(REACH - N) {
        for lane in 0..L {
            let mut sum = 1 << bits >> 1;
            for from in 0..=2 * N {
                sum += pixel((to + from).saturating_sub(N))[lane];
            }
            for from in 0..=2 * D {
                sum += pixel(to + from - D)[lane];
            }
            let to = &mut line[lane];
            *to = if mask[lane] { sum >> bits } else { *to };
        }
    }
}

/// A plane whose edges are smoothed.
struct Plane<'a> {
    /// The frame.
    frame: &'a Frame<'a>,
    /// What is known about blocks.
    cells: &'a [Cell],
    /// The number of the plane.
    index: usize,
    /// By how many bits places are smaller.
    shifts: (u32, u32),
}

impl Plane<'_> {
    /// Returns what is known about 4 by 4 pixels of the plane.
    #[inline(always)]
    fn cell(&self, row: usize, column: usize) -> &Cell {
        let (across, down) = self.shifts;
        let row = row << down | down as usize;
        let column = column << across | across as usize;
        &self.cells[row * self.frame.columns + column]
    }

    /// Returns the size of the transform of a block.
    #[inline(always)]
    fn transform(&self, cell: &Cell) -> Shape {
        if self.index == 0 {
            cell.transform
        } else {
            self.frame.colour_transform(cell.shape, cell.segment)
        }
    }

    /// Finds out how strongly an edge between two transforms is smoothed.
    /// `powers` are those of their lengths and `is_block_edge` says whether
    /// they belong to different blocks.
    #[inline]
    fn strength(
        &self,
        cells: [&Cell; 2],
        powers: [u8; 2],
        is_block_edge: bool,
        is_down: bool,
    ) -> Option<Strength> {
        let [before, own] = cells;
        if !is_block_edge && own.is(Cell::SKIP) && own.references[0] > ITSELF {
            return None;
        }
        let which = if self.index == 0 {
            usize::from(is_down)
        } else {
            self.index + 1
        };
        let level = match own.levels[which] {
            0 => before.levels[which],
            level => level,
        };
        if level == 0 {
            return None;
        }
        let length = match (powers[0].min(powers[1]), self.index) {
            (0, _) => 4,
            (_, 1..) => 6,
            (1, _) => 8,
            _ => 16,
        };
        let sharpness = self.frame.header.loop_filter.sharpness;
        let depth = self.frame.sequence.depth;
        Some(Strength::new(level, sharpness, depth, length))
    }

    /// Smooths the edges between columns in four rows of pixels.
    fn across(&self, row: usize, pixels: &mut [u16], stride: usize) {
        let depth = self.frame.sequence.depth;
        let (across, _) = self.shifts;
        let width = self.frame.header.size.width as usize;
        let end = width.div_ceil(4 << across);
        let mut before = self.cell(row, 0);
        let mut size = self.transform(before);
        let mut column = size.columns();
        while column < end {
            let own = self.cell(row, column);
            let own_size = self.transform(own);
            let block = own.shape.halved(self.shifts);
            let is_block_edge = column.is_multiple_of(block.columns());
            let powers = [size.across, own_size.across];
            let strength = self.strength([before, own], powers, is_block_edge, false);
            if let Some(strength) = strength {
                crate::wide(
                    #[inline(always)]
                    || smooth_across(pixels, stride, column * 4, &strength, depth),
                );
            }
            column += own_size.columns();
            (before, size) = (own, own_size);
        }
    }

    /// Smooths the edges between rows of some columns.
    fn down(&self, columns: [usize; 2], area: &mut Area) {
        let (across, down) = self.shifts;
        let size = &self.frame.header.size;
        let end_row = (size.height as usize).div_ceil(4 << down);
        let end = columns[1].min((size.width as usize).div_ceil(4 << across));
        for row in 1..end_row {
            let mut column = columns[0];
            while column < end {
                let own = self.cell(row, column);
                let own_size = self.transform(own);
                let start = column;
                column = (column + own_size.columns()).min(end);
                if row % own_size.rows() != 0 {
                    continue;
                }
                let block = own.shape.halved(self.shifts);
                let is_block_edge = row % block.rows() == 0;
                let mut part = start;
                while part < column {
                    let before = self.cell(row - 1, part);
                    let before_size = self.transform(before);
                    let first = part;
                    part =
                        (part - part % before_size.columns() + before_size.columns()).min(column);
                    let powers = [before_size.down, own_size.down];
                    let strength = self.strength([before, own], powers, is_block_edge, true);
                    if let Some(strength) = strength {
                        self.smooth_down(area, row * 4, [first * 4, part * 4], &strength);
                    }
                }
            }
        }
    }

    /// Smooths an edge between rows.
    fn smooth_down(&self, area: &mut Area, y: usize, [x, end]: [usize; 2], strength: &Strength) {
        let depth = self.frame.sequence.depth;
        crate::wide(
            #[inline(always)]
            || {
                let mut x = x;
                while x + 8 <= end {
                    smooth_down::<8>(area, x, y, strength, depth);
                    x += 8;
                }
                if x < end {
                    smooth_down::<4>(area, x, y, strength, depth);
                }
            },
        );
    }
}

/// Returns how many pixels on each side are read for a length.
#[inline(always)]
fn reach(length: usize) -> usize {
    match length {
        4 => 2,
        6 => 3,
        8 => 4,
        _ => REACH,
    }
}

/// Smooths an edge between columns in four rows.
#[inline(always)]
fn smooth_across(pixels: &mut [u16], stride: usize, x: usize, strength: &Strength, depth: u32) {
    let reach = reach(strength.length);
    let mut lines = [[0; 4]; 2 * REACH];
    for lane in 0..4 {
        let row = &pixels[lane * stride + x - reach..][..2 * reach];
        for (at, own) in row.iter().enumerate() {
            lines[REACH - reach + at][lane] = i32::from(*own);
        }
    }
    smooth(&mut lines, strength, depth);
    for lane in 0..4 {
        let row = &mut pixels[lane * stride + x - reach..][..2 * reach];
        for (at, own) in row.iter_mut().enumerate() {
            *own = lines[REACH - reach + at][lane] as u16;
        }
    }
}

/// Smooths an edge between rows in `L` columns.
#[inline(always)]
fn smooth_down<const L: usize>(
    area: &mut Area,
    x: usize,
    y: usize,
    strength: &Strength,
    depth: u32,
) {
    let reach = reach(strength.length);
    let mut lines = [[0; L]; 2 * REACH];
    for at in 0..2 * reach {
        let row: &[u16; L] = area
            .row(x, y - reach + at, L)
            .first_chunk()
            .expect("the row is that long");
        lines[REACH - reach + at] = row.map(i32::from);
    }
    smooth(&mut lines, strength, depth);
    for at in 0..2 * reach {
        let row = area.row_mut(x, y - reach + at, L);
        for (own, line) in row.iter_mut().zip(&lines[REACH - reach + at]) {
            *own = *line as u16;
        }
    }
}

/// Smooths all edges of a frame.
pub(super) fn run(frame: &Frame, cells: &[Cell], picture: &mut Picture, threads: usize) {
    let levels = &frame.header.loop_filter.levels;
    if levels[0] == 0 && levels[1] == 0 {
        return;
    }
    let planes = frame.sequence.planes();
    let of_plane = |index: usize| Plane {
        frame,
        cells,
        index,
        shifts: frame.shifts(index),
    };
    let is_on = |index: usize| index < planes && (index == 0 || levels[index + 1] > 0);
    let mut jobs = Vec::new();
    let all = picture.planes.iter_mut().zip(picture.strides).enumerate();
    for (index, (pixels, stride)) in all.filter(|(index, _)| is_on(*index)) {
        let rows = (frame.header.size.height as usize).div_ceil(4 << frame.shifts(index).1);
        for (at, part) in pixels[..rows * 4 * stride]
            .chunks_mut(16 * stride * 4)
            .enumerate()
        {
            jobs.push((index, at * 16, part, stride));
        }
    }
    threads::each(
        jobs,
        threads,
        || (),
        |_, (index, first, part, stride)| {
            let plane = of_plane(index);
            for (at, pixels) in part.chunks_exact_mut(4 * stride).enumerate() {
                plane.across(first + at, pixels, stride);
            }
        },
    );
    let mut jobs = Vec::new();
    let all = picture.planes.iter_mut().zip(picture.strides).enumerate();
    for (index, (pixels, stride)) in all.filter(|(index, _)| is_on(*index)) {
        let step = stride.div_ceil(threads).next_multiple_of(64);
        let mut columns: Vec<usize> = (0..stride).step_by(step).collect();
        columns.push(stride);
        let rows = [0, pixels.len() / stride];
        let areas = Area::split(pixels, stride, &columns, &rows);
        for (area, columns) in areas.into_iter().zip(columns.windows(2)) {
            jobs.push((index, [columns[0] / 4, columns[1] / 4], area));
        }
    }
    threads::each(
        jobs,
        threads,
        || (),
        |_, (index, columns, mut area)| of_plane(index).down(columns, &mut area),
    );
}
