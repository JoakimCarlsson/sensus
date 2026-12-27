//! Making and asking about outlines.

use crate::raster::{Rule, flatten};
use font::{Matrix, Outline, Point, Segment};

/// A rectangle.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    /// Its left side.
    pub x: f32,
    /// Its top.
    pub y: f32,
    /// How wide it is.
    pub width: f32,
    /// How high it is.
    pub height: f32,
}

impl Rect {
    /// Makes a rectangle.
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns its right side.
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Returns its bottom.
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Reports whether nothing is inside.
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// Returns what two rectangles share, which may be empty.
    #[must_use]
    pub fn shared(&self, other: &Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let width = (self.right().min(other.right()) - x).max(0.0);
        let height = (self.bottom().min(other.bottom()) - y).max(0.0);
        Rect::new(x, y, width, height)
    }

    /// Returns the smallest rectangle around two. An empty one does not count.
    #[must_use]
    pub fn joined(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let (right, bottom) = (
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        );
        Rect::new(x, y, right - x, bottom - y)
    }

    /// Returns the rectangle with all sides moved out.
    #[must_use]
    pub fn grown(&self, by: f32) -> Rect {
        Rect::new(
            self.x - by,
            self.y - by,
            self.width + by * 2.0,
            self.height + by * 2.0,
        )
    }

    /// Returns the rectangle around where a map takes this one.
    #[must_use]
    pub fn mapped(&self, matrix: &Matrix) -> Rect {
        let corners = [
            (self.x, self.y),
            (self.right(), self.y),
            (self.right(), self.bottom()),
            (self.x, self.bottom()),
        ];
        let corners = corners.map(|(x, y)| matrix.apply(Point::new(x, y)));
        let (mut low, mut high) = (corners[0], corners[0]);
        for corner in corners {
            low = Point::new(low.x.min(corner.x), low.y.min(corner.y));
            high = Point::new(high.x.max(corner.x), high.y.max(corner.y));
        }
        Rect::new(low.x, low.y, high.x - low.x, high.y - low.y)
    }
}

/// Returns the map that undoes another one, or nothing if there is none.
pub fn invert(matrix: &Matrix) -> Option<Matrix> {
    let wide = |value: f32| f64::from(value);
    let (a, b, c, d) = (
        wide(matrix.xx),
        wide(matrix.yx),
        wide(matrix.xy),
        wide(matrix.yy),
    );
    let (e, f) = (wide(matrix.dx), wide(matrix.dy));
    let size = a * d - b * c;
    if size == 0.0 || !size.is_finite() {
        return None;
    }
    Some(Matrix {
        xx: (d / size) as f32,
        yx: (-b / size) as f32,
        xy: (-c / size) as f32,
        yy: (a / size) as f32,
        dx: ((c * f - d * e) / size) as f32,
        dy: ((b * e - a * f) / size) as f32,
    })
}

/// Adds a rectangle to an outline.
pub fn add_rect(outline: &mut Outline, rect: &Rect) {
    outline.segments.extend([
        Segment::Move(Point::new(rect.x, rect.y)),
        Segment::Line(Point::new(rect.right(), rect.y)),
        Segment::Line(Point::new(rect.right(), rect.bottom())),
        Segment::Line(Point::new(rect.x, rect.bottom())),
        Segment::Close,
    ]);
}

/// Makes the radii of corners smaller until they fit into a rectangle. They are
/// those across and down of the top left corner and then clockwise.
pub fn round_corners(rect: &Rect, radii: [(f32, f32); 4]) -> [(f32, f32); 4] {
    let mut scale = 1.0f32;
    let (width, height) = (rect.width.abs(), rect.height.abs());
    for (room, sum) in [
        (width, radii[0].0 + radii[1].0),
        (height, radii[1].1 + radii[2].1),
        (width, radii[2].0 + radii[3].0),
        (height, radii[3].1 + radii[0].1),
    ] {
        if sum > room {
            scale = scale.min(room / sum);
        }
    }
    radii.map(|(across, down)| (across * scale, down * scale))
}

/// How far the control points of a quarter of a circle are from its ends.
const QUARTER: f32 = 0.552_284_8;

