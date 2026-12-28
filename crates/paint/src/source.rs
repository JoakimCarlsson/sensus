//! Where colors come from: plain ones, gradients and pictures.

use crate::surface::Surface;
use crate::{Pixel, invert};
use font::{Matrix, Point};
use image::wide;
use std::sync::Arc;

/// What is beyond the ends of a gradient.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Extend {
    /// The last color.
    #[default]
    Pad,
    /// The gradient again.
    Repeat,
    /// The gradient again, back and forth.
    Reflect,
}

/// The shape of a gradient.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    /// Along a line from one point to another.
    Line(Point, Point),
    /// From one circle to another.
    Circles(Point, f32, Point, f32),
    /// Around a point, clockwise from an angle in radians, where 0 is up.
    Turn(Point, f32),
}

/// A gradient.
#[derive(Clone, PartialEq, Debug)]
pub struct Gradient {
    /// Its shape.
    pub shape: Shape,
    /// Where colors are, in order, as red, green, blue and alpha up to 1. They
    /// are multiplied by alpha if `is_premultiplied`.
    pub stops: Vec<(f32, [f32; 4])>,
    /// Whether colors are multiplied by their alpha before they are mixed.
    pub is_premultiplied: bool,
    /// What is beyond the ends.
    pub extend: Extend,
    /// Where it is.
    pub matrix: Matrix,
}

/// How pictures are made larger or smaller.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Smoothing {
    /// Mixes neighbors.
    #[default]
    Smooth,
    /// Takes the nearest pixel.
    Nearest,
}

/// A map of the plane that may make things smaller with distance, as rows of a
/// matrix.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Projection(pub [f32; 9]);

impl From<&Matrix> for Projection {
    fn from(own: &Matrix) -> Projection {
        Projection([
            own.xx, own.xy, own.dx, own.yx, own.yy, own.dy, 0.0, 0.0, 1.0,
        ])
    }
}

impl Projection {
    /// Returns where a point goes, or nothing if it is behind the viewer.
    pub fn apply(&self, point: Point) -> Option<Point> {
        let own = &self.0;
        let far = own[6] * point.x + own[7] * point.y + own[8];
        (far > 1e-6).then(|| {
            Point::new(
                (own[0] * point.x + own[1] * point.y + own[2]) / far,
                (own[3] * point.x + own[4] * point.y + own[5]) / far,
            )
        })
    }

    /// Returns the map that undoes this one, or nothing if there is none.
    pub fn inverted(&self) -> Option<Projection> {
        let own = self.0.map(f64::from);
        let minor = |a: usize, b: usize, c: usize, d: usize| own[a] * own[d] - own[b] * own[c];
        let parts = [
            minor(4, 5, 7, 8),
            -minor(1, 2, 7, 8),
            minor(1, 2, 4, 5),
            -minor(3, 5, 6, 8),
            minor(0, 2, 6, 8),
            -minor(0, 2, 3, 5),
            minor(3, 4, 6, 7),
            -minor(0, 1, 6, 7),
            minor(0, 1, 3, 4),
        ];
        let size = own[0] * parts[0] + own[1] * parts[3] + own[2] * parts[6];
        if size == 0.0 || !size.is_finite() {
            return None;
        }
        Some(Projection(parts.map(|part| (part / size) as f32)))
    }

    /// Returns the map that does `inner` first and then this one.
    #[must_use]
    pub fn after(&self, inner: &Projection) -> Projection {
        Projection(std::array::from_fn(|at| {
            let (row, column) = (at / 3 * 3, at % 3);
            (0..3)
                .map(|step| self.0[row + step] * inner.0[step * 3 + column])
                .sum()
        }))
    }
}

/// A picture that is drawn once or again and again.
#[derive(Clone, Debug)]
pub struct Tile {
    /// The picture.
    pub surface: Arc<Surface>,
    /// The part of it that is used, as left, top, right and bottom.
    pub part: [f32; 4],
    /// Where the pixels of the picture go.
    pub projection: Projection,
    /// Whether it is repeated across and down.
    pub repeats: (bool, bool),
    /// How it is made larger or smaller.
    pub smoothing: Smoothing,
}

/// Where colors come from.
#[derive(Clone, Debug)]
pub enum Source {
    /// One color.
    Color(Pixel),
    /// A gradient.
    Gradient(Arc<Gradient>),
    /// A picture.
    Tile(Tile),
}

