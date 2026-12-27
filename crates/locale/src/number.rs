//! Writing numbers.

use crate::data::{Table, find};
use crate::decimal::Decimal;
use crate::negotiate::folder;
use crate::part::{Part, push, push_word};
use crate::plural::{Plural, Rules};
use crate::tag::Tag;
use std::rc::Rc;
use time::round::Mode;

/// How long names are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Width {
    Long,
    Short,
    Narrow,
}

impl Width {
    /// Returns the name.
    pub fn name(self) -> &'static str {
        match self {
            Width::Long => "long",
            Width::Short => "short",
            Width::Narrow => "narrow",
        }
    }
}

/// How a currency is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum CurrencyDisplay {
    Code,
    Symbol,
    NarrowSymbol,
    Name,
}

/// What a number stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A number.
    Plain,
    /// A part of a hundred.
    Percent,
    /// Money: the code, how it is shown and whether negative amounts are
    /// written as accountants do.
    Currency(String, CurrencyDisplay, bool),
    /// An amount of a unit.
    Unit(String, Width),
}

/// How large and small numbers are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Notation {
    Standard,
    Scientific,
    Engineering,
    /// With words, which can be short.
    Compact {
        is_long: bool,
    },
}

/// When digits are grouped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Grouping {
    Never,
    Auto,
    Always,
    /// Only if the first group has two digits.
    Min2,
}

/// When signs are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum SignDisplay {
    Auto,
    Always,
    Never,
    ExceptZero,
    Negative,
}

/// Which limit counts if there are limits for digits after the point and for
/// significant digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Priority {
    Auto,
    MorePrecision,
    LessPrecision,
}

/// How many digits are shown.
#[derive(Clone, Copy, Debug)]
pub struct Digits {
    /// The least digits before the point.
    pub whole: usize,
    /// The least and most digits after the point.
    pub fraction: Option<(usize, usize)>,
    /// The least and most significant digits.
    pub significant: Option<(usize, usize)>,
    /// Which of the two counts.
    pub priority: Priority,
    /// The last digit is a multiple of this.
    pub step: u32,
    /// How numbers are rounded.
    pub mode: Mode,
    /// Whether whole numbers have no zeros after the point.
    pub strips_zeros: bool,
}

impl Default for Digits {
    fn default() -> Self {
        Digits {
            whole: 1,
            fraction: Some((0, 3)),
            significant: None,
            priority: Priority::Auto,
            step: 1,
            mode: Mode::HalfExpand,
            strips_zeros: false,
        }
    }
}

/// How numbers are written.
#[derive(Clone, Debug)]
pub struct Options {
    /// What numbers stand for.
    pub kind: Kind,
    /// How large and small numbers are written.
    pub notation: Notation,
    /// How many digits are shown.
    pub digits: Digits,
    /// When digits are grouped.
    pub grouping: Grouping,
    /// When signs are shown.
    pub sign: SignDisplay,
}

/// A number to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Amount {
    /// Not a number.
    Nan,
    /// Infinity, negative if so.
    Infinite(bool),
    /// Any other number.
    Finite(Decimal),
}

impl From<f64> for Amount {
    fn from(value: f64) -> Self {
        if value.is_nan() {
            Amount::Nan
        } else if value.is_infinite() {
            Amount::Infinite(value < 0.0)
        } else {
            Amount::Finite(Decimal::from_f64(value))
        }
    }
}

/// Writes numbers for a language.
pub struct Formatter {
    /// How numbers are written.
    options: Options,
    /// How the language writes numbers.
    table: Rc<Table>,
    /// The data with names of currencies or units.
    names: Option<Rc<Table>>,
    /// The digits of the numbering system.
    figures: Vec<char>,
    /// The numbering system.
    system: String,
    /// The rules for plurals.
    rules: Rules,
}

/// What comes before and after something.
type Around = (Vec<Part>, Vec<Part>);

