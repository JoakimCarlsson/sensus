//! Motion paths: where `offset-path` and the properties like it put a box.

use crate::corners::Corners;
use crate::fragment::Fragment;
use crate::geometry::Offset;
use crate::shape;
use css::style::Style;
use css::transform::Matrix;
use css::value::{Function, Value};
use css::{Property, Word};
use paint::{Outline, Point, Rect, Segment};

/// The box around a moved one, against which its path is measured.
pub struct Around<'a> {
    /// The containing block.
    pub fragment: &'a Fragment,
    /// Its style.
    pub style: &'a Style,
    /// The place of the moved box from the corner of its border box.
    pub at: Offset,
}

/// Reports whether a style asks for a box to be moved along a path.
pub fn is_moved(style: &Style) -> bool {
    !style.get(Property::OFFSET_PATH).is(Word::NONE)
}

/// Returns the point two values stand for in a room.
fn point_of(value: &Value, size: (f64, f64)) -> (f64, f64) {
    shape::place(value.items(), size)
}

/// Returns the angle `offset-rotate` gives a box where its path runs at an
/// angle, in degrees.
fn turn(value: &Value, tangent: f64) -> f64 {
    let items = value.items();
    let angle = items.iter().find_map(|item| match item {
        Value::Size(..) | Value::Calc(_) => item.canonical(),
        _ => None,
    });
    let angle = angle.unwrap_or(0.0);
    match items.iter().find_map(Value::word) {
        Some(Word::AUTO) => tangent + angle,
        Some(Word::REVERSE) => tangent + 180.0 + angle,
        _ => angle,
    }
}

/// Returns the map a box has for where it is on its path, to be applied around
/// `origin` between `scale` and `transform`. `size` is that of its border box.
pub fn map(style: &Style, size: (f64, f64), origin: (f64, f64), around: &Around) -> Matrix {
    let at = (around.at.x.to_f64(), around.at.y.to_f64());
    let whole = (
        around.fragment.size.width.to_f64(),
        around.fragment.size.height.to_f64(),
    );
    let position = match style.get(Property::OFFSET_POSITION) {
        Value::Word(Word::NORMAL) => None,
        Value::Word(Word::AUTO) => Some(at),
        value => Some(point_of(value, whole)),
    };
    let anchor = match style.get(Property::OFFSET_ANCHOR) {
        Value::Word(Word::AUTO) => origin,
        value => point_of(value, size),
    };
    let value = style.get(Property::OFFSET_PATH);
    let Some((point, tangent)) = on_path(style, value, position, size, around) else {
        return Matrix::IDENTITY;
    };
    let angle = turn(style.get(Property::OFFSET_ROTATE), tangent);
    Matrix::translation(point.0 - at.0 - origin.0, point.1 - at.1 - origin.1, 0.0)
        .after(&Matrix::rotation(0.0, 0.0, 1.0, angle))
        .after(&Matrix::translation(
            origin.0 - anchor.0,
            origin.1 - anchor.1,
            0.0,
        ))
}

/// Returns the `path()` of the shape of an element, which unlike a written one
/// starts at the corner of the box of the containing block.
fn as_path(function: &Function) -> Function {
    Function {
        name: Word::PATH,
        items: function.items.clone(),
    }
}

