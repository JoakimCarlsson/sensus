//! Predicts blocks from the pixels around them.

use super::area::Area;
use super::shape::Shape;

/// The mean of all edges.
pub(super) const MEAN: u8 = 0;
/// Going on straight down.
pub(super) const DOWN: u8 = 1;
/// The last of the ways that go on in a direction.
pub(super) const LAST_DIRECTION: u8 = 8;
/// A mix of all edges that changes smoothly.
pub(super) const SMOOTH: u8 = 9;
/// The same with the edges above and below only.
const SMOOTH_DOWN: u8 = 10;
/// The same with the edges to the left and right only.
const SMOOTH_RIGHT: u8 = 11;
/// The edge that is the most like the sum of them.
pub(super) const PAETH: u8 = 12;
/// Following brightness.
pub(super) const FOLLOW: u8 = 13;

/// The angles of the ways that go on in a direction.
const ANGLES: [i32; 9] = [0, 90, 180, 45, 135, 113, 157, 203, 67];

/// How far the edge moves for each row, in 64ths of a pixel, by a third of the
/// angle in degrees.
const STEPS: [i32; 30] = [
    0, 1023, 547, 372, 273, 215, 178, 151, 132, 116, 102, 0, 90, 80, 71, 64, 57, 51, 45, 40, 35,
    31, 27, 23, 19, 15, 0, 11, 7, 3,
];

/// The weights of the nearer edge for smooth prediction, for all sizes.
const WEIGHTS: [&[u8]; 5] = [
    &[255, 149, 85, 64],
    &[255, 197, 146, 105, 73, 50, 37, 32],
    &[
        255, 225, 196, 170, 145, 123, 102, 84, 68, 54, 43, 33, 26, 20, 17, 16,
    ],
    &[
        255, 240, 225, 210, 196, 182, 169, 157, 145, 133, 122, 111, 101, 92, 83, 74, 66, 59, 52,
        45, 39, 34, 29, 25, 21, 17, 14, 12, 10, 9, 8, 8,
    ],
    &[
        255, 248, 240, 233, 225, 218, 210, 203, 196, 189, 182, 176, 169, 163, 156, 150, 144, 138,
        133, 127, 121, 116, 111, 106, 101, 96, 91, 86, 82, 77, 73, 69, 65, 61, 57, 54, 50, 47, 44,
        41, 38, 35, 32, 29, 27, 25, 22, 20, 18, 16, 15, 13, 12, 10, 9, 8, 7, 6, 6, 5, 5, 4, 4, 4,
    ],
];

/// The weights of the seven pixels around four by two others.
const TAPS: [[[i8; 7]; 8]; 5] = [
    [
        [-6, 10, 0, 0, 0, 12, 0],
        [-5, 2, 10, 0, 0, 9, 0],
        [-3, 1, 1, 10, 0, 7, 0],
        [-3, 1, 1, 2, 10, 5, 0],
        [-4, 6, 0, 0, 0, 2, 12],
        [-3, 2, 6, 0, 0, 2, 9],
        [-3, 2, 2, 6, 0, 2, 7],
        [-3, 1, 2, 2, 6, 3, 5],
    ],
    [
        [-10, 16, 0, 0, 0, 10, 0],
        [-6, 0, 16, 0, 0, 6, 0],
        [-4, 0, 0, 16, 0, 4, 0],
        [-2, 0, 0, 0, 16, 2, 0],
        [-10, 16, 0, 0, 0, 0, 10],
        [-6, 0, 16, 0, 0, 0, 6],
        [-4, 0, 0, 16, 0, 0, 4],
        [-2, 0, 0, 0, 16, 0, 2],
    ],
    [
        [-8, 8, 0, 0, 0, 16, 0],
        [-8, 0, 8, 0, 0, 16, 0],
        [-8, 0, 0, 8, 0, 16, 0],
        [-8, 0, 0, 0, 8, 16, 0],
        [-4, 4, 0, 0, 0, 0, 16],
        [-4, 0, 4, 0, 0, 0, 16],
        [-4, 0, 0, 4, 0, 0, 16],
        [-4, 0, 0, 0, 4, 0, 16],
    ],
    [
        [-2, 8, 0, 0, 0, 10, 0],
        [-1, 3, 8, 0, 0, 6, 0],
        [-1, 2, 3, 8, 0, 4, 0],
        [0, 1, 2, 3, 8, 2, 0],
        [-1, 4, 0, 0, 0, 3, 10],
        [-1, 3, 4, 0, 0, 4, 6],
        [-1, 2, 3, 4, 0, 4, 4],
        [-1, 2, 2, 3, 4, 3, 3],
    ],
    [
        [-12, 14, 0, 0, 0, 14, 0],
        [-10, 0, 14, 0, 0, 12, 0],
        [-9, 0, 0, 14, 0, 11, 0],
        [-8, 0, 0, 0, 14, 10, 0],
        [-10, 12, 0, 0, 0, 0, 14],
        [-9, 1, 12, 0, 0, 0, 12],
        [-8, 0, 0, 12, 0, 1, 11],
        [-7, 0, 0, 1, 12, 1, 9],
    ],
];

