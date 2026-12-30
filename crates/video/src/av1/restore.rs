//! Stretches frames and restores what was lost in them.

use super::block::Frame;
use super::header::Restoration;
use super::store::Picture;
use super::tables;
use super::threads;
use super::weigh::{Finish, weigh};

/// Reach and strength of both box filters of each set of guided filters. A
/// filter without reach is off.
pub(super) const GUIDES: [[(usize, u32); 2]; 16] = [
    [(2, 12), (1, 4)],
    [(2, 15), (1, 6)],
    [(2, 18), (1, 8)],
    [(2, 21), (1, 9)],
    [(2, 24), (1, 10)],
    [(2, 29), (1, 11)],
    [(2, 36), (1, 12)],
    [(2, 45), (1, 13)],
    [(2, 56), (1, 14)],
    [(2, 68), (1, 15)],
    [(0, 0), (1, 5)],
    [(0, 0), (1, 8)],
    [(0, 0), (1, 11)],
    [(0, 0), (1, 14)],
    [(2, 30), (0, 0)],
    [(2, 75), (0, 0)],
];

/// The filter that restores a part of a plane.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Unit {
    /// None.
    #[default]
    None,
    /// A Wiener filter, given by its numbers down and across.
    Wiener([[i32; 3]; 2]),
    /// A guided filter, given by its set and the weights of both parts.
    Guided(usize, [i32; 2]),
}

/// Stretches a row.
#[inline(always)]
fn stretch_row(from: &[u16], start: i32, step: i32, depth: u32, out: &mut [u16]) {
    let filters = &*tables::STRETCH_FILTERS;
    let most = (1i32 << depth) - 1;
    let last = from.len() as i32 - 1;
    for (x, to) in out.iter_mut().enumerate() {
        let place = start + x as i32 * step - (1 << 14);
        let first = (place >> 14) - 3;
        let taps = &filters[(place & 0x3fff) as usize >> 8];
        let mut sum = 64;
        for (at, tap) in taps.iter().enumerate() {
            let pixel = from[(first + at as i32).clamp(0, last) as usize];
            sum += i32::from(pixel) * i32::from(*tap);
        }
        *to = (sum >> 7).clamp(0, most) as u16;
    }
}

/// Stretches a frame to its full width.
pub(super) fn stretch(frame: &Frame, picture: &Picture, out: &mut Picture, threads: usize) {
    let size = &frame.header.size;
    let depth = frame.sequence.depth;
    let mut jobs = Vec::new();
    let all = out.planes.iter_mut().zip(out.strides);
    for (plane, (pixels, stride)) in all.take(frame.sequence.planes()).enumerate() {
        let (across, down) = frame.shifts(plane);
        let height = (size.height as usize).div_ceil(1 << down);
        for (at, part) in pixels[..height * stride]
            .chunks_mut(32 * stride)
            .enumerate()
        {
            jobs.push((plane, at * 32, part, across, stride));
        }
    }
    threads::each(
        jobs,
        threads,
        || (),
        |_, (plane, first, part, across, stride)| {
            let small = size.width.div_ceil(1 << across) as i32;
            let large = size.full_width.div_ceil(1 << across) as i32;
            let step = ((small << 14) + large / 2) / large;
            let error = large * step - (small << 14);
            let start = (-((large - small) << 13) + large / 2) / large + 128 - error / 2;
            let start = start & 0x3fff;
            let end = (frame.columns * 4) >> across;
            for (at, out) in part.chunks_exact_mut(stride).enumerate() {
                let from = &picture.row(plane, first + at)[..end];
                let out = &mut out[..large as usize];
                crate::wide(
                    #[inline(always)]
                    || stretch_row(from, start, step, depth, out),
                );
            }
        },
    );
}

/// How many pixels around a stripe are looked at.
const REACH: usize = 3;
/// The most rows of a stripe with those around it.
const ROWS: usize = 64 + 2 * REACH;

/// Room for filters.
struct Room {
    /// The rows of a stripe with pixels around them.
    source: Vec<u16>,
    /// What is computed in between, for each row and column.
    middle: Vec<i32>,
    /// What a Wiener filter computes in between. There is one more row.
    sums: Vec<i16>,
    /// Weights and means of a box filter, for each row and column.
    boxes: [Vec<i32>; 2],
    /// The results of both box filters.
    results: [Vec<i32>; 2],
}

thread_local! {
    /// The room of a thread that restores nothing now.
    static ROOM: threads::Home<Room> = const { threads::Home::new(None) };
}

