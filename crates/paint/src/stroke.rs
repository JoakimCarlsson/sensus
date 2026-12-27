//! From lines to the outlines of what a pen draws along them.

use crate::raster::{flatten_cubic, flatten_quad};
use font::{Outline, Point, Segment};

/// How the ends of lines look.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Cap {
    /// Cut off.
    #[default]
    Butt,
    /// Half a circle.
    Round,
    /// Half a square.
    Square,
}

/// How the corners of lines look.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Join {
    /// Pointed.
    #[default]
    Miter,
    /// Round.
    Round,
    /// Cut off.
    Bevel,
}

/// A pen.
#[derive(Clone, PartialEq, Debug)]
pub struct Stroke {
    /// How wide lines are.
    pub width: f32,
    /// How ends look.
    pub cap: Cap,
    /// How corners look.
    pub join: Join,
    /// How far a pointed corner may reach, as a multiple of the width.
    pub miter_limit: f32,
    /// The lengths of dashes and the gaps between them, by turns.
    pub dashes: Vec<f32>,
    /// Where in the dashes lines start.
    pub offset: f32,
    /// Whether a shape without any length still gets its caps.
    pub has_dots: bool,
}

impl Default for Stroke {
    fn default() -> Stroke {
        Stroke {
            width: 1.0,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 10.0,
            dashes: Vec::new(),
            offset: 0.0,
            has_dots: false,
        }
    }
}

/// A line of points.
#[derive(Default)]
struct Line {
    /// The points, each with whether a curve goes through it.
    points: Vec<(Point, bool)>,
    /// Whether the last one is connected with the first one.
    is_closed: bool,
    /// Where a curve at the start goes.
    first: Option<Point>,
    /// Where a curve at the end goes.
    last: Option<Point>,
}

impl Line {
    /// Notes a curve by its points, which gives the ends of the line their
    /// directions.
    fn curve(&mut self, points: &[Point]) {
        let (from, to) = (points[0], points[points.len() - 1]);
        if self.points.len() == 1 {
            let next = points.iter().find(|point| **point != from);
            self.first = next.map(|next| direction(from, *next));
        }
        let before = points.iter().rev().find(|point| **point != to);
        self.last = before.map(|before| direction(*before, to));
    }

    /// Adds a point unless it is where the last one is.
    fn push(&mut self, point: Point, is_smooth: bool) {
        if self.points.last().is_none_or(|(last, _)| *last != point) {
            self.points.push((point, is_smooth));
        }
    }
}

/// Splits an outline into lines of points. `near` is how far those may be from
/// curves.
fn lines(outline: &Outline, near: f32) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut own = Line::default();
    let mut start = Point::default();
    let mut at = start;
    let mut finish = |own: &mut Line, is_closed: bool| {
        let mut own = std::mem::take(own);
        own.is_closed = is_closed;
        if is_closed
            && own.points.len() > 1
            && own.points.first().map(|it| it.0) == own.points.last().map(|it| it.0)
        {
            own.points.pop();
        }
        if own.points.len() > 1 || (is_closed && !own.points.is_empty()) {
            out.push(own);
        }
    };
    for segment in &outline.segments {
        if own.points.is_empty() && !matches!(segment, Segment::Move(_) | Segment::Close) {
            own.push(at, false);
        }
        match *segment {
            Segment::Move(to) => {
                finish(&mut own, false);
                own.push(to, false);
                (start, at) = (to, to);
            }
            Segment::Line(to) => {
                own.last = None;
                if to == at && own.points.len() == 1 {
                    own.points.push((to, false));
                } else {
                    own.push(to, false);
                }
                at = to;
            }
            Segment::Quad(one, to) => {
                own.curve(&[at, one, to]);
                flatten_quad(at, one, to, near, &mut |_, next| own.push(next, next != to));
                at = to;
            }
            Segment::Cubic(one, two, to) => {
                own.curve(&[at, one, two, to]);
                flatten_cubic(at, one, two, to, near, &mut |_, next| {
                    own.push(next, next != to)
                });
                at = to;
            }
            Segment::Close => {
                finish(&mut own, true);
                at = start;
            }
        }
    }
    finish(&mut own, false);
    out
}

