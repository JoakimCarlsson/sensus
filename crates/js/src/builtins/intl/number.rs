//! `Intl.NumberFormat`.

use super::{Keyword, Resolved, Stored, is_type, resolve, supported};
use crate::bigint::BigInt;
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Hint, Proto, Vm};
use ::locale::Decimal;
use ::locale::negotiate::Service;
use ::locale::number::{
    Amount, CurrencyDisplay, Digits, Formatter, Grouping, Kind, Notation, Options, Priority,
    SignDisplay, Width, currency_digits, figures, usual_system,
};
use ::locale::part::{Part, join};
use time::round::Mode;

/// The data of an `Intl.NumberFormat`.
pub(super) struct NumberFormat {
    /// The tag of the language.
    tag: String,
    /// The numbering system.
    system: String,
    /// How numbers are written.
    options: Options,
    /// What writes them.
    formatter: Formatter,
}

/// The names of ways to show currencies.
const CURRENCY_DISPLAYS: [(&str, CurrencyDisplay); 4] = [
    ("code", CurrencyDisplay::Code),
    ("symbol", CurrencyDisplay::Symbol),
    ("narrowSymbol", CurrencyDisplay::NarrowSymbol),
    ("name", CurrencyDisplay::Name),
];

/// The names of widths.
pub(super) const WIDTHS: [(&str, Width); 3] = [
    ("short", Width::Short),
    ("narrow", Width::Narrow),
    ("long", Width::Long),
];

/// The names of notations.
const NOTATIONS: [(&str, Notation); 4] = [
    ("standard", Notation::Standard),
    ("scientific", Notation::Scientific),
    ("engineering", Notation::Engineering),
    ("compact", Notation::Compact { is_long: false }),
];

/// The names of ways to show signs.
const SIGNS: [(&str, SignDisplay); 5] = [
    ("auto", SignDisplay::Auto),
    ("never", SignDisplay::Never),
    ("always", SignDisplay::Always),
    ("exceptZero", SignDisplay::ExceptZero),
    ("negative", SignDisplay::Negative),
];

/// The names of ways to choose between limits.
const PRIORITIES: [(&str, Priority); 3] = [
    ("auto", Priority::Auto),
    ("morePrecision", Priority::MorePrecision),
    ("lessPrecision", Priority::LessPrecision),
];

/// The numbers whose multiples the last digits can be.
const STEPS: [usize; 15] = [
    1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
];

