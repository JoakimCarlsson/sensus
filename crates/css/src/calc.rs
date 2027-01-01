//! Values that are worked out: `calc()` and the functions like it.

use crate::parse::{Input, numeric_word};
use crate::token::Token;
use crate::value::{Measure, Unit, Value, write_number};
use crate::word::Word;
use dom::Atom;
use std::rc::Rc;

/// Allows `anchor()` among the values of a calculation.
pub const ANCHOR: u8 = 1;
/// Allows `anchor-size()` among the values of a calculation.
pub const ANCHOR_SIZE: u8 = 2;

/// What must be worked out.
#[derive(Clone, PartialEq, Debug)]
pub enum Calc {
    /// A number, percentage or number with a unit.
    Leaf(Value),
    /// All added.
    Sum(Vec<Calc>),
    /// All multiplied.
    Product(Vec<Calc>),
    /// Subtracted from zero.
    Negate(Box<Calc>),
    /// One divided by it.
    Invert(Box<Calc>),
    /// Another function; missing arguments of `clamp()` are nothing.
    Function(Word, Vec<Option<Calc>>),
    /// `round()` with the way it rounds.
    Round(Word, Box<Calc>, Box<Calc>),
}

/// What a calculation results in: the power of each kind of unit and whether
/// percentages take part.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Shape {
    /// Powers of lengths, angles, times, frequencies, resolutions and shares.
    powers: [i8; 6],
    /// Power of percentages.
    percent: i8,
}

impl Shape {
    /// Returns the shape of something measured.
    fn of(measure: Measure) -> Shape {
        let mut shape = Shape::default();
        shape.powers[measure as usize] = 1;
        shape
    }

    /// Reports whether it is a plain number.
    pub fn is_number(self) -> bool {
        self == Shape::default()
    }

    /// Reports whether it is measured like something, perhaps with
    /// percentages.
    pub fn is(self, measure: Measure) -> bool {
        let mut shape = Shape::of(measure);
        shape.percent = self.percent;
        self == shape && self.percent == 0
    }

    /// Reports whether it is a plain percentage.
    pub fn is_percent(self) -> bool {
        self.powers == [0; 6] && self.percent == 1
    }

    /// Returns the shape of a sum, if there is one. Percentages can stand for
    /// lengths if `mixes` is set.
    fn add(self, other: Shape, mixes: bool) -> Option<Shape> {
        if self == other {
            return Some(self);
        }
        if !mixes {
            return None;
        }
        let length = Shape::of(Measure::Length);
        let has = |shape: Shape| shape == length || shape.is_percent();
        (has(self) && has(other)).then_some(length)
    }

    /// Returns the shape of a product.
    fn multiply(mut self, other: Shape, sign: i8) -> Shape {
        for (own, other) in self.powers.iter_mut().zip(other.powers) {
            *own += other * sign;
        }
        self.percent += other.percent * sign;
        self
    }
}

/// How many levels calculations can have.
const MOST_DEPTH: usize = 64;

/// Reads calculations.
struct Reader<'i, 't, 'a> {
    /// The tokens.
    input: &'i mut Input<'t, 'a>,
    /// Whether percentages can stand for lengths.
    mixes: bool,
    /// How deep it is.
    depth: usize,
    /// Names that stand for numbers, for the parts of a colour.
    names: &'i [Word],
    /// Which functions for anchors are allowed: [`ANCHOR`], [`ANCHOR_SIZE`].
    anchors: u8,
}

/// Reports whether a function is one for calculations.
pub fn is_math(word: Word) -> bool {
    matches!(
        word,
        Word::CALC
            | Word::MIN
            | Word::MAX
            | Word::CLAMP
            | Word::ROUND
            | Word::MOD
            | Word::REM
            | Word::SIN
            | Word::COS
            | Word::TAN
            | Word::ASIN
            | Word::ACOS
            | Word::ATAN
            | Word::ATAN2
            | Word::POW
            | Word::SQRT
            | Word::HYPOT
            | Word::LOG
            | Word::EXP
            | Word::ABS
            | Word::SIGN
            | Word::PROGRESS
            | Word::ANCHOR
            | Word::ANCHOR_SIZE
            | Word::WEBKIT_CALC
    )
}

/// Reads a function for calculations whose name was taken. Returns it with the
/// shape of its result. `names` stand for numbers that are known later.
pub fn read(input: &mut Input, name: Word, mixes: bool, names: &[Word]) -> Option<(Calc, Shape)> {
    let reader = Reader {
        input,
        mixes,
        depth: 0,
        names,
        anchors: 0,
    };
    reader.whole(name)
}

