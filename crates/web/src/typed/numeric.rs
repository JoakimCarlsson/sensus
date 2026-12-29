//! Numbers of the Typed OM as plain trees: their types, sums, text and parsing.

use css::Token;
use css::parse::{Piece, split};
use css::value::{Unit, write_number};
use std::collections::BTreeMap;

/// The names of the base types, in the order of [`Type::powers`].
pub const BASES: [&str; 7] = [
    "length",
    "angle",
    "time",
    "frequency",
    "resolution",
    "flex",
    "percent",
];

/// The place of percentages among the base types.
const PERCENT: usize = 6;

/// What a math value does with its arguments.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Adds them.
    Sum,
    /// Multiplies them.
    Product,
    /// Subtracts its only one from zero.
    Negate,
    /// Divides one by its only one.
    Invert,
    /// Takes the smallest.
    Min,
    /// Takes the largest.
    Max,
    /// Keeps the second between the first and the third.
    Clamp,
}

impl Op {
    /// Returns the name programs see.
    pub fn name(self) -> &'static str {
        match self {
            Op::Sum => "sum",
            Op::Product => "product",
            Op::Negate => "negate",
            Op::Invert => "invert",
            Op::Min => "min",
            Op::Max => "max",
            Op::Clamp => "clamp",
        }
    }

    /// Returns the name of the interface of such values.
    pub fn interface(self) -> &'static str {
        match self {
            Op::Sum => "CSSMathSum",
            Op::Product => "CSSMathProduct",
            Op::Negate => "CSSMathNegate",
            Op::Invert => "CSSMathInvert",
            Op::Min => "CSSMathMin",
            Op::Max => "CSSMathMax",
            Op::Clamp => "CSSMathClamp",
        }
    }
}

/// A numeric value without objects.
#[derive(Clone, PartialEq)]
pub enum Tree {
    /// A number with its unit, which may be `number` or `percent`.
    Unit(f64, &'static str),
    /// An operation on other values.
    Math(Op, Vec<Tree>),
}

/// The type of a numeric value.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Type {
    /// The power of each base type.
    pub powers: [i32; 7],
    /// What percentages stand for, as a place among the base types.
    pub hint: Option<usize>,
}

/// One term of a sum value: a number and the powers of its units.
type Term = (f64, BTreeMap<&'static str, i32>);

/// Returns the name a unit is kept under, if there is such a unit.
pub fn unit_name(text: &str) -> Option<&'static str> {
    if text.eq_ignore_ascii_case("number") {
        return Some("number");
    }
    if text.eq_ignore_ascii_case("percent") {
        return Some("percent");
    }
    Unit::find(text).map(Unit::name)
}

/// Returns the base type of a unit, or nothing for plain numbers.
pub fn base_of(unit: &str) -> Option<usize> {
    match unit {
        "number" => None,
        "percent" => Some(PERCENT),
        other => Unit::find(other).map(|unit| unit.measure() as usize),
    }
}

/// Returns the canonical unit a unit converts to and the factor to it. Units
/// that depend on something are their own.
pub fn canonical(unit: &'static str) -> (&'static str, f64) {
    match Unit::find(unit) {
        Some(known) if known.factor() != 0.0 => (known.measure().unit().name(), known.factor()),
        _ => (unit, 1.0),
    }
}

impl Type {
    /// Returns the type of a number with a unit.
    fn of_unit(unit: &str) -> Type {
        let mut made = Type::default();
        if let Some(base) = base_of(unit) {
            made.powers[base] = 1;
        }
        made
    }

    /// Returns the type with percentages standing for a base type.
    fn hinted(mut self, hint: usize) -> Type {
        self.powers[hint] += self.powers[PERCENT];
        self.powers[PERCENT] = 0;
        self.hint = Some(hint);
        self
    }

    /// Gives two types the same hint. Returns nothing if theirs differ.
    fn agree(self, other: Type) -> Option<(Type, Type)> {
        match (self.hint, other.hint) {
            (Some(one), Some(two)) if one != two => None,
            (Some(one), None) => Some((self, other.hinted(one))),
            (None, Some(two)) => Some((self.hinted(two), other)),
            _ => Some((self, other)),
        }
    }

