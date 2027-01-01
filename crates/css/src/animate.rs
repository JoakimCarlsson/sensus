//! Values between two others, and values put onto others, as animations ask for
//! them.

use crate::calc::Calc;
use crate::color::{self, Color, Exact, HueWay, Rgba, Space, Surroundings};
use crate::movement;
use crate::parse::{from_calc, join_layers, shorten_hyphen_limits, spread_hyphen_limits};
use crate::property::Property;
use crate::style::limit;
use crate::value::{Function, Unit, Value};
use crate::word::Word;
use std::rc::Rc;

/// How two values become one.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    /// The value is somewhere between them: at the first one for 0 and at the
    /// second one for 1.
    Between(f64),
    /// The second one goes on where the first one ends.
    Add,
    /// The second one makes the first one larger.
    Accumulate,
}

impl Way {
    /// Returns how much of both numbers is in the result.
    pub(crate) fn weights(self) -> (f64, f64) {
        match self {
            Way::Between(share) => (1.0 - share, share),
            _ => (1.0, 1.0),
        }
    }

    /// Mixes two numbers. What is between equal ones is exactly the same.
    pub(crate) fn mix(self, one: f64, other: f64) -> f64 {
        if one == other && matches!(self, Way::Between(_)) {
            return one;
        }
        let (first, second) = self.weights();
        one * first + other * second
    }

    /// Mixes two factors, for which 1 changes nothing.
    pub(crate) fn mix_factor(self, one: f64, other: f64) -> f64 {
        match self {
            Way::Between(_) => self.mix(one, other),
            _ => one + other - 1.0,
        }
    }
}

/// Mixes values of a property.
struct Mixer {
    /// How.
    way: Way,
    /// What `currentcolor` stands for.
    current: Exact,
}

/// Returns a length as pixels and a percentage, if it is the sum of both.
fn linear(value: &Value) -> Option<(f64, f64)> {
    match value {
        Value::Size(number, Unit::Px) => Some((*number, 0.0)),
        Value::Percent(number) => Some((0.0, *number)),
        Value::Calc(calc) => {
            let at = |whole: f64| match calc.resolve(whole)? {
                Value::Size(number, Unit::Px) => Some(number),
                Value::Percent(number) => Some(number * whole / 100.0),
                _ => None,
            };
            let (none, some, more) = (at(0.0)?, at(100.0)?, at(200.0)?);
            let is_even = (more - some - (some - none)).abs() < 1e-6 * (1.0 + more.abs());
            is_even.then_some((none, some - none))
        }
        _ => None,
    }
}

/// Returns the sum of pixels and a percentage.
fn sum(pixels: f64, percent: f64) -> Value {
    from_calc(
        Calc::Sum(vec![
            Calc::Leaf(Value::Percent(percent)),
            Calc::Leaf(Value::px(pixels)),
        ])
        .simplify(),
    )
}

/// Reports whether a value can be a length or percentage.
fn is_length(value: &Value) -> bool {
    matches!(
        value,
        Value::Size(_, Unit::Px) | Value::Percent(_) | Value::Calc(_)
    )
}

/// Reports whether a keyword stands for a size that depends on something.
fn is_size_keyword(word: Word) -> bool {
    matches!(
        word,
        Word::AUTO
            | Word::MIN_CONTENT
            | Word::MAX_CONTENT
            | Word::FIT_CONTENT
            | Word::STRETCH
            | Word::WEBKIT_FILL_AVAILABLE
            | Word::CONTENT
    )
}

/// Returns what a `calc-size()` based on a length works out: its calculation
/// with that length wherever `size` stands.
fn with_size(calc: &Value, length: &Value) -> Value {
    let put = |leaf: &Value| {
        if leaf.is(Word::SIZE) {
            length.clone()
        } else {
            leaf.clone()
        }
    };
    match calc {
        Value::Calc(calc) => Value::Calc(Rc::new(calc.map(&put))),
        leaf => put(leaf),
    }
}

/// Reports whether a value is a `calc-size()`.
fn is_calc_size(value: &Value) -> bool {
    value
        .as_function()
        .is_some_and(|own| own.name == Word::CALC_SIZE)
}

/// Returns two values of a property with a keyword for a size made into the
/// `calc-size()` it stands for, where the other is a length or one of those,
/// so that there is something between them. That is what
/// `interpolate-size: allow-keywords` asks for.
pub fn with_keyword_sizes(property: Property, one: &Value, other: &Value) -> (Value, Value) {
    let is_size = matches!(
        property,
        Property::WIDTH
            | Property::HEIGHT
            | Property::MIN_WIDTH
            | Property::MIN_HEIGHT
            | Property::MAX_WIDTH
            | Property::MAX_HEIGHT
            | Property::BLOCK_SIZE
            | Property::INLINE_SIZE
            | Property::MIN_BLOCK_SIZE
            | Property::MIN_INLINE_SIZE
            | Property::MAX_BLOCK_SIZE
            | Property::MAX_INLINE_SIZE
            | Property::FLEX_BASIS
    );
    let wrapped = |value: &Value, against: &Value| match value {
        Value::Word(word)
            if is_size
                && is_size_keyword(*word)
                && (is_length(against) || is_calc_size(against)) =>
        {
            let items = vec![value.clone(), Value::Mark(','), Word::SIZE.into()];
            Value::function(Word::CALC_SIZE, items)
        }
        _ => value.clone(),
    };
    (wrapped(one, other), wrapped(other, one))
}

/// Reports whether a value is a colour.
fn is_color(value: &Value) -> bool {
    matches!(
        value,
        Value::Rgba(_) | Value::Named(_) | Value::Color(_) | Value::Word(Word::CURRENTCOLOR)
    )
}