/// Returns the point of the containing block a box is at on its path, and the
/// angle of the path there. An address that leads to no shape stands for the
/// place of the box itself.
fn on_path(
    style: &Style,
    value: &Value,
    position: Option<(f64, f64)>,
    size: (f64, f64),
    around: &Around,
) -> Option<((f64, f64), f64)> {
    let items = match value {
        Value::List(items) => &items[..],
        value => std::slice::from_ref(value),
    };
    let box_word = items.iter().find_map(Value::word);
    let border = shape::border_box(around.fragment).to_rect();
    let rect = match box_word {
        Some(Word::PADDING_BOX) => around.fragment.padding_box().to_rect(),
        Some(Word::CONTENT_BOX | Word::FILL_BOX) => around.fragment.content_box().to_rect(),
        _ => border,
    };
    let corner = (f64::from(rect.x), f64::from(rect.y));
    let distance = style.get(Property::OFFSET_DISTANCE);
    let function = items.iter().find_map(Value::as_function);
    if let Some(ray) = function.filter(|own| own.name == Word::RAY) {
        return Some(on_ray(ray, distance, position, size, &rect));
    }
    let at = (around.at.x.to_f64(), around.at.y.to_f64());
    let (outline, is_closed) = match function {
        Some(function) => {
            let is_path = function.name == Word::PATH;
            let rect = match is_path {
                true => Rect::new(at.0 as f32, at.1 as f32, rect.width, rect.height),
                false => rect,
            };
            let middle = position.map(|(x, y)| (x - corner.0, y - corner.1));
            let (mut outline, _) = match function.name {
                Word::URL => shape::basic(&as_path(function), &rect, middle)?,
                _ => shape::basic(function, &rect, middle)?,
            };
            let is_closed = matches!(outline.segments.last(), Some(Segment::Close));
            if matches!(function.name, Word::INSET | Word::RECT | Word::XYWH) {
                start_after_corner(&mut outline);
            }
            (outline, is_closed)
        }
        None if box_word.is_none() => return Some((at, 0.0)),
        None => {
            let mut outline = Outline::default();
            let inner = Corners::of(around.style, &border).inside([
                rect.y - border.y,
                border.right() - rect.right(),
                border.bottom() - rect.bottom(),
                rect.x - border.x,
            ]);
            inner.add(&mut outline, &rect);
            start_after_corner(&mut outline);
            (outline, true)
        }
    };
    let lines = Lines::of(&outline);
    let length = lines.length();
    let mut along = distance.resolve(length).unwrap_or(0.0);
    if is_closed && length > 0.0 && !(0.0..=length).contains(&along) {
        along = along.rem_euclid(length);
    }
    lines.at(along.clamp(0.0, length))
}

/// Makes the path around a rectangle with round corners start where its top
/// side does, not before the top left corner.
fn start_after_corner(outline: &mut Outline) {
    let [Segment::Move(from), turn @ Segment::Cubic(_, _, to), ..] = outline.segments[..] else {
        return;
    };
    outline.segments.drain(..2);
    outline.segments.pop();
    outline.segments.insert(0, Segment::Move(to));
    outline
        .segments
        .extend([Segment::Line(from), turn, Segment::Close]);
}

/// Returns the point and angle at a distance along a `ray()`, which starts in
/// the box `rect` of the containing block.
fn on_ray(
    ray: &Function,
    distance: &Value,
    position: Option<(f64, f64)>,
    size: (f64, f64),
    rect: &Rect,
) -> ((f64, f64), f64) {
    let items = &ray.items[..];
    let corner = (f64::from(rect.x), f64::from(rect.y));
    let (width, height) = (f64::from(rect.width), f64::from(rect.height));
    let at = items.iter().position(|item| item.is(Word::AT));
    let start = match (at, position) {
        (Some(at), _) => {
            let (x, y) = shape::place(&items[at + 1..], (width, height));
            (x + corner.0, y + corner.1)
        }
        (None, Some(position)) => position,
        (None, None) => (corner.0 + width / 2.0, corner.1 + height / 2.0),
    };
    let own = &items[..at.unwrap_or(items.len())];
    let angle = own.iter().find_map(|item| match item {
        Value::Size(..) | Value::Calc(_) => item.canonical(),
        _ => None,
    });
    let angle = angle.unwrap_or(0.0);
    let (sin, cos) = angle.to_radians().sin_cos();
    let way = (sin, -cos);
    let (x, y) = (start.0 - corner.0, start.1 - corner.1);
    let across = (x.abs(), (width - x).abs());
    let down = (y.abs(), (height - y).abs());
    let has = |word: Word| own.iter().any(|item| item.is(word));
    let mut length = if has(Word::SIDES) {
        if x < 0.0 || x > width || y < 0.0 || y > height {
            0.0
        } else {
            let reach = |way: f64, at: f64, whole: f64| {
                if way > 1e-9 {
                    (whole - at) / way
                } else if way < -1e-9 {
                    -at / way
                } else {
                    f64::INFINITY
                }
            };
            reach(way.0, x, width).min(reach(way.1, y, height))
        }
    } else if has(Word::CLOSEST_CORNER) {
        across.0.min(across.1).hypot(down.0.min(down.1))
    } else if has(Word::FARTHEST_CORNER) {
        across.0.max(across.1).hypot(down.0.max(down.1))
    } else if has(Word::FARTHEST_SIDE) {
        across.0.max(across.1).max(down.0.max(down.1))
    } else {
        across.0.min(across.1).min(down.0.min(down.1))
    };
    let along = if has(Word::CONTAIN) {
        let half = size.0.max(size.1) / 2.0;
        length = (length - half).max(0.0);
        distance.resolve(length).unwrap_or(0.0).clamp(0.0, length)
    } else {
        distance.resolve(length).unwrap_or(0.0)
    };
    (
        (start.0 + way.0 * along, start.1 + way.1 * along),
        angle - 90.0,
    )
}

