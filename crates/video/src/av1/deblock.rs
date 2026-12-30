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
    limit: i16,
    /// How much both sides may differ.
    edge_limit: i16,
    /// How much pixels next to the edge may differ to change two pixels.
    high_limit: i16,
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
            limit: (limit << scale) as i16,
            edge_limit: ((2 * (level + 2) + limit) << scale) as i16,
            high_limit: ((level >> 4) << scale) as i16,
            length,
        }
    }
}

/// Pixels of `L` lines across an edge, which lies in the middle. They have at
/// most 12 bits, so that no sum below leaves 16.
type Lines<const L: usize> = [[i16; L]; 2 * REACH];

/// For each line all bits or none.
type Mask<const L: usize> = [i16; L];

/// Returns the greatest distance of pairs of pixels in each line.
#[inline(always)]
fn farthest<const L: usize, const N: usize>(pairs: [[&[i16; L]; 2]; N]) -> [i16; L] {
    let mut most = [0; L];
    for [one, other] in pairs {
        for lane in 0..L {
            most[lane] = most[lane].max((one[lane] - other[lane]).abs());
        }
    }
    most
}

/// Returns where values are at most a limit.
#[inline(always)]
fn within<const L: usize>(values: &[i16; L], limit: i16) -> Mask<L> {
    std::array::from_fn(|lane| -i16::from(values[lane] <= limit))
}

/// Reports whether a mask has any line.
#[inline(always)]
fn has_any<const L: usize>(mask: &Mask<L>) -> bool {
    mask.iter().fold(0, |all, own| all | own) != 0
}

/// Smooths pixels.
#[inline(always)]
fn smooth<const L: usize>(lines: &mut Lines<L>, strength: &Strength, depth: u32) {
    let own = *lines;
    let q = |at: usize| &own[REACH + at];
    let p = |at: usize| &own[REACH - 1 - at];
    let length = strength.length;
    let near = farthest([[p(1), p(0)], [q(1), q(0)]]);
    let far = match length {
        4 => near,
        6 => farthest([[p(1), p(0)], [q(1), q(0)], [p(2), p(1)], [q(2), q(1)]]),
        _ => farthest([
            [p(1), p(0)],
            [q(1), q(0)],
            [p(2), p(1)],
            [q(2), q(1)],
            [p(3), p(2)],
            [q(3), q(2)],
        ]),
    };
    let across: [i16; L] = std::array::from_fn(|lane| {
        (p(0)[lane] - q(0)[lane]).abs() * 2 + (p(1)[lane] - q(1)[lane]).abs() / 2
    });
    let (is_calm, is_even) = (
        within(&far, strength.limit),
        within(&across, strength.edge_limit),
    );
    let is_on: Mask<L> = std::array::from_fn(|lane| is_calm[lane] & is_even[lane]);
    if !has_any(&is_on) {
        return;
    }
    let flat_limit = 1 << (depth - 8);
    let from_edge = match length {
        4 => [i16::MAX; L],
        6 => farthest([[p(1), p(0)], [q(1), q(0)], [p(2), p(0)], [q(2), q(0)]]),
        _ => farthest([
            [p(1), p(0)],
            [q(1), q(0)],
            [p(2), p(0)],
            [q(2), q(0)],
            [p(3), p(0)],
            [q(3), q(0)],
        ]),
    };
    let is_flat = within(&from_edge, flat_limit);
    let narrow: Mask<L> = std::array::from_fn(|lane| is_on[lane] & !is_flat[lane]);
    if has_any(&narrow) {
        smooth_narrow(lines, &narrow, &within(&near, strength.high_limit), depth);
    }
    let flat: Mask<L> = std::array::from_fn(|lane| is_on[lane] & is_flat[lane]);
    if !has_any(&flat) {
        return;
    }
    if length == 6 {
        wide::<L, 2, 1>(&own, &flat, 3, lines);
        return;
    }
    let mut widest = [0; L];
    if length == 16 {
        let from_edge = farthest([
            [p(4), p(0)],
            [q(4), q(0)],
            [p(5), p(0)],
            [q(5), q(0)],
            [p(6), p(0)],
            [q(6), q(0)],
        ]);
        let is_flat = within(&from_edge, flat_limit);
        widest = std::array::from_fn(|lane| flat[lane] & is_flat[lane]);
    }
    let rest: Mask<L> = std::array::from_fn(|lane| flat[lane] & !widest[lane]);
    if has_any(&rest) {
        wide::<L, 3, 0>(&own, &rest, 3, lines);
    }
    if has_any(&widest) {
        wide::<L, 6, 1>(&own, &widest, 4, lines);
    }
}