/// Cuts a line into dashes.
fn dash(line: &Line, stroke: &Stroke, out: &mut Vec<Line>) {
    let dashes = &stroke.dashes;
    let total: f32 = dashes.iter().sum();
    let odd = dashes.len() % 2;
    let mut left = stroke.offset.rem_euclid(total * (1 + odd) as f32);
    let mut number = 0;
    while left >= dashes[number % dashes.len()] {
        left -= dashes[number % dashes.len()];
        number += 1;
    }
    let mut rest = dashes[number % dashes.len()] - left;
    let starts_on = number % 2 == 0;
    let first = out.len();
    let mut own = Line::default();
    if starts_on {
        own.points.push(line.points[0]);
    }
    let count = line.points.len();
    let steps = if line.is_closed { count } else { count - 1 };
    for step in 0..steps {
        let (from, _) = line.points[step];
        let (to, is_smooth) = line.points[(step + 1) % count];
        let length = (to.x - from.x).hypot(to.y - from.y);
        let mut done = 0.0;
        while length - done > rest {
            done += rest;
            let part = done / length;
            let point = Point::new(
                from.x + (to.x - from.x) * part,
                from.y + (to.y - from.y) * part,
            );
            if number % 2 == 0 {
                own.points.push((point, false));
                out.push(std::mem::take(&mut own));
            } else {
                own.points.push((point, false));
            }
            number += 1;
            rest = dashes[number % dashes.len()];
            if out.len() - first > 100_000 {
                return;
            }
        }
        rest -= length - done;
        if number % 2 == 0 {
            own.push(to, is_smooth);
        }
    }
    if own.points.len() < 2 {
        return;
    }
    if line.is_closed && starts_on {
        if out.len() == first {
            own.points.pop();
            own.is_closed = true;
        } else {
            let before = std::mem::take(&mut out[first].points);
            own.points.pop();
            own.points.extend(before);
            out[first] = own;
            return;
        }
    }
    out.push(own);
}

/// The direction from one point to another with length 1.
fn direction(from: Point, to: Point) -> Point {
    let (x, y) = (to.x - from.x, to.y - from.y);
    let length = x.hypot(y);
    if length == 0.0 {
        return Point::new(1.0, 0.0);
    }
    Point::new(x / length, y / length)
}

/// Draws the sides of lines.
struct Pen<'s> {
    /// The pen.
    stroke: &'s Stroke,
    /// Half its width.
    half: f32,
    /// How far curves may be from the real ones.
    near: f32,
    /// What was drawn.
    out: Vec<Segment>,
    /// Whether the next point starts a shape.
    is_new: bool,
}