/// Returns the name of a choice.
pub(super) fn name_of<T: PartialEq>(choices: &[(&'static str, T)], wanted: &T) -> &'static str {
    let found = choices.iter().find(|(_, choice)| choice == wanted);
    found.map_or("", |(name, _)| name)
}

/// Reports whether a unit can be formatted.
fn is_unit(name: &str) -> bool {
    let is_known = |name: &str| {
        let known = supported("unit").unwrap_or_default();
        known.lines().any(|line| line == name)
    };
    match name.split_once("-per-") {
        Some((unit, by)) => is_known(unit) && is_known(by),
        None => is_known(name),
    }
}

/// Reports whether a text has the form of a code of a currency.
pub(super) fn is_currency(text: &str) -> bool {
    text.len() == 3 && text.bytes().all(|byte| byte.is_ascii_alphabetic())
}

impl Vm {
    /// Finds the language and the numbering system.
    pub(super) fn resolve_system(
        &self,
        requested: &[::locale::Tag],
        option: Option<String>,
    ) -> (Resolved, String) {
        let system = Keyword {
            key: "nu",
            option,
            allows: &|name, _| figures(name).is_some(),
        };
        let mut resolved = resolve(self, Service::Common, requested, &[system]);
        let system = resolved.values.remove(0);
        let system = system.unwrap_or_else(|| usual_system(&resolved.tag));
        (resolved, system)
    }

    /// Reads the options for the number of digits. The defaults are the least
    /// and most digits after the point.
    pub(super) fn digit_options(
        &self,
        options: Option<Obj>,
        (least, mut most): (usize, usize),
        is_compact: bool,
    ) -> Result<Digits> {
        let get = |name| self.option(options, name);
        let whole = self.number_in(
            get("minimumIntegerDigits")?,
            "minimumIntegerDigits",
            1.0,
            21.0,
        )?;
        let least_fraction = get("minimumFractionDigits")?;
        let most_fraction = get("maximumFractionDigits")?;
        let least_digits = get("minimumSignificantDigits")?;
        let most_digits = get("maximumSignificantDigits")?;
        let step = self.number_in(get("roundingIncrement")?, "roundingIncrement", 1.0, 5000.0)?;
        let step = step.unwrap_or(1);
        if !STEPS.contains(&step) {
            return Err(self.fail_option(&step.to_string(), "roundingIncrement"));
        }
        let mode = self.choice(options, "roundingMode", &Mode::ALL, Some(Mode::HalfExpand))?;
        let priority = self.choice(
            options,
            "roundingPriority",
            &PRIORITIES,
            Some(Priority::Auto),
        )?;
        let zeros = [("auto", false), ("stripIfInteger", true)];
        let strips_zeros = self.choice(options, "trailingZeroDisplay", &zeros, Some(false))?;
        if step != 1 {
            most = least;
        }
        let has_digits = !least_digits.is_undefined() || !most_digits.is_undefined();
        let has_fraction = !least_fraction.is_undefined() || !most_fraction.is_undefined();
        let is_auto = priority == Priority::Auto;
        let needs_digits = !is_auto || has_digits;
        let needs_fraction = !is_auto || !(has_digits || !has_fraction && is_compact);
        let mut digits = Digits {
            whole: whole.unwrap_or(1),
            fraction: None,
            significant: None,
            priority,
            step: step as u32,
            mode,
            strips_zeros,
        };
        if needs_digits {
            let name = "minimumSignificantDigits";
            let first = self.number_in(least_digits, name, 1.0, 21.0)?.unwrap_or(1);
            let name = "maximumSignificantDigits";
            let last = self.number_in(most_digits, name, first as f64, 21.0)?;
            digits.significant = Some((first, last.unwrap_or(21)));
        }
        if needs_fraction {
            let first = self.number_in(least_fraction, "minimumFractionDigits", 0.0, 100.0)?;
            let last = self.number_in(most_fraction, "maximumFractionDigits", 0.0, 100.0)?;
            digits.fraction = Some(match (first, last) {
                (None, None) => (least, most),
                (None, Some(last)) => (least.min(last), last),
                (Some(first), None) => (first, most.max(first)),
                (Some(first), Some(last)) if first <= last => (first, last),
                _ => {
                    let message = "maximumFractionDigits value is out of range.";
                    return Err(self.fail(ErrorKind::Range, message));
                }
            });
        }
        if !needs_digits && !needs_fraction {
            digits.fraction = Some((0, 0));
            digits.significant = Some((1, 2));
            digits.priority = Priority::MorePrecision;
        }
        if step != 1 {
            if digits.significant.is_some() {
                let message = "roundingIncrement value is invalid with these options.";
                return Err(self.fail(ErrorKind::Type, message));
            }
            if digits.fraction.is_none_or(|(first, last)| first != last) {
                return Err(self.fail_option(&step.to_string(), "roundingIncrement"));
            }
        }
        Ok(digits)
    }

    /// Adds the number of digits to a result.
    pub(super) fn put_digits(&self, object: Obj, digits: &Digits) {
        let put = |name: &str, value: usize| {
            self.put_some(object, name, Some(Value::int(value as i32)));
        };
        put("minimumIntegerDigits", digits.whole);
        if let Some((least, most)) = digits.fraction {
            put("minimumFractionDigits", least);
            put("maximumFractionDigits", most);
        }
        if let Some((least, most)) = digits.significant {
            put("minimumSignificantDigits", least);
            put("maximumSignificantDigits", most);
        }
    }

    /// Adds how numbers are rounded to a result.
    pub(super) fn put_rounding(&self, object: Obj, digits: &Digits) {
        let step = Value::int(digits.step as i32);
        self.put_some(object, "roundingIncrement", Some(step));
        self.put_text(object, "roundingMode", name_of(&Mode::ALL, &digits.mode));
        self.put_text(
            object,
            "roundingPriority",
            name_of(&PRIORITIES, &digits.priority),
        );
        let zeros = if digits.strips_zeros {
            "stripIfInteger"
        } else {
            "auto"
        };
        self.put_text(object, "trailingZeroDisplay", zeros);
    }

    /// Reads the notation.
    pub(super) fn notation_option(&self, options: Option<Obj>) -> Result<Notation> {
        self.choice(options, "notation", &NOTATIONS, Some(Notation::Standard))
    }

    /// Reads whether compact notation has long words, which changes only that.
    pub(super) fn compact_option(
        &self,
        options: Option<Obj>,
        notation: Notation,
    ) -> Result<Notation> {
        let choices = [("short", false), ("long", true)];
        let is_long = self.choice(options, "compactDisplay", &choices, Some(false))?;
        Ok(match notation {
            Notation::Compact { .. } => Notation::Compact { is_long },
            other => other,
        })
    }

    /// Adds the notation to a result.
    pub(super) fn put_notation(&self, object: Obj, notation: Notation) {
        if let Notation::Compact { is_long } = notation {
            self.put_text(object, "notation", "compact");
            let width = if is_long { "long" } else { "short" };
            self.put_text(object, "compactDisplay", width);
        } else {
            self.put_text(object, "notation", name_of(&NOTATIONS, &notation));
        }
    }

    /// Reads what numbers stand for.
    fn kind_options(&self, options: Option<Obj>) -> Result<Kind> {
        let styles = [("decimal", 0), ("percent", 1), ("currency", 2), ("unit", 3)];
        let style = self.choice(options, "style", &styles, Some(0))?;
        let currency = self.checked_option(options, "currency", is_currency)?;
        let missing = |what: &str| {
            let message = format!("{what} code is required with {what} style.");
            self.fail(ErrorKind::Type, &message)
        };
        if style == 2 && currency.is_none() {
            return Err(missing("Currency"));
        }
        let symbol = Some(CurrencyDisplay::Symbol);
        let display = self.choice(options, "currencyDisplay", &CURRENCY_DISPLAYS, symbol)?;
        let signs = [("standard", false), ("accounting", true)];
        let is_accounting = self.choice(options, "currencySign", &signs, Some(false))?;
        let unit = self.checked_option(options, "unit", is_unit)?;
        if style == 3 && unit.is_none() {
            return Err(missing("Unit"));
        }
        let width = self.choice(options, "unitDisplay", &WIDTHS, Some(Width::Short))?;
        Ok(match style {
            1 => Kind::Percent,
            2 => {
                let code = currency.unwrap_or_default().to_ascii_uppercase();
                Kind::Currency(code, display, is_accounting)
            }
            3 => Kind::Unit(unit.unwrap_or_default(), width),
            _ => Kind::Plain,
        })
    }

    /// Reads when digits are grouped.
    fn grouping_option(&self, options: Option<Obj>, is_compact: bool) -> Result<Grouping> {
        let usual = if is_compact {
            Grouping::Min2
        } else {
            Grouping::Auto
        };
        let value = self.option(options, "useGrouping")?;
        if value.is_undefined() {
            return Ok(usual);
        }
        if value == Value::TRUE {
            return Ok(Grouping::Always);
        }
        if !Self::to_bool(value) {
            return Ok(Grouping::Never);
        }
        let text = self.to_str(value)?.to_string();
        match text.as_str() {
            "true" | "false" => Ok(usual),
            "min2" => Ok(Grouping::Min2),
            "auto" => Ok(Grouping::Auto),
            "always" => Ok(Grouping::Always),
            _ => Err(self.fail_option(&text, "useGrouping")),
        }
    }

    /// Makes the data of an `Intl.NumberFormat` of its arguments.
    pub(super) fn number_format(&self, tags: Value, options: Value) -> Result<NumberFormat> {
        let requested = self.read_tags(tags)?;
        let options = self.coerce_options(options)?;
        self.matcher_option(options)?;
        let system = self.checked_option(options, "numberingSystem", is_type)?;
        let (resolved, system) = self.resolve_system(&requested, system);
        let kind = self.kind_options(options)?;
        let notation = self.notation_option(options)?;
        let usual = match &kind {
            Kind::Currency(code, ..) if notation == Notation::Standard => {
                let digits = currency_digits(code);
                (digits, digits)
            }
            Kind::Percent => (0, 0),
            _ => (0, 3),
        };
        let is_compact = matches!(notation, Notation::Compact { .. });
        let digits = self.digit_options(options, usual, is_compact)?;
        let notation = self.compact_option(options, notation)?;
        let grouping = self.grouping_option(options, is_compact)?;
        let sign = self.choice(options, "signDisplay", &SIGNS, Some(SignDisplay::Auto))?;
        let options = Options {
            kind,
            notation,
            digits,
            grouping,
            sign,
        };
        Ok(NumberFormat {
            formatter: Formatter::new(&resolved.tag, &system, options.clone()),
            tag: resolved.tag.to_string(),
            system,
            options,
        })
    }

    /// Returns a value as a number of any size and precision.
    pub(super) fn to_amount(&self, value: Value) -> Result<Amount> {
        let value = self.to_primitive(value, Hint::Number)?;
        let exact = |text: &str| Decimal::parse(text).map(Amount::Finite);
        if let Some(number) = BigInt::of(value) {
            return Ok(exact(&number.number.to_text(10)).unwrap_or(Amount::Nan));
        }
        if let Some(text) = value.as_string() {
            let chars = text.chars();
            let (start, end) = crate::number::trim(chars);
            let found = exact(&chars.slice(start, end).to_text());
            if let Some(found) = found.filter(|_| crate::number::parse(chars).is_finite()) {
                return Ok(found);
            }
        }
        Ok(self.to_number(value)?.into())
    }

    /// Returns the two numbers of a range.
    pub(super) fn to_range(&self, args: &Args) -> Result<(Amount, Amount)> {
        if args.get(0).is_undefined() || args.get(1).is_undefined() {
            let message = "The start and end of the range must be given";
            return Err(self.fail(ErrorKind::Type, message));
        }
        let (start, end) = (self.to_amount(args.get(0))?, self.to_amount(args.get(1))?);
        if start == Amount::Nan || end == Amount::Nan {
            return Err(self.fail(ErrorKind::Range, "Invalid number value"));
        }
        Ok((start, end))
    }

    /// Writes a number for `toLocaleString`.
    pub(in crate::builtins) fn number_to_locale(&self, value: Value, args: &Args) -> Result {
        let format = self.number_format(args.get(0), args.get(1))?;
        let amount = self.to_amount(value)?;
        Ok(self.text(&join(&format.formatter.format(&amount))))
    }
}

/// Calls a function with the data of an `Intl.NumberFormat`.
fn with<T>(
    vm: &Vm,
    value: Value,
    name: &str,
    call: impl FnOnce(&NumberFormat, Obj) -> Result<T>,
) -> Result<T> {
    let object = vm.unwrap_intl::<NumberFormat>(value, Proto::NumberFormat, name)?;
    match object.data::<Stored<NumberFormat>>() {
        Some(stored) => call(&stored.data, object),
        None => Err(vm.fail_receiver("Intl.NumberFormat", name)),
    }
}

/// `Intl.NumberFormat()`, with or without `new`
fn construct(vm: &Vm, args: &Args) -> Result {
    let data = vm.number_format(args.get(0), args.get(1))?;
    let object = vm.new_intl(args, Proto::NumberFormat, data)?;
    vm.chain_intl(args, Proto::NumberFormat, object)
}

/// The function `format` returns.
fn format_bound(vm: &Vm, args: &Args) -> Result {
    let amount = vm.to_amount(args.get(0))?;
    with(vm, args.capture(0), "format", |data, _| {
        Ok(vm.text(&join(&data.formatter.format(&amount))))
    })
}

/// `Intl.NumberFormat.prototype.format`
fn format(vm: &Vm, args: &Args) -> Result {
    with(vm, args.this, "format", |_, object| {
        let Some(stored) = object.data::<Stored<NumberFormat>>() else {
            return Ok(Value::UNDEFINED);
        };
        if stored.bound.get().is_undefined() {
            let bound = vm.new_native(vm.key(""), 1, format_bound, vec![object.into()]);
            stored.bound.set(bound.into());
        }
        Ok(stored.bound.get())
    })
}

/// `Intl.NumberFormat.prototype.formatToParts`
fn format_to_parts(vm: &Vm, args: &Args) -> Result {
    with(vm, args.this, "formatToParts", |data, _| {
        let parts = data.formatter.format(&vm.to_amount(args.get(0))?);
        Ok(vm.part_array(&parts, false).into())
    })
}

/// Writes a range.
fn range(vm: &Vm, args: &Args, name: &str) -> Result<Vec<Part>> {
    with(vm, args.this, name, |data, _| {
        let (start, end) = vm.to_range(args)?;
        Ok(data.formatter.format_range(&start, &end))
    })
}

/// `Intl.NumberFormat.prototype.formatRange`
fn format_range(vm: &Vm, args: &Args) -> Result {
    Ok(vm.text(&join(&range(vm, args, "formatRange")?)))
}

/// `Intl.NumberFormat.prototype.formatRangeToParts`
fn format_range_to_parts(vm: &Vm, args: &Args) -> Result {
    let parts = range(vm, args, "formatRangeToParts")?;
    Ok(vm.part_array(&parts, true).into())
}

/// `Intl.NumberFormat.prototype.resolvedOptions`
fn resolved_options(vm: &Vm, args: &Args) -> Result {
    with(vm, args.this, "resolvedOptions", |data, _| {
        let (object, options) = (vm.new_object(), &data.options);
        vm.put_text(object, "locale", &data.tag);
        vm.put_text(object, "numberingSystem", &data.system);
        match &options.kind {
            Kind::Plain => vm.put_text(object, "style", "decimal"),
            Kind::Percent => vm.put_text(object, "style", "percent"),
            Kind::Currency(code, display, is_accounting) => {
                vm.put_text(object, "style", "currency");
                vm.put_text(object, "currency", code);
                let display = name_of(&CURRENCY_DISPLAYS, display);
                vm.put_text(object, "currencyDisplay", display);
                let sign = if *is_accounting {
                    "accounting"
                } else {
                    "standard"
                };
                vm.put_text(object, "currencySign", sign);
            }
            Kind::Unit(unit, width) => {
                vm.put_text(object, "style", "unit");
                vm.put_text(object, "unit", unit);
                vm.put_text(object, "unitDisplay", name_of(&WIDTHS, width));
            }
        }
        vm.put_digits(object, &options.digits);
        let grouping = match options.grouping {
            Grouping::Never => Value::FALSE,
            Grouping::Auto => vm.text("auto"),
            Grouping::Always => vm.text("always"),
            Grouping::Min2 => vm.text("min2"),
        };
        vm.put_some(object, "useGrouping", Some(grouping));
        vm.put_notation(object, options.notation);
        vm.put_text(object, "signDisplay", name_of(&SIGNS, &options.sign));
        vm.put_rounding(object, &options.digits);
        Ok(object.into())
    })
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::NumberFormat, construct);
    vm.add_methods(
        proto,
        &[
            ("resolvedOptions", 0, resolved_options),
            ("formatToParts", 1, format_to_parts),
            ("formatRange", 2, format_range),
            ("formatRangeToParts", 2, format_range_to_parts),
        ],
    );
    vm.add_getter(proto, vm.key("format"), "format", format);
}
