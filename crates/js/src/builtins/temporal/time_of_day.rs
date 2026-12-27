//! `Temporal.PlainTime`.

use super::super::intl::temporal_to_locale;
use super::fields::Wanted;
use super::options::{Group, Precision};
use super::{Slot, slot, time_getters};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use time::calendar::Calendar;
use time::duration::{Duration, Rounding, Unit, between};
use time::plain::{Overflow, Time};
use time::round::{Mode, round_upwards};

impl Vm {
    /// Returns the time a value stands for.
    pub(super) fn to_time(&self, value: Value, options: Value) -> Result<Time> {
        let known = match slot(value) {
            Some(Slot::Time(time)) => Some(time),
            Some(Slot::DateTime(local, _)) => Some(local.time),
            Some(Slot::Zoned(ns, zone, _)) => Some(zone.local(ns).time),
            _ => None,
        };
        if let Some(time) = known {
            self.overflow_of(options)?;
            return Ok(time);
        }
        if let Some(object) = value.as_object() {
            let fields = self.read_fields(object, Calendar::Iso, Wanted::TIME, true)?;
            let overflow = self.overflow_of(options)?;
            return self.timed(Time::regulate(fields.time(), overflow));
        }
        let text = self.need_string(value, "time")?.to_string();
        let parsed = self.timed(time::parse::parse_time(&text))?;
        self.overflow_of(options)?;
        Ok(parsed.time.unwrap_or_default())
    }

    /// Returns the time a value stands for, or midnight if there is none.
    pub(super) fn to_time_or_midnight(&self, value: Value) -> Result<Time> {
        if value.is_undefined() {
            return Ok(Time::default());
        }
        self.to_time(value, Value::UNDEFINED)
    }

    /// Reads arguments as the parts of a time.
    pub(super) fn time_arguments(&self, args: &Args, from: usize) -> Result<Time> {
        let mut parts = [0.0; 6];
        for (at, part) in parts.iter_mut().enumerate() {
            *part = self.whole_or(args, from + at, 0.0)?;
        }
        self.timed(Time::regulate(parts, Overflow::Reject))
    }

    /// Makes a `Temporal.PlainTime`.
    pub(super) fn new_time(&self, time: Time) -> Value {
        self.new_temporal(Slot::Time(time))
    }
}

/// Returns the time a method was called on.
fn this_time(vm: &Vm, args: &Args) -> Result<Time> {
    match slot(args.this) {
        Some(Slot::Time(time)) => Ok(time),
        _ => Err(vm.fail(ErrorKind::Type, "this is not a Temporal.PlainTime")),
    }
}

/// `new Temporal.PlainTime()`
fn construct(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.PlainTime")?;
    let time = vm.time_arguments(args, 0)?;
    vm.new_temporal_for(args, Slot::Time(time))
}

/// `Temporal.PlainTime.from`
fn from(vm: &Vm, args: &Args) -> Result {
    vm.to_time(args.get(0), args.get(1))
        .map(|time| vm.new_time(time))
}

/// `Temporal.PlainTime.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let one = vm.to_time(args.get(0), Value::UNDEFINED)?;
    let two = vm.to_time(args.get(1), Value::UNDEFINED)?;
    Ok(Value::int(one.cmp(&two) as i32))
}

/// Adds nanoseconds to a time.
fn moved(vm: &Vm, time: Time, ns: i128) -> Value {
    vm.new_time(Time::balance(i128::from(time.nanoseconds()) + ns).1)
}

/// `Temporal.PlainTime.prototype.add`
fn add(vm: &Vm, args: &Args) -> Result {
    let time = this_time(vm, args)?;
    let duration = vm.to_duration(args.get(0))?;
    Ok(moved(vm, time, duration.time()))
}

/// `Temporal.PlainTime.prototype.subtract`
fn subtract(vm: &Vm, args: &Args) -> Result {
    let time = this_time(vm, args)?;
    let duration = vm.to_duration(args.get(0))?;
    Ok(moved(vm, time, -duration.time()))
}

/// `Temporal.PlainTime.prototype.with`
fn with(vm: &Vm, args: &Args) -> Result {
    let time = this_time(vm, args)?;
    let object = vm.partial_object(args.get(0))?;
    let fields = vm.read_fields(object, Calendar::Iso, Wanted::TIME, true)?;
    let overflow = vm.overflow_of(args.get(1))?;
    let mut parts = time.parts().map(f64::from);
    for (part, new) in parts.iter_mut().zip(fields.time) {
        *part = new.unwrap_or(*part);
    }
    let time = vm.timed(Time::regulate(parts, overflow))?;
    Ok(vm.new_time(time))
}

/// Returns the difference to another time.
fn difference(vm: &Vm, args: &Args, is_since: bool) -> Result {
    let time = this_time(vm, args)?;
    let other = vm.to_time(args.get(0), Value::UNDEFINED)?;
    let units = [Unit::Nanosecond, Unit::Hour];
    let rounding: Rounding =
        vm.difference_options(args.get(1), is_since, Group::Time, &[], units)?;
    let (from, to) = (time.nanoseconds().into(), other.nanoseconds().into());
    let duration: Duration = vm.timed(between(from, to, &rounding))?;
    Ok(vm.new_duration(if is_since {
        duration.negated()
    } else {
        duration
    }))
}

/// `Temporal.PlainTime.prototype.until`
fn until(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, false)
}

/// `Temporal.PlainTime.prototype.since`
fn since(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, true)
}

/// `Temporal.PlainTime.prototype.round`
fn round(vm: &Vm, args: &Args) -> Result {
    let time = this_time(vm, args)?;
    let (step, mode, _) = vm.round_options(args.get(0), false, false)?;
    let ns = round_upwards(time.nanoseconds().into(), step.into(), mode);
    Ok(vm.new_time(Time::balance(ns).1))
}

/// `Temporal.PlainTime.prototype.equals`
fn equals(vm: &Vm, args: &Args) -> Result {
    let time = this_time(vm, args)?;
    let other = vm.to_time(args.get(0), Value::UNDEFINED)?;
    Ok((time == other).into())
}

/// `Temporal.PlainTime.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let time = this_time(vm, args)?;
    let options = vm.to_options(args.get(0))?;
    let digits = vm.digits_option(options)?;
    let mode = vm.mode_option(options, Mode::Trunc)?;
    let smallest = vm.unit_option(options, "smallestUnit")?;
    let precision = vm.precision(smallest, digits, true)?;
    let ns = round_upwards(time.nanoseconds().into(), precision.step.into(), mode);
    Ok(vm.text(&precision.write(Time::balance(ns).1)))
}

/// `Temporal.PlainTime.prototype.toJSON`
fn to_json(vm: &Vm, args: &Args) -> Result {
    let time = this_time(vm, args)?;
    Ok(vm.text(&Precision::ALL.write(time)))
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (class, proto) = vm.add_temporal_class(space, Proto::PlainTime, 0, construct);
    vm.add_methods(class, &[("compare", 2, compare), ("from", 1, from)]);
    vm.add_getters(proto, time_getters!(this_time), None);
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
            ("until", 1, until),
            ("with", 1, with),
        ],
    );
}