/// Changes one or two pixels on both sides in the lines of a mask. `is_low`
/// tells where pixels next to the edge are alike, so that two are changed.
#[inline(always)]
fn smooth_narrow<const L: usize>(
    lines: &mut Lines<L>,
    mask: &Mask<L>,
    is_low: &Mask<L>,
    depth: u32,
) {
    let half = 1i16 << (depth - 1);
    let (least, most) = (-half, half - 1);
    let pixels: [[i16; L]; 4] = std::array::from_fn(|at| lines[REACH - 2 + at]);
    let mut made = pixels;
    for lane in 0..L {
        let [p1, p0, q0, q1] = [0, 1, 2, 3].map(|at| pixels[at][lane] - half);
        let start = (p1 - q1).clamp(least, most) & !is_low[lane];
        let change = (start + 3 * (q0 - p0)).clamp(least, most);
        let one = (change + 4).min(most) >> 3;
        let two = (change + 3).min(most) >> 3;
        let outer = ((one + 1) >> 1) & is_low[lane];
        made[0][lane] = (p1 + outer).clamp(least, most) + half;
        made[1][lane] = (p0 + two).clamp(least, most) + half;
        made[2][lane] = (q0 - one).clamp(least, most) + half;
        made[3][lane] = (q1 - outer).clamp(least, most) + half;
    }
    for (line, made) in lines[REACH - 2..].iter_mut().zip(&made) {
        choose(line, made, mask);
    }
}

/// Puts new values in the lines of a mask.
#[inline(always)]
fn choose<const L: usize>(line: &mut [i16; L], made: &[i16; L], mask: &Mask<L>) {
    for lane in 0..L {
        line[lane] = made[lane] & mask[lane] | line[lane] & !mask[lane];
    }
}

/// Replaces `N` pixels on both sides by means of `2 * N + 1` around them. The
/// `D` nearest ones on both sides count twice, as does the pixel itself. Sums
/// go on from pixel to pixel and take up to 16 bits without a sign.
#[inline(always)]
fn wide<const L: usize, const N: usize, const D: usize>(
    own: &Lines<L>,
    mask: &Mask<L>,
    bits: u32,
    lines: &mut Lines<L>,
) {
    let (first, last) = (REACH - N - 1, REACH + N);
    let pixel = |at: usize| &own[at.clamp(first, last)];
    let start = REACH - N;
    let mut sum = [1u16 << bits >> 1; L];
    let mut add = |from: &[i16; L]| {
        for lane in 0..L {
            sum[lane] = sum[lane].wrapping_add(from[lane] as u16);
        }
    };
    for from in 0..=2 * N {
        add(pixel((start + from).saturating_sub(N)));
    }
    for from in 0..=2 * D {
        add(pixel(start + from - D));
    }
    for at in start..REACH + N {
        let made: [i16; L] = std::array::from_fn(|lane| (sum[lane] >> bits) as i16);
        choose(&mut lines[at], &made, mask);
        let come = [pixel(at + 1 + N), pixel(at + 1 + D)];
        let gone = [pixel(at.saturating_sub(N)), pixel(at - D)];
        for lane in 0..L {
            sum[lane] = sum[lane]
                .wrapping_add((come[0][lane] + come[1][lane]) as u16)
                .wrapping_sub((gone[0][lane] + gone[1][lane]) as u16);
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
    #[inline(always)]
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
                smooth_across(pixels, stride, column * 4, &strength, depth);
            }
            column += own_size.columns();
            (before, size) = (own, own_size);
        }
    }

    /// Smooths the edges between rows of some columns.
    #[inline(always)]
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
    #[inline(always)]
    fn smooth_down(&self, area: &mut Area, y: usize, [x, end]: [usize; 2], strength: &Strength) {
        let depth = self.frame.sequence.depth;
        let mut x = x;
        while x + 16 <= end {
            smooth_down::<16>(area, x, y, strength, depth);
            x += 16;
        }
        if x + 8 <= end {
            smooth_down::<8>(area, x, y, strength, depth);
            x += 8;
        }
        if x < end {
            smooth_down::<4>(area, x, y, strength, depth);
        }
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
            lines[REACH - reach + at][lane] = *own as i16;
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
        lines[REACH - reach + at] = row.map(|own| own as i16);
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
            crate::wide(
                #[inline(always)]
                || {
                    for (at, pixels) in part.chunks_exact_mut(4 * stride).enumerate() {
                        plane.across(first + at, pixels, stride);
                    }
                },
            );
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
        |_, (index, columns, mut area)| {
            let plane = of_plane(index);
            crate::wide(
                #[inline(always)]
                || plane.down(columns, &mut area),
            );
        },
    );
}