/// Reports whether a colour is shown as red, green and blue.
fn is_legacy(value: &Value, exact: &Exact) -> bool {
    match value {
        Value::Color(color) => matches!(**color, Color::Legacy(_)),
        Value::Word(_) => exact.space == Space::Srgb,
        _ => true,
    }
}

/// Returns a length that is not negative, as sizes of tracks are.
fn not_negative(value: Value) -> Value {
    match value {
        Value::Size(number, unit) => Value::Size(number.max(0.0), unit),
        Value::Percent(number) => Value::Percent(number.max(0.0)),
        other => other,
    }
}

/// Splits a list of tracks into each track with the names of the line before
/// it, brackets included. The last part has the names after all tracks.
fn split_tracks(items: &[Value]) -> Vec<(&[Value], Option<&Value>)> {
    let mut made = Vec::new();
    let (mut start, mut is_named) = (0, false);
    for (at, item) in items.iter().enumerate() {
        match item {
            Value::Mark('[') => is_named = true,
            Value::Mark(']') => is_named = false,
            _ if is_named => {}
            _ => {
                made.push((&items[start..at], Some(item)));
                start = at + 1;
            }
        }
    }
    made.push((&items[start..], None));
    made
}

/// Returns the greatest number that divides two others.
fn divisor(one: usize, other: usize) -> usize {
    if other == 0 {
        one
    } else {
        divisor(other, one % other)
    }
}

impl Mixer {
    /// Mixes two lengths that may have percentages.
    fn length(&self, one: &Value, other: &Value) -> Option<Value> {
        let is_percent = |value: &Value| matches!(value, Value::Percent(_));
        let has = (one.has_percent(), other.has_percent());
        if self.way == Way::Between(1.0) && (has.1 || !has.0) {
            return Some(other.clone());
        }
        let (first, second) = self.way.weights();
        if let (Some(own), Some(to)) = (linear(one), linear(other)) {
            let pixels = own.0 * first + to.0 * second;
            let percent = own.1 * first + to.1 * second;
            return Some(if has == (false, false) {
                Value::px(pixels)
            } else if is_percent(one) && is_percent(other) || pixels == 0.0 {
                Value::Percent(percent)
            } else {
                sum(pixels, percent)
            });
        }
        let part = |value: &Value, share: f64| {
            let own = match value {
                Value::Calc(calc) => (**calc).clone(),
                other => Calc::Leaf(other.clone()),
            };
            Calc::Product(vec![own, Calc::Leaf(Value::Number(share))])
        };
        let calc = Calc::Sum(vec![part(one, first), part(other, second)]);
        Some(from_calc(calc.simplify()))
    }

    /// Mixes two colours.
    fn color(&self, one: &Value, other: &Value) -> Option<Value> {
        if one == other && one.is(Word::CURRENTCOLOR) && matches!(self.way, Way::Between(_)) {
            return Some(one.clone());
        }
        let around = Surroundings {
            basis: None,
            current: self.current,
            is_dark: false,
        };
        let own = color::resolve(one, &around)?;
        let to = color::resolve(other, &around)?;
        if !is_legacy(one, &own) || !is_legacy(other, &to) {
            let share = match self.way {
                Way::Between(share) => share,
                _ => return None,
            };
            let mut made = color::mix(own, to, share, Space::Oklab, HueWay::Shorter);
            made.alpha = made.alpha.clamp(0.0, 1.0);
            return Some(Value::Color(Rc::new(Color::Exact(made))));
        }
        let (own, to) = (own.to(Space::Srgb), to.to(Space::Srgb));
        let alpha = self.way.mix(own.alpha, to.alpha).clamp(0.0, 1.0);
        let part = |at: usize| {
            let both = self
                .way
                .mix(own.parts[at] * own.alpha, to.parts[at] * to.alpha);
            if alpha > 0.0 { both / alpha } else { 0.0 }
        };
        let byte = |part: f64| (part * 255.0 + 1e-6).round().clamp(0.0, 255.0) as u8;
        Some(Value::Rgba(Rgba([
            byte(part(0)),
            byte(part(1)),
            byte(part(2)),
            byte(alpha),
        ])))
    }

    /// Mixes two shapes of corners by where their curves cross the diagonal of
    /// the corner, which is what changes evenly between them.
    fn superellipse(&self, one: &Function, other: &Function) -> Option<Function> {
        let crossing = |shape: &Function| match shape.items.first()? {
            Value::Number(power) => Some(0.5_f64.powf(0.5_f64.powf(*power))),
            Value::Word(Word::INFINITY) => Some(1.0),
            Value::Word(Word::NEGATIVE_INFINITY) => Some(0.0),
            _ => None,
        };
        let mixed = self.way.mix(crossing(one)?, crossing(other)?);
        let power = if mixed >= 1.0 {
            Word::INFINITY.into()
        } else if mixed <= 0.0 {
            Word::NEGATIVE_INFINITY.into()
        } else {
            Value::Number(-(mixed.ln() / 0.5_f64.ln()).log2())
        };
        Some(Function {
            name: one.name,
            items: vec![power],
        })
    }

    /// Mixes two values without knowing what they are for.
    fn any(&self, one: &Value, other: &Value) -> Option<Value> {
        if is_color(one) && is_color(other) {
            return self.color(one, other);
        }
        match (one, other) {
            (Value::Number(own), Value::Number(to)) => Some(Value::Number(self.way.mix(*own, *to))),
            (Value::Size(own, unit), Value::Size(to, other)) if unit == other => {
                Some(Value::Size(self.way.mix(*own, *to), *unit))
            }
            _ if is_calc_size(one) || is_calc_size(other) => self.calc_sizes(one, other),
            _ if is_length(one) && is_length(other) => self.length(one, other),
            (Value::List(own), Value::List(to)) => self.items(own, to).map(Value::list),
            (Value::Function(own), Value::Function(to)) => self
                .function(own, to)
                .map(|own| Value::Function(own.into())),
            _ => (one == other).then(|| other.clone()),
        }
    }

