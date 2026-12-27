//! `Temporal.Duration`.

use super::super::intl::duration_to_locale;
use super::options::{Group, Precision, UnitOption};
use super::{Getters, Slot, slot};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use time::duration::{Duration, Exact, Rounding, Unit, compare as compare_durations};
use time::plain::Fault;
use time::round::{Mode, round as round_number};

impl Vm {
    /// Returns a number that must be an integer.
    fn integral(&self, value: Value) -> Result<f64> {
        let number = self.to_number(value)?;
        if number.fract() != 0.0 || !number.is_finite() {
            let message = "The parts of a duration must be integers";
            return Err(self.fail(ErrorKind::Range, message));
        }
        Ok(number + 0.0)
    }

    /// Returns the duration a value stands for.
    pub(in crate::builtins) fn to_duration(&self, value: Value) -> Result<Duration> {
        if let Some(Slot::Duration(duration)) = slot(value) {
            return Ok(duration);
        }
        if let Some(object) = value.as_object() {
            return self.read_duration(object, Duration::default());
        }
        let text = self.need_string(value, "duration")?.to_string();
        let parts = self.timed(time::parse::parse_duration(&text))?;
        self.timed(Duration(parts).check())
    }

    /// Changes the parts of a duration an object names.
    fn read_duration(&self, object: Obj, mut duration: Duration) -> Result<Duration> {
        let units = [
            Unit::Day,
            Unit::Hour,
            Unit::Microsecond,
            Unit::Millisecond,
            Unit::Minute,
            Unit::Month,
            Unit::Nanosecond,
            Unit::Second,
            Unit::Week,
            Unit::Year,
        ];
        let mut is_empty = true;
        for unit in units {
            let value = self.get(object, self.key(&format!("{}s", unit.name())))?;
            if !value.is_undefined() {
                duration.0[unit as usize] = self.integral(value)?;
                is_empty = false;
            }
        }
        if is_empty {
            let message = "The object has none of the parts of a duration";
            return Err(self.fail(ErrorKind::Type, message));
        }
        self.timed(duration.check())
    }

    /// Makes a `Temporal.Duration`.
    pub(super) fn new_duration(&self, duration: Duration) -> Value {
        self.new_temporal(Slot::Duration(duration))
    }

    /// Returns the duration a method was called on.
    fn this_duration(&self, args: &Args) -> Result<Duration> {
        match slot(args.this) {
            Some(Slot::Duration(duration)) => Ok(duration),
            _ => Err(self.fail(ErrorKind::Type, "this is not a Temporal.Duration")),
        }
    }
}

/// `new Temporal.Duration()`
fn construct(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.Duration")?;
    let mut parts = [0.0; 10];
    for (at, part) in parts.iter_mut().enumerate() {
        if !args.get(at).is_undefined() {
            *part = vm.integral(args.get(at))?;
        }
    }
    let duration = vm.timed(Duration(parts).check())?;
    vm.new_temporal_for(args, Slot::Duration(duration))
}

/// `Temporal.Duration.from`
fn from(vm: &Vm, args: &Args) -> Result {
    vm.to_duration(args.get(0))
        .map(|duration| vm.new_duration(duration))
}

/// `Temporal.Duration.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let one = vm.to_duration(args.get(0))?;
    let two = vm.to_duration(args.get(1))?;
    let options = vm.to_options(args.get(2))?;
    let origin = vm.origin_option(options)?;
    if one == two {
        return Ok(Value::ZERO);
    }
    let order = vm.timed(compare_durations(&one, &two, origin.as_ref()))?;
    Ok(Value::int(order as i32))
}