/// A written number in layers.
struct Layers {
    /// The names of units and currencies.
    outer: Around,
    /// Signs, symbols and words for powers of ten.
    middle: Around,
    /// The digits.
    digits: Vec<Part>,
    /// The exponent.
    exponent: Vec<Part>,
    /// The form of words the number needs.
    plural: Plural,
}

/// A pattern for numbers such as `#,##0.00 ¤`.
struct Pattern<'p> {
    /// What comes before the digits.
    prefix: &'p str,
    /// What comes after.
    suffix: &'p str,
    /// The digits in the last group and in the others.
    groups: Option<(usize, usize)>,
    /// The number of zeros.
    zeros: usize,
}

/// Returns where the digits of a pattern start and end. Quotes hide letters.
fn digits_of(pattern: &str) -> (usize, usize) {
    let mut is_quoted = false;
    let mut found = pattern.char_indices().filter(|(_, c)| {
        is_quoted ^= *c == '\'';
        !is_quoted && matches!(c, '#' | '0' | ',' | '.')
    });
    let Some((start, _)) = found.next() else {
        return (pattern.len(), pattern.len());
    };
    let rest = &pattern[start..];
    let end = rest.find(|c| !matches!(c, '#' | '0' | ',' | '.'));
    (start, start + end.unwrap_or(rest.len()))
}

impl<'p> Pattern<'p> {
    /// Reads a pattern without a part for negative numbers.
    fn new(text: &'p str) -> Pattern<'p> {
        let (start, end) = digits_of(text);
        let whole = text[start..end].split('.').next().unwrap_or_default();
        let mut groups = whole.rsplit(',').map(str::len);
        let last = groups.next().unwrap_or(0);
        let others = whole.matches(',').count();
        let second = if others > 1 {
            groups.next().unwrap_or(last)
        } else {
            last
        };
        Pattern {
            prefix: &text[..start],
            suffix: &text[end..],
            groups: (others > 0).then_some((last, second)),
            zeros: whole.bytes().filter(|byte| *byte == b'0').count(),
        }
    }
}

/// Reports whether a character next to a number needs a space before it.
fn needs_space(c: Option<char>) -> bool {
    c.is_some_and(|c| !matches!(unicode::category(c).short_name().as_bytes()[0], b'S' | b'Z'))
}

/// A rounded number with the digits to show.
struct Rounded {
    /// The number.
    number: Decimal,
    /// The digits after the point.
    fraction: usize,
}

impl Digits {
    /// Rounds to some significant digits.
    fn by_significant(&self, number: &Decimal, (least, most): (usize, usize)) -> (Rounded, i32) {
        let mut number = number.clone();
        let place = number.magnitude() - most as i32 + 1;
        number.round(place, 1, self.mode);
        let needed = least as i32 - 1 - number.magnitude();
        let fraction = (number.fraction_length() as i32).max(needed).max(0) as usize;
        (Rounded { number, fraction }, place)
    }

    /// Rounds to some digits after the point.
    fn by_fraction(&self, number: &Decimal, (least, most): (usize, usize)) -> (Rounded, i32) {
        let mut number = number.clone();
        number.round(-(most as i32), self.step, self.mode);
        let fraction = number.fraction_length().max(least);
        (Rounded { number, fraction }, -(most as i32))
    }