    /// Mixes values one by one.
    fn items(&self, one: &[Value], other: &[Value]) -> Option<Vec<Value>> {
        if one.len() != other.len() {
            return None;
        }
        let pairs = one.iter().zip(other);
        pairs.map(|(one, other)| self.any(one, other)).collect()
    }

    /// Mixes two sizes of which one at least is a `calc-size()`: they must be
    /// based on the same, or one on `any`, and what is worked out from that is
    /// added up by the parts each side has.
    fn calc_sizes(&self, one: &Value, other: &Value) -> Option<Value> {
        let split = |value: &Value| match value {
            Value::Function(own) if own.name == Word::CALC_SIZE => {
                let (basis, calc) = (own.items.first()?, own.items.last()?);
                Some(match basis {
                    Value::Word(_) | Value::Function(_) => (basis.clone(), calc.clone()),
                    length => (Word::ANY.into(), with_size(calc, length)),
                })
            }
            Value::Word(word) if is_size_keyword(*word) => Some((value.clone(), Word::SIZE.into())),
            _ if is_length(value) => Some((Word::ANY.into(), value.clone())),
            _ => None,
        };
        let ((own_basis, own), (to_basis, to)) = (split(one)?, split(other)?);
        let basis = if own_basis == to_basis || to_basis.is(Word::ANY) {
            own_basis
        } else if own_basis.is(Word::ANY) {
            to_basis
        } else {
            return None;
        };
        let part = |value: Value, share: f64| {
            let calc = match value {
                Value::Calc(calc) => (*calc).clone(),
                leaf => Calc::Leaf(leaf),
            };
            Calc::Product(vec![calc, Calc::Leaf(Value::Number(share))])
        };
        let sum = Calc::Sum(vec![
            part(own, self.way.mix(1.0, 0.0)),
            part(to, self.way.mix(0.0, 1.0)),
        ]);
        let items = vec![
            basis,
            Value::Mark(','),
            Value::Calc(Rc::new(sum.simplify())),
        ];
        Some(Value::function(Word::CALC_SIZE, items))
    }

    /// Mixes the arguments of functions with the same name.
    fn function(&self, one: &Function, other: &Function) -> Option<Function> {
        if one.name != other.name {
            return None;
        }
        if one.name == Word::SUPERELLIPSE {
            return self.superellipse(one, other);
        }
        if one.name == Word::PATH {
            return self.path(one, other);
        }
        let (own, to) = (spread(one), spread(other));
        Some(Function {
            name: one.name,
            items: self.items(&own, &to)?,
        })
    }

    /// Mixes two drawings with the same commands.
    fn path(&self, one: &Function, other: &Function) -> Option<Function> {
        let (Some(Value::Text(own)), Some(Value::Text(to))) =
            (one.items.last(), other.items.last())
        else {
            return None;
        };
        if one.items.len() != other.items.len() || one.items.first() != other.items.first() {
            let is_plain = one.items.len() == 1 && other.items.len() == 1;
            if !is_plain {
                return None;
            }
        }
        let made = mix_paths(own, to, self.way)?;
        let mut items = other.items.clone();
        *items.last_mut()? = Value::text(made);
        Some(Function {
            name: one.name,
            items,
        })
    }

    /// Mixes lists that are repeated until both are as long.
    fn repeated(&self, one: &Value, other: &Value) -> Option<Value> {
        let own: Vec<&[Value]> = one.layers().collect();
        let to: Vec<&[Value]> = other.layers().collect();
        let count = own.len() * to.len() / divisor(own.len(), to.len());
        let layers = (0..count).map(|at| {
            let (own, to) = (own[at % own.len()], to[at % to.len()]);
            let is_single = own.len() == 1 && to.len() == 1;
            let (own, to) = (doubled(own), doubled(to));
            self.items(&own, &to)
                .map(|made| if is_single { halved(made) } else { made })
        });
        let layers: Option<Vec<Vec<Value>>> = layers.collect();
        Some(Value::list(join_layers(layers?)))
    }

    /// Mixes lists of shadows.
    fn shadows(&self, one: &Value, other: &Value, is_box: bool) -> Option<Value> {
        let read = |value: &Value| -> Vec<Vec<Value>> {
            if value.is(Word::NONE) {
                return Vec::new();
            }
            value.layers().map(<[Value]>::to_vec).collect()
        };
        let (mut own, mut to) = (read(one), read(other));
        if self.way == Way::Add {
            own.extend(to);
            return Some(match own.is_empty() {
                true => Word::NONE.into(),
                false => Value::list(join_layers(own)),
            });
        }
        let count = if is_box { 4 } else { 3 };
        let empty = |like: &[Value]| {
            let mut made = vec![Value::Rgba(Rgba([0; 4]))];
            made.extend(vec![Value::ZERO; count]);
            if like.iter().any(|item| item.is(Word::INSET)) {
                made.push(Word::INSET.into());
            }
            made
        };
        while own.len() < to.len() {
            own.push(empty(&to[own.len()]));
        }
        while to.len() < own.len() {
            to.push(empty(&own[to.len()]));
        }
        let whole = |items: Vec<Value>| {
            let is_inset = items.iter().any(|item| item.is(Word::INSET));
            let color = items.iter().find(|item| is_color(item)).cloned();
            let mut made = vec![color.unwrap_or(Word::CURRENTCOLOR.into())];
            let sizes = items.into_iter();
            made.extend(sizes.filter(|item| !is_color(item) && !item.is(Word::INSET)));
            made.resize(count + 1, Value::ZERO);
            (made, is_inset)
        };
        let mut layers = Vec::with_capacity(own.len());
        for (own, to) in own.into_iter().zip(to) {
            let ((own, is_inset), (to, is_other_inset)) = (whole(own), whole(to));
            if is_inset != is_other_inset {
                return None;
            }
            let mut made = self.items(&own, &to)?;
            if let Value::Size(blur, _) = &mut made[3] {
                *blur = blur.max(0.0);
            }
            if is_inset {
                made.push(Word::INSET.into());
            }
            layers.push(made);
        }
        Some(match layers.is_empty() {
            true => Word::NONE.into(),
            false => Value::list(join_layers(layers)),
        })
    }

