//! `Intl.DurationFormat`.

use super::{is_type, number::name_of};
use crate::object::Obj;
use crate::shape::Attributes;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use ::locale::Tag;
use ::locale::decimal::Decimal;
use ::locale::number::{
    Amount, Digits, Formatter, Grouping, Kind, Notation, Options, SignDisplay, Width, symbol,
};
use ::locale::part::Part;
use ::locale::words::ListFormatter;
use time::duration::{Duration, Unit};
use time::round::Mode;

/// How a unit is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// With its name.
    Named(Width),
    /// As a number between colons.
    Numeric,
    /// As a number with two digits.
    TwoDigits,
    /// As digits after the point of the unit before it.
    Fraction,
}

/// The styles of units with their names. The first three are for all units, the
/// fourth is for units smaller than a day, and the last for some of these.
const STYLES: [(&str, Style); 5] = [
    ("long", Style::Named(Width::Long)),
    ("short", Style::Named(Width::Short)),
    ("narrow", Style::Named(Width::Narrow)),
    ("numeric", Style::Numeric),
    ("2-digit", Style::TwoDigits),
];

/// The styles of a whole duration, with the names units have.
const BASES: [(&str, Option<Width>); 4] = [
    ("long", Some(Width::Long)),
    ("short", Some(Width::Short)),
    ("narrow", Some(Width::Narrow)),
    ("digital", None),
];

/// The data of an `Intl.DurationFormat`.
pub(super) struct DurationFormat {
    /// The language.
    tag: Tag,
    /// The numbering system.
    system: String,
    /// The names of units, or nothing for the look of a digital clock.
    base: Option<Width>,
    /// How each unit is written, and whether it is even if there are none.
    units: [(Style, bool); 10],
    /// The number of digits after the point.
    digits: Option<usize>,
}

/// A written unit.
struct Item {
    /// The name of the unit.
    unit: &'static str,
    /// Its parts.
    parts: Vec<Part>,
}

/// Returns the seconds or smaller units of a duration with all that is smaller
/// after the point.
fn with_fraction(duration: &Duration, unit: Unit) -> Decimal {
    let size = unit.nanoseconds();
    let parts = Unit::ALL.iter().map(|(_, unit)| *unit);
    let total: i128 = parts
        .filter(|own| *own >= unit)
        .map(|own| duration.0[own as usize] as i128 * own.nanoseconds())
        .sum();
    let places = size.ilog10() as usize;
    let sign = if total < 0 { "-" } else { "" };
    let (whole, rest) = (total.abs() / size, total.abs() % size);
    Decimal::parse(&format!("{sign}{whole}.{rest:0places$}")).unwrap_or_default()
}

impl DurationFormat {
    /// Writes an amount of a unit.
    fn amount(&self, unit: Unit, amount: Decimal, has_fraction: bool, has_sign: bool) -> Vec<Part> {
        let (style, _) = self.units[unit as usize];
        let mut digits = Digits::default();
        if style == Style::TwoDigits {
            digits.whole = 2;
        }
        if has_fraction {
            digits.fraction = Some((self.digits.unwrap_or(0), self.digits.unwrap_or(9)));
            digits.mode = Mode::Trunc;
        }
        let (kind, grouping) = match style {
            Style::Named(width) => (Kind::Unit(unit.name().into(), width), Grouping::Auto),
            _ => (Kind::Plain, Grouping::Never),
        };
        let sign = if has_sign {
            SignDisplay::Auto
        } else {
            SignDisplay::Never
        };
        let options = Options {
            kind,
            notation: Notation::Standard,
            digits,
            grouping,
            sign,
        };
        Formatter::new(&self.tag, &self.system, options).format(&Amount::Finite(amount))
    }