impl Source {
    /// Returns the source moved to the right and down.
    #[must_use]
    pub fn moved(&self, x: f32, y: f32) -> Source {
        let shift = Matrix {
            dx: x,
            dy: y,
            ..Matrix::IDENTITY
        };
        match self {
            Source::Color(color) => Source::Color(*color),
            Source::Gradient(gradient) => Source::Gradient(Arc::new(Gradient {
                matrix: shift.after(&gradient.matrix),
                ..(**gradient).clone()
            })),
            Source::Tile(tile) => Source::Tile(Tile {
                projection: Projection::from(&shift).after(&tile.projection),
                ..tile.clone()
            }),
        }
    }
}

/// A source that is ready to give colors to pixels.
pub(crate) enum Shader {
    /// One color.
    Color(Pixel),
    /// A gradient with the map from pixels to it.
    Gradient(Arc<Gradient>, Matrix),
    /// A picture.
    Tile(Box<Sampler>),
    /// Nothing.
    Nothing,
}

/// A picture with the map from pixels to it.
pub(crate) struct Sampler {
    /// The picture, which may be smaller than the real one.
    surface: Arc<Surface>,
    /// The map from pixels to those of the picture.
    map: Projection,
    /// The part that is used.
    part: [f32; 4],
    /// Whether it is repeated across and down.
    repeats: (bool, bool),
    /// Whether neighbors are mixed.
    is_smooth: bool,
}

impl Shader {
    /// Gets a source ready.
    pub(crate) fn new(source: &Source) -> Shader {
        match source {
            Source::Color(color) => Shader::Color(*color),
            Source::Gradient(gradient) => match invert(&gradient.matrix) {
                Some(map) if !gradient.stops.is_empty() => {
                    Shader::Gradient(Arc::clone(gradient), map)
                }
                _ => Shader::Nothing,
            },
            Source::Tile(tile) => match tile.projection.inverted() {
                Some(map) if tile.part[0] < tile.part[2] && tile.part[1] < tile.part[3] => {
                    Shader::Tile(Box::new(Sampler::new(tile, map)))
                }
                _ => Shader::Nothing,
            },
        }
    }

    /// Writes the colors of some pixels in a row.
    pub(crate) fn fill(&self, x: i32, y: i32, out: &mut [Pixel]) {
        match self {
            Shader::Color(color) => out.fill(*color),
            Shader::Nothing => out.fill([0; 4]),
            Shader::Gradient(gradient, map) => gradient.fill(map, x, y, out),
            Shader::Tile(sampler) => wide(
                #[inline(always)]
                || sampler.fill(x, y, out),
            ),
        }
    }
}

impl Gradient {
    /// Writes the colors of some pixels in a row.
    fn fill(&self, map: &Matrix, x: i32, y: i32, out: &mut [Pixel]) {
        let first = map.apply(Point::new(x as f32 + 0.5, y as f32 + 0.5));
        let mut place = 0;
        for (at, pixel) in out.iter_mut().enumerate() {
            let point = Point::new(first.x + map.xx * at as f32, first.y + map.yx * at as f32);
            *pixel = match self.place(point) {
                Some(t) => self.color(t, &mut place),
                None => [0; 4],
            };
        }
    }

    /// Returns where in the gradient a point is.
    fn place(&self, point: Point) -> Option<f32> {
        match self.shape {
            Shape::Line(from, to) => {
                let (x, y) = (to.x - from.x, to.y - from.y);
                let length = x * x + y * y;
                (length > 0.0).then(|| ((point.x - from.x) * x + (point.y - from.y) * y) / length)
            }
            Shape::Turn(center, start) => {
                let turn = (point.x - center.x).atan2(center.y - point.y) - start;
                Some((turn / std::f32::consts::TAU).rem_euclid(1.0))
            }
            Shape::Circles(from, small, to, large) => {
                let wide = |value: f32| f64::from(value);
                let (x, y) = (wide(to.x) - wide(from.x), wide(to.y) - wide(from.y));
                let (own_x, own_y) = (wide(point.x) - wide(from.x), wide(point.y) - wide(from.y));
                let (first, grows) = (wide(small), wide(large) - wide(small));
                let a = x * x + y * y - grows * grows;
                let b = own_x * x + own_y * y + first * grows;
                let c = own_x * own_x + own_y * own_y - first * first;
                let is_shown = |t: f64| first + t * grows >= 0.0 && t.is_finite();
                if a.abs() < 1e-9 {
                    let t = c / (2.0 * b);
                    return is_shown(t).then_some(t as f32);
                }
                let root = b * b - a * c;
                if root < 0.0 {
                    return None;
                }
                let root = root.sqrt();
                let (one, two) = ((b + root) / a, (b - root) / a);
                let (high, low) = if one > two { (one, two) } else { (two, one) };
                [high, low]
                    .into_iter()
                    .find(|t| is_shown(*t))
                    .map(|t| t as f32)
            }
        }
    }