    /// Mixes lists of filters.
    fn filters(&self, one: &Value, other: &Value) -> Option<Value> {
        let read = |value: &Value| -> Option<Vec<Function>> {
            if value.is(Word::NONE) {
                return Some(Vec::new());
            }
            let items = value.items().iter();
            items.map(|item| item.as_function().cloned()).collect()
        };
        if self.way == Way::Add {
            let has = |value: &Value| !value.is(Word::NONE);
            let mut items = Vec::new();
            for value in [one, other].into_iter().filter(|value| has(value)) {
                items.extend_from_slice(value.items());
            }
            return Some(match items.is_empty() {
                true => Word::NONE.into(),
                false => Value::list(items),
            });
        }
        let (own, to) = (read(one)?, read(other)?);
        let count = own.len().max(to.len());
        let mut made = Vec::with_capacity(count);
        for at in 0..count {
            let name = own.get(at).or(to.get(at))?.name;
            if to.get(at).is_some_and(|other| other.name != name) {
                return None;
            }
            made.push(self.filter(name, own.get(at), to.get(at))?);
        }
        Some(match made.is_empty() {
            true => Word::NONE.into(),
            false => Value::list(made),
        })
    }

    /// Mixes two filters of the same kind, where one can be missing.
    fn filter(
        &self,
        name: Word,
        one: Option<&Function>,
        other: Option<&Function>,
    ) -> Option<Value> {
        if name == Word::DROP_SHADOW {
            let read = |own: Option<&Function>| match own {
                Some(own) => Value::list(own.items.clone()),
                None => Value::list(vec![
                    Value::Rgba(Rgba([0; 4])),
                    Value::ZERO,
                    Value::ZERO,
                    Value::ZERO,
                ]),
            };
            let made = self.shadows(&read(one), &read(other), false)?;
            return Some(Value::function(name, made.items().to_vec()));
        }
        let is_factor = matches!(
            name,
            Word::BRIGHTNESS | Word::CONTRAST | Word::SATURATE | Word::OPACITY
        );
        let usual = match name {
            Word::BLUR => Value::ZERO,
            Word::HUE_ROTATE => Value::Size(0.0, Unit::Deg),
            _ if is_factor => Value::Number(1.0),
            _ => Value::Number(0.0),
        };
        let read = |own: Option<&Function>| match own.map(|own| own.items.first()) {
            None => usual.clone(),
            Some(None) if matches!(name, Word::BLUR | Word::HUE_ROTATE) => usual.clone(),
            Some(None) => Value::Number(1.0),
            Some(Some(Value::Percent(share))) => Value::Number(share / 100.0),
            Some(Some(own)) => own.clone(),
        };
        let mut made = match (read(one), read(other)) {
            (Value::Number(own), Value::Number(to)) if is_factor => {
                Value::Number(self.way.mix_factor(own, to))
            }
            (own, to) => self.any(&own, &to)?,
        };
        let is_share = matches!(
            name,
            Word::GRAYSCALE | Word::INVERT | Word::OPACITY | Word::SEPIA
        );
        match &mut made {
            Value::Number(number) if is_share => *number = number.clamp(0.0, 1.0),
            Value::Number(number) | Value::Size(number, Unit::Px) => *number = number.max(0.0),
            _ => {}
        }
        Some(Value::function(name, vec![made]))
    }

    /// Mixes two shares of width and height.
    fn aspect(&self, one: &Value, other: &Value) -> Option<Value> {
        let has_auto = |value: &Value| value.items().iter().any(|item| item.is(Word::AUTO));
        let read = |value: &Value| {
            let mut numbers = value.items().iter().filter_map(Value::number);
            let width = numbers.next()?;
            let height = numbers.next().unwrap_or(1.0);
            (width > 0.0 && height > 0.0).then(|| (width / height).ln())
        };
        if self.way == Way::Add || has_auto(one) != has_auto(other) {
            return None;
        }
        let made = self.way.mix(read(one)?, read(other)?).exp();
        let mut items = Vec::with_capacity(4);
        if has_auto(other) {
            items.push(Word::AUTO.into());
        }
        items.extend([Value::Number(made), Value::Mark('/'), Value::Number(1.0)]);
        Some(Value::list(items))
    }

    /// Mixes settings of axes of fonts.
    fn settings(&self, one: &Value, other: &Value) -> Option<Value> {
        let read = |value: &Value| -> Vec<(Value, f64)> {
            let layers = value.layers();
            let pairs =
                layers.filter_map(|pair| Some((pair.first()?.clone(), pair.get(1)?.number()?)));
            pairs.collect()
        };
        let (own, to) = (read(one), read(other));
        if own.is_empty() || own.len() != to.len() {
            return None;
        }
        let made = own.iter().map(|(tag, number)| {
            let other = to.iter().find(|(known, _)| known == tag)?;
            Some(vec![
                tag.clone(),
                Value::Number(self.way.mix(*number, other.1)),
            ])
        });
        let made: Option<Vec<Vec<Value>>> = made.collect();
        Some(Value::list(join_layers(made?)))
    }