    /// Rounds a number.
    fn round(&self, number: &Decimal) -> Rounded {
        let mut rounded = match (self.significant, self.fraction) {
            (Some(significant), Some(fraction)) if self.priority != Priority::Auto => {
                let one = self.by_significant(number, significant);
                let two = self.by_fraction(number, fraction);
                let is_finer = one.1 <= two.1;
                if is_finer == (self.priority == Priority::MorePrecision) {
                    one.0
                } else {
                    two.0
                }
            }
            (Some(significant), _) => self.by_significant(number, significant).0,
            (None, fraction) => self.by_fraction(number, fraction.unwrap_or((0, 3))).0,
        };
        if self.strips_zeros && rounded.number.fraction_length() == 0 {
            rounded.fraction = 0;
        }
        rounded
    }
}

/// Returns the digits numbers have in a numbering system.
pub fn figures(system: &str) -> Option<Vec<char>> {
    find("digits", system).map(|digits| digits.chars().collect())
}

/// Returns the numbering system people of a language use.
pub fn usual_system(tag: &Tag) -> String {
    let table = Table::load("numbers", &folder(tag));
    table.get("system").unwrap_or("latn").to_owned()
}

/// Returns the numbering system with the digits of the script of a language.
pub fn native_system(tag: &Tag) -> Option<String> {
    let table = Table::load("numbers", &folder(tag));
    table.get("system/native").map(str::to_owned)
}

/// Returns a symbol of a numbering system in a language, such as `decimal`.
pub fn symbol(tag: &Tag, system: &str, key: &str) -> Option<String> {
    let table = Table::load("numbers", &folder(tag));
    let own = table.get(&format!("{system}/{key}"));
    let found = own.or_else(|| table.get(&format!("latn/{key}")));
    found.map(str::to_owned)
}

/// Returns the digits after the point that amounts of a currency have.
pub fn currency_digits(code: &str) -> usize {
    let digits = find("fractions", code).or_else(|| find("fractions", "DEFAULT"));
    digits.and_then(|digits| digits.parse().ok()).unwrap_or(2)
}

impl Formatter {
    /// Prepares to write numbers with the digits of a numbering system.
    pub fn new(tag: &Tag, system: &str, options: Options) -> Formatter {
        let folder = folder(tag);
        let section = match options.kind {
            Kind::Currency(..) => Some("currencies"),
            Kind::Unit(..) => Some("units"),
            _ => None,
        };
        Formatter {
            table: Table::load("numbers", &folder),
            names: section.map(|section| Table::load(section, &folder)),
            figures: figures(system).unwrap_or_else(|| ('0'..='9').collect()),
            system: system.to_owned(),
            rules: Rules::new(tag, false),
            options,
        }
    }

    /// Returns how the language writes something with the numbering system.
    fn get(&self, key: &str) -> Option<&str> {
        self.table
            .get(&format!("{}/{key}", self.system))
            .or_else(|| self.table.get(&format!("latn/{key}")))
    }

    /// Returns a symbol.
    fn symbol(&self, key: &str) -> &str {
        if matches!(self.options.kind, Kind::Currency(..))
            && let Some(own) = self.get(&format!("{key}/currency"))
        {
            return own;
        }
        self.get(key).unwrap_or_default()
    }

    /// Returns a name of the currency or unit, in the form for a number.
    fn name(&self, key: &str, plural: Plural) -> Option<&str> {
        let names = self.names.as_ref()?;
        names
            .get(&format!("{key}/{}", plural.name()))
            .or_else(|| names.get(&format!("{key}/other")))
    }

    /// Returns the pattern for a power of ten in compact notation, unless
    /// numbers of that size are written in full.
    fn compact_pattern(&self, magnitude: i32, plural: Plural) -> Option<&str> {
        let Notation::Compact { is_long } = self.options.notation else {
            return None;
        };
        let has_symbol = matches!(&self.options.kind, Kind::Currency(_, display, _) if *display != CurrencyDisplay::Name);
        let width = match (has_symbol, is_long) {
            (true, _) => "currency",
            (false, true) => "long",
            (false, false) => "short",
        };
        let place = magnitude.min(14);
        let get = |plural: Plural| self.get(&format!("compact/{width}/{place}/{}", plural.name()));
        let pattern = get(plural).or_else(|| get(Plural::Other))?;
        (pattern != "0").then_some(pattern)
    }

    /// Returns the pattern for exactly one of a power of ten, if it has its own.
    fn compact_one(&self, magnitude: i32) -> Option<&str> {
        let is_long = self.options.notation == Notation::Compact { is_long: true };
        let is_plain = !matches!(self.options.kind, Kind::Currency(..));
        let key = format!("compact/long/{}/1", magnitude.min(14));
        self.get(&key).filter(|_| is_long && is_plain)
    }