impl Pen<'_> {
    /// Goes on to a point.
    fn to(&mut self, point: Point) {
        self.out.push(if self.is_new {
            Segment::Move(point)
        } else {
            Segment::Line(point)
        });
        self.is_new = false;
    }

    /// Returns the point beside another one, to the left of a direction.
    fn beside(&self, point: Point, along: Point) -> Point {
        Point::new(point.x + along.y * self.half, point.y - along.x * self.half)
    }

    /// Draws a part of a circle clockwise from beside one direction to beside
    /// another.
    fn arc(&mut self, center: Point, from: Point, to: Point) {
        let start = (-from.x).atan2(from.y);
        let mut sweep = (-to.x).atan2(to.y) - start;
        if sweep <= 0.0 {
            sweep += std::f32::consts::TAU;
        }
        let step = 2.0 * (1.0 - (self.near / self.half).min(0.5)).acos();
        let count = (sweep / step).ceil().clamp(1.0, 500.0);
        for part in 1..count as u32 {
            let (sin, cos) = (start + sweep * part as f32 / count).sin_cos();
            self.to(Point::new(
                center.x + cos * self.half,
                center.y + sin * self.half,
            ));
        }
        self.to(self.beside(center, to));
    }

    /// Goes around a corner on the left side.
    fn corner(&mut self, at: Point, from: Point, to: Point, is_smooth: bool) {
        let cross = from.x * to.y - from.y * to.x;
        let dot = from.x * to.x + from.y * to.y;
        let (before, after) = (self.beside(at, from), self.beside(at, to));
        self.to(before);
        if cross < 0.0 {
            self.to(at);
            self.to(after);
            return;
        }
        if cross == 0.0 && dot > 0.0 {
            return;
        }
        let join = if is_smooth {
            Join::Round
        } else {
            self.stroke.join
        };
        match join {
            Join::Round if cross.abs() > 1e-6 || dot < 0.0 => self.arc(at, from, to),
            Join::Miter => {
                let sine = ((1.0 - dot) / 2.0).max(0.0).sqrt();
                let cosine = ((1.0 + dot) / 2.0).max(0.0).sqrt();
                if cosine * self.stroke.miter_limit >= 1.0 {
                    let reach = self.half * sine / cosine;
                    self.to(Point::new(
                        before.x + from.x * reach,
                        before.y + from.y * reach,
                    ));
                }
                self.to(after);
            }
            _ => self.to(after),
        }
    }

    /// Goes around the end of a line that comes from a direction.
    fn end(&mut self, at: Point, along: Point) {
        let back = Point::new(-along.x, -along.y);
        self.to(self.beside(at, along));
        match self.stroke.cap {
            Cap::Butt => {}
            Cap::Round => return self.arc(at, along, back),
            Cap::Square => {
                let far = Point::new(at.x + along.x * self.half, at.y + along.y * self.half);
                self.to(self.beside(far, along));
                self.to(self.beside(far, back));
            }
        }
        self.to(self.beside(at, back));
    }

    /// Closes a shape.
    fn close(&mut self) {
        self.out.push(Segment::Close);
        self.is_new = true;
    }

    /// Draws a line.
    fn line(&mut self, line: &Line) {
        let points = &line.points;
        let count = points.len();
        let is_dot = points.iter().all(|(point, _)| *point == points[0].0);
        if is_dot {
            if self.stroke.has_dots && self.stroke.cap != Cap::Butt {
                let along = Point::new(1.0, 0.0);
                self.end(points[0].0, along);
                self.end(points[0].0, Point::new(-1.0, 0.0));
                self.close();
            }
            return;
        }
        let along = |at: usize| direction(points[at % count].0, points[(at + 1) % count].0);
        let back = |at: usize| {
            let own = along(at);
            Point::new(-own.x, -own.y)
        };
        if line.is_closed && count > 1 {
            for at in 0..count {
                let (point, is_smooth) = points[at];
                self.corner(point, along(at + count - 1), along(at), is_smooth);
            }
            self.close();
            for at in (0..count).rev() {
                let (point, is_smooth) = points[at];
                self.corner(point, back(at), back(at + count - 1), is_smooth);
            }
            self.close();
            return;
        }
        for at in 1..count - 1 {
            let (point, is_smooth) = points[at];
            self.corner(point, along(at - 1), along(at), is_smooth);
        }
        let last = line.last.unwrap_or_else(|| along(count - 2));
        self.end(points[count - 1].0, last);
        for at in (1..count - 1).rev() {
            let (point, is_smooth) = points[at];
            self.corner(point, back(at), back(at - 1), is_smooth);
        }
        let first = line.first.map(|first| Point::new(-first.x, -first.y));
        self.end(points[0].0, first.unwrap_or_else(|| back(0)));
        self.close();
    }
}

/// Returns the outline of what a pen draws, to be filled by the rule
/// `NonZero`. `scale` is how much larger it is shown later.
pub fn stroke(outline: &Outline, stroke: &Stroke, scale: f32) -> Outline {
    let near = 0.05 / scale.max(1e-6);
    let mut lines = lines(outline, near);
    let total: f32 = stroke.dashes.iter().sum();
    if total > 0.0 && total.is_finite() {
        let mut dashes = Vec::new();
        for line in &lines {
            if line.points.len() > 1 {
                dash(line, stroke, &mut dashes);
            }
        }
        lines = dashes;
    }
    let mut pen = Pen {
        stroke,
        half: stroke.width / 2.0,
        near,
        out: Vec::new(),
        is_new: true,
    };
    if stroke.width > 0.0 {
        lines.iter().for_each(|line| pen.line(line));
    }
    Outline { segments: pen.out }
}