    /// Mixes two values of a property, if there is anything between them.
    fn property(&self, property: Property, one: &Value, other: &Value) -> Option<Value> {
        match property {
            Property::TRANSFORM => movement::transforms(one, other, self.way),
            Property::ROTATE => movement::rotate(one, other, self.way),
            Property::SCALE => movement::scale(one, other, self.way),
            Property::TRANSLATE => self.translate(one, other),
            Property::FILTER | Property::BACKDROP_FILTER => self.filters(one, other),
            Property::BOX_SHADOW => self.shadows(one, other, true),
            Property::TEXT_SHADOW => self.shadows(one, other, false),
            Property::ASPECT_RATIO => self.aspect(one, other),
            Property::FONT_VARIATION_SETTINGS => self.settings(one, other),
            Property::BACKGROUND_SIZE
            | Property::BACKGROUND_POSITION_X
            | Property::BACKGROUND_POSITION_Y
            | Property::MASK_SIZE
            | Property::MASK_POSITION => self.repeated(one, other),
            Property::STROKE_DASHARRAY => self.dashes(one, other),
            Property::FONT_STYLE => {
                let read = |value: &Value| match value {
                    Value::Word(Word::NORMAL) => Some(0.0),
                    Value::Word(Word::OBLIQUE) => Some(14.0),
                    Value::List(items) => items.last().and_then(Value::canonical),
                    _ => None,
                };
                let made = self.way.mix(read(one)?, read(other)?).clamp(-90.0, 90.0);
                Some(if made == 0.0 {
                    Word::NORMAL.into()
                } else {
                    Value::list(vec![Word::OBLIQUE.into(), Value::Size(made, Unit::Deg)])
                })
            }
            Property::BORDER_IMAGE_WIDTH
            | Property::BORDER_IMAGE_OUTSET
            | Property::BORDER_IMAGE_SLICE => {
                let fill = |value: &Value| value.items().iter().any(|item| item.is(Word::FILL));
                if fill(one) != fill(other) {
                    return None;
                }
                let mut items = self.items(&sides(one.items()), &sides(other.items()))?;
                crate::parse::shorten_sides(&mut items);
                if fill(one) {
                    items.push(Word::FILL.into());
                }
                Some(Value::list(items))
            }
            Property::OFFSET_ROTATE => {
                let read = |value: &Value| {
                    let word = value.items().iter().find_map(Value::word);
                    let angle = value.items().iter().find_map(Value::canonical);
                    (word, angle.unwrap_or(0.0))
                };
                let ((own, from), (to, until)) = (read(one), read(other));
                let turn = |word: Option<Word>, angle: f64| match word {
                    Some(Word::REVERSE) => (Some(Word::AUTO), angle + 180.0),
                    word => (word, angle),
                };
                let ((own, from), (to, until)) = (turn(own, from), turn(to, until));
                if own != to {
                    return None;
                }
                let mut items: Vec<Value> = own.map(Value::Word).into_iter().collect();
                items.push(Value::Size(self.way.mix(from, until), Unit::Deg));
                Some(Value::list(items))
            }
            _ if is_radius(property)
                || matches!(
                    property,
                    Property::BORDER_SPACING | Property::OBJECT_POSITION
                ) =>
            {
                let made = self.items(&doubled(one.items()), &doubled(other.items()))?;
                Some(Value::list(halved(made)))
            }
            Property::TRANSFORM_ORIGIN | Property::PERSPECTIVE_ORIGIN => {
                let read = |value: &Value| {
                    let mut items = value.items().to_vec();
                    if property == Property::TRANSFORM_ORIGIN {
                        items.resize(3, Value::ZERO);
                    }
                    items
                };
                let mut made = self.items(&read(one), &read(other))?;
                if made.len() == 3 && made[2] == Value::ZERO {
                    made.pop();
                }
                Some(Value::list(made))
            }
            Property::GRID_TEMPLATE_COLUMNS | Property::GRID_TEMPLATE_ROWS => {
                let has_words = |value: &Value| value.word().is_some();
                if has_words(one) || has_words(other) {
                    return None;
                }
                self.tracks(one, other)
            }
            Property::LETTER_SPACING => {
                let read = |value: &Value| match value {
                    Value::Word(Word::NORMAL) => Value::ZERO,
                    other => other.clone(),
                };
                let made = self.length(&read(one), &read(other))?;
                Some(if made == Value::ZERO {
                    Word::NORMAL.into()
                } else {
                    made
                })
            }
            Property::HYPHENATE_LIMIT_CHARS => {
                let read = |value: &Value| spread_hyphen_limits(value.items());
                let made = self.items(&read(one), &read(other))?;
                let mut items = made.into_iter().map(|item| limit(property, item)).collect();
                shorten_hyphen_limits(&mut items);
                Some(Value::list(items))
            }
            _ => self.any(one, other),
        }
    }

    /// Mixes lengths and gaps of lines that are repeated.
    fn dashes(&self, one: &Value, other: &Value) -> Option<Value> {
        if one.word().is_some() || other.word().is_some() || !matches!(self.way, Way::Between(_)) {
            return None;
        }
        let read = |value: &Value| -> Vec<Value> {
            let items = value.items().iter();
            items
                .filter(|item| **item != Value::Mark(','))
                .cloned()
                .collect()
        };
        let (own, to) = (read(one), read(other));
        let count = own.len() * to.len() / divisor(own.len(), to.len()).max(1);
        let layers = (0..count).map(|at| {
            let made = self.any(&own[at % own.len()], &to[at % to.len()])?;
            Some(vec![match made {
                Value::Size(number, unit) => Value::Size(number.max(0.0), unit),
                Value::Number(number) => Value::Number(number.max(0.0)),
                made => made,
            }])
        });
        let layers: Option<Vec<Vec<Value>>> = layers.collect();
        Some(Value::list(join_layers(layers?)))
    }