/// Does what [`read`] does for a length of a property that can refer to
/// anchors. `anchors` says which functions for them it allows.
pub fn read_anchored(
    input: &mut Input,
    name: Word,
    mixes: bool,
    anchors: u8,
) -> Option<(Calc, Shape)> {
    let reader = Reader {
        input,
        mixes,
        depth: 0,
        names: &[],
        anchors,
    };
    reader.whole(name)
}

/// Returns what a math function that was read inside `anchor()` stands for. A
/// lone function for anchors is written as itself.
fn inner_value(calc: Calc) -> Value {
    match calc.simplify() {
        Calc::Leaf(value @ Value::Function(_)) => value,
        other => Value::Calc(Rc::new(other)),
    }
}

impl Reader<'_, '_, '_> {
    /// Reads a function whose name was taken and simplifies it.
    fn whole(mut self, name: Word) -> Option<(Calc, Shape)> {
        let (calc, shape) = self.function(name)?;
        Some((calc.simplify(), shape))
    }

    /// Reads the arguments of `anchor()` or, if `is_size` is set, of
    /// `anchor-size()`: a name and a side or size in either order, and what
    /// stands for them if there is no anchor.
    fn anchor(&mut self, is_size: bool) -> Option<(Calc, Shape)> {
        let mut name = None;
        let mut what = None;
        loop {
            self.input.skip_space();
            match self.input.peek() {
                Some(Token::Ident(text)) if name.is_none() && text.starts_with("--") => {
                    name = Some(Value::Name(Atom::new(text)));
                    self.input.next();
                }
                Some(Token::Ident(text)) if what.is_none() => {
                    let word = Word::find(text)?;
                    let is_fine = if is_size {
                        matches!(
                            word,
                            Word::WIDTH
                                | Word::HEIGHT
                                | Word::BLOCK
                                | Word::INLINE
                                | Word::SELF_BLOCK
                                | Word::SELF_INLINE
                        )
                    } else {
                        matches!(
                            word,
                            Word::INSIDE
                                | Word::OUTSIDE
                                | Word::TOP
                                | Word::LEFT
                                | Word::RIGHT
                                | Word::BOTTOM
                                | Word::START
                                | Word::END
                                | Word::SELF_START
                                | Word::SELF_END
                                | Word::CENTER
                        )
                    };
                    if !is_fine {
                        return None;
                    }
                    what = Some(Value::Word(word));
                    self.input.next();
                }
                Some(Token::Percentage(number)) if !is_size && what.is_none() => {
                    what = Some(Value::Percent(*number));
                    self.input.next();
                }
                Some(Token::Function(text)) if !is_size && what.is_none() => {
                    let math = Word::find(text).filter(|word| is_math(*word))?;
                    self.input.next();
                    let (calc, shape) = self.function(math)?;
                    if !shape.is_percent() {
                        return None;
                    }
                    what = Some(inner_value(calc));
                }
                _ => break,
            }
        }
        if !is_size && what.is_none() {
            return None;
        }
        let mut items: Vec<Value> = name.into_iter().chain(what).collect();
        self.input.skip_space();
        let is_closing = self.input.is_done() || self.input.peek() == Some(&Token::ParenClose);
        if !is_closing {
            if !items.is_empty() {
                if !self.comma() {
                    return None;
                }
                items.push(Value::Mark(','));
            }
            items.push(self.fallback()?);
        }
        self.close()?;
        let word = if is_size {
            Word::ANCHOR_SIZE
        } else {
            Word::ANCHOR
        };
        let value = Value::function(word, items);
        Some((Calc::Leaf(value), Shape::of(Measure::Length)))
    }

    /// Reads the length or percentage that stands for a missing anchor.
    fn fallback(&mut self) -> Option<Value> {
        self.input.skip_space();
        match self.input.next()? {
            Token::Number(number, _) if *number == 0.0 => Some(Value::ZERO),
            Token::Percentage(number) => Some(Value::Percent(*number)),
            Token::Dimension(number, _, unit) => {
                let unit = Unit::find(unit)?;
                (unit.measure() == Measure::Length).then_some(Value::Size(*number, unit))
            }
            Token::Function(text) => {
                let math = Word::find(text).filter(|word| is_math(*word))?;
                let mixes = std::mem::replace(&mut self.mixes, true);
                let found = self.function(math);
                self.mixes = mixes;
                let (calc, shape) = found?;
                let is_fine = shape.is(Measure::Length) || shape.is_percent();
                is_fine.then(|| inner_value(calc))
            }
            _ => None,
        }
    }

    /// Takes the end of a function.
    fn close(&mut self) -> Option<()> {
        self.input.skip_space();
        if self.input.is_done() || self.input.eat(&Token::ParenClose) {
            return Some(());
        }
        None
    }

    /// Takes a comma.
    fn comma(&mut self) -> bool {
        self.input.skip_space();
        self.input.eat(&Token::Comma)
    }

    /// Reads the arguments of a function that all have one shape.
    fn same(&mut self, least: usize, most: usize) -> Option<(Vec<Calc>, Shape)> {
        let (first, mut shape) = self.sum()?;
        let mut list = vec![first];
        while self.comma() {
            let (next, other) = self.sum()?;
            shape = shape.add(other, self.mixes)?;
            list.push(next);
        }
        self.close()?;
        (least..=most)
            .contains(&list.len())
            .then_some((list, shape))
    }

    /// Reads the arguments of a function whose name was taken.
    fn function(&mut self, name: Word) -> Option<(Calc, Shape)> {
        self.depth += 1;
        if self.depth > MOST_DEPTH {
            return None;
        }
        let result = self.function_inner(name);
        self.depth -= 1;
        result
    }

    /// Does what [`Reader::function`] is for.
    fn function_inner(&mut self, name: Word) -> Option<(Calc, Shape)> {
        let number = Shape::default();
        let wrap = |list: Vec<Calc>| Calc::Function(name, list.into_iter().map(Some).collect());
        match name {
            Word::CALC | Word::WEBKIT_CALC => {
                let found = self.sum()?;
                self.close()?;
                Some(found)
            }
            Word::MIN | Word::MAX | Word::HYPOT => {
                let (list, shape) = self.same(1, usize::MAX)?;
                Some((wrap(list), shape))
            }
            Word::ABS => {
                let (list, shape) = self.same(1, 1)?;
                Some((wrap(list), shape))
            }
            Word::SIGN => {
                let (list, _) = self.same(1, 1)?;
                Some((wrap(list), number))
            }
            Word::MOD | Word::REM => {
                let (list, shape) = self.same(2, 2)?;
                Some((wrap(list), shape))
            }
            Word::ATAN2 => {
                let (list, _) = self.same(2, 2)?;
                Some((wrap(list), Shape::of(Measure::Angle)))
            }
            Word::SIN | Word::COS | Word::TAN => {
                let (list, shape) = self.same(1, 1)?;
                let is_fine = shape.is_number() || shape.is(Measure::Angle);
                is_fine.then(|| (wrap(list), number))
            }
            Word::ASIN | Word::ACOS | Word::ATAN => {
                let (list, shape) = self.same(1, 1)?;
                shape
                    .is_number()
                    .then(|| (wrap(list), Shape::of(Measure::Angle)))
            }
            Word::POW => {
                let (list, shape) = self.same(2, 2)?;
                shape.is_number().then(|| (wrap(list), number))
            }
            Word::SQRT | Word::EXP => {
                let (list, shape) = self.same(1, 1)?;
                shape.is_number().then(|| (wrap(list), number))
            }
            Word::LOG => {
                let (list, shape) = self.same(1, 2)?;
                shape.is_number().then(|| (wrap(list), number))
            }
            Word::PROGRESS => {
                let (list, _) = self.same(3, 3)?;
                Some((wrap(list), number))
            }
            Word::CLAMP => {
                let mut list = Vec::new();
                let mut shape: Option<Shape> = None;
                for at in 0..3 {
                    if at > 0 && !self.comma() {
                        return None;
                    }
                    self.input.skip_space();
                    if at != 1 && self.input.eat_word(Word::NONE) {
                        list.push(None);
                        continue;
                    }
                    let (next, other) = self.sum()?;
                    shape = Some(match shape {
                        Some(shape) => shape.add(other, self.mixes)?,
                        None => other,
                    });
                    list.push(Some(next));
                }
                self.close()?;
                Some((Calc::Function(name, list), shape?))
            }
            Word::ROUND => {
                self.input.skip_space();
                let ways = [Word::NEAREST, Word::UP, Word::DOWN, Word::TO_ZERO];
                let way = ways.into_iter().find(|way| self.input.eat_word(*way));
                if way.is_some() && !self.comma() {
                    return None;
                }
                let (mut list, shape) = self.same(1, 2)?;
                let step = if list.len() == 2 {
                    list.pop()?
                } else if shape.is_number() {
                    Calc::Leaf(Value::Number(1.0))
                } else {
                    return None;
                };
                let value = list.pop()?;
                let way = way.unwrap_or(Word::NEAREST);
                Some((Calc::Round(way, Box::new(value), Box::new(step)), shape))
            }
            Word::ANCHOR if self.anchors & ANCHOR != 0 => self.anchor(false),
            Word::ANCHOR_SIZE if self.anchors & ANCHOR_SIZE != 0 => self.anchor(true),
            _ => None,
        }
    }

    /// Reads a sum.
    fn sum(&mut self) -> Option<(Calc, Shape)> {
        let (first, mut shape) = self.product()?;
        let mut parts = vec![first];
        loop {
            let has_space = self.input.skip_space();
            let sign = match self.input.peek() {
                Some(Token::Delim(sign @ ('+' | '-'))) => *sign,
                _ => break,
            };
            self.input.next();
            if !has_space || !self.input.skip_space() {
                return None;
            }
            let (next, other) = self.product()?;
            shape = shape.add(other, self.mixes)?;
            parts.push(if sign == '-' {
                Calc::Negate(Box::new(next))
            } else {
                next
            });
        }
        let sum = if parts.len() == 1 {
            parts.pop()?
        } else {
            Calc::Sum(parts)
        };
        Some((sum, shape))
    }

    /// Reads a product.
    fn product(&mut self) -> Option<(Calc, Shape)> {
        let (first, mut shape) = self.value()?;
        let mut parts = vec![first];
        loop {
            let mark = self.input.mark();
            self.input.skip_space();
            let is_division = match self.input.peek() {
                Some(Token::Delim('*')) => false,
                Some(Token::Delim('/')) => true,
                _ => {
                    self.input.back(mark);
                    break;
                }
            };
            self.input.next();
            let (next, other) = self.value()?;
            shape = shape.multiply(other, if is_division { -1 } else { 1 });
            parts.push(if is_division {
                Calc::Invert(Box::new(next))
            } else {
                next
            });
        }
        let product = if parts.len() == 1 {
            parts.pop()?
        } else {
            Calc::Product(parts)
        };
        Some((product, shape))
    }

    /// Reads a single value.
    fn value(&mut self) -> Option<(Calc, Shape)> {
        self.input.skip_space();
        let token = self.input.next()?.clone();
        let leaf = |value, shape| Some((Calc::Leaf(value), shape));
        match token {
            Token::Number(number, _) => leaf(Value::Number(number), Shape::default()),
            Token::Percentage(number) => {
                let shape = Shape {
                    percent: 1,
                    ..Shape::default()
                };
                leaf(Value::Percent(number), shape)
            }
            Token::Dimension(number, _, unit) => {
                let unit = Unit::find(&unit)?;
                leaf(Value::Size(number, unit), Shape::of(unit.measure()))
            }
            Token::ParenOpen => {
                self.depth += 1;
                if self.depth > MOST_DEPTH {
                    return None;
                }
                let found = self.sum()?;
                self.depth -= 1;
                self.close()?;
                Some(found)
            }
            Token::Function(name) => {
                let name = Word::find(&name)?;
                self.function(name)
            }
            Token::Ident(name) => {
                let word = Word::find(&name)?;
                let value = if self.names.contains(&word) {
                    Value::Word(word)
                } else {
                    Value::Number(numeric_word(word)?)
                };
                let shape = match value {
                    Value::Word(Word::SIZE) => Shape::of(Measure::Length),
                    _ => Shape::default(),
                };
                leaf(value, shape)
            }
            _ => None,
        }
    }
}