    /// Returns the type of a sum of values of two types, if there is one.
    pub fn add(self, other: Type) -> Option<Type> {
        let (one, two) = self.agree(other)?;
        if one.powers == two.powers {
            return Some(one);
        }
        let has_percent = one.powers[PERCENT] != 0 || two.powers[PERCENT] != 0;
        let has_other = |own: &Type| own.powers[..PERCENT].iter().any(|power| *power != 0);
        if !has_percent || !(has_other(&one) || has_other(&two)) {
            return None;
        }
        (0..PERCENT).find_map(|hint| {
            let (left, right) = (one.hinted(hint), two.hinted(hint));
            (left.powers == right.powers).then_some(left)
        })
    }

    /// Returns the type of a product of values of two types, if there is one.
    pub fn multiply(self, other: Type) -> Option<Type> {
        let (mut one, two) = self.agree(other)?;
        for (own, more) in one.powers.iter_mut().zip(two.powers) {
            *own += more;
        }
        Some(one)
    }

    /// Reports whether it is of one base type, perhaps mixed with percentages
    /// if `mixes` is set.
    pub fn is(self, base: usize, mixes: bool) -> bool {
        let mut wanted = [0; 7];
        wanted[base] = 1;
        let is_hinted = self.hint.is_some();
        if self.powers == wanted {
            return mixes || !is_hinted;
        }
        let mut percent = [0; 7];
        percent[PERCENT] = 1;
        mixes && self.powers == percent
    }

    /// Reports whether it is a plain number.
    pub fn is_number(self) -> bool {
        self.powers == [0; 7] && self.hint.is_none()
    }
}

impl Tree {
    /// Returns the type, if the arguments fit each other.
    pub fn kind(&self) -> Option<Type> {
        let (op, list) = match self {
            Tree::Unit(_, unit) => return Some(Type::of_unit(unit)),
            Tree::Math(op, list) => (*op, list),
        };
        let mut all = list.iter().map(Tree::kind);
        let first = all.next()??;
        match op {
            Op::Negate => Some(first),
            Op::Invert => Some(Type {
                powers: first.powers.map(|power| -power),
                hint: first.hint,
            }),
            Op::Product => all.try_fold(first, |sum, next| sum.multiply(next?)),
            _ => all.try_fold(first, |sum, next| sum.add(next?)),
        }
    }

    /// Returns the value as terms in canonical units, if it can be written so.
    fn terms(&self) -> Option<Vec<Term>> {
        match self {
            Tree::Unit(value, unit) => {
                let (unit, factor) = canonical(unit);
                let mut units = BTreeMap::new();
                if unit != "number" {
                    units.insert(unit, 1);
                }
                Some(vec![(value * factor, units)])
            }
            Tree::Math(Op::Sum, list) => {
                let mut all: Vec<Term> = Vec::new();
                for part in list {
                    for (value, units) in part.terms()? {
                        match all.iter_mut().find(|(_, known)| *known == units) {
                            Some((sum, _)) => *sum += value,
                            None => all.push((value, units)),
                        }
                    }
                }
                self.kind()?;
                Some(all)
            }
            Tree::Math(Op::Negate, list) => {
                let terms = list.first()?.terms()?;
                Some(
                    terms
                        .into_iter()
                        .map(|(value, units)| (-value, units))
                        .collect(),
                )
            }
            Tree::Math(Op::Invert, list) => {
                let mut terms = list.first()?.terms()?;
                if terms.len() != 1 {
                    return None;
                }
                let (value, units) = terms.pop()?;
                let units = units.into_iter().map(|(unit, power)| (unit, -power));
                Some(vec![(1.0 / value, units.collect())])
            }
            Tree::Math(Op::Product, list) => {
                let mut all: Vec<Term> = vec![(1.0, BTreeMap::new())];
                for part in list {
                    let terms = part.terms()?;
                    let mut next = Vec::new();
                    for (one, units) in &all {
                        for (two, more) in &terms {
                            let mut units = units.clone();
                            for (unit, power) in more {
                                *units.entry(*unit).or_insert(0) += power;
                            }
                            units.retain(|_, power| *power != 0);
                            next.push((one * two, units));
                        }
                    }
                    all = next;
                }
                Some(all)
            }
            Tree::Math(op, list) => {
                let mut values = Vec::new();
                for part in list {
                    let mut terms = part.terms()?;
                    if terms.len() != 1 {
                        return None;
                    }
                    values.push(terms.pop()?);
                }
                let units = values.first()?.1.clone();
                if values.iter().any(|(_, other)| *other != units) {
                    return None;
                }
                let numbers: Vec<f64> = values.iter().map(|(value, _)| *value).collect();
                let found = match op {
                    Op::Min => numbers.iter().copied().fold(f64::INFINITY, f64::min),
                    Op::Max => numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    _ => numbers.get(1)?.min(*numbers.get(2)?).max(numbers[0]),
                };
                Some(vec![(found, units)])
            }
        }
    }