/// The place of the first pixel of an edge. The corner lies before it.
const FIRST: usize = 16;

/// The pixels along one side of a block.
type Edge = [u16; FIRST + 128 + 16];

/// Reports whether a way of prediction is one of the smooth ones.
pub(super) fn is_smooth(way: u8) -> bool {
    (SMOOTH..=SMOOTH_RIGHT).contains(&way)
}

/// How a block is predicted.
#[derive(Clone, Copy, Debug)]
pub(super) enum Way {
    /// In one of the usual ways, with a change of its angle in steps of three
    /// degrees.
    Usual(u8, i8),
    /// With one of five filters, a few pixels after another.
    Filter(u8),
}

/// What is known about a block that is predicted.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wanted {
    /// The place of the first pixel.
    pub place: [usize; 2],
    /// The size.
    pub shape: Shape,
    /// The bits of samples.
    pub depth: u32,
    /// Whether there are pixels to the left.
    pub has_left: bool,
    /// Whether there are pixels above.
    pub has_above: bool,
    /// Whether there are pixels above and to the right.
    pub has_right: bool,
    /// Whether there are pixels to the left and below.
    pub has_below: bool,
    /// The columns and rows of the plane, up to whole blocks.
    pub limits: [usize; 2],
    /// Whether edges are smoothed, and if so whether neighbours are smooth.
    pub smoothing: Option<bool>,
}

/// The edges of a block.
struct Edges {
    /// The pixels above.
    above: Edge,
    /// The pixels to the left.
    left: Edge,
}

impl Edges {
    /// Reads the edges.
    #[inline]
    fn new(wanted: &Wanted, out: &Area) -> Edges {
        let [x, y] = wanted.place;
        let (width, height) = (wanted.shape.width(), wanted.shape.height());
        let middle = 1u16 << (wanted.depth - 1);
        let mut above = [0; FIRST + 144];
        let mut left = [0; FIRST + 144];
        let count = width + height;
        let above_part = &mut above[FIRST..FIRST + count];
        if wanted.has_above {
            let wide = if wanted.has_right { 2 * width } else { width };
            let real = wide.min(count).min(wanted.limits[0] - x);
            let (own, rest) = above_part.split_at_mut(real);
            own.copy_from_slice(out.row(x, y - 1, real));
            rest.fill(own[real - 1]);
        } else {
            above_part.fill(match wanted.has_left {
                true => out.at(x - 1, y),
                false => middle - 1,
            });
        }
        let left_part = &mut left[FIRST..FIRST + count];
        if wanted.has_left {
            let high = if wanted.has_below { 2 * height } else { height };
            let real = high.min(count).min(wanted.limits[1] - y);
            let (own, rest) = left_part.split_at_mut(real);
            for (at, own) in own.iter_mut().enumerate() {
                *own = out.at(x - 1, y + at);
            }
            rest.fill(own[real - 1]);
        } else {
            left_part.fill(match wanted.has_above {
                true => out.at(x, y - 1),
                false => middle + 1,
            });
        }
        let corner = match (wanted.has_above, wanted.has_left) {
            (true, true) => out.at(x - 1, y - 1),
            (true, false) => out.at(x, y - 1),
            (false, true) => out.at(x - 1, y),
            _ => middle,
        };
        above[FIRST - 1] = corner;
        left[FIRST - 1] = corner;
        Edges { above, left }
    }

    /// Returns the corner.
    fn corner(&self) -> u16 {
        self.above[FIRST - 1]
    }
}

