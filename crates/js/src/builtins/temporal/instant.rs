//! `Temporal.Instant`.

use super::super::intl::temporal_to_locale;
use super::options::{Group, Precision, date_text};
use super::{Slot, slot};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Hint, Proto, Vm};
use time::calendar::Calendar;
use time::duration::{Duration, Unit, between};
use time::instant::{TimeZone, offset_text};
use time::plain::{DateTime, check_instant};
use time::round::{Mode, round_upwards};

impl Vm {
    /// Returns the instant a value stands for.
    pub(super) fn to_instant(&self, value: Value) -> Result<i128> {
        if let Some(Slot::Instant(ns) | Slot::Zoned(ns, ..)) = slot(value) {
            return Ok(ns);
        }
        let value = self.to_primitive(value, Hint::String)?;
        let text = self.need_string(value, "instant")?.to_string();
        let parsed = self.timed(time::parse::parse_instant(&text))?;
        let (Some(date), Some(time)) = (parsed.date, parsed.time) else {
            return Err(self.fail(ErrorKind::Range, "The instant is not valid"));
        };
        let offset = parsed.offset.map_or(0, |(offset, _)| offset);
        let ns = date.at(time).nanoseconds() - i128::from(offset);
        self.timed(check_instant(ns))
    }

    /// Returns the instant a method was called on.
    fn this_instant(&self, args: &Args) -> Result<i128> {
        match slot(args.this) {
            Some(Slot::Instant(ns)) => Ok(ns),
            _ => Err(self.fail(ErrorKind::Type, "this is not a Temporal.Instant")),
        }
    }

    /// Makes a `Temporal.Instant`.
    pub(in crate::builtins) fn new_instant(&self, ns: i128) -> Value {
        self.new_temporal(Slot::Instant(ns))
    }

    /// Returns a big integer as an instant.
    pub(super) fn big_instant(&self, value: Value) -> Result<i128> {
        let number = self.to_bigint(value)?;
        let ns = number.to_i128().unwrap_or(i128::MAX);
        self.timed(check_instant(ns.max(i128::MIN + 1)))
    }

    /// Reads the options of `round` for something with nanoseconds. Returns the
    /// nanoseconds to round to and how. `day` tells whether days are allowed.
    pub(super) fn round_options(
        &self,
        value: Value,
        whole_day: bool,
        day: bool,
    ) -> Result<(i64, Mode, Unit)> {
        let options = self.options_or(value, "smallestUnit")?;
        let step = self.step_option(options)?;
        let mode = self.mode_option(options, Mode::HalfExpand)?;
        let smallest = self.unit_option(options, "smallestUnit")?;
        let unit = match smallest {
            super::options::UnitOption::Is(Unit::Day) if day => Some(Unit::Day),
            other => self.check_unit(other, Group::Time)?,
        };
        let Some(unit) = unit else {
            let message = "The option smallestUnit is missing";
            return Err(self.fail(ErrorKind::Range, message));
        };
        let size = unit.nanoseconds() as i64;
        if unit == Unit::Day {
            self.check_step(step, 1, true)?;
        } else if whole_day {
            self.check_step(step, 86_400_000_000_000 / size, true)?;
        } else if let Some(limit) = unit.limit() {
            self.check_step(step, limit, false)?;
        }
        Ok((step * size, mode, unit))
    }
}

/// Writes an instant as clocks in a time zone show it, or in universal time.
pub(super) fn instant_text(ns: i128, zone: Option<&TimeZone>, precision: &Precision) -> String {
    let (local, suffix) = match zone {
        Some(zone) => {
            let offset =
                time::round::round(zone.offset_at(ns).into(), 60_000_000_000, Mode::HalfExpand);
            let minutes = (offset / 60_000_000_000) as i32;
            (zone.local(ns), offset_text(minutes))
        }
        None => (DateTime::from_nanoseconds(ns), "Z".to_owned()),
    };
    let time = precision.write(local.time);
    format!("{}T{time}{suffix}", date_text(local.date))
}

/// `new Temporal.Instant()`
fn construct(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.Instant")?;
    let ns = vm.big_instant(args.get(0))?;
    vm.new_temporal_for(args, Slot::Instant(ns))
}

/// `Temporal.Instant.from`
fn from(vm: &Vm, args: &Args) -> Result {
    vm.to_instant(args.get(0)).map(|ns| vm.new_instant(ns))
}

/// `Temporal.Instant.fromEpochMilliseconds`
fn from_ms(vm: &Vm, args: &Args) -> Result {
    let number = vm.to_number(args.get(0))?;
    if number.fract() != 0.0 || !number.is_finite() {
        let message = "The number of milliseconds must be an integer";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    let ns = (number as i128).saturating_mul(1_000_000);
    let ns = vm.timed(check_instant(ns.max(i128::MIN + 1)))?;
    Ok(vm.new_instant(ns))
}

/// `Temporal.Instant.fromEpochNanoseconds`
fn from_ns(vm: &Vm, args: &Args) -> Result {
    let ns = vm.big_instant(args.get(0))?;
    Ok(vm.new_instant(ns))
}

/// `Temporal.Instant.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let one = vm.to_instant(args.get(0))?;
    let two = vm.to_instant(args.get(1))?;
    Ok(Value::int(one.cmp(&two) as i32))
}

