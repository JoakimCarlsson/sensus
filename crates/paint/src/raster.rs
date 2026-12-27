//! From outlines to how much of each pixel they cover.

use font::{Matrix, Outline, Point, Segment};

/// How far flattened curves may be from the real ones, in pixels.
const NEAR: f32 = 0.05;

/// Which parts of an outline are inside.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Rule {
    /// Those around which the outline goes.
    #[default]
    NonZero,
    /// Those around which the outline goes an odd number of times.
    EvenOdd,
}

/// A rectangle of whole pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Area {
    /// The first column.
    pub left: i32,
    /// The first row.
    pub top: i32,
    /// The column behind the last one.
    pub right: i32,
    /// The row behind the last one.
    pub bottom: i32,
}

impl Area {
    /// Makes an area.
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Returns the pixels a rectangle touches.
    pub fn around(rect: &crate::Rect) -> Area {
        Area {
            left: rect.x.floor() as i32,
            top: rect.y.floor() as i32,
            right: rect.right().ceil() as i32,
            bottom: rect.bottom().ceil() as i32,
        }
    }

    /// Reports whether there are no pixels.
    pub fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    /// Returns the columns.
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// Returns the rows.
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    /// Returns the pixels in both areas.
    #[must_use]
    pub fn shared(&self, other: &Area) -> Area {
        Area {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
}

/// How much of each pixel of an area is covered.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Mask {
    /// The area. Nothing is covered outside of it.
    pub area: Area,
    /// How much is covered, row by row, up to 255.
    pub covers: Vec<u8>,
}

impl Mask {
    /// Makes a mask that covers nothing.
    pub fn new(area: Area) -> Mask {
        let count = area.width() as usize * area.height() as usize;
        Mask {
            area,
            covers: vec![0; count],
        }
    }

    /// Returns a row, which must be inside the area.
    #[inline]
    pub fn row(&self, y: i32) -> &[u8] {
        let width = self.area.width() as usize;
        let from = (y - self.area.top) as usize * width;
        &self.covers[from..from + width]
    }

    /// Returns a row to be changed.
    #[inline]
    pub fn row_mut(&mut self, y: i32) -> &mut [u8] {
        let width = self.area.width() as usize;
        let from = (y - self.area.top) as usize * width;
        &mut self.covers[from..from + width]
    }
}

/// What the edges in a pixel do to the ones to its right.
#[derive(Clone, Copy)]
struct Cell {
    /// The row and the column, the row higher.
    place: u64,
    /// How far down the edges go inside.
    cover: f32,
    /// How much of the pixel is to the right of them.
    area: f32,
}

/// Collects the edges of an outline and finds out what they cover.
pub struct Raster {
    /// The pixels to look at.
    area: Area,
    /// What was collected.
    cells: Vec<Cell>,
}

/// Goes over the straight lines of an outline. Shapes are closed if `closes`
/// says so.
pub(crate) fn flatten(
    outline: &Outline,
    matrix: &Matrix,
    closes: bool,
    line: &mut impl FnMut(Point, Point),
) {
    let (mut start, mut at) = (Point::default(), Point::default());
    for segment in &outline.segments {
        match *segment {
            Segment::Move(to) => {
                if closes && at != start {
                    line(at, start);
                }
                start = matrix.apply(to);
                at = start;
            }
            Segment::Line(to) => {
                let to = matrix.apply(to);
                line(at, to);
                at = to;
            }
            Segment::Quad(one, to) => {
                let (one, to) = (matrix.apply(one), matrix.apply(to));
                flatten_quad(at, one, to, NEAR, &mut |from, to| line(from, to));
                at = to;
            }
            Segment::Cubic(one, two, to) => {
                let (one, two, to) = (matrix.apply(one), matrix.apply(two), matrix.apply(to));
                flatten_cubic(at, one, two, to, NEAR, &mut |from, to| line(from, to));
                at = to;
            }
            Segment::Close => {
                if at != start {
                    line(at, start);
                }
                at = start;
            }
        }
    }
    if closes && at != start {
        line(at, start);
    }
}

/// Goes over straight lines near a curve with one control point.
pub(crate) fn flatten_quad(
    from: Point,
    one: Point,
    to: Point,
    near: f32,
    line: &mut impl FnMut(Point, Point),
) {
    let bend = (from.x - 2.0 * one.x + to.x).hypot(from.y - 2.0 * one.y + to.y);
    let count = (bend / (4.0 * near)).sqrt().ceil().clamp(1.0, 500.0);
    let mut before = from;
    for step in 1..count as u32 {
        let t = step as f32 / count;
        let s = 1.0 - t;
        let mix = |a: f32, b: f32, c: f32| s * s * a + 2.0 * s * t * b + t * t * c;
        let next = Point::new(mix(from.x, one.x, to.x), mix(from.y, one.y, to.y));
        line(before, next);
        before = next;
    }
    line(before, to);
}

/// Goes over straight lines near a curve with two control points.
pub(crate) fn flatten_cubic(
    from: Point,
    one: Point,
    two: Point,
    to: Point,
    near: f32,
    line: &mut impl FnMut(Point, Point),
) {
    let bend = |a: Point, b: Point, c: Point| (a.x - 2.0 * b.x + c.x).hypot(a.y - 2.0 * b.y + c.y);
    let most = bend(from, one, two).max(bend(one, two, to));
    let count = (most * 0.75 / near).sqrt().ceil().clamp(1.0, 500.0);
    let mut before = from;
    for step in 1..count as u32 {
        let t = step as f32 / count;
        let s = 1.0 - t;
        let (a, b, c, d) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
        let next = Point::new(
            a * from.x + b * one.x + c * two.x + d * to.x,
            a * from.y + b * one.y + c * two.y + d * to.y,
        );
        line(before, next);
        before = next;
    }
    line(before, to);
}

impl Raster {
    /// Starts for some pixels.
    pub fn new(area: Area) -> Raster {
        Raster {
            area,
            cells: Vec::new(),
        }
    }