    /// Returns the value in one unit, if it can be converted.
    pub fn to(&self, unit: &'static str) -> Option<Tree> {
        let mut terms = self.terms()?;
        if terms.len() != 1 {
            return None;
        }
        let (value, units) = terms.pop()?;
        let (wanted, factor) = canonical(unit);
        let fits = if wanted == "number" {
            units.is_empty()
        } else {
            units.len() == 1 && units.get(wanted) == Some(&1)
        };
        fits.then(|| Tree::Unit(value / factor, unit))
    }

    /// Returns a sum with one term for each unit asked for, or for each unit
    /// there is.
    pub fn to_sum(&self, wanted: &[&'static str]) -> Option<Tree> {
        let mut left = Vec::new();
        for (value, units) in self.terms()? {
            let unit = match units.iter().next() {
                None => "number",
                Some((unit, 1)) if units.len() == 1 => *unit,
                _ => return None,
            };
            left.push((value, unit));
        }
        self.kind()?;
        if wanted.is_empty() {
            left.sort_by_key(|(_, unit)| *unit);
            let list = left
                .into_iter()
                .map(|(value, unit)| Tree::Unit(value, unit));
            return Some(Tree::Math(Op::Sum, list.collect()));
        }
        let mut list = Vec::new();
        for unit in wanted {
            let (goal, factor) = canonical(unit);
            let mut total = 0.0;
            left.retain(|(value, own)| {
                if *own == goal {
                    total += value;
                }
                *own != goal
            });
            list.push(Tree::Unit(total / factor, unit));
        }
        left.is_empty().then(|| Tree::Math(Op::Sum, list))
    }

    /// Writes the value as `toString` shows it.
    pub fn text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, false, false);
        out
    }

    /// Writes the value. A nested one needs no `calc`, a bare one nothing
    /// around it.
    fn write(&self, out: &mut String, is_nested: bool, is_bare: bool) {
        let (op, list) = match self {
            Tree::Unit(value, unit) => return write_unit(out, *value, unit, is_nested || is_bare),
            Tree::Math(op, list) => (*op, list),
        };
        if matches!(op, Op::Min | Op::Max | Op::Clamp) {
            out.push_str(op.name());
            out.push('(');
            for (at, part) in list.iter().enumerate() {
                if at > 0 {
                    out.push_str(", ");
                }
                part.write(out, true, true);
            }
            out.push(')');
            return;
        }
        if !is_bare {
            out.push_str(if is_nested { "(" } else { "calc(" });
        }
        match op {
            Op::Negate => {
                out.push('-');
                list.iter().for_each(|part| part.write(out, true, false));
            }
            Op::Invert => {
                out.push_str("1 / ");
                list.iter().for_each(|part| part.write(out, true, false));
            }
            _ => {
                for (at, part) in list.iter().enumerate() {
                    let (between, inner) = match (op, part) {
                        (Op::Sum, Tree::Math(Op::Negate, inner)) if at > 0 => (" - ", &inner[0]),
                        (Op::Product, Tree::Math(Op::Invert, inner)) if at > 0 => {
                            (" / ", &inner[0])
                        }
                        (Op::Sum, _) => (" + ", part),
                        _ => (" * ", part),
                    };
                    if at > 0 {
                        out.push_str(between);
                    }
                    inner.write(out, true, false);
                }
            }
        }
        if !is_bare {
            out.push(')');
        }
    }
}

/// Writes a number with its unit. Numbers without an end get a `calc` around
/// them unless they are inside one.
fn write_unit(out: &mut String, value: f64, unit: &str, is_inside: bool) {
    let suffix = match unit {
        "number" => "",
        "percent" => "%",
        other => other,
    };
    if value.is_finite() {
        write_number(out, value);
        out.push_str(suffix);
        return;
    }
    if !is_inside {
        out.push_str("calc(");
    }
    write_number(out, value);
    if !suffix.is_empty() {
        out.push_str(" * 1");
        out.push_str(suffix);
    }
    if !is_inside {
        out.push(')');
    }
}

/// A place in the tokens of a numeric value.
struct Reader<'p, 'a> {
    /// The tokens.
    pieces: &'p [Piece<'a>],
    /// The number of the next one.
    at: usize,
    /// How deep the reading is.
    depth: usize,
}

impl<'p, 'a> Reader<'p, 'a> {
    /// Returns the next token without taking it.
    fn peek(&self) -> Option<&'p Token<'a>> {
        self.pieces.get(self.at).map(|piece| &piece.token)
    }