/// Rounds a number to a multiple of another one.
fn round(way: Word, value: f64, step: f64) -> f64 {
    let is_no_number = value.is_nan() || step.is_nan();
    if is_no_number || step == 0.0 || value.is_infinite() && step.is_infinite() {
        return f64::NAN;
    }
    if value.is_infinite() {
        return value;
    }
    if step.is_infinite() {
        return match way {
            Word::UP if value > 0.0 => f64::INFINITY,
            Word::DOWN if value < 0.0 => f64::NEG_INFINITY,
            _ => 0.0_f64.copysign(value),
        };
    }
    let step = step.abs();
    let (low, high) = ((value / step).floor() * step, (value / step).ceil() * step);
    match way {
        Word::UP => high,
        Word::DOWN => low,
        Word::TO_ZERO if low.abs() < high.abs() => low,
        Word::TO_ZERO => high,
        _ if value - low < high - value => low,
        _ => high,
    }
}

/// Returns the number of a leaf and its unit; nothing stands for percentages.
fn parts(value: &Value) -> Option<(f64, Option<Unit>)> {
    match value {
        Value::Number(number) => Some((*number, None)),
        Value::Size(number, unit) => Some((*number, Some(*unit))),
        _ => None,
    }
}

/// Puts a number in place of the one of a leaf.
fn with(value: &Value, number: f64) -> Value {
    match value {
        Value::Percent(_) => Value::Percent(number),
        Value::Size(_, unit) => Value::Size(number, *unit),
        _ => Value::Number(number),
    }
}