/// Adds a duration to an instant.
fn move_by(vm: &Vm, args: &Args, change: fn(&Duration) -> Duration) -> Result {
    let ns = vm.this_instant(args)?;
    let duration = change(&vm.to_duration(args.get(0))?);
    if duration.largest().is_date() {
        let message = "Days and larger units cannot be added to an instant";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    let ns = vm.timed(check_instant(ns + duration.time()))?;
    Ok(vm.new_instant(ns))
}

/// `Temporal.Instant.prototype.add`
fn add(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, |duration| *duration)
}

/// `Temporal.Instant.prototype.subtract`
fn subtract(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, Duration::negated)
}

/// Returns the difference to another instant.
fn difference(vm: &Vm, args: &Args, is_since: bool) -> Result {
    let ns = vm.this_instant(args)?;
    let other = vm.to_instant(args.get(0))?;
    let units = [Unit::Nanosecond, Unit::Second];
    let rounding = vm.difference_options(args.get(1), is_since, Group::Time, &[], units)?;
    let duration = vm.timed(between(ns, other, &rounding))?;
    Ok(vm.new_duration(if is_since {
        duration.negated()
    } else {
        duration
    }))
}

/// `Temporal.Instant.prototype.until`
fn until(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, false)
}

/// `Temporal.Instant.prototype.since`
fn since(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, true)
}

/// `Temporal.Instant.prototype.round`
fn round(vm: &Vm, args: &Args) -> Result {
    let ns = vm.this_instant(args)?;
    let (step, mode, _) = vm.round_options(args.get(0), true, false)?;
    let ns = vm.timed(check_instant(round_upwards(ns, step.into(), mode)))?;
    Ok(vm.new_instant(ns))
}

/// `Temporal.Instant.prototype.equals`
fn equals(vm: &Vm, args: &Args) -> Result {
    let ns = vm.this_instant(args)?;
    Ok((ns == vm.to_instant(args.get(0))?).into())
}

/// `Temporal.Instant.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let ns = vm.this_instant(args)?;
    let options = vm.to_options(args.get(0))?;
    let digits = vm.digits_option(options)?;
    let mode = vm.mode_option(options, Mode::Trunc)?;
    let smallest = vm.unit_option(options, "smallestUnit")?;
    let zone = vm.option(options, "timeZone")?;
    let precision = vm.precision(smallest, digits, true)?;
    let zone = if zone.is_undefined() {
        None
    } else {
        Some(vm.to_zone(zone)?)
    };
    let ns = vm.timed(check_instant(round_upwards(
        ns,
        precision.step.into(),
        mode,
    )))?;
    Ok(vm.text(&instant_text(ns, zone.as_ref(), &precision)))
}

/// `Temporal.Instant.prototype.toJSON`
fn to_json(vm: &Vm, args: &Args) -> Result {
    let ns = vm.this_instant(args)?;
    Ok(vm.text(&instant_text(ns, None, &Precision::ALL)))
}

/// `Temporal.Instant.prototype.toZonedDateTimeISO`
fn to_zoned(vm: &Vm, args: &Args) -> Result {
    let ns = vm.this_instant(args)?;
    let zone = vm.to_zone(args.get(0))?;
    Ok(vm.new_temporal(Slot::Zoned(ns, zone, Calendar::Iso)))
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (class, proto) = vm.add_temporal_class(space, Proto::Instant, 1, construct);
    vm.add_methods(
        class,
        &[
            ("compare", 2, compare),
            ("from", 1, from),
            ("fromEpochMilliseconds", 1, from_ms),
            ("fromEpochNanoseconds", 1, from_ns),
        ],
    );
    let getters: &super::Getters = &[
        ("epochMilliseconds", |vm, args| {
            let ns = vm.this_instant(args)?;
            Ok(Value::number(ns.div_euclid(1_000_000) as f64))
        }),
        ("epochNanoseconds", |vm, args| {
            Ok(vm.big(vm.this_instant(args)?))
        }),
    ];
    vm.add_getters(proto, getters, None);
    vm.add_methods(
        proto,
        &[
            ("add", 1, add),
            ("equals", 1, equals),
            ("round", 1, round),
            ("since", 1, since),
            ("subtract", 1, subtract),
            ("toJSON", 0, to_json),
            ("toLocaleString", 0, temporal_to_locale),
            ("toString", 0, to_string),
            ("toZonedDateTimeISO", 1, to_zoned),
            ("until", 1, until),
        ],
    );
}