/// Returns how strongly an edge is smoothed.
fn strength(size: usize, is_smooth: bool, angle: i32) -> usize {
    let angle = angle.abs();
    let steps: [(i32, usize); 3] = match (is_smooth, size) {
        (false, ..=8) => [(56, 1), (999, 0), (999, 0)],
        (false, 9..=16) => [(40, 1), (999, 0), (999, 0)],
        (false, 17..=24) => [(8, 1), (16, 2), (32, 3)],
        (false, 25..=32) => [(0, 1), (4, 2), (32, 3)],
        (true, ..=8) => [(40, 1), (64, 2), (999, 0)],
        (true, 9..=16) => [(20, 1), (48, 2), (999, 0)],
        (true, 17..=24) => [(4, 3), (999, 0), (999, 0)],
        _ => [(0, 3), (999, 0), (999, 0)],
    };
    let steps = steps.iter().rev();
    steps
        .filter(|(from, _)| angle >= *from)
        .map(|(_, strength)| *strength)
        .next()
        .unwrap_or_default()
}

/// Smooths the first `count` pixels of an edge, the corner among them.
fn smooth_edge(edge: &mut Edge, count: usize, strength: usize) {
    const KERNELS: [[u32; 3]; 3] = [[8, 4, 0], [6, 5, 0], [4, 4, 2]];
    let Some([middle, near, far]) = strength.checked_sub(1).map(|at| KERNELS[at]) else {
        return;
    };
    let old = *edge;
    let old = &old[FIRST - 1..][..count];
    let last = count - 1;
    for at in 1..count {
        let pixel = |at: usize| u32::from(old[at.min(last)]);
        let sum = pixel(at) * middle
            + (pixel(at - 1) + pixel(at + 1)) * near
            + (pixel(at.saturating_sub(2)) + pixel(at + 2)) * far;
        edge[FIRST - 1 + at] = ((sum + 8) >> 4) as u16;
    }
}

/// Reports whether an edge gets twice as many pixels.
fn is_doubled(size: usize, is_smooth: bool, angle: i32) -> bool {
    let most = if is_smooth { 8 } else { 16 };
    (1..40).contains(&angle.abs()) && size <= most
}

/// Puts new pixels between the first `count` ones of an edge.
fn double_edge(edge: &mut Edge, count: usize, depth: u32) {
    let most = (1i32 << depth) - 1;
    let mut old = [0i32; 20];
    old[0] = i32::from(edge[FIRST - 1]);
    for (old, own) in old[1..].iter_mut().zip(&edge[FIRST - 1..FIRST + count]) {
        *old = i32::from(*own);
    }
    old[count + 2] = old[count + 1];
    edge[FIRST - 2] = old[0] as u16;
    for at in 0..count {
        let near = 9 * (old[at + 1] + old[at + 2]) - old[at] - old[at + 3];
        edge[FIRST + 2 * at - 1] = ((near + 8) >> 4).clamp(0, most) as u16;
        edge[FIRST + 2 * at] = old[at + 2] as u16;
    }
}

/// Mixes two pixels next to each other by 32nds.
#[inline(always)]
fn between(one: u16, two: u16, shift: i32) -> u16 {
    ((i32::from(one) * (32 - shift) + i32::from(two) * shift + 16) >> 5) as u16
}

/// Fills rows with pixels of one edge that lies ahead of them all.
#[inline(always)]
fn ahead(edge: &Edge, step: i32, is_doubled: bool, size: [usize; 2], out: &mut [u16]) {
    let [width, height] = size;
    let double = usize::from(is_doubled);
    let most = (width + height - 1) << double;
    let edge = &edge[FIRST..];
    for (y, row) in out.chunks_exact_mut(width).enumerate() {
        let place = (y as i32 + 1) * step;
        let base = (place >> (6 - double)) as usize;
        let shift = (place << double >> 1) & 31;
        let near = most.saturating_sub(base).div_ceil(1 + double).min(width);
        let (own, rest) = row.split_at_mut(near);
        if is_doubled {
            for (x, own) in own.iter_mut().enumerate() {
                *own = between(edge[base + 2 * x], edge[base + 2 * x + 1], shift);
            }
        } else if near > 0 {
            let pixels = &edge[base..base + near + 1];
            for (own, two) in own.iter_mut().zip(pixels.windows(2)) {
                *own = between(two[0], two[1], shift);
            }
        }
        rest.fill(edge[most]);
    }
}