/// Returns the plain number of a leaf.
fn number_of(value: &Value) -> f64 {
    match value {
        Value::Number(number) | Value::Percent(number) | Value::Size(number, _) => *number,
        _ => f64::NAN,
    }
}

/// Reports whether two leaves have the same unit.
fn is_alike(one: &Value, other: &Value) -> bool {
    match (one, other) {
        (Value::Number(_), Value::Number(_)) | (Value::Percent(_), Value::Percent(_)) => true,
        (Value::Size(_, one), Value::Size(_, other)) => one == other,
        _ => false,
    }
}

/// Works out a function whose arguments all have the same unit.
fn apply(name: Word, given: &[&Value]) -> Option<Value> {
    let number = |at: usize| number_of(given[at]);
    let all = || given.iter().map(|value| number_of(value));
    let has_nan = all().any(f64::is_nan);
    let same = |number| Some(with(given[0], number));
    let plain = |number| Some(Value::Number(number));
    let angle = |number: f64| Some(Value::Size(number.to_degrees(), Unit::Deg));
    let radians = || match parts(given[0]) {
        Some((number, Some(unit))) => (number * unit.factor()).to_radians(),
        _ => number(0),
    };
    match name {
        Word::MIN => same(if has_nan {
            f64::NAN
        } else {
            all().fold(f64::INFINITY, f64::min)
        }),
        Word::MAX => same(if has_nan {
            f64::NAN
        } else {
            all().fold(f64::NEG_INFINITY, f64::max)
        }),
        Word::HYPOT => same(all().map(|number| number * number).sum::<f64>().sqrt()),
        Word::ABS => same(number(0).abs()),
        Word::SIGN => plain(if number(0) == 0.0 || number(0).is_nan() {
            number(0)
        } else {
            number(0).signum()
        }),
        Word::MOD => {
            let (value, step) = (number(0), number(1));
            if step.is_infinite() && value.is_finite() {
                let is_same = value.is_sign_negative() == step.is_sign_negative();
                return same(if is_same { value } else { f64::NAN });
            }
            same(value - step * (value / step).floor())
        }
        Word::REM => same(if number(0).is_infinite() {
            f64::NAN
        } else if number(1).is_infinite() {
            number(0)
        } else {
            number(0) % number(1)
        }),
        Word::SIN => plain(radians().sin()),
        Word::COS => plain(radians().cos()),
        Word::TAN => {
            let turns = radians() / std::f64::consts::PI;
            let half = (turns - 0.5).rem_euclid(1.0);
            if half == 0.0 {
                let is_up = (turns - 0.5).rem_euclid(2.0) == 0.0;
                return plain(if is_up {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                });
            }
            plain(radians().tan())
        }
        Word::ASIN => angle(number(0).asin()),
        Word::ACOS => angle(number(0).acos()),
        Word::ATAN => angle(number(0).atan()),
        Word::ATAN2 => angle(number(0).atan2(number(1))),
        Word::POW => {
            let (base, power) = (number(0), number(1));
            plain(if base.abs() == 1.0 && power.is_infinite() {
                f64::NAN
            } else {
                base.powf(power)
            })
        }
        Word::SQRT => plain(number(0).sqrt()),
        Word::EXP => plain(number(0).exp()),
        Word::LOG if given.len() == 2 && number(1) == 1.0 => plain(f64::NAN),
        Word::LOG if given.len() == 2 => plain(number(0).ln() / number(1).ln()),
        Word::LOG => plain(number(0).ln()),
        Word::PROGRESS => {
            let (value, start, end) = (number(0), number(1), number(2));
            plain(if start == end {
                0.0
            } else {
                (value - start) / (end - start)
            })
        }
        _ => None,
    }
}