/// Applies a Wiener filter to a part of a stripe.
fn wiener(
    source: (&[u16], usize),
    numbers: &[[i32; 3]; 2],
    depth: u32,
    middle: &mut [i16],
    [width, height]: [usize; 2],
    out: (&mut [u16], usize),
) {
    let taps = numbers
        .map(|[a, b, c]| [a, b, c, 128 - 2 * (a + b + c), c, b, a, 0].map(|weight| weight as i16));
    let shift = if depth == 12 { 5 } else { 3 };
    let offset = 1 << (depth + 6 - shift);
    let limit = (1 << (depth + 8 - shift)) - 1;
    let finish = Finish {
        limits: [-offset as i16, (limit - offset) as i16],
        ..Finish::cut(shift)
    };
    let to = (&mut *middle, width);
    weigh(source, 1, &taps[1], &finish, to, [width, height + 6]);
    let finish = Finish {
        limits: [0, ((1 << depth) - 1) as i16],
        ..Finish::cut(14 - shift)
    };
    let from = (&*middle, width);
    weigh(from, width, &taps[0], &finish, out, [width, height]);
}

/// Computes the weights and means of a box filter for the rows around a part
/// of a stripe, each `STEP`th one. The filter looks at `2 * R + 1` pixels in
/// both directions.
#[inline(always)]
fn boxes<const R: usize, const STEP: usize>(
    source: &[u16],
    stride: usize,
    strength: u32,
    depth: u32,
    middle: &mut [i32],
    [width, height]: [usize; 2],
    out: &mut [Vec<i32>; 2],
) {
    let side = 2 * R + 1;
    let count = (side * side) as u32;
    let divisor = count * count * strength;
    let scale = ((1 << 20) + divisor / 2) / divisor;
    let part = (4096 + count / 2) / count;
    let extra = depth - 8;
    let own = width + 2;
    let columns = own + 2 * R;
    let (squares, sums) = middle.split_at_mut(columns);
    let sums = &mut sums[..columns];
    let [weights, means] = out;
    for line in (0..height + 2).step_by(STEP) {
        squares.fill(0);
        sums.fill(0);
        for near in 0..side {
            let row = &source[(line + near + 2 - R) * stride + 2 - R..][..columns];
            for x in 0..columns {
                let pixel = i32::from(row[x]);
                squares[x] += pixel * pixel;
                sums[x] += pixel;
            }
        }
        let weights = &mut weights[line * own..][..own];
        let means = &mut means[line * own..][..own];
        for x in 0..own {
            let mut square = 0;
            let mut sum = 0;
            for near in 0..side {
                square += squares[x + near];
                sum += sums[x + near];
            }
            let (square, sum) = (square as u32, sum as u32);
            let a = (square + (1 << (2 * extra) >> 1)) >> (2 * extra);
            let d = (sum + (1 << extra >> 1)) >> extra;
            let spread = (a * count).saturating_sub(d * d);
            let z = (spread.wrapping_mul(scale).wrapping_add(1 << 19)) >> 20;
            let weight = WEIGHTS[z.min(255) as usize];
            weights[x] = weight;
            let mean = (256 - weight as u32).wrapping_mul(sum).wrapping_mul(part);
            means[x] = (mean.wrapping_add(1 << 11) >> 12) as i32;
        }
    }
}

/// The weights of pixels themselves by how much their surroundings spread.
static WEIGHTS: [i32; 256] = {
    let mut all = [256; 256];
    all[0] = 1;
    let mut at = 1;
    while at < 255 {
        all[at] = ((at << 8) + at / 2) as i32 / (at as i32 + 1);
        at += 1;
    }
    all
};

/// Adds the nine numbers around a place, those straight above, below and
/// beside it `near` times and the others `far` times.
#[inline(always)]
fn around(rows: [&[i32]; 3], x: usize, near: i32, far: i32) -> i32 {
    let [above, own, below] = rows;
    let straight = above[x + 1] + own[x] + own[x + 1] + own[x + 2] + below[x + 1];
    let corners = above[x] + above[x + 2] + below[x] + below[x + 2];
    straight * near + corners * far
}