    /// Mixes the sizes of rows or columns. Those that cannot be mixed jump in
    /// the middle, as the names of lines do.
    fn tracks(&self, one: &Value, other: &Value) -> Option<Value> {
        self.track_list(one.items(), other.items()).map(Value::list)
    }

    /// Mixes two lists of tracks that are alike apart from the names of lines.
    fn track_list(&self, one: &[Value], other: &[Value]) -> Option<Vec<Value>> {
        let is_late = !matches!(self.way, Way::Between(share) if share < 0.5);
        let (own, to) = (split_tracks(one), split_tracks(other));
        if own.len() != to.len() {
            return None;
        }
        let mut made = Vec::with_capacity(other.len());
        for ((names, track), (other_names, other_track)) in own.into_iter().zip(to) {
            made.extend_from_slice(if is_late { other_names } else { names });
            let (Some(own), Some(to)) = (track, other_track) else {
                continue;
            };
            let jump = if is_late { to } else { own };
            let repeats = [own, to].map(|value| {
                let function = value.as_function();
                function.filter(|function| function.name == Word::REPEAT)
            });
            made.push(match repeats {
                [Some(own), Some(to)] => self.track_repeat(own, to)?,
                [None, None] => match (own, to) {
                    (Value::Function(own), Value::Function(to)) if own.name == to.name => {
                        self.track_function(own, to)
                    }
                    _ => self.any(own, to).map_or_else(|| jump.clone(), not_negative),
                },
                _ => return None,
            });
        }
        Some(made)
    }

    /// Mixes the arguments of `minmax()` or `fit-content()`.
    fn track_function(&self, one: &Function, other: &Function) -> Value {
        let is_late = !matches!(self.way, Way::Between(share) if share < 0.5);
        let items = one.items.iter().zip(&other.items).map(|(own, to)| {
            let jump = if is_late { to } else { own };
            self.any(own, to).map_or_else(|| jump.clone(), not_negative)
        });
        Value::function(other.name, items.collect())
    }

    /// Mixes tracks that are repeated as many times. Those repeated until they
    /// fill the grid cannot be mixed.
    fn track_repeat(&self, one: &Function, other: &Function) -> Option<Value> {
        let (count, own) = one.items.split_first()?;
        let (other_count, to) = other.items.split_first()?;
        if count != other_count || count.number().is_none() {
            return None;
        }
        let mut items = vec![count.clone()];
        items.extend(self.track_list(own, to)?);
        Some(Value::function(Word::REPEAT, items))
    }

    /// Mixes how far something is moved.
    fn translate(&self, one: &Value, other: &Value) -> Option<Value> {
        let is_none = |value: &Value| value.is(Word::NONE);
        if is_none(one) && is_none(other) {
            return Some(Word::NONE.into());
        }
        let read = |value: &Value| {
            let mut items = if is_none(value) {
                Vec::new()
            } else {
                value.items().to_vec()
            };
            items.resize(3, Value::ZERO);
            items
        };
        let mut made = self.items(&read(one), &read(other))?;
        while made.len() > 1 && made.last() == Some(&Value::ZERO) {
            made.pop();
        }
        Some(Value::list(made))
    }
}

/// Reports whether a property is the radius of a corner.
fn is_radius(property: Property) -> bool {
    matches!(
        property,
        Property::BORDER_TOP_LEFT_RADIUS
            | Property::BORDER_TOP_RIGHT_RADIUS
            | Property::BORDER_BOTTOM_LEFT_RADIUS
            | Property::BORDER_BOTTOM_RIGHT_RADIUS
    )
}

/// Returns one value as two equal ones.
fn doubled(items: &[Value]) -> Vec<Value> {
    match items {
        [only] if is_length(only) => vec![only.clone(), only.clone()],
        other => other.to_vec(),
    }
}

/// Returns two equal values as one.
fn halved(mut items: Vec<Value>) -> Vec<Value> {
    if items.len() == 2 && items[0] == items[1] {
        items.pop();
    }
    items
}

/// Returns the values of all four sides.
fn sides(items: &[Value]) -> Vec<Value> {
    let own: Vec<&Value> = items.iter().filter(|item| !item.is(Word::FILL)).collect();
    let at = |number: usize| {
        let place = match (own.len(), number) {
            (1, _) => 0,
            (2, number) => number % 2,
            (3, 3) => 1,
            (_, number) => number,
        };
        own.get(place).map_or(Value::ZERO, |own| (*own).clone())
    };
    (0..4).map(at).collect()
}

/// Returns the arguments of a shape with those that were left out.
fn spread(function: &Function) -> Vec<Value> {
    let items = &function.items;
    let center = || vec![Value::Percent(50.0), Value::Percent(50.0)];
    match function.name {
        Word::INSET => {
            let round = items.iter().position(|item| item.is(Word::ROUND));
            let mut made = sides(&items[..round.unwrap_or(items.len())]);
            let radii = round.map_or(&[][..], |round| &items[round + 1..]);
            let mut parts = radii.split(|item| *item == Value::Mark('/'));
            let first = parts.next().filter(|part| !part.is_empty());
            let first = first.map_or_else(|| vec![Value::ZERO; 4], sides);
            let second = parts.next().map_or_else(|| first.clone(), sides);
            made.push(Word::ROUND.into());
            made.extend(first);
            made.push(Value::Mark('/'));
            made.extend(second);
            made
        }
        Word::CIRCLE | Word::ELLIPSE => {
            let at = items.iter().position(|item| item.is(Word::AT));
            let mut made = items[..at.unwrap_or(items.len())].to_vec();
            let count = if function.name == Word::CIRCLE { 1 } else { 2 };
            made.resize(count, Word::CLOSEST_SIDE.into());
            made.push(Word::AT.into());
            made.extend(at.map_or_else(center, |at| items[at + 1..].to_vec()));
            made
        }
        _ => items.clone(),
    }
}