/// A straight piece that stands for a part of an outline.
struct Piece {
    /// Where it starts.
    from: Point,
    /// Where it ends.
    to: Point,
    /// The way the outline runs where the piece starts.
    leaves: Point,
    /// The way the outline runs where it ends.
    comes: Point,
}

impl Piece {
    /// Returns a piece of a straight line.
    fn straight(from: Point, to: Point) -> Piece {
        let way = Point::new(to.x - from.x, to.y - from.y);
        Piece {
            from,
            to,
            leaves: way,
            comes: way,
        }
    }

    /// Returns how long it is.
    fn length(&self) -> f64 {
        f64::from(self.to.x - self.from.x).hypot(f64::from(self.to.y - self.from.y))
    }
}

/// The straight pieces an outline is made of.
struct Lines(Vec<Piece>);

impl Lines {
    /// Cuts the curves of an outline into straight pieces.
    fn of(outline: &Outline) -> Lines {
        let mut pieces = Vec::new();
        let (mut at, mut start) = (Point::new(0.0, 0.0), Point::new(0.0, 0.0));
        for segment in &outline.segments {
            match *segment {
                Segment::Move(to) => {
                    (at, start) = (to, to);
                    pieces.push(Piece::straight(to, to));
                }
                Segment::Line(to) => {
                    pieces.push(Piece::straight(at, to));
                    at = to;
                }
                Segment::Close => {
                    pieces.push(Piece::straight(at, start));
                    at = start;
                }
                Segment::Quad(one, to) => {
                    let third = |end: Point| mix(end, one, 2.0 / 3.0);
                    curve(&mut pieces, [at, third(at), third(to), to]);
                    at = to;
                }
                Segment::Cubic(one, two, to) => {
                    curve(&mut pieces, [at, one, two, to]);
                    at = to;
                }
            }
        }
        if pieces.iter().any(|piece| piece.length() > 0.0) {
            pieces.retain(|piece| piece.length() > 0.0);
        } else {
            pieces.truncate(1);
        }
        Lines(pieces)
    }

    /// Returns how long all pieces are together.
    fn length(&self) -> f64 {
        self.0.iter().map(Piece::length).sum()
    }

    /// Returns the point at a distance from the start and the angle of the
    /// outline there, or nothing if there are no pieces.
    fn at(&self, mut distance: f64) -> Option<((f64, f64), f64)> {
        let last = self.0.len().checked_sub(1)?;
        for (number, piece) in self.0.iter().enumerate() {
            let length = piece.length();
            if distance <= length + 1e-3 || number == last {
                let share = if length > 0.0 { distance / length } else { 0.0 };
                let angle = |way: Point| f64::from(way.y).atan2(f64::from(way.x)).to_degrees();
                let first = angle(piece.leaves);
                let turned = (angle(piece.comes) - first + 540.0).rem_euclid(360.0) - 180.0;
                let point = mix(piece.from, piece.to, share as f32);
                let point = (f64::from(point.x), f64::from(point.y));
                return Some((point, first + turned * share));
            }
            distance -= length;
        }
        None
    }
}

/// Returns the point a share of the way from one point to another.
fn mix(one: Point, two: Point, share: f32) -> Point {
    Point::new(
        one.x + (two.x - one.x) * share,
        one.y + (two.y - one.y) * share,
    )
}

/// Adds the pieces of a curve with two control points.
fn curve(pieces: &mut Vec<Piece>, [from, one, two, to]: [Point; 4]) {
    const STEPS: u8 = 64;
    let point = |share: f32| {
        let middle = mix(one, two, share);
        mix(
            mix(mix(from, one, share), middle, share),
            mix(middle, mix(two, to, share), share),
            share,
        )
    };
    let way = |share: f32| {
        let middle = mix(one, two, share);
        let start = mix(mix(from, one, share), middle, share);
        let end = mix(middle, mix(two, to, share), share);
        if start == end {
            let near = share.clamp(0.01, 0.99);
            let (before, after) = (point(near - 0.01), point(near + 0.01));
            return Point::new(after.x - before.x, after.y - before.y);
        }
        Point::new(end.x - start.x, end.y - start.y)
    };
    for step in 0..STEPS {
        let (low, high) = (
            f32::from(step) / f32::from(STEPS),
            f32::from(step + 1) / f32::from(STEPS),
        );
        pieces.push(Piece {
            from: point(low),
            to: point(high),
            leaves: way(low),
            comes: way(high),
        });
    }
}