    /// Returns the power of ten that is written apart from a number.
    fn exponent(&self, magnitude: i32) -> i32 {
        match self.options.notation {
            Notation::Standard => 0,
            Notation::Scientific => magnitude,
            Notation::Engineering => magnitude.div_euclid(3) * 3,
            Notation::Compact { .. } => {
                let pattern = self.compact_pattern(magnitude, Plural::Other);
                pattern.map_or(0, |pattern| {
                    magnitude.min(14) + 1 - Pattern::new(pattern).zeros as i32
                })
            }
        }
    }

    /// Rounds a number after taking out a power of ten.
    fn scale(&self, number: &Decimal) -> (Rounded, i32) {
        let at = |exponent: i32| {
            let mut number = number.clone();
            number.shift(-exponent);
            self.options.digits.round(&number)
        };
        let exponent = self.exponent(number.magnitude());
        let rounded = at(exponent);
        if rounded.number.is_zero() {
            return (rounded, exponent);
        }
        let grown = self.exponent(rounded.number.magnitude() + exponent);
        if grown == exponent {
            (rounded, exponent)
        } else {
            (at(grown), grown)
        }
    }

    /// Writes a digit with the numbering system.
    fn figure(&self, digit: u8) -> char {
        self.figures[usize::from(digit)]
    }

    /// Writes the digits of a number.
    fn write_digits(&self, rounded: &Rounded, groups: Option<(usize, usize)>) -> Vec<Part> {
        let number = &rounded.number;
        let least = self.options.digits.whole.max(1);
        let length = (number.point.max(0) as usize).max(least);
        let usual = self
            .table
            .get("grouping")
            .and_then(|text| text.parse().ok());
        let first: usize = match self.options.grouping {
            Grouping::Auto => usual.unwrap_or(1),
            Grouping::Min2 => usual.unwrap_or(1).max(2),
            _ => 1,
        };
        let groups = groups
            .filter(|(last, _)| self.options.grouping != Grouping::Never && length >= last + first);
        let is_start = |place: usize| {
            groups
                .is_some_and(|(last, other)| place >= last && (place - last).is_multiple_of(other))
        };
        let mut parts = Vec::new();
        let mut run = String::new();
        for place in (0..length).rev() {
            run.push(self.figure(number.digit(place as i32)));
            if place > 0 && is_start(place) {
                parts.push(Part::new("integer", std::mem::take(&mut run)));
                parts.push(Part::new("group", self.symbol("group")));
            }
        }
        parts.push(Part::new("integer", run));
        if rounded.fraction > 0 {
            let digits = (1..=rounded.fraction).map(|at| self.figure(number.digit(-(at as i32))));
            parts.push(Part::new("decimal", self.symbol("decimal")));
            parts.push(Part::new("fraction", digits.collect::<String>()));
        }
        parts
    }

    /// Writes the exponent of scientific notation.
    fn write_exponent(&self, exponent: i32) -> Vec<Part> {
        if !matches!(
            self.options.notation,
            Notation::Scientific | Notation::Engineering
        ) {
            return Vec::new();
        }
        let mut parts = vec![Part::new("exponentSeparator", self.symbol("exponent"))];
        if exponent < 0 {
            parts.push(Part::new("exponentMinusSign", self.symbol("minus")));
        }
        let digits = exponent.unsigned_abs().to_string();
        let digits = digits.bytes().map(|byte| self.figure(byte - b'0'));
        parts.push(Part::new("exponentInteger", digits.collect::<String>()));
        parts
    }

    /// Returns the sign to show, by its name.
    fn sign_of(&self, is_negative: bool, is_zero: bool) -> Option<&'static str> {
        let sign = if is_negative { "minus" } else { "plus" };
        let is_shown = match self.options.sign {
            SignDisplay::Auto => is_negative,
            SignDisplay::Always => true,
            SignDisplay::Never => false,
            SignDisplay::ExceptZero => !is_zero,
            SignDisplay::Negative => is_negative && !is_zero,
        };
        is_shown.then_some(sign)
    }