    /// Writes the units of a duration. Those between colons are together.
    fn groups(&self, duration: &Duration) -> Vec<Vec<Item>> {
        let mut groups: Vec<Vec<Item>> = Vec::new();
        let (mut is_clock, mut has_sign) = (false, true);
        let below = |unit: Unit| {
            duration.0[unit as usize + 1..]
                .iter()
                .any(|own| *own != 0.0)
        };
        for (name, unit) in Unit::ALL {
            let (style, is_always) = self.units[unit as usize];
            if style == Style::Fraction {
                break;
            }
            let next = self.units.get(unit as usize + 1);
            let has_fraction = next.is_some_and(|(style, _)| *style == Style::Fraction);
            let mut amount = if has_fraction {
                with_fraction(duration, unit)
            } else {
                Decimal::from_f64(duration.0[unit as usize])
            };
            let needs_minutes = unit == Unit::Minute
                && is_clock
                && (self.units[Unit::Second as usize].1 || below(unit));
            if amount.is_zero() && !is_always && !needs_minutes {
                continue;
            }
            if has_sign && amount.is_zero() {
                amount.is_negative = duration.sign() < 0;
            }
            let parts = self.amount(unit, amount, has_fraction, has_sign);
            has_sign = false;
            let item = Item { unit: name, parts };
            match groups.last_mut() {
                Some(group) if is_clock => group.push(item),
                _ => groups.push(vec![item]),
            }
            is_clock |= matches!(style, Style::Numeric | Style::TwoDigits);
        }
        groups
    }

    /// Writes a duration, each part with the unit it belongs to.
    fn format(&self, duration: &Duration) -> Vec<(Part, Option<&'static str>)> {
        let separator = symbol(&self.tag, &self.system, "time");
        let separator = separator.unwrap_or_else(|| ":".into());
        let groups = self.groups(duration).into_iter().map(|group| {
            let mut parts = Vec::new();
            for (at, item) in group.into_iter().enumerate() {
                if at > 0 {
                    parts.push((Part::new("literal", separator.as_str()), None));
                }
                parts.extend(item.parts.into_iter().map(|part| (part, Some(item.unit))));
            }
            parts
        });
        let mut groups: Vec<Vec<_>> = groups.collect();
        let texts = groups.iter().map(|parts| {
            let text: String = parts.iter().map(|(part, _)| part.text.as_str()).collect();
            vec![Part::new("element", text)]
        });
        let list = ListFormatter::new(&self.tag, "unit", self.base.unwrap_or(Width::Short));
        let list = list.format(texts.collect());
        let mut groups = groups.drain(..);
        let mut parts = Vec::new();
        for part in list {
            if part.kind == "element" {
                parts.extend(groups.next().unwrap_or_default());
            } else {
                parts.push((part, None));
            }
        }
        parts
    }
}

impl Vm {
    /// Reads how a unit is written, after the style of the unit before it.
    fn unit_options(
        &self,
        options: Option<Obj>,
        (unit, base): (Unit, Option<Width>),
        before: Option<Style>,
    ) -> Result<(Style, bool)> {
        let name = format!("{}s", unit.name());
        let is_clock = matches!(unit, Unit::Hour | Unit::Minute | Unit::Second);
        let is_after_minute = matches!(unit, Unit::Minute | Unit::Second);
        let count = match unit {
            Unit::Hour | Unit::Minute | Unit::Second => 5,
            Unit::Millisecond | Unit::Microsecond | Unit::Nanosecond => 4,
            _ => 3,
        };
        let known = STYLES[..count]
            .iter()
            .map(|(name, style)| (*name, Some(*style)));
        let known: Vec<_> = known.collect();
        let own = self.choice(options, &name, &known, Some(None))?;
        let follows = before.is_some_and(|before| !matches!(before, Style::Named(_)));
        let (mut style, mut is_always) = match (own, base) {
            (Some(own), _) => (own, true),
            (None, None) if count > 3 => (Style::Numeric, is_clock),
            (None, None) => (Style::Named(Width::Short), false),
            (None, Some(_)) if follows => (Style::Numeric, is_after_minute),
            (None, Some(width)) => (Style::Named(width), false),
        };
        if style == Style::Numeric && count == 4 {
            (style, is_always) = (Style::Fraction, false);
        }
        let displays = [("auto", false), ("always", true)];
        let is_always = self.choice(
            options,
            &format!("{name}Display"),
            &displays,
            Some(is_always),
        )?;
        let is_wrong = match before {
            _ if style == Style::Fraction && is_always => true,
            Some(Style::Fraction) => style != Style::Fraction,
            Some(Style::Numeric | Style::TwoDigits) => matches!(style, Style::Named(_)),
            _ => false,
        };
        if is_wrong {
            let message = format!("The style of {name} does not fit the other options");
            return Err(self.fail(ErrorKind::Range, &message));
        }
        if is_after_minute && matches!(before, Some(Style::Numeric | Style::TwoDigits)) {
            style = Style::TwoDigits;
        }
        Ok((style, is_always))
    }