/// Applies the first box filter, which looks at each second row only.
#[inline(always)]
fn coarse(
    source: &[u16],
    stride: usize,
    boxes: &[Vec<i32>; 2],
    [width, height]: [usize; 2],
    out: &mut [i32],
) {
    let own = width + 2;
    let row = |of: usize, line: usize| &boxes[of][line * own..][..own];
    for (line, out) in out.chunks_exact_mut(width).take(height).enumerate() {
        let pixels = &source[(line + REACH) * stride + REACH..][..width];
        if line % 2 == 0 {
            let above = [row(0, line), row(1, line)];
            let below = [row(0, line + 2), row(1, line + 2)];
            for x in 0..width {
                let sum = |of: usize| {
                    (above[of][x + 1] + below[of][x + 1]) * 6
                        + (above[of][x] + above[of][x + 2] + below[of][x] + below[of][x + 2]) * 5
                };
                let value = sum(0) * i32::from(pixels[x]) + sum(1);
                out[x] = (value + (1 << 8)) >> 9;
            }
        } else {
            let same = [row(0, line + 1), row(1, line + 1)];
            for x in 0..width {
                let sum = |of: usize| same[of][x + 1] * 6 + (same[of][x] + same[of][x + 2]) * 5;
                let value = sum(0) * i32::from(pixels[x]) + sum(1);
                out[x] = (value + (1 << 7)) >> 8;
            }
        }
    }
}

/// Applies the second box filter.
#[inline(always)]
fn fine(
    source: &[u16],
    stride: usize,
    boxes: &[Vec<i32>; 2],
    [width, height]: [usize; 2],
    out: &mut [i32],
) {
    let own = width + 2;
    let rows = |of: usize, line: usize| -> [&[i32]; 3] {
        std::array::from_fn(|at| &boxes[of][(line + at) * own..][..own])
    };
    for (line, out) in out.chunks_exact_mut(width).take(height).enumerate() {
        let pixels = &source[(line + REACH) * stride + REACH..][..width];
        let (weights, means) = (rows(0, line), rows(1, line));
        for x in 0..width {
            let weight = around(weights, x, 4, 3);
            let value = weight * i32::from(pixels[x]) + around(means, x, 4, 3);
            out[x] = (value + (1 << 8)) >> 9;
        }
    }
}

/// Applies a guided filter to a part of a stripe.
#[inline(always)]
fn guided(
    source: &[u16],
    stride: usize,
    (set, weights): (usize, [i32; 2]),
    depth: u32,
    (middle, spare, results): (&mut [i32], &mut [Vec<i32>; 2], &mut [Vec<i32>; 2]),
    size: [usize; 2],
    out: (&mut [u16], usize),
) {
    let [(has_coarse, strength), (has_fine, fine_strength)] = GUIDES[set];
    let [width, height] = size;
    if has_coarse > 0 {
        boxes::<2, 2>(source, stride, strength, depth, middle, size, spare);
        coarse(source, stride, spare, size, &mut results[0]);
    }
    if has_fine > 0 {
        boxes::<1, 1>(source, stride, fine_strength, depth, middle, size, spare);
        fine(source, stride, spare, size, &mut results[1]);
    }
    let most = (1 << depth) - 1;
    let [one, two] = [weights[0], 128 - weights[0] - weights[1]];
    let one = if has_coarse > 0 { one } else { 0 };
    let two = if has_fine > 0 { two } else { 0 };
    for (line, out) in out.0.chunks_mut(out.1).take(height).enumerate() {
        let pixels = &source[(line + REACH) * stride + REACH..][..width];
        let first = &results[0][line * width..][..width];
        let second = &results[1][line * width..][..width];
        let out = &mut out[..width];
        for x in 0..width {
            let own = i32::from(pixels[x]) << 4;
            let sum = (own << 7) + one * (first[x] - own) + two * (second[x] - own);
            out[x] = ((sum + (1 << 10)) >> 11).clamp(0, most) as u16;
        }
    }
}

/// A plane that is restored.
struct Plane<'a> {
    /// The pixels before the directional filter.
    before: &'a [u16],
    /// The pixels behind it.
    after: &'a [u16],
    /// How many pixels lie between the starts of two rows.
    stride: usize,
    /// The width and height.
    size: [usize; 2],
    /// The filters of its units.
    units: &'a [Unit],
    /// How many of them are in a row.
    columns: usize,
    /// How many rows of them there are.
    rows: usize,
    /// The width and height of units.
    unit: usize,
    /// By how many rows units are moved up.
    offset: usize,
    /// The bits of samples.
    depth: u32,
}