    /// Returns the symbol of the currency.
    fn currency_symbol<'s>(&'s self, code: &'s str, display: CurrencyDisplay) -> &'s str {
        let get = |key: &str| self.names.as_ref()?.get(&format!("{code}/{key}"));
        let found = match display {
            CurrencyDisplay::NarrowSymbol => get("narrow").or_else(|| get("symbol")),
            CurrencyDisplay::Symbol => get("symbol"),
            _ => None,
        };
        found.unwrap_or(code)
    }

    /// Writes what stands beside the digits. `word` is the kind of letters.
    fn write_affix(
        &self,
        parts: &mut Vec<Part>,
        text: &str,
        word: &'static str,
        (is_prefix, has_digits): (bool, bool),
    ) {
        let mut rest = String::new();
        let mut is_quoted = false;
        let count = text.chars().count();
        for (at, c) in text.chars().enumerate() {
            let special = match (c, &self.options.kind) {
                ('\'', _) => {
                    is_quoted = !is_quoted;
                    continue;
                }
                _ if is_quoted => None,
                ('¤', Kind::Currency(code, display, _)) => {
                    let symbol = self.currency_symbol(code, *display);
                    let is_beside = if is_prefix { at + 1 == count } else { at == 0 };
                    let edge = if is_prefix {
                        symbol.chars().next_back()
                    } else {
                        symbol.chars().next()
                    };
                    Some((
                        "currency",
                        symbol,
                        is_beside && has_digits && needs_space(edge),
                    ))
                }
                ('%', _) => Some(("percentSign", self.symbol("percent"), false)),
                ('-', _) => Some(("minusSign", self.symbol("minus"), false)),
                ('~', _) => Some(("approximatelySign", self.symbol("approximately"), false)),
                ('+', _) => Some(("plusSign", self.symbol("plus"), false)),
                _ => None,
            };
            let Some((kind, symbol, has_space)) = special else {
                rest.push(c);
                continue;
            };
            push_word(parts, word, &std::mem::take(&mut rest));
            if has_space && !is_prefix {
                push(parts, Part::new("literal", "\u{a0}"));
            }
            push_word(parts, kind, symbol);
            if has_space && is_prefix {
                push(parts, Part::new("literal", "\u{a0}"));
            }
        }
        push_word(parts, word, &rest);
    }

    /// Writes signs, symbols and words for powers of ten around a number.
    fn write_middle(
        &self,
        pattern: &str,
        compact: Option<&str>,
        sign: Option<&'static str>,
        (is_near, has_digits): (bool, bool),
    ) -> Around {
        let (positive, negative) = match pattern.split_once(';') {
            Some((positive, negative)) => (positive, Some(negative)),
            None => (pattern, None),
        };
        let (compact, own) = match compact.map(|compact| compact.split_once(';')) {
            Some(Some((usual, negative))) => (Some(usual), Some(negative)),
            Some(None) => (compact, None),
            None => (None, negative),
        };
        let own = own.filter(|_| sign == Some("minus"));
        let own = own.map(|own| own.replace('-', if is_near { "~-" } else { "-" }));
        let shown = Pattern::new(own.as_deref().or(compact).unwrap_or(positive));
        let mut around = (Vec::new(), Vec::new());
        if is_near && own.is_none() {
            push(
                &mut around.0,
                Part::new("approximatelySign", self.symbol("approximately")),
            );
        }
        if own.is_none() {
            match sign {
                Some("minus") => push_word(&mut around.0, "minusSign", self.symbol("minus")),
                Some(_) => push_word(&mut around.0, "plusSign", self.symbol("plus")),
                None => {}
            }
        }
        let word = if compact.is_some() {
            "compact"
        } else {
            "literal"
        };
        self.write_affix(&mut around.0, shown.prefix, word, (true, has_digits));
        self.write_affix(&mut around.1, shown.suffix, word, (false, has_digits));
        around
    }