/// Splits a drawing into commands with their numbers.
fn read_path(text: &str) -> Option<Vec<(char, Vec<f64>)>> {
    let mut made: Vec<(char, Vec<f64>)> = Vec::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte.is_ascii_whitespace() || byte == b',' {
            at += 1;
            continue;
        }
        if byte.is_ascii_alphabetic() {
            made.push((char::from(byte), Vec::new()));
            at += 1;
            continue;
        }
        let (command, numbers) = made.last_mut()?;
        let is_flag = matches!(command, 'a' | 'A') && matches!(numbers.len() % 7, 3 | 4);
        if is_flag {
            numbers.push(f64::from(byte.wrapping_sub(b'0').min(1)));
            at += 1;
            continue;
        }
        let start = at;
        if matches!(bytes[at], b'+' | b'-') {
            at += 1;
        }
        let mut has_dot = false;
        while at < bytes.len() {
            match bytes[at] {
                b'0'..=b'9' => {}
                b'.' if !has_dot => has_dot = true,
                b'e' | b'E' if at + 1 < bytes.len() => {
                    if matches!(bytes[at + 1], b'+' | b'-') {
                        at += 1;
                    }
                }
                _ => break,
            }
            at += 1;
        }
        numbers.push(text[start..at].parse().ok()?);
    }
    Some(split_commands(made))
}

/// Writes out commands that were left out because they repeat.
fn split_commands(commands: Vec<(char, Vec<f64>)>) -> Vec<(char, Vec<f64>)> {
    let mut made = Vec::with_capacity(commands.len());
    for (command, numbers) in commands {
        let count = match command.to_ascii_lowercase() {
            'm' | 'l' | 't' => 2,
            'h' | 'v' => 1,
            'c' => 6,
            's' | 'q' => 4,
            'a' => 7,
            _ => 0,
        };
        if count == 0 {
            made.push((command, Vec::new()));
            continue;
        }
        for (at, part) in numbers.chunks(count).enumerate() {
            let command = match command {
                'm' if at > 0 => 'l',
                'M' if at > 0 => 'L',
                command => command,
            };
            made.push((command, part.to_vec()));
        }
    }
    made
}

/// Turns the places in commands into places from the start of the drawing.
fn absolute(commands: Vec<(char, Vec<f64>)>) -> Vec<(char, Vec<f64>)> {
    let (mut x, mut y) = (0.0, 0.0);
    let (mut start_x, mut start_y) = (0.0, 0.0);
    let mut made = Vec::with_capacity(commands.len());
    for (command, mut numbers) in commands {
        let upper = command.to_ascii_uppercase();
        if command.is_ascii_lowercase() {
            for (at, number) in numbers.iter_mut().enumerate() {
                *number += match upper {
                    'H' => x,
                    'V' => y,
                    'A' if at < 5 => 0.0,
                    'A' if at == 5 => x,
                    'A' => y,
                    _ if at % 2 == 0 => x,
                    _ => y,
                };
            }
        }
        let count = numbers.len();
        match upper {
            'H' => x = numbers[0],
            'V' => y = numbers[0],
            'Z' => (x, y) = (start_x, start_y),
            _ if count >= 2 => (x, y) = (numbers[count - 2], numbers[count - 1]),
            _ => {}
        }
        if upper == 'M' {
            (start_x, start_y) = (x, y);
        }
        made.push((upper, numbers));
    }
    made
}

/// Mixes two drawings with the same commands.
fn mix_paths(one: &str, other: &str, way: Way) -> Option<String> {
    let (mut own, mut to) = (read_path(one)?, read_path(other)?);
    if own.len() != to.len() {
        return None;
    }
    let is_same = own.iter().zip(&to).all(|(own, to)| own.0 == to.0);
    if !is_same {
        (own, to) = (absolute(own), absolute(to));
    }
    let mut made = String::new();
    for ((command, own), (other, to)) in own.iter().zip(&to) {
        if command != other || own.len() != to.len() {
            return None;
        }
        if !made.is_empty() {
            made.push(' ');
        }
        made.push(*command);
        for (at, (own, to)) in own.iter().zip(to).enumerate() {
            let is_flag = matches!(command, 'a' | 'A') && matches!(at, 3 | 4);
            let number = way.mix(*own, *to);
            made.push(' ');
            let number = if is_flag {
                f64::from(u8::from(number > 0.0))
            } else {
                number
            };
            crate::value::write_number(&mut made, number);
        }
    }
    Some(made)
}

/// Keeps every number of a value in the range its property allows.
fn limited(property: Property, value: Value) -> Value {
    match property {
        Property::OPACITY
        | Property::FILL_OPACITY
        | Property::STROKE_OPACITY
        | Property::FLOOD_OPACITY
        | Property::STOP_OPACITY
        | Property::SHAPE_IMAGE_THRESHOLD => match value {
            Value::Number(number) => Value::Number(number.clamp(0.0, 1.0)),
            other => other,
        },
        Property::FONT_WEIGHT => match value {
            Value::Number(number) => Value::Number(number.clamp(1.0, 1000.0)),
            other => other,
        },
        Property::TRANSFORM | Property::ROTATE | Property::SCALE | Property::TRANSLATE => value,
        _ => match value {
            Value::List(items) => {
                let items = items.iter().cloned();
                Value::List(Rc::new(items.map(|item| limit(property, item)).collect()))
            }
            other => limit(property, other),
        },
    }
}