/// Fills rows with pixels of both edges, which lie behind.
#[inline(always)]
fn behind(
    edges: &Edges,
    steps: [i32; 2],
    is_doubled: [bool; 2],
    [width, _]: [usize; 2],
    out: &mut [u16],
) {
    let double = is_doubled.map(i32::from);
    for (y, row) in out.chunks_exact_mut(width).enumerate() {
        let start = -(y as i32 + 1) * steps[0];
        let shift = (start << double[0] >> 1) & 31;
        let first = ((-start - 64 + 63) >> 6).clamp(0, width as i32) as usize;
        let (from_left, from_above) = row.split_at_mut(first);
        for (x, own) in from_left.iter_mut().enumerate() {
            let place = ((y as i32) << 6) - (x as i32 + 1) * steps[1];
            let base = (FIRST as i32 + (place >> (6 - double[1]))) as usize;
            let shift = (place << double[1] >> 1) & 31;
            *own = between(edges.left[base], edges.left[base + 1], shift);
        }
        if from_above.is_empty() {
            continue;
        }
        let place = start + ((first as i32) << 6);
        let base = (FIRST as i32 + (place >> (6 - double[0]))) as usize;
        if is_doubled[0] {
            for (x, own) in from_above.iter_mut().enumerate() {
                let at = base + 2 * x;
                *own = between(edges.above[at], edges.above[at + 1], shift);
            }
        } else {
            let pixels = &edges.above[base..=base + from_above.len()];
            for (own, two) in from_above.iter_mut().zip(pixels.windows(2)) {
                *own = between(two[0], two[1], shift);
            }
        }
    }
}

/// Predicts in a direction.
#[inline(always)]
fn directed(wanted: &Wanted, angle: i32, edges: &mut Edges, out: &mut [u16]) {
    let (width, height) = (wanted.shape.width(), wanted.shape.height());
    let [x, y] = wanted.place;
    let step = |angle: i32| STEPS[(angle / 3) as usize];
    let mut doubled = [false; 2];
    if let Some(is_smooth) = wanted.smoothing.filter(|_| angle != 90 && angle != 180) {
        let size = width + height;
        if (91..180).contains(&angle) && size >= 24 {
            let sides = u32::from(edges.left[FIRST]) + u32::from(edges.above[FIRST]);
            let corner = ((sides * 5 + u32::from(edges.corner()) * 6 + 8) >> 4) as u16;
            edges.above[FIRST - 1] = corner;
            edges.left[FIRST - 1] = corner;
        }
        let more = [
            if angle < 90 { height } else { 0 },
            if angle > 180 { width } else { 0 },
        ];
        if wanted.has_above {
            let count = width.min(wanted.limits[0] - x) + more[0] + 1;
            let strength = strength(size, is_smooth, angle - 90);
            smooth_edge(&mut edges.above, count, strength);
        }
        if wanted.has_left {
            let count = height.min(wanted.limits[1] - y) + more[1] + 1;
            let strength = strength(size, is_smooth, angle - 180);
            smooth_edge(&mut edges.left, count, strength);
        }
        doubled = [90, 180].map(|from| is_doubled(size, is_smooth, angle - from));
        if doubled[0] {
            double_edge(&mut edges.above, width + more[0], wanted.depth);
        }
        if doubled[1] {
            double_edge(&mut edges.left, height + more[1], wanted.depth);
        }
    }
    match angle {
        ..90 => ahead(&edges.above, step(angle), doubled[0], [width, height], out),
        90 => {
            for row in out.chunks_exact_mut(width) {
                row.copy_from_slice(&edges.above[FIRST..FIRST + width]);
            }
        }
        91..180 => {
            let steps = [step(180 - angle), step(angle - 90)];
            behind(edges, steps, doubled, [width, height], out);
        }
        180 => {
            for (row, left) in out.chunks_exact_mut(width).zip(&edges.left[FIRST..]) {
                row.fill(*left);
            }
        }
        _ => {
            let mut turned = [0; 64 * 64];
            let turned = &mut turned[..width * height];
            let size = [height, width];
            ahead(&edges.left, step(270 - angle), doubled[1], size, turned);
            for (y, row) in out.chunks_exact_mut(width).enumerate() {
                for (own, column) in row.iter_mut().zip(turned.chunks_exact(height)) {
                    *own = column[y];
                }
            }
        }
    }
}