    /// Takes the next token.
    fn next(&mut self) -> Option<&'p Token<'a>> {
        let token = self.peek();
        self.at += 1;
        token
    }

    /// Takes spaces.
    fn space(&mut self) {
        while self.peek() == Some(&Token::Whitespace) {
            self.at += 1;
        }
    }

    /// Reads terms that are added or subtracted.
    fn sum(&mut self) -> Option<Tree> {
        self.space();
        let mut list = vec![self.product()?];
        loop {
            let start = self.at;
            self.space();
            let sign = match self.peek() {
                Some(Token::Delim(sign @ ('+' | '-'))) => *sign,
                _ => break,
            };
            if start == self.at {
                return None;
            }
            self.at += 1;
            self.space();
            let term = self.product()?;
            list.push(match sign {
                '-' => Tree::Math(Op::Negate, vec![term]),
                _ => term,
            });
        }
        Some(match list.len() {
            1 => list.pop()?,
            _ => Tree::Math(Op::Sum, list),
        })
    }

    /// Reads factors that are multiplied or divided.
    fn product(&mut self) -> Option<Tree> {
        let mut list = vec![self.value()?];
        loop {
            let start = self.at;
            self.space();
            let sign = match self.peek() {
                Some(Token::Delim(sign @ ('*' | '/'))) => *sign,
                _ => {
                    self.at = start;
                    break;
                }
            };
            self.at += 1;
            self.space();
            let factor = self.value()?;
            list.push(match sign {
                '/' => Tree::Math(Op::Invert, vec![factor]),
                _ => factor,
            });
        }
        Some(match list.len() {
            1 => list.pop()?,
            _ => Tree::Math(Op::Product, list),
        })
    }

    /// Reads a number, a group or a function.
    fn value(&mut self) -> Option<Tree> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let found = match self.next()? {
            Token::Number(value, _) => Tree::Unit(*value, "number"),
            Token::Percentage(value) => Tree::Unit(*value, "percent"),
            Token::Dimension(value, _, unit) => Tree::Unit(*value, Unit::find(unit)?.name()),
            Token::Ident(name) => {
                let constant = match name.to_ascii_lowercase().as_str() {
                    "e" => std::f64::consts::E,
                    "pi" => std::f64::consts::PI,
                    "infinity" => f64::INFINITY,
                    "-infinity" => f64::NEG_INFINITY,
                    "nan" => f64::NAN,
                    _ => return None,
                };
                Tree::Unit(constant, "number")
            }
            Token::ParenOpen => {
                let inner = self.sum()?;
                self.close()?;
                inner
            }
            Token::Function(name) => {
                let name = name.to_ascii_lowercase();
                self.function(&name)?
            }
            _ => return None,
        };
        self.depth -= 1;
        Some(found)
    }

    /// Takes the end of a group.
    fn close(&mut self) -> Option<()> {
        self.space();
        match self.next() {
            Some(Token::ParenClose) | None => Some(()),
            _ => None,
        }
    }

    /// Reads the arguments of a function for calculations.
    fn function(&mut self, name: &str) -> Option<Tree> {
        let mut list = vec![self.sum()?];
        loop {
            self.space();
            if self.peek() != Some(&Token::Comma) {
                break;
            }
            self.at += 1;
            list.push(self.sum()?);
        }
        self.close()?;
        match (name, list.len()) {
            ("calc" | "-webkit-calc", 1) => list.pop(),
            ("min", _) => Some(Tree::Math(Op::Min, list)),
            ("max", _) => Some(Tree::Math(Op::Max, list)),
            ("clamp", 3) => Some(Tree::Math(Op::Clamp, list)),
            _ => None,
        }
    }
}

/// Reads a text that is one numeric value: a number with a unit or a math
/// function. A `calc` around a single number is kept as a sum of it.
pub fn parse(text: &str) -> Option<Tree> {
    let pieces = split(text.trim());
    let mut reader = Reader {
        pieces: &pieces,
        at: 0,
        depth: 0,
    };
    let is_calc = matches!(reader.peek(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("calc") || name.eq_ignore_ascii_case("-webkit-calc"));
    let is_group = matches!(reader.peek(), Some(Token::ParenOpen));
    if is_group {
        return None;
    }
    let found = reader.value()?;
    if reader.at < pieces.len() {
        return None;
    }
    found.kind()?;
    Some(match found {
        Tree::Unit(..) if is_calc => Tree::Math(Op::Sum, vec![found]),
        other => other,
    })
}