impl Calc {
    /// Returns the leaf, if it is one with a number.
    fn leaf(&self) -> Option<&Value> {
        match self {
            Calc::Leaf(Value::Word(_) | Value::Function(_)) => None,
            Calc::Leaf(value) => Some(value),
            _ => None,
        }
    }

    /// Reports whether percentages take part.
    pub fn has_percent(&self) -> bool {
        match self {
            Calc::Leaf(value) => matches!(value, Value::Percent(_)),
            Calc::Sum(list) | Calc::Product(list) => list.iter().any(Calc::has_percent),
            Calc::Negate(inner) | Calc::Invert(inner) => inner.has_percent(),
            Calc::Function(_, list) => list.iter().flatten().any(Calc::has_percent),
            Calc::Round(_, value, step) => value.has_percent() || step.has_percent(),
        }
    }

    /// Changes every leaf.
    #[must_use]
    pub fn map(&self, change: &dyn Fn(&Value) -> Value) -> Calc {
        let each = |list: &[Calc]| list.iter().map(|part| part.map(change)).collect();
        match self {
            Calc::Leaf(value) => Calc::Leaf(change(value)),
            Calc::Sum(list) => Calc::Sum(each(list)),
            Calc::Product(list) => Calc::Product(each(list)),
            Calc::Negate(inner) => Calc::Negate(Box::new(inner.map(change))),
            Calc::Invert(inner) => Calc::Invert(Box::new(inner.map(change))),
            Calc::Function(name, list) => {
                let list = list.iter();
                let list = list.map(|part| part.as_ref().map(|part| part.map(change)));
                Calc::Function(*name, list.collect())
            }
            Calc::Round(way, value, step) => Calc::Round(
                *way,
                Box::new(value.map(change)),
                Box::new(step.map(change)),
            ),
        }
    }