    /// Writes the name of a unit or currency around a number.
    fn write_outer(&self, plural: Plural) -> Around {
        let mut around = (Vec::new(), Vec::new());
        let (kind, pattern) = match &self.options.kind {
            Kind::Currency(code, CurrencyDisplay::Name, _) => {
                let names = self.names.as_ref();
                let name = self
                    .name(code, plural)
                    .or_else(|| names?.get(&format!("{code}/name")))
                    .unwrap_or(code);
                let form = self.get(&format!("money/{}", plural.name()));
                let form = form
                    .or_else(|| self.get("money/other"))
                    .unwrap_or("{0} {1}");
                ("currency", form.replace("{1}", name))
            }
            Kind::Unit(unit, width) => ("unit", self.unit_pattern(unit, *width, plural)),
            _ => return around,
        };
        let (before, after) = pattern.split_once("{0}").unwrap_or(("", &pattern));
        push_word(&mut around.0, kind, before);
        push_word(&mut around.1, kind, after);
        around
    }

    /// Returns the pattern for an amount of a unit.
    fn unit_pattern(&self, unit: &str, width: Width, plural: Plural) -> String {
        let width = width.name();
        let get = |unit: &str, plural| self.name(&format!("{width}/{unit}"), plural);
        if let Some(pattern) = get(unit, plural) {
            return pattern.to_owned();
        }
        let Some((unit, by)) = unit.split_once("-per-") else {
            return format!("{{0}} {unit}");
        };
        let amount = get(unit, plural).unwrap_or("{0}");
        let names = self.names.as_ref();
        let get_plain = |key: &str| names.and_then(|names| names.get(&format!("{width}/{key}")));
        if let Some(per) = get_plain(&format!("{by}/per")) {
            return per.replace("{0}", amount);
        }
        let by = get(by, Plural::One).unwrap_or(by).replace("{0}", "");
        let per = get_plain("per").unwrap_or("{0}/{1}");
        per.replace("{1}", by.trim()).replace("{0}", amount)
    }

    /// Writes a number in layers. `is_near` puts a sign for "about" before it.
    fn layers(&self, amount: &Amount, is_near: bool) -> Layers {
        let pattern = match &self.options.kind {
            Kind::Percent => "percentage",
            Kind::Currency(_, display, is_accounting) if *display != CurrencyDisplay::Name => {
                if *is_accounting {
                    "accounting"
                } else {
                    "currency"
                }
            }
            _ => "number",
        };
        let pattern = self.get(pattern).unwrap_or("#,##0.###");
        let groups = Pattern::new(pattern.split(';').next().unwrap_or(pattern)).groups;
        let mut layers = Layers {
            outer: Around::default(),
            middle: Around::default(),
            digits: Vec::new(),
            exponent: Vec::new(),
            plural: Plural::Other,
        };
        let (mut compact, is_negative, mut is_zero) =
            (None, matches!(amount, Amount::Infinite(true)), false);
        let mut is_minus = is_negative;
        match amount {
            Amount::Nan => {
                is_zero = true;
                layers.digits.push(Part::new("nan", self.symbol("nan")));
            }
            Amount::Infinite(_) => layers
                .digits
                .push(Part::new("infinity", self.symbol("infinity"))),
            Amount::Finite(number) => {
                let mut number = number.clone();
                if self.options.kind == Kind::Percent {
                    number.shift(2);
                }
                let (rounded, exponent) = self.scale(&number);
                is_zero = rounded.number.is_zero();
                is_minus = number.is_negative;
                layers.digits = self.write_digits(&rounded, groups);
                layers.exponent = self.write_exponent(exponent);
                let is_compact = matches!(self.options.notation, Notation::Compact { .. });
                let left = if is_compact {
                    exponent.max(0) as u32
                } else {
                    0
                };
                layers.plural =
                    self.rules
                        .select(&rounded.number, rounded.fraction + left as usize, left);
                if is_compact && exponent > 0 {
                    let size = rounded.number.magnitude() + exponent;
                    let form = self.rules.select(&rounded.number, rounded.fraction, 0);
                    let is_one = rounded.number.digits == [1] && rounded.number.point == 1;
                    let own = is_one.then(|| self.compact_one(size)).flatten();
                    compact = own.or_else(|| self.compact_pattern(size, form));
                    if compact.is_some_and(|pattern| !pattern.contains('0')) {
                        layers.digits.clear();
                    }
                }
            }
        }
        let sign = self.sign_of(is_minus, is_zero);
        let has_digits = matches!(amount, Amount::Finite(_));
        layers.middle = self.write_middle(pattern, compact, sign, (is_near, has_digits));
        layers.outer = self.write_outer(layers.plural);
        if let Kind::Unit(unit, width) = &self.options.kind
            && !self
                .unit_pattern(unit, *width, layers.plural)
                .contains("{0}")
        {
            layers.middle = Around::default();
            layers.digits.clear();
        }
        layers
    }

