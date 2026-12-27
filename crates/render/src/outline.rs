//! The shapes boxes are cut to by `clip-path`.

use crate::gradient::place;
use crate::painter::Painter;
use css::value::{Function, Value};
use css::{Property, Word};
use layout::shape;
use paint::{Matrix, Outline, Point, Rect, Rule, Segment};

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
pub(crate) fn four<'v>(items: &[&'v Value]) -> Option<[&'v Value; 4]> {
    let pick = |at: usize| items.get(at).copied();
    let top = pick(0)?;
    let right = pick(1).unwrap_or(top);
    let bottom = pick(2).unwrap_or(top);
    Some([top, right, bottom, pick(3).unwrap_or(right)])
}

/// Reads the radii after `round` for a rectangle.
fn rounding(items: &[Value], rect: &Rect) -> shape::Corners {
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

/// Returns the outline a function such as `circle()` stands for in a box.
pub(crate) fn basic(function: &Function, around: &Rect) -> Option<(Outline, Rule)> {
    let items = &function.items[..];
    let (width, height) = (f64::from(around.width), f64::from(around.height));
    let mut outline = Outline::default();
    let mut rule = Rule::NonZero;
    let round = items.iter().position(|item| item.is(Word::ROUND));
    let (sizes, rounds) = items.split_at(round.unwrap_or(items.len()));
    let sizes: Vec<&Value> = sizes.iter().collect();
    let rounds = rounds.get(1..).unwrap_or(&[]);
    let at = items.iter().position(|item| item.is(Word::AT));
    let center = || {
        let own = at.map_or(&[][..], |at| &items[at + 1..]);
        place(own, (width, height))
    };
    match function.name {
        Word::INSET | Word::RECT | Word::XYWH => {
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
            let rect = Rect::new(
                around.x + left as f32,
                around.y + top as f32,
                (right - left).max(0.0) as f32,
                (bottom - top).max(0.0) as f32,
            );
            shape::add(&mut outline, &rect, &rounding(rounds, &rect));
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

impl Painter<'_> {
    /// Returns the rectangle `clip` cuts a box to.
    pub(crate) fn clip_rect(&self, spot: u32, value: &Value) -> (Outline, Rule) {
        let border = shape::border_box(&self.spot(spot).fragment).to_rect();
        let mut outline = Outline::default();
        let Value::Function(function) = value else {
            paint::add_rect(&mut outline, &border);
            return (outline, Rule::NonZero);
        };
        let mut sides = function.items.iter().filter_map(|item| match item {
            Value::Mark(_) => None,
            item => Some(item.resolve(0.0).map(|own| own as f32)),
        });
        let mut next = |usual: f32| sides.next().flatten().unwrap_or(usual);
        let (top, right) = (next(0.0), next(border.width));
        let (bottom, left) = (next(border.height), next(0.0));
        let own = Rect::new(
            border.x + left,
            border.y + top,
            (right - left).max(0.0),
            (bottom - top).max(0.0),
        );
        paint::add_rect(&mut outline, &own);
        (outline, Rule::NonZero)
    }

    /// Returns the outline a spot is cut to by `clip-path`, in the spot.
    pub(crate) fn clip_outline(&self, spot: u32, value: &Value) -> Option<(Outline, Rule)> {
        let fragment = &self.spot(spot).fragment;
        let style = self.style(spot);
        let border = shape::border_box(fragment).to_rect();
        if let (Some(Value::Url(_)), Some(node)) =
            (value.items().first(), self.view.tree[fragment.id].node)
        {
            let target = self.reference(node, value)?;
            let view = &self.view.size;
            let view = (view.width.to_f64(), view.height.to_f64());
            let (mut outline, rule) = self.clip_element(target, border, view, 0)?;
            let is_relative = crate::svg::attribute(target, "clipPathUnits").as_deref()
                == Some("objectBoundingBox");
            if !is_relative {
                outline.transform(&Matrix {
                    dx: border.x,
                    dy: border.y,
                    ..Matrix::IDENTITY
                });
            }
            return Some((outline, rule));
        }
        let mut function = None;
        let mut box_word = None;
        for item in value.items() {
            match item {
                Value::Word(word) => box_word = Some(*word),
                Value::Function(own) => function = Some(own),
                _ => {}
            }
        }
        if function.is_none() && box_word.is_none() {
            return None;
        }
        let own = shape::radii(style, &border);
        let sides = shape::sides(&fragment.border);
        let paddings = shape::sides(&fragment.padding);
        let (around, corners) = match box_word {
            Some(Word::PADDING_BOX) => (
                fragment.padding_box().to_rect(),
                shape::inner_radii(&own, sides),
            ),
            Some(Word::CONTENT_BOX | Word::FILL_BOX) => {
                let both = std::array::from_fn(|at| sides[at] + paddings[at]);
                (
                    fragment.content_box().to_rect(),
                    shape::inner_radii(&own, both),
                )
            }
            Some(Word::MARGIN_BOX) => {
                let margins = shape::sides(&fragment.margin);
                let [top, right, bottom, left] = margins;
                let rect = Rect::new(
                    border.x - left,
                    border.y - top,
                    border.width + left + right,
                    border.height + top + bottom,
                );
                (rect, shape::outer_radii(&own, top.max(0.0)))
            }
            Some(Word::VIEW_BOX) => (border, own),
            _ => (border, own),
        };
        match function {
            Some(function) => basic(function, &around),
            None => {
                let mut outline = Outline::default();
                shape::add(&mut outline, &around, &corners);
                Some((outline, Rule::NonZero))
            }
        }
    }

    /// Returns the side of a style in pixels.
    pub(crate) fn px(&self, spot: u32, property: Property) -> f32 {
        self.style(spot).px(property) as f32
    }
}