/// Adds a rectangle with round corners, whose radii must fit into it.
pub fn add_round_rect(outline: &mut Outline, rect: &Rect, radii: [(f32, f32); 4]) {
    if radii
        .iter()
        .all(|(across, down)| *across <= 0.0 || *down <= 0.0)
    {
        return add_rect(outline, rect);
    }
    let across = if rect.width < 0.0 { -1.0 } else { 1.0 };
    let down = if rect.height < 0.0 { -1.0 } else { 1.0 };
    let corners = [
        (rect.x, rect.y, 0.0, down, across, 0.0),
        (rect.right(), rect.y, -across, 0.0, 0.0, down),
        (rect.right(), rect.bottom(), 0.0, -down, -across, 0.0),
        (rect.x, rect.bottom(), across, 0.0, 0.0, -down),
    ];
    for (number, (corner, radius)) in corners.into_iter().zip(radii).enumerate() {
        let (x, y, from_x, from_y, to_x, to_y) = corner;
        let point = |by_x: f32, by_y: f32, part: f32| {
            Point::new(x + by_x * radius.0 * part, y + by_y * radius.1 * part)
        };
        let start = point(from_x, from_y, 1.0);
        outline.segments.push(if number == 0 {
            Segment::Move(start)
        } else {
            Segment::Line(start)
        });
        if radius.0 > 0.0 && radius.1 > 0.0 {
            let rest = 1.0 - QUARTER;
            outline.segments.push(Segment::Cubic(
                point(from_x, from_y, rest),
                point(to_x, to_y, rest),
                point(to_x, to_y, 1.0),
            ));
        }
    }
    outline.segments.push(Segment::Close);
}

/// Adds a part of an ellipse to an outline that may already have a point, to
/// which it is then connected by a line. Angles are in radians, clockwise from
/// the right; `sweep` may be negative.
pub fn add_ellipse(
    outline: &mut Outline,
    center: Point,
    radii: (f32, f32),
    turn: f64,
    start: f64,
    sweep: f64,
) {
    let (sin, cos) = turn.sin_cos();
    let point = |x: f64, y: f64| {
        let (x, y) = (x * f64::from(radii.0), y * f64::from(radii.1));
        Point::new(
            (f64::from(center.x) + x * cos - y * sin) as f32,
            (f64::from(center.y) + x * sin + y * cos) as f32,
        )
    };
    let first = point(start.cos(), start.sin());
    outline.segments.push(if outline.segments.is_empty() {
        Segment::Move(first)
    } else {
        Segment::Line(first)
    });
    let count = (sweep.abs() / std::f64::consts::FRAC_PI_2 - 1e-6)
        .ceil()
        .max(0.0);
    let step = sweep / count.max(1.0);
    let reach = 4.0 / 3.0 * (step / 4.0).tan();
    for part in 0..count as u32 {
        let from = start + f64::from(part) * step;
        let to = start + f64::from(part + 1) * step;
        let ((from_y, from_x), (to_y, to_x)) = (from.sin_cos(), to.sin_cos());
        outline.segments.push(Segment::Cubic(
            point(from_x - reach * from_y, from_y + reach * from_x),
            point(to_x + reach * to_y, to_y - reach * to_x),
            point(to_x, to_y),
        ));
    }
}

/// Reports whether a point is inside an outline or on its edge.
pub fn contains(outline: &Outline, matrix: &Matrix, rule: Rule, point: Point) -> bool {
    let mut winding = 0;
    let mut is_on_edge = false;
    flatten(outline, matrix, true, &mut |from: Point, to: Point| {
        let wide = |value: f32| f64::from(value);
        let across = wide(to.x - from.x) * wide(point.y - from.y)
            - wide(point.x - from.x) * wide(to.y - from.y);
        let along = wide((to.x - from.x).hypot(to.y - from.y));
        let is_near = point.x >= from.x.min(to.x) - 1e-3
            && point.x <= from.x.max(to.x) + 1e-3
            && point.y >= from.y.min(to.y) - 1e-3
            && point.y <= from.y.max(to.y) + 1e-3;
        is_on_edge |= is_near && across.abs() <= along * 1e-3;
        if from.y <= point.y && to.y > point.y && across > 0.0 {
            winding += 1;
        } else if from.y > point.y && to.y <= point.y && across < 0.0 {
            winding -= 1;
        }
    });
    is_on_edge
        || match rule {
            Rule::NonZero => winding != 0,
            Rule::EvenOdd => winding % 2 != 0,
        }
}