    /// Returns the color at a place. `near` is where the last one was found.
    fn color(&self, t: f32, near: &mut usize) -> Pixel {
        let stops = &self.stops;
        let (first, last) = (stops[0].0, stops[stops.len() - 1].0);
        let t = match self.extend {
            Extend::Pad => t,
            _ if last <= first => last,
            Extend::Repeat => first + (t - first).rem_euclid(last - first),
            Extend::Reflect => {
                let length = last - first;
                let own = (t - first).rem_euclid(length * 2.0);
                first
                    + if own > length {
                        length * 2.0 - own
                    } else {
                        own
                    }
            }
        };
        while *near > 0 && stops[*near].0 > t {
            *near -= 1;
        }
        while *near + 1 < stops.len() && stops[*near + 1].0 <= t {
            *near += 1;
        }
        let own = stops[*near];
        let mut color = own.1;
        if let Some(next) = stops.get(*near + 1).filter(|_| t > own.0) {
            let part = (t - own.0) / (next.0 - own.0);
            for (value, to) in color.iter_mut().zip(next.1) {
                *value += (to - *value) * part;
            }
        }
        let alpha = if self.is_premultiplied { 1.0 } else { color[3] };
        let finish = |value: f32| (value * 255.0 + 0.5) as u8;
        [
            finish(color[0] * alpha),
            finish(color[1] * alpha),
            finish(color[2] * alpha),
            finish(color[3]),
        ]
    }
}

impl Sampler {
    /// Gets a picture ready. If it is made much smaller, its pixels are mixed
    /// first.
    fn new(tile: &Tile, map: Projection) -> Sampler {
        let mut sampler = Sampler {
            surface: Arc::clone(&tile.surface),
            map,
            part: tile.part,
            repeats: tile.repeats,
            is_smooth: tile.smoothing == Smoothing::Smooth,
        };
        let own = &map.0;
        let is_flat = own[6] == 0.0 && own[7] == 0.0;
        if !sampler.is_smooth || !is_flat {
            return sampler;
        }
        let whole = |value: f32| (value - value.round()).abs() < 1e-3;
        let is_exact = own[0] == 1.0 && own[4] == 1.0 && own[1] == 0.0 && own[3] == 0.0;
        if is_exact && whole(own[2]) && whole(own[5]) && tile.part.iter().all(|side| whole(*side)) {
            sampler.is_smooth = false;
            return sampler;
        }
        let across = own[0].hypot(own[3]);
        let down = own[1].hypot(own[4]);
        let steps = |scale: f32| {
            if scale >= 2.0 {
                scale.log2().floor() as u32
            } else {
                0
            }
        };
        let (across, down) = (steps(across), steps(down));
        if across > 0 || down > 0 {
            sampler.shrink(across.min(12), down.min(12));
        }
        sampler
    }

    /// Mixes the used part of the picture to a smaller one, by powers of two.
    fn shrink(&mut self, across: u32, down: u32) {
        let [left, top, right, bottom] = self.part;
        let (width, height) = (
            (((right - left) / (1 << across) as f32).ceil()).max(1.0),
            (((bottom - top) / (1 << down) as f32).ceil()).max(1.0),
        );
        let (step_x, step_y) = ((right - left) / width, (bottom - top) / height);
        let mut out = Surface::new(width as u32, height as u32);
        let source = &self.surface;
        let is_whole = [left, top].iter().all(|side| side.fract() == 0.0)
            && right <= source.width as f32
            && bottom <= source.height as f32
            && left >= 0.0
            && top >= 0.0
            && step_x == (1 << across) as f32
            && step_y == (1 << down) as f32
            && across + down < 16;
        if is_whole {
            wide(
                #[inline(always)]
                || {
                    halve(
                        source,
                        (left as usize, top as u32),
                        (across, down),
                        &mut out,
                    )
                },
            );
        } else {
            let columns = shares(left, step_x, width as usize, source.width as usize);
            let rows = shares(top, step_y, height as usize, source.height as usize);
            wide(
                #[inline(always)]
                || gather(source, &columns, &rows, &mut out),
            );
        }
        let into = Projection([
            1.0 / step_x,
            0.0,
            -left / step_x,
            0.0,
            1.0 / step_y,
            -top / step_y,
            0.0,
            0.0,
            1.0,
        ]);
        self.map = into.after(&self.map);
        self.surface = Arc::new(out);
        self.part = [0.0, 0.0, width, height];
    }

