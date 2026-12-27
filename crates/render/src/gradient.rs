//! Gradients of CSS.

use css::Word;
use css::color::{self, Color, Exact, HueWay, Space, Surroundings};
use css::value::{Function, Value, function_name};
use paint::{Extend, Gradient, Matrix, Point, Shape};

/// How many steps stand for a way colors are mixed that is not that of red,
/// green and blue.
const STEPS: usize = 24;

/// A color of a gradient, or the middle between two.
struct Stop {
    /// The color.
    color: Option<Exact>,
    /// Where it is, as a share of the gradient.
    at: Option<f64>,
}

/// Reports whether a function is a gradient.
pub fn is_gradient(function: &Function) -> bool {
    function_name(function.name).ends_with("-gradient")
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

/// Reports whether a value is the left or right side.
fn is_side_x(value: &Value) -> bool {
    value.is(Word::LEFT) || value.is(Word::RIGHT)
}

/// Reports whether a color is mixed as red, green and blue unless something else
/// is asked for.
fn is_plain(value: &Value) -> bool {
    match value {
        Value::Color(color) => matches!(**color, Color::Legacy(_) | Color::System(_)),
        _ => true,
    }
}

/// Returns a color as numbers multiplied by its alpha.
fn numbers(color: Exact) -> [f32; 4] {
    let [red, green, blue, alpha] = color.to_rgba().0.map(|part| f32::from(part) / 255.0);
    [red * alpha, green * alpha, blue * alpha, alpha]
}

/// Reads how colors are mixed.
fn read_space(items: &[Value]) -> Option<(Space, HueWay)> {
    let at = items.iter().position(|item| item.is(Word::IN))?;
    let space = Space::named(items.get(at + 1)?.word()?)?;
    let way = match items.get(at + 2).and_then(Value::word) {
        Some(Word::LONGER) => HueWay::Longer,
        Some(Word::INCREASING) => HueWay::Increasing,
        Some(Word::DECREASING) => HueWay::Decreasing,
        _ => HueWay::Shorter,
    };
    Some((space, way))
}

/// Gives every stop a place, none before the one ahead of it.
fn settle(stops: &mut [Stop]) {
    let count = stops.len();
    if stops[0].at.is_none() {
        stops[0].at = Some(0.0);
    }
    if stops[count - 1].at.is_none() {
        stops[count - 1].at = Some(1.0);
    }
    let mut most = f64::MIN;
    for stop in stops.iter_mut() {
        if let Some(at) = &mut stop.at {
            most = most.max(*at);
            *at = most;
        }
    }
    let mut before = 0;
    for at in 1..count {
        let Some(own) = stops[at].at else { continue };
        let first = stops[before].at.unwrap_or(0.0);
        let steps = (at - before) as f64;
        for between in before + 1..at {
            let share = (between - before) as f64 / steps;
            stops[between].at = Some(first + (own - first) * share);
        }
        before = at;
    }
}

/// Returns the colors with their places. Other ways to mix them than that of
/// red, green and blue become many steps.
fn spread(stops: &[Stop], space: Space, way: HueWay) -> Vec<(f32, [f32; 4])> {
    let mut made: Vec<(f32, [f32; 4])> = Vec::with_capacity(stops.len());
    let mut last: Option<(f64, Exact)> = None;
    let mut middle: Option<f64> = None;
    for stop in stops {
        let at = stop.at.unwrap_or(0.0);
        let Some(color) = stop.color else {
            middle = Some(at);
            continue;
        };
        if let Some((from, before)) = last {
            let length = at - from;
            let is_simple = space == Space::Srgb && middle.is_none();
            if !is_simple && length > 0.0 {
                let hint = middle.map(|own| ((own - from) / length).clamp(0.0, 1.0));
                let curve = |share: f64| match hint {
                    None => share,
                    Some(hint) if hint <= 0.0 => 1.0,
                    Some(hint) if hint >= 1.0 => 0.0,
                    Some(hint) => share.powf(0.5f64.ln() / hint.ln()),
                };
                for step in 0..=STEPS {
                    let share = step as f64 / STEPS as f64;
                    let own = color::mix(before, color, curve(share), space, way);
                    made.push(((from + length * share) as f32, numbers(own)));
                }
            }
        }
        made.push((at as f32, numbers(color)));
        last = Some((at, color));
        middle = None;
    }
    made
}

/// Returns the radii of a gradient around a point.
fn radii(items: &[Value], center: (f64, f64), size: (f64, f64)) -> (f64, f64) {
    let has = |word: Word| items.iter().any(|item| item.is(word));
    let shape_end = items
        .iter()
        .position(|item| item.is(Word::AT) || item.is(Word::IN));
    let shape = &items[..shape_end.unwrap_or(items.len())];
    let lengths: Vec<&Value> = shape.iter().filter(|item| item.word().is_none()).collect();
    match lengths[..] {
        [one] => {
            let own = one.resolve(0.0).unwrap_or(0.0);
            return (own, own);
        }
        [one, other, ..] => {
            return (
                one.resolve(size.0).unwrap_or(0.0),
                other.resolve(size.1).unwrap_or(0.0),
            );
        }
        [] => {}
    }
    let (left, right) = (center.0.abs(), (size.0 - center.0).abs());
    let (top, bottom) = (center.1.abs(), (size.1 - center.1).abs());
    let is_near = has(Word::CLOSEST_SIDE) || has(Word::CLOSEST_CORNER);
    let is_side = has(Word::CLOSEST_SIDE) || has(Word::FARTHEST_SIDE);
    let pick = |one: f64, other: f64| {
        if is_near {
            one.min(other)
        } else {
            one.max(other)
        }
    };
    let (across, down) = (pick(left, right), pick(top, bottom));
    match (has(Word::CIRCLE), is_side) {
        (true, true) => {
            let own = pick(across, down);
            (own, own)
        }
        (true, false) => {
            let own = across.hypot(down);
            (own, own)
        }
        (false, true) => (across, down),
        (false, false) => {
            let by = std::f64::consts::SQRT_2;
            (across * by, down * by)
        }
    }
}

/// Returns the angle of a gradient along a line, in radians from up on.
fn angle(items: &[Value], size: (f64, f64)) -> f64 {
    if let Some(angle) = items.iter().find_map(|item| match item {
        Value::Size(..) | Value::Calc(_) => item.canonical(),
        _ => None,
    }) {
        return angle.to_radians();
    }
    let has = |word: Word| items.iter().any(|item| item.is(word));
    let x = f64::from(i8::from(has(Word::RIGHT)) - i8::from(has(Word::LEFT)));
    let y = f64::from(i8::from(has(Word::BOTTOM)) - i8::from(has(Word::TOP)));
    if x != 0.0 && y != 0.0 {
        return (x * size.1).atan2(-y * size.0);
    }
    if x == 0.0 && y == 0.0 {
        return std::f64::consts::PI;
    }
    x.atan2(-y)
}

/// Reads a gradient that fills a room of some size.
pub fn read(function: &Function, size: (f64, f64), around: &Surroundings) -> Option<Gradient> {
    let name = function_name(function.name);
    let name = name.strip_prefix("-webkit-").unwrap_or(name);
    let (repeats, kind) = match name.strip_prefix("repeating-") {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    let mut groups = function
        .items
        .split(|item| *item == Value::Mark(','))
        .peekable();
    let has_shape = groups.peek().is_some_and(|group| {
        !group
            .iter()
            .any(|item| color::resolve(item, around).is_some())
    });
    let given: &[Value] = if has_shape { groups.next()? } else { &[] };
    let at = given.iter().position(|item| item.is(Word::AT));
    let position = at.map(|at| {
        let rest = &given[at + 1..];
        let end = rest.iter().position(|item| item.is(Word::IN));
        &rest[..end.unwrap_or(rest.len())]
    });
    let center = position.map_or((size.0 / 2.0, size.1 / 2.0), |items| place(items, size));
    let point = |x: f64, y: f64| Point::new(x as f32, y as f32);
    let mut matrix = Matrix::IDENTITY;
    let is_turn = kind == "conic-gradient";
    let (shape, length) = match kind {
        "linear-gradient" => {
            let (sin, cos) = angle(given, size).sin_cos();
            let length = (size.0 * sin).abs() + (size.1 * cos).abs();
            let (x, y) = (sin * length / 2.0, -cos * length / 2.0);
            let (from, to) = (
                point(center.0 - x, center.1 - y),
                point(center.0 + x, center.1 + y),
            );
            (Shape::Line(from, to), length)
        }
        "radial-gradient" => {
            let (across, down) = radii(given, center, size);
            let (across, down) = (across.max(1e-3), down.max(1e-3));
            matrix = Matrix {
                xx: 1.0,
                yx: 0.0,
                xy: 0.0,
                yy: (down / across) as f32,
                dx: center.0 as f32,
                dy: center.1 as f32,
            };
            let middle = Point::new(0.0, 0.0);
            (Shape::Circles(middle, 0.0, middle, across as f32), across)
        }
        "conic-gradient" => {
            let from = given.iter().position(|item| item.is(Word::FROM));
            let from = from.and_then(|at| given.get(at + 1)?.canonical());
            let from = from
                .unwrap_or(0.0)
                .to_radians()
                .rem_euclid(std::f64::consts::TAU);
            (Shape::Turn(point(center.0, center.1), from as f32), 360.0)
        }
        _ => return None,
    };
    let share = |value: &Value| -> Option<f64> {
        if let Value::Percent(percent) = value {
            return Some(percent / 100.0);
        }
        let own = if is_turn {
            value.canonical().or_else(|| value.resolve(length))
        } else {
            value.resolve(length)
        };
        own.map(|own| own / length.max(1e-9))
    };
    let mut stops: Vec<Stop> = Vec::new();
    let mut is_usual = true;
    for group in groups {
        let own = group.iter().find_map(|item| {
            let color = color::resolve(item, around)?;
            Some((color, is_plain(item)))
        });
        is_usual &= own.is_none_or(|own| own.1);
        let color = own.map(|own| own.0);
        let mut places = group.iter().filter_map(share);
        stops.push(Stop {
            color,
            at: places.next(),
        });
        if let Some(second) = places.next() {
            stops.push(Stop {
                color,
                at: Some(second),
            });
        }
    }
    if stops.is_empty() {
        return None;
    }
    settle(&mut stops);
    let (space, way) = read_space(given).unwrap_or((
        if is_usual { Space::Srgb } else { Space::Oklab },
        HueWay::Shorter,
    ));
    Some(Gradient {
        shape,
        stops: spread(&stops, space, way),
        is_premultiplied: true,
        extend: if repeats { Extend::Repeat } else { Extend::Pad },
        matrix,
    })
}