/// Returns the value a property has between two others. They must have been
/// worked out. Nothing is returned if there is nothing between them.
///
/// The drawings of `offset-path` are written with places from their start, and
/// its circles and ellipses keep leaving out a position that neither end has.
pub fn between(
    property: Property,
    one: &Value,
    other: &Value,
    share: f64,
    current: Exact,
) -> Option<Value> {
    if property != Property::OFFSET_PATH {
        return between_values(property, one, other, share, current);
    }
    let is_placed = |value: &Value| {
        shapes_of(value).iter().any(|shape| {
            let function = shape.as_function();
            function.is_some_and(|own| own.items.iter().any(|item| item.is(Word::AT)))
        })
    };
    let has_place = is_placed(one) || is_placed(other);
    let from_start = |value: &Value| {
        each_shape(value, &|function| {
            if function.name != Word::PATH {
                return None;
            }
            let Some(Value::Text(text)) = function.items.last() else {
                return None;
            };
            let commands = read_path(text)?;
            let mut items = function.items.clone();
            *items.last_mut()? = Value::text(write_path(&absolute(commands)));
            Some(Value::function(function.name, items))
        })
    };
    let made = between_values(
        property,
        &from_start(one),
        &from_start(other),
        share,
        current,
    )?;
    if has_place {
        return Some(made);
    }
    Some(each_shape(&made, &|function| {
        if !matches!(function.name, Word::CIRCLE | Word::ELLIPSE) {
            return None;
        }
        let at = function.items.iter().position(|item| item.is(Word::AT))?;
        Some(Value::function(
            function.name,
            function.items[..at].to_vec(),
        ))
    }))
}

/// Returns the items of a value, which may be a list or a single one.
fn shapes_of(value: &Value) -> &[Value] {
    value.items()
}

/// Returns a value with each function in it, or that it is, replaced by what
/// `change` makes of it.
fn each_shape(value: &Value, change: &dyn Fn(&Function) -> Option<Value>) -> Value {
    let one = |item: &Value| {
        let made = item.as_function().and_then(change);
        made.unwrap_or_else(|| item.clone())
    };
    match value {
        Value::List(items) => Value::list(items.iter().map(one).collect()),
        other => one(other),
    }
}

/// Writes the commands of a drawing.
fn write_path(commands: &[(char, Vec<f64>)]) -> String {
    let mut made = String::new();
    for (command, numbers) in commands {
        if !made.is_empty() {
            made.push(' ');
        }
        made.push(*command);
        for number in numbers {
            made.push(' ');
            crate::value::write_number(&mut made, *number);
        }
    }
    made
}

/// Returns the value a property has between two others, as most properties are
/// mixed.
fn between_values(
    property: Property,
    one: &Value,
    other: &Value,
    share: f64,
    current: Exact,
) -> Option<Value> {
    let mixer = Mixer {
        way: Way::Between(share),
        current,
    };
    let hidden = match property {
        Property::VISIBILITY => {
            let is_shown = |value: &Value| value.is(Word::VISIBLE);
            if !is_shown(one) && !is_shown(other) {
                return None;
            }
            let shown = if is_shown(one) { one } else { other };
            return Some(if share <= 0.0 {
                one.clone()
            } else if share >= 1.0 {
                other.clone()
            } else {
                shown.clone()
            });
        }
        Property::DISPLAY => Some(Word::NONE),
        Property::CONTENT_VISIBILITY => Some(Word::HIDDEN),
        _ => None,
    };
    if let Some(hidden) = hidden {
        return match (one.is(hidden), other.is(hidden)) {
            (true, false) if share > 0.0 => Some(other.clone()),
            (false, true) if share < 1.0 => Some(one.clone()),
            _ => None,
        };
    }
    let is_discrete = matches!(
        property,
        Property::BACKGROUND_IMAGE
            | Property::MASK_IMAGE
            | Property::BORDER_IMAGE_SOURCE
            | Property::LIST_STYLE_IMAGE
            | Property::CONTENT
            | Property::OVERFLOW_CLIP_MARGIN
    );
    if is_discrete {
        return None;
    }
    let made = mixer.property(property, one, other)?;
    Some(limited(property, made))
}

/// Returns the value between two others, which jumps in the middle if there is
/// nothing between them.
pub fn step(property: Property, one: &Value, other: &Value, share: f64, current: Exact) -> Value {
    between(property, one, other, share, current)
        .unwrap_or_else(|| if share < 0.5 { one } else { other }.clone())
}

/// Returns a value put onto the one below it.
pub fn onto(
    property: Property,
    below: &Value,
    own: &Value,
    accumulates: bool,
    current: Exact,
) -> Value {
    let way = if accumulates {
        Way::Accumulate
    } else {
        Way::Add
    };
    let is_discrete = matches!(
        property,
        Property::VISIBILITY
            | Property::DISPLAY
            | Property::CONTENT_VISIBILITY
            | Property::FONT_WEIGHT
    ) && property != Property::FONT_WEIGHT;
    if is_discrete {
        return own.clone();
    }
    let mixer = Mixer { way, current };
    let made = mixer.property(property, below, own);
    made.map_or_else(|| own.clone(), |made| limited(property, made))
}

/// Mixes two values of a property of the page.
pub fn custom(one: &Value, other: &Value, way: Way, current: Exact) -> Option<Value> {
    Mixer { way, current }.any(one, other)
}
