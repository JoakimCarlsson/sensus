//! Which form of a word goes with a number.

use crate::data::find;
use crate::decimal::Decimal;
use crate::tag::Tag;

/// A form of words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[allow(missing_docs)]
pub enum Plural {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl Plural {
    /// All forms with their names.
    pub const ALL: [(&'static str, Plural); 6] = [
        ("zero", Plural::Zero),
        ("one", Plural::One),
        ("two", Plural::Two),
        ("few", Plural::Few),
        ("many", Plural::Many),
        ("other", Plural::Other),
    ];

    /// Returns the name.
    pub fn name(self) -> &'static str {
        Plural::ALL[self as usize].0
    }

    /// Finds a form by its name.
    fn find(name: &str) -> Plural {
        let found = Plural::ALL.iter().find(|(known, _)| *known == name);
        found.map_or(Plural::Other, |(_, plural)| *plural)
    }
}

/// The rules of a language.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The forms with their conditions, separated by tabs.
    text: &'static str,
    /// The language.
    language: &'static str,
}

/// What the conditions of rules ask of a number.
struct Operands {
    /// The last digits of the whole part, as many as rules can ask for.
    whole: u64,
    /// Whether the whole part has more digits than `whole` holds.
    is_long: bool,
    /// The digits after the point.
    fraction: u64,
    /// The number of digits after the point.
    length: usize,
    /// The digits after the point without zeros at the end.
    trimmed: u64,
    /// The number of those.
    trimmed_length: usize,
    /// The exponent of compact notation.
    exponent: u64,
}

/// The most digits of the whole part that count.
const WHOLE_DIGITS: i32 = 15;

impl Operands {
    /// Reads a number that is shown with some digits after the point.
    fn new(number: &Decimal, length: usize, exponent: u32) -> Operands {
        let mut shown = number.clone();
        shown.shift(exponent as i32);
        let join = |from: i32, to: i32| {
            (to..from).rev().fold(0u64, |sum, at| {
                sum.wrapping_mul(10).wrapping_add(shown.digit(at).into())
            })
        };
        let length = length.saturating_sub(exponent as usize);
        let trimmed_length = shown.fraction_length().min(length).min(18);
        Operands {
            whole: join(WHOLE_DIGITS, 0),
            is_long: shown.point > WHOLE_DIGITS,
            fraction: join(0, -(length.min(18) as i32)),
            length,
            trimmed: join(0, -(trimmed_length as i32)),
            trimmed_length,
            exponent: exponent.into(),
        }
    }

    /// Reports whether a condition such as `n % 10 = 2..4,9` holds.
    fn fits(&self, condition: &str) -> bool {
        let (left, right, wanted) = match condition.split_once("!=") {
            Some((left, right)) => (left, right, false),
            None => match condition.split_once('=') {
                Some((left, right)) => (left, right, true),
                None => return true,
            },
        };
        let (name, modulus) = match left.split_once('%') {
            Some((name, modulus)) => (name.trim(), modulus.trim().parse::<u64>().ok()),
            None => (left.trim(), None),
        };
        let value = match name {
            "n" | "i" => self.whole,
            "f" => self.fraction,
            "t" => self.trimmed,
            "v" => self.length as u64,
            "w" => self.trimmed_length as u64,
            _ => self.exponent,
        };
        let is_never = name == "n" && self.trimmed != 0
            || matches!(name, "n" | "i") && self.is_long && modulus.is_none();
        let value = modulus.map_or(value, |modulus| value % modulus);
        let is_in = right.split(',').any(|range| {
            let (first, last) = range.split_once("..").unwrap_or((range, range));
            let number = |text: &str| text.trim().parse::<u64>().unwrap_or(u64::MAX);
            (number(first)..=number(last)).contains(&value)
        });
        (is_in && !is_never) == wanted
    }
}

impl Rules {
    /// Returns the rules of a language for amounts, or for places in an order.
    pub fn new(tag: &Tag, is_ordinal: bool) -> Rules {
        let kind = if is_ordinal { "ordinal" } else { "cardinal" };
        let language = tag.language.as_str();
        let region = tag.region.as_deref().unwrap_or_default();
        let text = find(kind, &format!("{language}-{region}"));
        let text = text.or_else(|| find(kind, language)).unwrap_or_default();
        let known = crate::data::shared("ranges").lines();
        let mut names = known.filter_map(|line| line.split('\t').next());
        Rules {
            text,
            language: names.find(|name| *name == language).unwrap_or_default(),
        }
    }

    /// Returns the forms with their conditions.
    fn parts(self) -> impl Iterator<Item = (Plural, &'static str)> {
        let parts = self
            .text
            .split('\t')
            .filter_map(|part| part.split_once(':'));
        parts.map(|(name, condition)| (Plural::find(name), condition))
    }

    /// Returns the form for a number shown with `length` digits after the point.
    /// Compact notation left out `exponent` digits.
    pub fn select(self, number: &Decimal, length: usize, exponent: u32) -> Plural {
        let operands = Operands::new(number, length, exponent);
        let holds = |condition: &str| {
            condition
                .split(" or ")
                .any(|all| all.split(" and ").all(|one| operands.fits(one)))
        };
        let found = self.parts().find(|(_, condition)| holds(condition));
        found.map_or(Plural::Other, |(plural, _)| plural)
    }

    /// Returns the form for a range between numbers with two forms.
    pub fn select_range(self, start: Plural, end: Plural) -> Plural {
        let wanted = format!("{}:{}:", start.name(), end.name());
        let line = find("ranges", self.language).unwrap_or_default();
        let found = line.split('\t').find_map(|part| part.strip_prefix(&wanted));
        found.map_or(end, Plural::find)
    }

    /// Returns the forms the language has.
    pub fn forms(self) -> Vec<Plural> {
        let mut forms: Vec<Plural> = self.parts().map(|(plural, _)| plural).collect();
        forms.push(Plural::Other);
        forms.sort_unstable();
        forms
    }
}