    /// Writes a number.
    pub fn format(&self, amount: &Amount) -> Vec<Part> {
        let layers = self.layers(amount, false);
        let mut parts = Vec::new();
        for part in layers.all() {
            push(&mut parts, part);
        }
        parts
    }

    /// Returns the form of words that goes with a number.
    pub fn plural(&self, amount: &Amount, rules: Rules) -> Plural {
        let Amount::Finite(number) = amount else {
            return Plural::Other;
        };
        let (rounded, exponent) = self.scale(number);
        let is_compact = matches!(self.options.notation, Notation::Compact { .. });
        let left = if is_compact { exponent.max(0) } else { 0 };
        let mut number = rounded.number;
        if !is_compact {
            number.shift(exponent);
        }
        rules.select(&number, rounded.fraction + left as usize, left as u32)
    }

    /// Writes a range of numbers.
    pub fn format_range(&self, start: &Amount, end: &Amount) -> Vec<Part> {
        let (one, two) = (self.layers(start, false), self.layers(end, false));
        let mut parts = Vec::new();
        if one.all().eq(two.all()) {
            for part in self.layers(start, true).all() {
                push(&mut parts, part);
            }
            return parts;
        }
        let shares_outer = !matches!(self.options.kind, Kind::Unit(..))
            || !two.outer.0.is_empty()
            || !two.outer.1.is_empty();
        let outer = self.write_outer(self.rules.select_range(one.plural, two.plural));
        let length = |around: &Around| {
            let all = around.0.iter().chain(&around.1);
            all.map(|part| part.text.chars().count()).sum::<usize>()
        };
        let shares_middle = shares_outer && one.middle == two.middle && length(&one.middle) > 1;
        let shares_exponent =
            shares_middle && one.exponent == two.exponent && !one.exponent.is_empty();
        let repeats = !shares_middle && length(&one.middle) > 0
            || !shares_exponent && !one.exponent.is_empty();
        let mut add = |list: Vec<Part>, source: &'static str| {
            for part in list {
                push(&mut parts, Part { source, ..part });
            }
        };
        let between = self.get("range").unwrap_or("{0}–{1}");
        let between = between.replace("{0}", "").replace("{1}", "");
        let has_space = between.starts_with(char::is_whitespace);
        let between = if repeats && !has_space {
            format!(" {between} ")
        } else {
            between
        };
        add(outer.0, "shared");
        let (first, last) = (one.middle, two.middle);
        if shares_middle {
            add(first.0, "shared");
        } else {
            add(first.0, "startRange");
        }
        add(one.digits, "startRange");
        if !shares_exponent {
            add(one.exponent, "startRange");
        }
        if !shares_middle {
            add(first.1, "startRange");
        }
        add(vec![Part::new("literal", between)], "shared");
        if !shares_middle {
            add(last.0, "endRange");
        }
        add(two.digits, "endRange");
        add(
            two.exponent,
            if shares_exponent {
                "shared"
            } else {
                "endRange"
            },
        );
        add(last.1, if shares_middle { "shared" } else { "endRange" });
        add(outer.1, "shared");
        parts
    }
}

impl Layers {
    /// Returns all parts in order.
    fn all(&self) -> impl Iterator<Item = Part> + '_ {
        let start = self.outer.0.iter().chain(&self.middle.0);
        let middle = start.chain(&self.digits).chain(&self.exponent);
        middle.chain(&self.middle.1).chain(&self.outer.1).cloned()
    }
}