    /// Returns what it results in where 100% are `whole` pixels.
    pub fn resolve(&self, whole: f64) -> Option<Value> {
        let direct = |value: &Value| match value {
            Value::Percent(number) => Value::Size(number * whole / 100.0, Unit::Px),
            other => other.clone(),
        };
        if let Calc::Leaf(value) = self {
            return Some(value.clone());
        }
        if self.is_only_percent() {
            return self.clone().simplify().leaf().cloned();
        }
        match self.map(&direct).simplify() {
            Calc::Leaf(value) => Some(value),
            _ => None,
        }
    }

    /// Reports whether there are percentages but no lengths.
    fn is_only_percent(&self) -> bool {
        match self {
            Calc::Leaf(value) => !matches!(value, Value::Size(..)),
            Calc::Sum(list) | Calc::Product(list) => list.iter().all(Calc::is_only_percent),
            Calc::Negate(inner) | Calc::Invert(inner) => inner.is_only_percent(),
            Calc::Function(_, list) => list.iter().flatten().all(Calc::is_only_percent),
            Calc::Round(_, value, step) => value.is_only_percent() && step.is_only_percent(),
        }
    }

    /// Works out what can be worked out.
    #[must_use]
    pub fn simplify(self) -> Calc {
        match self {
            Calc::Leaf(Value::Size(number, unit)) if unit.factor() != 0.0 => {
                let canonical = unit.measure().unit();
                Calc::Leaf(Value::Size(number * unit.factor(), canonical))
            }
            Calc::Leaf(_) => self,
            Calc::Sum(list) => simplify_sum(list),
            Calc::Product(list) => simplify_product(list),
            Calc::Negate(inner) => match inner.simplify() {
                Calc::Leaf(value) if !matches!(value, Value::Word(_) | Value::Function(_)) => {
                    Calc::Leaf(with(&value, -number_of(&value)))
                }
                Calc::Negate(inner) => *inner,
                Calc::Sum(list) => {
                    let list = list.into_iter().map(|part| Calc::Negate(Box::new(part)));
                    Calc::Sum(list.collect()).simplify()
                }
                other => Calc::Negate(Box::new(other)),
            },
            Calc::Invert(inner) => match inner.simplify() {
                Calc::Leaf(Value::Number(number)) => Calc::Leaf(Value::Number(1.0 / number)),
                Calc::Invert(inner) => *inner,
                other => Calc::Invert(Box::new(other)),
            },
            Calc::Round(way, value, step) => {
                let (value, step) = (value.simplify(), step.simplify());
                if let (Some(one), Some(other)) = (value.leaf(), step.leaf())
                    && is_alike(one, other)
                {
                    let number = round(way, number_of(one), number_of(other));
                    return Calc::Leaf(with(one, number));
                }
                Calc::Round(way, Box::new(value), Box::new(step))
            }
            Calc::Function(name, list) => {
                let list: Vec<_> = list
                    .into_iter()
                    .map(|part| part.map(Calc::simplify))
                    .collect();
                simplify_function(name, list)
            }
        }
    }