/// `Temporal.Duration.prototype.with`
fn with(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    let Some(object) = args.get(0).as_object() else {
        let message = "The parts to change must be an object";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let changed = vm.read_duration(object, duration)?;
    Ok(vm.new_duration(changed))
}

/// `Temporal.Duration.prototype.negated`
fn negated(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    Ok(vm.new_duration(duration.negated()))
}

/// `Temporal.Duration.prototype.abs`
fn abs(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    Ok(vm.new_duration(Duration(duration.0.map(f64::abs))))
}

/// `Temporal.Duration.prototype.add`
fn add(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    let other = vm.to_duration(args.get(0))?;
    let sum = vm.timed(duration.plus(&other))?;
    Ok(vm.new_duration(sum))
}

/// `Temporal.Duration.prototype.subtract`
fn subtract(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    let other = vm.to_duration(args.get(0))?;
    let sum = vm.timed(duration.plus(&other.negated()))?;
    Ok(vm.new_duration(sum))
}

/// `Temporal.Duration.prototype.round`
fn round(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    let options = vm.options_or(args.get(0), "smallestUnit")?;
    let largest = vm.unit_option(options, "largestUnit")?;
    let origin = vm.origin_option(options)?;
    let step = vm.step_option(options)?;
    let mode = vm.mode_option(options, Mode::HalfExpand)?;
    let smallest = vm.unit_option(options, "smallestUnit")?;
    let smallest = vm.check_unit(smallest, Group::Both)?;
    if largest == UnitOption::Missing && smallest.is_none() {
        let message = "smallestUnit or largestUnit is needed";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    let smallest = smallest.unwrap_or(Unit::Nanosecond);
    let largest = match largest {
        UnitOption::Is(unit) => unit,
        _ => duration.largest().min(smallest),
    };
    if largest > smallest {
        let message = "largestUnit is smaller than smallestUnit";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    if let Some(limit) = smallest.limit() {
        vm.check_step(step, limit, false)?;
    }
    if step > 1 && smallest.is_date() && largest != smallest {
        let message = "roundingIncrement needs largestUnit and smallestUnit to be the same";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    let rounding = Rounding {
        largest,
        smallest,
        step,
        mode,
    };
    let rounded = vm.timed(duration.round(&rounding, origin.as_ref()))?;
    Ok(vm.new_duration(rounded))
}

/// `Temporal.Duration.prototype.total`
fn total(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    let options = vm.options_or(args.get(0), "unit")?;
    let origin = vm.origin_option(options)?;
    let unit = vm.unit_option(options, "unit")?;
    let unit = vm.check_unit(unit, Group::Both)?;
    let unit = unit.ok_or_else(|| vm.fail(ErrorKind::Range, "The option unit is missing"))?;
    let total = vm.timed(duration.total(unit, origin.as_ref()))?;
    Ok(Value::number(total))
}

/// `Temporal.Duration.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    let options = vm.to_options(args.get(0))?;
    let digits = vm.digits_option(options)?;
    let mode = vm.mode_option(options, Mode::Trunc)?;
    let smallest = vm.unit_option(options, "smallestUnit")?;
    let precision = vm.precision(smallest, digits, false)?;
    let rounded = vm.timed(at_precision(&duration, &precision, mode))?;
    Ok(vm.text(&rounded.text(precision.digits)))
}

/// Rounds a duration to be written.
fn at_precision(
    duration: &Duration,
    precision: &Precision,
    mode: Mode,
) -> std::result::Result<Duration, Fault> {
    if precision.step == 1 {
        return Ok(*duration);
    }
    let mut exact: Exact = duration.exact();
    exact.time = round_number(exact.time, precision.step.into(), mode);
    exact.spread(duration.largest().min(Unit::Second))
}

/// `Temporal.Duration.prototype.toJSON`
fn to_json(vm: &Vm, args: &Args) -> Result {
    let duration = vm.this_duration(args)?;
    Ok(vm.text(&duration.to_string()))
}

/// `Temporal.Duration.prototype.toLocaleString`
fn to_locale_string(vm: &Vm, args: &Args) -> Result {
    duration_to_locale(vm, args, &vm.this_duration(args)?)
}

/// Returns a part of the duration a getter was called on.
fn part<const UNIT: usize>(vm: &Vm, args: &Args) -> Result {
    Ok(Value::number(vm.this_duration(args)?.0[UNIT]))
}

/// The getters.
const GETTERS: &Getters = &[
    ("years", part::<0>),
    ("months", part::<1>),
    ("weeks", part::<2>),
    ("days", part::<3>),
    ("hours", part::<4>),
    ("minutes", part::<5>),
    ("seconds", part::<6>),
    ("milliseconds", part::<7>),
    ("microseconds", part::<8>),
    ("nanoseconds", part::<9>),
    ("sign", |vm, args| {
        Ok(Value::int(vm.this_duration(args)?.sign() as i32))
    }),
    ("blank", |vm, args| {
        Ok((vm.this_duration(args)?.sign() == 0).into())
    }),
];

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (class, proto) = vm.add_temporal_class(space, Proto::Duration, 0, construct);
    vm.add_methods(class, &[("compare", 2, compare), ("from", 1, from)]);
    vm.add_getters(proto, GETTERS, None);
    vm.add_methods(
        proto,
        &[
            ("abs", 0, abs),
            ("add", 1, add),
            ("negated", 0, negated),
            ("round", 1, round),
            ("subtract", 1, subtract),
            ("toJSON", 0, to_json),
            ("toLocaleString", 0, to_locale_string),
            ("toString", 0, to_string),
            ("total", 1, total),
            ("with", 1, with),
        ],
    );
}
