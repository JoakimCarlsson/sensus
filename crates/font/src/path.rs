//! Outlines.

/// A point.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Point {
    /// How far right it is.
    pub x: f32,
    /// How far up it is.
    pub y: f32,
}

impl Point {
    /// Returns a point.
    #[inline]
    pub fn new(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    /// Returns the point in the middle of two.
    #[inline]
    #[must_use]
    pub fn middle(self, other: Point) -> Point {
        Point::new(
            f32::midpoint(self.x, other.x),
            f32::midpoint(self.y, other.y),
        )
    }
}

/// A part of an outline.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Segment {
    /// Starts a new shape.
    Move(Point),
    /// A straight line.
    Line(Point),
    /// A curve with one control point.
    Quad(Point, Point),
    /// A curve with two control points.
    Cubic(Point, Point, Point),
    /// Goes back to the start of the shape.
    Close,
}

/// A map of the plane onto itself, as `x' = xx x + xy y + dx` and
/// `y' = yx x + yy y + dy`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Matrix {
    /// How much of x goes to x.
    pub xx: f32,
    /// How much of x goes to y.
    pub yx: f32,
    /// How much of y goes to x.
    pub xy: f32,
    /// How much of y goes to y.
    pub yy: f32,
    /// What is added to x.
    pub dx: f32,
    /// What is added to y.
    pub dy: f32,
}

impl Matrix {
    /// Changes nothing.
    pub const IDENTITY: Matrix = Matrix {
        xx: 1.0,
        yx: 0.0,
        xy: 0.0,
        yy: 1.0,
        dx: 0.0,
        dy: 0.0,
    };

    /// Returns where a point goes.
    #[inline]
    pub fn apply(&self, point: Point) -> Point {
        Point::new(
            self.xx * point.x + self.xy * point.y + self.dx,
            self.yx * point.x + self.yy * point.y + self.dy,
        )
    }

    /// Returns the map that does `inner` first and then this one.
    #[must_use]
    pub fn after(&self, inner: &Matrix) -> Matrix {
        Matrix {
            xx: self.xx * inner.xx + self.xy * inner.yx,
            yx: self.yx * inner.xx + self.yy * inner.yx,
            xy: self.xx * inner.xy + self.xy * inner.yy,
            yy: self.yx * inner.xy + self.yy * inner.yy,
            dx: self.xx * inner.dx + self.xy * inner.dy + self.dx,
            dy: self.yx * inner.dx + self.yy * inner.dy + self.dy,
        }
    }
}

/// An outline in the units of a font.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Outline {
    /// Its parts.
    pub segments: Vec<Segment>,
}

impl Outline {
    /// Changes every point.
    pub fn transform(&mut self, matrix: &Matrix) {
        for segment in &mut self.segments {
            *segment = match *segment {
                Segment::Move(to) => Segment::Move(matrix.apply(to)),
                Segment::Line(to) => Segment::Line(matrix.apply(to)),
                Segment::Quad(one, to) => Segment::Quad(matrix.apply(one), matrix.apply(to)),
                Segment::Cubic(one, two, to) => {
                    Segment::Cubic(matrix.apply(one), matrix.apply(two), matrix.apply(to))
                }
                Segment::Close => Segment::Close,
            };
        }
    }

    /// Returns the smallest and largest coordinates of all points, or nothing
    /// if there are none.
    pub fn bounds(&self) -> Option<(Point, Point)> {
        let mut found: Option<(Point, Point)> = None;
        let mut add = |point: Point| {
            let (low, high) = found.get_or_insert((point, point));
            low.x = low.x.min(point.x);
            low.y = low.y.min(point.y);
            high.x = high.x.max(point.x);
            high.y = high.y.max(point.y);
        };
        for segment in &self.segments {
            match *segment {
                Segment::Move(to) | Segment::Line(to) => add(to),
                Segment::Quad(one, to) => {
                    add(one);
                    add(to);
                }
                Segment::Cubic(one, two, to) => {
                    add(one);
                    add(two);
                    add(to);
                }
                Segment::Close => {}
            }
        }
        found
    }
}