    /// Writes it without `calc()` around it, as the second part of
    /// `calc-size()` is written.
    pub fn write_bare(&self, out: &mut String) {
        self.write_inner(out);
    }

    /// Writes it as a value of its own.
    pub fn write(&self, out: &mut String) {
        match self {
            Calc::Function(..) | Calc::Round(..) => self.write_part(out),
            _ => {
                out.push_str("calc(");
                self.write_inner(out);
                out.push(')');
            }
        }
    }

    /// Writes it as a part of another one.
    fn write_part(&self, out: &mut String) {
        match self {
            Calc::Leaf(value) => write_leaf(out, value),
            Calc::Function(name, list) => {
                out.push_str(name.name());
                out.push('(');
                for (at, part) in list.iter().enumerate() {
                    if at > 0 {
                        out.push_str(", ");
                    }
                    match part {
                        Some(part) => part.write_inner(out),
                        None => out.push_str("none"),
                    }
                }
                out.push(')');
            }
            Calc::Round(way, value, step) => {
                out.push_str("round(");
                if *way != Word::NEAREST {
                    out.push_str(way.name());
                    out.push_str(", ");
                }
                value.write_inner(out);
                if **step != Calc::Leaf(Value::Number(1.0)) {
                    out.push_str(", ");
                    step.write_inner(out);
                }
                out.push(')');
            }
            _ => {
                out.push('(');
                self.write_inner(out);
                out.push(')');
            }
        }
    }

    /// Writes it without anything around it.
    fn write_inner(&self, out: &mut String) {
        match self {
            Calc::Sum(list) => {
                let mut list: Vec<&Calc> = list.iter().collect();
                list.sort_by_key(|part| order_of(part));
                for (at, part) in list.into_iter().enumerate() {
                    if at == 0 {
                        part.write_part(out);
                        continue;
                    }
                    match part {
                        Calc::Leaf(value) if number_of(value) < 0.0 => {
                            out.push_str(" - ");
                            write_leaf(out, &with(value, -number_of(value)));
                        }
                        Calc::Negate(inner) => {
                            out.push_str(" - ");
                            inner.write_part(out);
                        }
                        other => {
                            out.push_str(" + ");
                            other.write_part(out);
                        }
                    }
                }
            }
            Calc::Product(list) => {
                let mut list: Vec<&Calc> = list.iter().collect();
                list.sort_by_key(|part| order_of(part));
                for (at, part) in list.into_iter().enumerate() {
                    match part {
                        Calc::Invert(inner) if at > 0 => {
                            out.push_str(" / ");
                            inner.write_part(out);
                        }
                        other => {
                            if at > 0 {
                                out.push_str(" * ");
                            }
                            other.write_part(out);
                        }
                    }
                }
            }
            Calc::Negate(inner) => {
                out.push_str("-1 * ");
                inner.write_part(out);
            }
            Calc::Invert(inner) => {
                out.push_str("1 / ");
                inner.write_part(out);
            }
            _ => self.write_part(out),
        }
    }
}

/// Writes a leaf, which can be infinite.
fn write_leaf(out: &mut String, value: &Value) {
    let number = number_of(value);
    if number.is_finite() || matches!(value, Value::Word(_) | Value::Function(_)) {
        value.write(out);
        return;
    }
    write_number(out, number);
    match value {
        Value::Percent(_) => out.push_str(" * 1%"),
        Value::Size(_, unit) => {
            out.push_str(" * 1");
            out.push_str(unit.name());
        }
        _ => {}
    }
}

/// Returns where a part comes in a sum or product: numbers, percentages, units
/// by their name and then the rest.
fn order_of(calc: &Calc) -> (u8, &'static str) {
    match calc {
        Calc::Leaf(Value::Number(_)) => (0, ""),
        Calc::Leaf(Value::Percent(_)) => (1, ""),
        Calc::Leaf(Value::Size(_, unit)) => (2, unit.name()),
        _ => (3, ""),
    }
}

/// Works out a sum.
fn simplify_sum(list: Vec<Calc>) -> Calc {
    let mut flat: Vec<Calc> = Vec::with_capacity(list.len());
    let mut add = |part: Calc| {
        if let Some(value) = part.leaf() {
            for known in &mut flat {
                if let Calc::Leaf(known) = known
                    && is_alike(known, value)
                {
                    *known = with(known, number_of(known) + number_of(value));
                    return;
                }
            }
        }
        flat.push(part);
    };
    for part in list {
        match part.simplify() {
            Calc::Sum(inner) => inner.into_iter().for_each(&mut add),
            other => add(other),
        }
    }
    if flat.len() == 1 {
        return flat.remove(0);
    }
    Calc::Sum(flat)
}