    /// Makes the data of an `Intl.DurationFormat` of its arguments.
    fn duration_format(&self, tags: Value, options: Value) -> Result<DurationFormat> {
        let requested = self.read_tags(tags)?;
        let options = self.to_options(options)?;
        self.matcher_option(options)?;
        let system = self.checked_option(options, "numberingSystem", is_type)?;
        let (resolved, system) = self.resolve_system(&requested, system);
        let base = self.choice(options, "style", &BASES, Some(Some(Width::Short)))?;
        let mut units = [(Style::Numeric, false); 10];
        let mut before = None;
        for (_, unit) in Unit::ALL {
            let own = self.unit_options(options, (unit, base), before)?;
            units[unit as usize] = own;
            if !unit.is_date() {
                before = Some(own.0);
            }
        }
        let digits = self.option(options, "fractionalDigits")?;
        let digits = self.number_in(digits, "fractionalDigits", 0.0, 9.0)?;
        Ok(DurationFormat {
            tag: resolved.tag,
            system,
            base,
            units,
            digits,
        })
    }
}

/// `Temporal.Duration.prototype.toLocaleString`
pub(in crate::builtins) fn duration_to_locale(vm: &Vm, args: &Args, duration: &Duration) -> Result {
    let data = vm.duration_format(args.get(0), args.get(1))?;
    Ok(text(vm, &data, duration))
}

/// Writes a duration as text.
fn text(vm: &Vm, data: &DurationFormat, duration: &Duration) -> Value {
    let parts = data.format(duration);
    let text: String = parts.iter().map(|(part, _)| part.text.as_str()).collect();
    vm.text(&text)
}

/// `new Intl.DurationFormat()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Intl.DurationFormat"));
    }
    let data = vm.duration_format(args.get(0), args.get(1))?;
    vm.new_intl(args, Proto::DurationFormat, data)
        .map(Into::into)
}

/// `Intl.DurationFormat.prototype.format`
fn format(vm: &Vm, args: &Args) -> Result {
    vm.with_intl(args, Proto::DurationFormat, "format", |data| {
        let duration = vm.to_duration(args.get(0))?;
        Ok(text(vm, data, &duration))
    })
}

/// `Intl.DurationFormat.prototype.formatToParts`
fn format_to_parts(vm: &Vm, args: &Args) -> Result {
    let name = "formatToParts";
    vm.with_intl(
        args,
        Proto::DurationFormat,
        name,
        |data: &DurationFormat| {
            let duration = vm.to_duration(args.get(0))?;
            let array = vm.new_array(&[]);
            for (part, unit) in data.format(&duration) {
                let object = vm.new_object();
                vm.put_text(object, "type", part.kind);
                vm.put_text(object, "value", &part.text);
                vm.put_some(object, "unit", unit.map(|unit| vm.text(unit)));
                vm.push(array, object.into());
            }
            Ok(array.into())
        },
    )
}

/// `Intl.DurationFormat.prototype.resolvedOptions`
fn resolved_options(vm: &Vm, args: &Args) -> Result {
    let name = "resolvedOptions";
    vm.with_intl(
        args,
        Proto::DurationFormat,
        name,
        |data: &DurationFormat| {
            let object = vm.new_object();
            vm.put_text(object, "locale", &data.tag.to_string());
            vm.put_text(object, "numberingSystem", &data.system);
            vm.put_text(object, "style", name_of(&BASES, &data.base));
            for (name, unit) in Unit::ALL {
                let (style, is_always) = data.units[unit as usize];
                let style = if style == Style::Fraction {
                    Style::Numeric
                } else {
                    style
                };
                vm.put_text(object, &format!("{name}s"), name_of(&STYLES, &style));
                let display = if is_always { "always" } else { "auto" };
                vm.put_text(object, &format!("{name}sDisplay"), display);
            }
            if let Some(digits) = data.digits {
                let key = vm.key("fractionalDigits");
                vm.put(object, key, Value::int(digits as i32), Attributes::ALL);
            }
            Ok(object.into())
        },
    )
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::DurationFormat, construct);
    vm.add_methods(
        proto,
        &[
            ("resolvedOptions", 0, resolved_options),
            ("format", 1, format),
            ("formatToParts", 1, format_to_parts),
        ],
    );
}