/// Predicts a few pixels after another with a filter.
fn filtered(wanted: &Wanted, filter: u8, edges: &Edges, out: &mut [u16]) {
    let width = wanted.shape.width();
    let most = (1i32 << wanted.depth) - 1;
    let taps = &TAPS[usize::from(filter)];
    for y in (0..wanted.shape.height()).step_by(2) {
        for x in (0..width).step_by(4) {
            let around: [i32; 7] = std::array::from_fn(|at| {
                i32::from(match at {
                    0..5 if y == 0 => edges.above[FIRST + x + at - 1],
                    0 if x == 0 => edges.left[FIRST + y - 1],
                    0..5 => out[(y - 1) * width + x + at - 1],
                    _ if x == 0 => edges.left[FIRST + y + at - 5],
                    _ => out[(y + at - 5) * width + x - 1],
                })
            });
            for (at, taps) in taps.iter().enumerate() {
                let pairs = around.iter().zip(taps);
                let sum: i32 = pairs.map(|(own, tap)| own * i32::from(*tap)).sum();
                let value = (sum.abs() + 8) >> 4;
                let value = if sum < 0 { -value } else { value };
                out[(y + at / 4) * width + x + at % 4] = value.clamp(0, most) as u16;
            }
        }
    }
}

/// Returns the mean of the edges.
fn mean(wanted: &Wanted, edges: &Edges) -> u16 {
    let shape = wanted.shape;
    let sum = |edge: &Edge, count: usize| -> u32 {
        edge[FIRST..FIRST + count]
            .iter()
            .map(|own| u32::from(*own))
            .sum()
    };
    let (width, height) = (shape.width(), shape.height());
    let (sum, count) = match (wanted.has_above, wanted.has_left) {
        (true, true) => (
            sum(&edges.above, width) + sum(&edges.left, height),
            width + height,
        ),
        (true, false) => (sum(&edges.above, width), width),
        (false, true) => (sum(&edges.left, height), height),
        _ => return 1 << (wanted.depth - 1),
    };
    let count = count as u32;
    ((sum + count / 2) / count) as u16
}

/// Predicts with a mix that changes smoothly.
#[inline(always)]
fn smooth<const ACROSS: bool, const DOWN: bool>(shape: Shape, edges: &Edges, out: &mut [u16]) {
    let (width, height) = (shape.width(), shape.height());
    let above = &edges.above[FIRST..FIRST + width];
    let left = &edges.left[FIRST..FIRST + height];
    let right = u32::from(above[width - 1]);
    let below = u32::from(left[height - 1]);
    let weights_across = WEIGHTS[usize::from(shape.across)];
    let weights_down = WEIGHTS[usize::from(shape.down)];
    let shift = 7 + u32::from(ACROSS) + u32::from(DOWN);
    let rows = out.chunks_exact_mut(width).zip(left).zip(weights_down);
    for ((row, left), down) in rows {
        let (left, down) = (u32::from(*left), u32::from(*down));
        for ((own, above), across) in row.iter_mut().zip(above).zip(weights_across) {
            let across = u32::from(*across);
            let mut sum = 1 << shift >> 1;
            if DOWN {
                sum += down * u32::from(*above) + (256 - down) * below;
            }
            if ACROSS {
                sum += across * left + (256 - across) * right;
            }
            *own = (sum >> shift) as u16;
        }
    }
}

/// Predicts with the edge that is the most like the sum of them.
#[inline(always)]
fn paeth(shape: Shape, edges: &Edges, out: &mut [u16]) {
    let width = shape.width();
    let above = &edges.above[FIRST..FIRST + width];
    let corner = i32::from(edges.corner());
    for (row, left) in out.chunks_exact_mut(width).zip(&edges.left[FIRST..]) {
        let left = i32::from(*left);
        for (own, above) in row.iter_mut().zip(above) {
            let above = i32::from(*above);
            let to_left = (above - corner).abs();
            let to_above = (left - corner).abs();
            let to_corner = (above + left - 2 * corner).abs();
            let other = if to_above <= to_corner { above } else { corner };
            let is_left = to_left <= to_above && to_left <= to_corner;
            *own = if is_left { left } else { other } as u16;
        }
    }
}