/// Works out a product.
fn simplify_product(list: Vec<Calc>) -> Calc {
    let mut flat = Vec::with_capacity(list.len());
    for part in list {
        match part.simplify() {
            Calc::Product(inner) => flat.extend(inner),
            other => flat.push(other),
        }
    }
    let mut factor = 1.0;
    let mut has_factor = false;
    flat.retain(|part| match part {
        Calc::Leaf(Value::Number(number)) => {
            factor *= number;
            has_factor = true;
            false
        }
        _ => true,
    });
    let mut at = 0;
    while at < flat.len() {
        if let Calc::Invert(inner) = &flat[at]
            && let Calc::Leaf(below) = &**inner
        {
            let place = flat
                .iter()
                .position(|part| part.leaf().is_some_and(|above| is_alike(above, below)));
            if let Some(place) = place {
                let above = flat[place].leaf().map_or(0.0, number_of);
                factor *= above / number_of(below);
                has_factor = true;
                flat.remove(at.max(place));
                flat.remove(at.min(place));
                at = 0;
                continue;
            }
        }
        at += 1;
    }
    match &mut flat[..] {
        [] => return Calc::Leaf(Value::Number(factor)),
        [Calc::Leaf(value)] if !matches!(value, Value::Word(_) | Value::Function(_)) => {
            return Calc::Leaf(with(value, number_of(value) * factor));
        }
        [Calc::Sum(parts)] if parts.iter().all(|part| part.leaf().is_some()) => {
            for part in parts {
                if let Calc::Leaf(value) = part {
                    *value = with(value, number_of(value) * factor);
                }
            }
            return flat.remove(0);
        }
        _ => {}
    }
    if has_factor && factor != 1.0 {
        flat.insert(0, Calc::Leaf(Value::Number(factor)));
    }
    if flat.len() == 1 {
        return flat.remove(0);
    }
    Calc::Product(flat)
}

/// Works out a function if all its arguments are known.
fn simplify_function(name: Word, mut list: Vec<Option<Calc>>) -> Calc {
    if name == Word::CLAMP {
        let high = list.pop().flatten();
        let value = list.pop().flatten().expect("there is a value");
        let low = list.pop().flatten();
        let make = |name, one, other| simplify_function(name, vec![Some(one), Some(other)]);
        let is_leaf = |part: &Option<Calc>| part.as_ref().is_none_or(|part| part.leaf().is_some());
        if value.leaf().is_none() || !is_leaf(&low) || !is_leaf(&high) {
            return Calc::Function(name, vec![low, Some(value), high]);
        }
        let known = Calc::Function(name, vec![low.clone(), Some(value.clone()), high.clone()]);
        let mut result = value;
        if let Some(high) = high {
            result = make(Word::MIN, result, high);
        }
        if let Some(low) = low {
            result = make(Word::MAX, low, result);
        }
        return if result.leaf().is_some() {
            result
        } else {
            known
        };
    }
    let leaves: Option<Vec<&Value>> = list
        .iter()
        .map(|part| part.as_ref().and_then(Calc::leaf))
        .collect();
    if let Some(leaves) = &leaves
        && leaves.windows(2).all(|pair| is_alike(pair[0], pair[1]))
        && !(leaves.iter().any(|leaf| matches!(leaf, Value::Percent(_)))
            && matches!(name, Word::SIGN | Word::ABS))
        && let Some(result) = apply(name, leaves)
    {
        return Calc::Leaf(result);
    }
    if [Word::MIN, Word::MAX].contains(&name) {
        let mut kept: Vec<Option<Calc>> = Vec::new();
        for part in list {
            let same = kept
                .iter_mut()
                .flatten()
                .find_map(|known| match (known, &part) {
                    (Calc::Leaf(known), Some(Calc::Leaf(value)))
                        if is_alike(known, value) && !matches!(value, Value::Percent(_)) =>
                    {
                        Some((known, value))
                    }
                    _ => None,
                });
            match same {
                Some((known, value)) => {
                    if let Some(result) = apply(name, &[known, value]) {
                        *known = result;
                    }
                }
                None => kept.push(part),
            }
        }
        if kept.len() == 1 {
            return kept.pop().flatten().expect("there is one");
        }
        return Calc::Function(name, kept);
    }
    Calc::Function(name, list)
}