    /// Writes the colors of some pixels in a row.
    #[inline(always)]
    fn fill(&self, x: i32, y: i32, out: &mut [Pixel]) {
        let own = &self.map.0;
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let start = [0, 3, 6].map(|row| own[row] * x + own[row + 1] * y + own[row + 2]);
        let is_flat = own[6] == 0.0 && own[7] == 0.0;
        if is_flat && own[3] == 0.0 && self.is_smooth && self.repeats == (false, false) {
            self.fill_level(start[0], start[1], own[0], out);
            return;
        }
        if is_flat
            && own[0] == 1.0
            && own[3] == 0.0
            && let Some(row) = self.exact_row(start[0], start[1], out.len())
        {
            out.copy_from_slice(row);
            return;
        }
        for (at, pixel) in out.iter_mut().enumerate() {
            let at = at as f32;
            let (mut x, mut y) = (start[0] + own[0] * at, start[1] + own[3] * at);
            if !is_flat {
                let far = start[2] + own[6] * at;
                (x, y) = (x / far, y / far);
            }
            *pixel = self.color(x, y);
        }
    }

    /// Returns pixels of the picture from a point on, if none are mixed or
    /// repeated and all are inside the part that is used.
    #[inline(always)]
    fn exact_row(&self, x: f32, y: f32, length: usize) -> Option<&[Pixel]> {
        let [left, top, right, bottom] = self.part;
        let is_inside = x >= left && x + length as f32 <= right + 1.0 && y >= top && y < bottom;
        if self.is_smooth || !is_inside || left < 0.0 || y >= self.surface.height as f32 {
            return None;
        }
        let from = x as usize;
        self.surface.row(y as u32).get(from..from + length)
    }

    /// Writes the mixed colors of a row that follows a row of the picture.
    #[inline(always)]
    fn fill_level(&self, x: f32, y: f32, step: f32, out: &mut [Pixel]) {
        let [left, top, right, bottom] = self.part;
        if y < top - 0.5 || y >= bottom + 0.5 {
            out.fill([0; 4]);
            return;
        }
        let limits = |low: f32, high: f32, most: u32| {
            let high = (high.ceil() as i32 - 1).min(most as i32 - 1);
            ((low.floor() as i32).clamp(0, high.max(0)), high.max(0))
        };
        let (first, last) = limits(left, right, self.surface.width);
        let (upper, lower) = limits(top, bottom, self.surface.height);
        let line = (y - 0.5).floor();
        let share_y = ((y - 0.5 - line) * 256.0) as u32;
        let row = |y: i32| self.surface.row(y.clamp(upper, lower) as u32);
        let (above, below) = (row(line as i32), row(line as i32 + 1));
        for (at, pixel) in out.iter_mut().enumerate() {
            let x = x + step * at as f32;
            if x < left - 0.5 || x >= right + 0.5 {
                *pixel = [0; 4];
                continue;
            }
            let column = (x - 0.5).floor();
            let share_x = ((x - 0.5 - column) * 256.0) as u32;
            let one = (column as i32).clamp(first, last) as usize;
            let two = (column as i32 + 1).clamp(first, last) as usize;
            let mix = |row: &[Pixel]| -> [u32; 4] {
                let (one, two) = (row[one], row[two]);
                std::array::from_fn(|part| {
                    u32::from(one[part]) * (256 - share_x) + u32::from(two[part]) * share_x
                })
            };
            let (above, below) = (mix(above), mix(below));
            *pixel = std::array::from_fn(|part| {
                let sum = above[part] * (256 - share_y) + below[part] * share_y;
                ((sum + (1 << 15)) >> 16) as u8
            });
        }
    }

