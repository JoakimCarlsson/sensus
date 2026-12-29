//! The shapes of boxes: their round corners and the sides of backgrounds.

use crate::fragment::{Extra, Fragment, Shape};
use crate::geometry::{Bounds, Offset, Sides};
use crate::view::View;
use css::Property;
use css::Word;
use css::style::Style;
use css::value::{Function, Value};
use paint::{Matrix, Outline, Point, Rect, Rule, Segment};

/// The radii of corners, clockwise from the top left one.
pub type Corners = [(f32, f32); 4];

/// The properties of corners, clockwise from the top left one.
const CORNERS: [Property; 4] = [
    Property::BORDER_TOP_LEFT_RADIUS,
    Property::BORDER_TOP_RIGHT_RADIUS,
    Property::BORDER_BOTTOM_RIGHT_RADIUS,
    Property::BORDER_BOTTOM_LEFT_RADIUS,
];

/// Returns the radii a style asks for in a rectangle.
pub fn radii(style: &Style, rect: &Rect) -> Corners {
    let read = |property: Property| {
        let items = style.get(property).items();
        let first = &items[0];
        let second = items.get(1).unwrap_or(first);
        let x = first.resolve(f64::from(rect.width)).unwrap_or(0.0);
        let y = second.resolve(f64::from(rect.height)).unwrap_or(0.0);
        if x <= 0.0 || y <= 0.0 {
            (0.0, 0.0)
        } else {
            (x as f32, y as f32)
        }
    };
    let own = CORNERS.map(read);
    if own == [(0.0, 0.0); 4] {
        return own;
    }
    paint::round_corners(rect, own)
}

/// Returns the radii of a rectangle that is inside another one by some sides.
pub fn inner_radii(outer: &Corners, sides: [f32; 4]) -> Corners {
    let [top, right, bottom, left] = sides;
    let less = |own: (f32, f32), x: f32, y: f32| {
        let made = (own.0 - x, own.1 - y);
        if own.0 <= 0.0 || own.1 <= 0.0 || made.0 <= 0.0 || made.1 <= 0.0 {
            (0.0, 0.0)
        } else {
            made
        }
    };
    [
        less(outer[0], left, top),
        less(outer[1], right, top),
        less(outer[2], right, bottom),
        less(outer[3], left, bottom),
    ]
}

/// Returns the radii of a rectangle that is around another one by a distance.
pub fn outer_radii(inner: &Corners, by: f32) -> Corners {
    inner.map(|own| {
        let grow = |radius: f32| {
            if radius <= 0.0 {
                return 0.0;
            }
            let share = radius / by.max(1e-6);
            let part = if share >= 1.0 {
                1.0
            } else {
                1.0 + (share - 1.0).powi(3)
            };
            radius + by * part
        };
        if by <= 0.0 {
            let less = ((own.0 + by).max(0.0), (own.1 + by).max(0.0));
            return less;
        }
        (grow(own.0), grow(own.1))
    })
}

/// Adds a rectangle with round corners.
pub fn add(outline: &mut Outline, rect: &Rect, corners: &Corners) {
    if corners.iter().all(|own| *own == (0.0, 0.0)) {
        paint::add_rect(outline, rect);
    } else {
        paint::add_round_rect(outline, rect, *corners);
    }
}

/// Returns sides in pixels.
pub fn sides(own: &Sides) -> [f32; 4] {
    [
        own.top.to_f32(),
        own.right.to_f32(),
        own.bottom.to_f32(),
        own.left.to_f32(),
    ]
}

/// Returns the rectangle a box paints its borders around: not its captions, if
/// it is a table.
pub fn border_box(fragment: &Fragment) -> Bounds {
    match fragment.extra.as_deref() {
        Some(Extra::Table(grid, _)) => *grid,
        _ => Bounds::new(Offset::default(), fragment.size),
    }
}

/// Reports whether a point of a box is not outside of its round corners.
pub fn is_in_corners(view: &View, fragment: &Fragment, x: f64, y: f64) -> bool {
    if matches!(fragment.shape, Shape::Text(_) | Shape::Line(_)) {
        return true;
    }
    let style = &view.tree[fragment.id].style;
    let rect = border_box(fragment).to_rect();
    let own = radii(style, &rect);
    let (x, y) = (x as f32 - rect.x, y as f32 - rect.y);
    let (width, height) = (rect.width, rect.height);
    let places = [
        (x, y),
        (width - x, y),
        (width - x, height - y),
        (x, height - y),
    ];
    own.iter().zip(places).all(|((across, down), (x, y))| {
        if x >= *across || y >= *down || *across <= 0.0 {
            return true;
        }
        let (x, y) = (1.0 - x / across, 1.0 - y / down);
        x * x + y * y <= 1.0
    })
}