impl Plane<'_> {
    /// Copies the rows of a stripe and pixels around them.
    fn gather(&self, start: usize, end: usize, out: &mut [u16]) {
        let [width, height] = self.size;
        let stride = width + 2 * REACH;
        let count = end - start + 2 * REACH;
        for (line, out) in out.chunks_exact_mut(stride).take(count).enumerate() {
            let line = (start + line) as isize - REACH as isize;
            let near = line.clamp(start as isize - 2, end as isize + 1);
            let inside = near.clamp(0, height as isize - 1) as usize;
            let from = if (start..end).contains(&inside) {
                self.after
            } else {
                self.before
            };
            let row = &from[inside * self.stride..][..width];
            out[..REACH].fill(row[0]);
            out[REACH..REACH + width].copy_from_slice(row);
            out[REACH + width..].fill(row[width - 1]);
        }
    }

    /// Restores a stripe.
    fn restore(&self, start: usize, out: &mut [u16], room: &mut Room) {
        let own = start * self.stride;
        out.copy_from_slice(&self.after[own..own + out.len()]);
        let height = out.len() / self.stride;
        let [width, _] = self.size;
        let row = ((start + self.offset) / self.unit).min(self.rows - 1);
        let units = &self.units[row * self.columns..][..self.columns];
        if units.iter().all(|unit| matches!(unit, Unit::None)) {
            return;
        }
        self.gather(start, start + height, &mut room.source);
        let stride = width + 2 * REACH;
        for (at, unit) in units.iter().enumerate() {
            let first = at * self.unit;
            let end = if at + 1 == self.columns {
                width
            } else {
                first + self.unit
            };
            let source = &room.source[first..];
            let to = (&mut out[first..], self.stride);
            let size = [end - first, height];
            let (depth, middle) = (self.depth, &mut room.middle[..]);
            match unit {
                Unit::None => {}
                Unit::Wiener(numbers) => {
                    let source = (source, stride);
                    wiener(source, numbers, depth, &mut room.sums, size, to);
                }
                Unit::Guided(set, weights) => {
                    let own = (*set, *weights);
                    let room = (middle, &mut room.boxes, &mut room.results);
                    crate::wide(
                        #[inline(always)]
                        || guided(source, stride, own, depth, room, size, to),
                    );
                }
            }
        }
    }
}

/// Returns how many units of a size there are along a length.
pub(super) fn count_units(length: usize, unit: usize) -> usize {
    ((length + unit / 2) / unit).max(1)
}

/// Restores the planes of a frame that have filters, given them before and
/// behind the directional filter.
pub(super) fn restore(
    frame: &Frame,
    units: &[Vec<Unit>; 3],
    before: &Picture,
    after: &Picture,
    out: &mut Picture,
    threads: usize,
) {
    let size = &frame.header.size;
    let mut jobs = Vec::new();
    let all = out.planes.iter_mut().zip(out.strides);
    for (plane, (pixels, stride)) in all.take(frame.sequence.planes()).enumerate() {
        if frame.header.restorations[plane] == Restoration::None {
            continue;
        }
        let (across, down) = frame.shifts(plane);
        let width = (size.full_width as usize).div_ceil(1 << across);
        let height = (size.height as usize).div_ceil(1 << down);
        let unit = 1 << frame.header.unit_bits[plane];
        let mut rest = &mut pixels[..height * stride];
        let mut start = 0;
        while !rest.is_empty() {
            let stripe = if start == 0 { 56 } else { 64 } >> down;
            let (part, next) = rest.split_at_mut((stripe * stride).min(rest.len()));
            rest = next;
            let own = Plane {
                before: &before.planes[plane],
                after: &after.planes[plane],
                stride,
                size: [width, height],
                units: &units[plane],
                columns: count_units(width, unit),
                rows: count_units(height, unit),
                unit,
                offset: 8 >> down,
                depth: frame.sequence.depth,
            };
            jobs.push((own, start, part));
            start += stripe;
        }
    }
    let width = size.full_width as usize + 2 * REACH + 2;
    threads::each(
        jobs,
        threads,
        || {
            let is_fit = |room: &Room| room.source.len() == width * ROWS;
            threads::kept(&ROOM, is_fit, || Room {
                source: vec![0; width * ROWS],
                middle: vec![0; width * ROWS],
                sums: vec![0; width * (ROWS + 1)],
                boxes: std::array::from_fn(|_| vec![0; width * ROWS]),
                results: std::array::from_fn(|_| vec![0; width * ROWS]),
            })
        },
        |room, (plane, start, part)| plane.restore(start, part, room),
    );
}