    /// Returns the color at a point of the picture.
    #[inline]
    fn color(&self, x: f32, y: f32) -> Pixel {
        let [left, top, right, bottom] = self.part;
        let place = |value: f32, low: f32, high: f32, repeats: bool| {
            if repeats {
                Some(low + (value - low).rem_euclid(high - low))
            } else {
                (value >= low - 0.5 && value < high + 0.5).then_some(value)
            }
        };
        let Some(x) = place(x, left, right, self.repeats.0) else {
            return [0; 4];
        };
        let Some(y) = place(y, top, bottom, self.repeats.1) else {
            return [0; 4];
        };
        let limit = |value: f32, low: f32, high: f32, repeats: bool| -> i32 {
            let (low, high) = (low.floor() as i32, high.ceil() as i32 - 1);
            let value = value as i32;
            if value < low {
                if repeats { high } else { low }
            } else if value > high {
                if repeats { low } else { high }
            } else {
                value
            }
        };
        let pixel = |x: f32, y: f32| {
            let x = limit(x, left, right, self.repeats.0);
            let y = limit(y, top, bottom, self.repeats.1);
            self.surface.pixel(x, y)
        };
        if !self.is_smooth {
            return pixel(x.floor(), y.floor());
        }
        let (x, y) = (x - 0.5, y - 0.5);
        let (column, row) = (x.floor(), y.floor());
        let (part_x, part_y) = (((x - column) * 256.0) as u32, ((y - row) * 256.0) as u32);
        let corners = [
            pixel(column, row),
            pixel(column + 1.0, row),
            pixel(column, row + 1.0),
            pixel(column + 1.0, row + 1.0),
        ];
        let shares = [
            (256 - part_x) * (256 - part_y),
            part_x * (256 - part_y),
            (256 - part_x) * part_y,
            part_x * part_y,
        ];
        std::array::from_fn(|at| {
            let sum: u32 = corners
                .iter()
                .zip(shares)
                .map(|(it, share)| u32::from(it[at]) * share)
                .sum();
            ((sum + (1 << 15)) >> 16) as u8
        })
    }
}

/// Mixes squares of pixels whose sides are powers of two.
#[inline(always)]
fn halve(
    source: &Surface,
    (left, top): (usize, u32),
    (across, down): (u32, u32),
    out: &mut Surface,
) {
    let mut sums = vec![[0u32; 4]; out.width as usize];
    let shift = across + down;
    let half = (1 << shift) >> 1;
    for y in 0..out.height {
        sums.fill([half; 4]);
        for line in 0..1 << down {
            let row = &source.row(top + (y << down) + line)[left..];
            for (sum, square) in sums.iter_mut().zip(row.chunks_exact(1 << across)) {
                for pixel in square {
                    for (sum, value) in sum.iter_mut().zip(pixel) {
                        *sum += u32::from(*value);
                    }
                }
            }
        }
        for (place, sum) in out.row_mut(y).iter_mut().zip(&sums) {
            *place = sum.map(|sum| (sum >> shift) as u8);
        }
    }
}

/// The first pixel that a step covers and by how much it covers each.
type Shares = (usize, Vec<f32>);

/// Mixes pixels by how much they are covered.
#[inline(always)]
fn gather(source: &Surface, columns: &[Shares], rows: &[Shares], out: &mut Surface) {
    let mut lines = vec![[0.0f32; 4]; columns.len()];
    for (y, (first, weights)) in rows.iter().enumerate() {
        lines.fill([0.0; 4]);
        for (at, weight) in weights.iter().enumerate() {
            let row = source.row((first + at) as u32);
            for (sum, (from, shares)) in lines.iter_mut().zip(columns) {
                for (pixel, share) in row[*from..].iter().zip(shares) {
                    for (sum, value) in sum.iter_mut().zip(pixel) {
                        *sum += f32::from(*value) * share * weight;
                    }
                }
            }
        }
        for (place, sum) in out.row_mut(y as u32).iter_mut().zip(&lines) {
            *place = sum.map(|value| (value + 0.5) as u8);
        }
    }
}

/// Returns for steps of a length which pixels each covers and by how much, all
/// adding up to 1.
fn shares(from: f32, step: f32, count: usize, limit: usize) -> Vec<Shares> {
    let share = |at: usize| {
        let start = from + step * at as f32;
        let end = (start + step).min(limit as f32);
        let first = (start.max(0.0) as usize).min(limit - 1);
        let last = (end.ceil() as usize).clamp(first + 1, limit);
        let covered = |pixel: usize| {
            let own = end.min(pixel as f32 + 1.0) - start.max(pixel as f32);
            own.max(0.0)
        };
        let mut weights: Vec<f32> = (first..last).map(covered).collect();
        let sum: f32 = weights.iter().sum();
        if sum > 0.0 {
            weights.iter_mut().for_each(|weight| *weight /= sum);
        }
        (first, weights)
    };
    (0..count).map(share).collect()
}