/// Returns the place that `left`, `20%` and the like stand for in a room.
pub fn place(items: &[Value], size: (f64, f64)) -> (f64, f64) {
    let side = |word: Word| match word {
        Word::LEFT => Some((true, 0.0)),
        Word::RIGHT => Some((true, 1.0)),
        Word::TOP => Some((false, 0.0)),
        Word::BOTTOM => Some((false, 1.0)),
        _ => None,
    };
    let is_side_x = |value: &Value| value.is(Word::LEFT) || value.is(Word::RIGHT);
    let (mut x, mut y) = (None, None);
    let mut at = 0;
    while at < items.len() {
        let item = &items[at];
        at += 1;
        match item.word().and_then(side) {
            Some((is_x, share)) => {
                let whole = if is_x { size.0 } else { size.1 };
                let next = items.get(at).filter(|_| items.len() > 2);
                let offset = next.and_then(|next| next.resolve(whole));
                at += usize::from(offset.is_some());
                let offset = offset.unwrap_or(0.0);
                let own = if share == 0.0 { offset } else { whole - offset };
                *(if is_x { &mut x } else { &mut y }) = Some(own);
            }
            None => {
                let is_x = x.is_none() && !(at == 1 && items.len() == 2 && is_side_x(&items[1]));
                let whole = if is_x { size.0 } else { size.1 };
                let own = item.resolve(whole).unwrap_or(whole / 2.0);
                *(if is_x { &mut x } else { &mut y }) = Some(own);
            }
        }
    }
    (x.unwrap_or(size.0 / 2.0), y.unwrap_or(size.1 / 2.0))
}

/// Returns the radius of a circle or ellipse along one direction. `sides` are
/// the distances to both sides.
fn radius(value: Option<&Value>, sides: (f64, f64), whole: f64) -> f64 {
    match value {
        Some(Value::Word(Word::FARTHEST_SIDE)) => sides.0.abs().max(sides.1.abs()),
        Some(Value::Word(_)) | None => sides.0.abs().min(sides.1.abs()),
        Some(other) => other.resolve(whole).unwrap_or(0.0),
    }
}

/// Reads four sides, given as one to four values.
pub fn four<'v>(items: &[&'v Value]) -> Option<[&'v Value; 4]> {
    let pick = |at: usize| items.get(at).copied();
    let top = pick(0)?;
    let right = pick(1).unwrap_or(top);
    let bottom = pick(2).unwrap_or(top);
    Some([top, right, bottom, pick(3).unwrap_or(right)])
}

/// Reads the radii after `round` for a rectangle.
fn rounding(items: &[Value], rect: &Rect) -> Corners {
    let mut parts = items.split(|item| *item == Value::Mark('/'));
    let read = |items: Option<&[Value]>, whole: f32| -> Option<[f32; 4]> {
        let items: Vec<&Value> = items?.iter().collect();
        let own = four(&items)?;
        Some(own.map(|own| own.resolve(f64::from(whole)).unwrap_or(0.0).max(0.0) as f32))
    };
    let first = parts.next();
    let across = read(first, rect.width).unwrap_or_default();
    let down = read(parts.next().or(first), rect.height).unwrap_or_default();
    let own = std::array::from_fn(|at| (across[at], down[at]));
    paint::round_corners(rect, own)
}

/// Returns the rectangle `inset()`, `rect()` or `xywh()` stand for in a box of
/// some size, from its corner.
pub fn rectangle(function: &Function, (width, height): (f64, f64)) -> Option<Rect> {
    let items = function.items.split(|item| item.is(Word::ROUND)).next()?;
    let sizes: Vec<&Value> = items.iter().collect();
    let (left, top, right, bottom) = if function.name == Word::XYWH {
        let read = |at: usize, whole: f64| sizes.get(at)?.resolve(whole);
        let (x, y) = (read(0, width)?, read(1, height)?);
        (x, y, x + read(2, width)?, y + read(3, height)?)
    } else {
        let own = four(&sizes)?;
        let read = |at: usize, usual: f64| {
            let whole = if at % 2 == 1 { width } else { height };
            own[at].resolve(whole).unwrap_or(usual)
        };
        if function.name == Word::INSET {
            let (top, right, bottom, left) =
                (read(0, 0.0), read(1, 0.0), read(2, 0.0), read(3, 0.0));
            let share = |one: f64, other: f64, whole: f64| {
                if one + other > whole && one + other > 0.0 {
                    let by = whole / (one + other);
                    (one * by, other * by)
                } else {
                    (one, other)
                }
            };
            let (left, right) = share(left, right, width);
            let (top, bottom) = share(top, bottom, height);
            (left, top, width - right, height - bottom)
        } else {
            let (top, right) = (read(0, 0.0), read(1, width));
            let (bottom, left) = (read(2, height), read(3, 0.0));
            (left, top, right.max(left), bottom.max(top))
        }
    };
    Some(Rect::new(
        left as f32,
        top as f32,
        (right - left).max(0.0) as f32,
        (bottom - top).max(0.0) as f32,
    ))
}