    /// Adds an outline.
    pub fn add(&mut self, outline: &Outline, matrix: &Matrix) {
        if !self.area.is_empty() {
            flatten(outline, matrix, true, &mut |from, to| self.line(from, to));
        }
    }

    /// Adds an edge.
    pub fn line(&mut self, from: Point, to: Point) {
        let sum = from.x + from.y + to.x + to.y;
        if from.y == to.y || !sum.is_finite() {
            return;
        }
        let (sign, high, low) = if from.y < to.y {
            (1.0, from, to)
        } else {
            (-1.0, to, from)
        };
        let (top, bottom) = (self.area.top as f32, self.area.bottom as f32);
        let (left, right) = (self.area.left as f32, self.area.right as f32);
        if low.y <= top || high.y >= bottom || high.x.min(low.x) >= right {
            return;
        }
        let slope = (low.x - high.x) / (low.y - high.y);
        let x_at = |y: f32| high.x + (y - high.y) * slope;
        let start = high.y.max(top);
        let end = low.y.min(bottom);
        let mut y = start;
        let mut x = if start == high.y { high.x } else { x_at(start) };
        let mut row = (start.floor() as i32).max(self.area.top);
        while y < end && row < self.area.bottom {
            let next = ((row + 1) as f32).min(end);
            let next_x = if next == low.y { low.x } else { x_at(next) };
            self.row(row, x, next_x, (next - y) * sign, (left, right));
            (x, y) = (next_x, next);
            row += 1;
        }
    }

    /// Adds the part of an edge that is in one row.
    fn row(&mut self, row: i32, from: f32, to: f32, cover: f32, (left, right): (f32, f32)) {
        let (low, high) = if from < to { (from, to) } else { (to, from) };
        let place = (((row - self.area.top) as u64) << 32) + 1;
        let mut push = |column: i32, cover: f32, area: f32| {
            self.cells.push(Cell {
                place: place.wrapping_add_signed(i64::from(column) - 1),
                cover,
                area,
            });
        };
        if high <= left {
            push(0, cover, cover);
            return;
        }
        if low >= right {
            return;
        }
        let (first, last) = (low.floor(), high.floor());
        if first == last || high - low < 1e-6 {
            let rest = 1.0 - (f32::midpoint(low, high) - first);
            push((first - left) as i32, cover, cover * rest);
            return;
        }
        let per = cover / (high - low);
        let mut x = low;
        if x < left {
            let part = per * (left - x);
            push(0, part, part);
            x = left;
        }
        let mut column = x.floor();
        while x < high && column < right {
            let next = (column + 1.0).min(high);
            let part = per * (next - x);
            push(
                (column - left) as i32,
                part,
                part * (1.0 - (f32::midpoint(x, next) - column)),
            );
            x = next;
            column += 1.0;
        }
    }

    /// Goes over runs of pixels that are covered, by row and column, with how
    /// long they are and how much of them is covered.
    pub fn runs(mut self, rule: Rule, mut run: impl FnMut(i32, i32, i32, u8)) {
        self.cells.sort_unstable_by_key(|cell| cell.place);
        let level = |sum: f32| -> u8 {
            let own = match rule {
                Rule::NonZero => sum.abs().min(1.0),
                Rule::EvenOdd => {
                    let rest = sum.abs() % 2.0;
                    if rest > 1.0 { 2.0 - rest } else { rest }
                }
            };
            (own * 255.0 + 0.5) as u8
        };
        let width = self.area.width();
        let mut at = 0;
        while at < self.cells.len() {
            let row = self.cells[at].place >> 32;
            let y = row as i32 + self.area.top;
            let mut sum = 0.0;
            let mut column = 0;
            while at < self.cells.len() && self.cells[at].place >> 32 == row {
                let place = self.cells[at].place;
                let own = place as u32 as i32;
                if own >= width {
                    at += 1;
                    continue;
                }
                let gap = level(sum);
                if own > column && gap > 0 {
                    run(y, self.area.left + column, own - column, gap);
                }
                let mut area = 0.0;
                let before = sum;
                while at < self.cells.len() && self.cells[at].place == place {
                    area += self.cells[at].area;
                    sum += self.cells[at].cover;
                    at += 1;
                }
                let cover = level(before + area);
                if cover > 0 {
                    run(y, self.area.left + own, 1, cover);
                }
                column = own + 1;
            }
            let gap = level(sum);
            if column < width && gap > 0 {
                run(y, self.area.left + column, width - column, gap);
            }
        }
    }

    /// Returns what is covered as a mask of the area.
    pub fn mask(self, rule: Rule) -> Mask {
        let mut mask = Mask::new(self.area);
        let area = self.area;
        self.runs(rule, |y, x, length, cover| {
            let from = (x - area.left) as usize;
            mask.row_mut(y)[from..from + length as usize].fill(cover);
        });
        mask
    }
}