/// Predicts a block and writes it to its place.
pub(super) fn predict(wanted: &Wanted, way: Way, out: &mut Area) {
    let mut edges = Edges::new(wanted, out);
    let shape = wanted.shape;
    let [x, y] = wanted.place;
    let (width, height) = (shape.width(), shape.height());
    let mut made = [0; 64 * 64];
    let made = &mut made[..width * height];
    match way {
        Way::Filter(filter) => filtered(wanted, filter, &edges, made),
        Way::Usual(way @ DOWN..=LAST_DIRECTION, change) => {
            let angle = ANGLES[usize::from(way)] + 3 * i32::from(change);
            crate::wide(
                #[inline(always)]
                || directed(wanted, angle, &mut edges, made),
            );
        }
        Way::Usual(SMOOTH, _) => crate::wide(
            #[inline(always)]
            || smooth::<true, true>(shape, &edges, made),
        ),
        Way::Usual(SMOOTH_DOWN, _) => crate::wide(
            #[inline(always)]
            || smooth::<false, true>(shape, &edges, made),
        ),
        Way::Usual(SMOOTH_RIGHT, _) => crate::wide(
            #[inline(always)]
            || smooth::<true, false>(shape, &edges, made),
        ),
        Way::Usual(PAETH, _) => crate::wide(
            #[inline(always)]
            || paeth(shape, &edges, made),
        ),
        Way::Usual(..) => {
            let mean = mean(wanted, &edges);
            for row in 0..height {
                out.row_mut(x, y + row, width).fill(mean);
            }
            return;
        }
    }
    for (row, from) in made.chunks_exact(width).enumerate() {
        out.row_mut(x, y + row, width).copy_from_slice(from);
    }
}

/// Predicts a block from its palette. `map` has the places in the palette in
/// rows of `stride`.
pub(super) fn from_palette(
    palette: &[u16; 8],
    map: &[u8],
    stride: usize,
    [x, y]: [usize; 2],
    shape: Shape,
    out: &mut Area,
) {
    for (row, from) in map.chunks(stride).take(shape.height()).enumerate() {
        let to = out.row_mut(x, y + row, shape.width());
        for (to, from) in to.iter_mut().zip(from) {
            *to = palette[usize::from(from & 7)];
        }
    }
}

/// How brightness around its mean is added to colours.
pub(super) struct Follow<'a> {
    /// The brightness.
    pub light: &'a Area<'a>,
    /// By how many bits places in the colour planes are smaller.
    pub shifts: (u32, u32),
    /// The columns and rows of brightness that were decoded.
    pub limits: [usize; 2],
    /// How strongly it is added, in 64ths.
    pub alpha: i32,
    /// The bits of samples.
    pub depth: u32,
}

impl Follow<'_> {
    /// Adds brightness to a block that was predicted by its mean.
    pub fn apply(&self, [x, y]: [usize; 2], shape: Shape, out: &mut Area) {
        let (width, height) = (shape.width(), shape.height());
        let mut light = [0i32; 32 * 32];
        let light = &mut light[..width * height];
        crate::wide(
            #[inline(always)]
            || {
                self.gather([x, y], width, light);
                let sum: i32 = light.iter().sum();
                let bits = shape.across + shape.down + 4;
                let mean = (sum + (1 << bits >> 1)) >> bits;
                let most = (1 << self.depth) - 1;
                for (row, light) in light.chunks_exact(width).enumerate() {
                    let out = out.row_mut(x, y + row, width);
                    for (own, light) in out.iter_mut().zip(light) {
                        let change = self.alpha * (light - mean);
                        let change = (change + 32 + (change >> 31)) >> 6;
                        *own = (i32::from(*own) + change).clamp(0, most) as u16;
                    }
                }
            },
        );
    }

    /// Collects the brightness of a block of colours, times eight.
    #[inline(always)]
    fn gather(&self, [x, y]: [usize; 2], width: usize, out: &mut [i32]) {
        let (right, down) = self.shifts;
        let left = x << right;
        let real = ((self.limits[0] - left) >> right).min(width);
        let last = self.limits[1] - (1 << down);
        for (row, out) in out.chunks_exact_mut(width).enumerate() {
            let line = ((y + row) << down).min(last);
            let (own, rest) = out.split_at_mut(real);
            own.fill(0);
            for line in line..=line + down as usize {
                let from = self.light.row(left, line, real << right);
                if right == 1 {
                    for (own, two) in own.iter_mut().zip(from.as_chunks::<2>().0) {
                        *own += i32::from(two[0]) + i32::from(two[1]);
                    }
                } else {
                    for (own, one) in own.iter_mut().zip(from) {
                        *own += i32::from(*one);
                    }
                }
            }
            for own in &mut *own {
                *own <<= 3 - right - down;
            }
            rest.fill(own[real - 1]);
        }
    }
}