/// Returns the outline a function such as `circle()` stands for in a box.
/// `middle` is the center of a circle or ellipse that is not told where it is,
/// from the corner of the box; without one it is the middle of the box.
pub fn basic(
    function: &Function,
    around: &Rect,
    middle: Option<(f64, f64)>,
) -> Option<(Outline, Rule)> {
    let items = &function.items[..];
    let (width, height) = (f64::from(around.width), f64::from(around.height));
    let mut outline = Outline::default();
    let mut rule = Rule::NonZero;
    let round = items.iter().position(|item| item.is(Word::ROUND));
    let rounds = round.map_or(&[][..], |round| &items[round + 1..]);
    let at = items.iter().position(|item| item.is(Word::AT));
    let center = || match (at, middle) {
        (Some(at), _) => place(&items[at + 1..], (width, height)),
        (None, Some(middle)) => middle,
        (None, None) => (width / 2.0, height / 2.0),
    };
    match function.name {
        Word::INSET | Word::RECT | Word::XYWH => {
            let own = rectangle(function, (width, height))?;
            let rect = Rect::new(around.x + own.x, around.y + own.y, own.width, own.height);
            add(&mut outline, &rect, &rounding(rounds, &rect));
        }
        Word::CIRCLE | Word::ELLIPSE => {
            let (x, y) = center();
            let own = &items[..at.unwrap_or(items.len())];
            let (across, down) = ((x, width - x), (y, height - y));
            let radii = if function.name == Word::CIRCLE {
                let whole = width.hypot(height) / std::f64::consts::SQRT_2;
                let (one, other) = (
                    radius(own.first(), across, whole),
                    radius(own.first(), down, whole),
                );
                let is_far = own.first().is_some_and(|own| own.is(Word::FARTHEST_SIDE));
                let own = if is_far {
                    one.max(other)
                } else {
                    one.min(other)
                };
                (own, own)
            } else {
                (
                    radius(own.first(), across, width),
                    radius(own.get(1), down, height),
                )
            };
            let middle = Point::new(around.x + x as f32, around.y + y as f32);
            let radii = (radii.0.max(0.0) as f32, radii.1.max(0.0) as f32);
            paint::add_ellipse(&mut outline, middle, radii, 0.0, 0.0, std::f64::consts::TAU);
            outline.segments.push(Segment::Close);
        }
        Word::POLYGON => {
            for part in items.split(|item| *item == Value::Mark(',')) {
                if part.iter().any(|item| item.is(Word::EVENODD)) {
                    rule = Rule::EvenOdd;
                }
                let numbers: Vec<&Value> =
                    part.iter().filter(|item| item.word().is_none()).collect();
                let [x, y] = numbers[..] else { continue };
                let point = Point::new(
                    around.x + x.resolve(width).unwrap_or(0.0) as f32,
                    around.y + y.resolve(height).unwrap_or(0.0) as f32,
                );
                outline.segments.push(if outline.segments.is_empty() {
                    Segment::Move(point)
                } else {
                    Segment::Line(point)
                });
            }
            if !outline.segments.is_empty() {
                outline.segments.push(Segment::Close);
            }
        }
        Word::PATH => {
            if items.iter().any(|item| item.is(Word::EVENODD)) {
                rule = Rule::EvenOdd;
            }
            let text = items.iter().find_map(|item| match item {
                Value::Text(text) => Some(text),
                _ => None,
            })?;
            (outline, _) = paint::read_commands(text);
            outline.transform(&Matrix {
                dx: around.x,
                dy: around.y,
                ..Matrix::IDENTITY
            });
        }
        _ => return None,
    }
    Some((outline, rule))
}
