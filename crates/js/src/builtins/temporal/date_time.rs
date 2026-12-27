//! `Temporal.PlainDateTime`.

use super::super::intl::temporal_to_locale;
use super::fields::{Fields, Wanted};
use super::options::{Group, Precision, Shows, calendar_text, date_text};
use super::{Slot, date_getters, slot, time_getters};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use time::calendar::Calendar;
use time::duration::{Duration, Origin, Unit};
use time::plain::{Date, DateTime, Time};
use time::round::{Mode, round_upwards};

impl Vm {
    /// Returns the date and time a value stands for.
    fn to_date_time(&self, value: Value, options: Value) -> Result<(DateTime, Calendar)> {
        let known = match slot(value) {
            Some(Slot::Date(date, calendar)) => Some((date.at(Time::default()), calendar)),
            Some(Slot::DateTime(local, calendar)) => Some((local, calendar)),
            Some(Slot::Zoned(ns, zone, calendar)) => Some((zone.local(ns), calendar)),
            _ => None,
        };
        if let Some((local, calendar)) = known {
            self.overflow_of(options)?;
            return Ok((self.timed(local.check())?, calendar));
        }
        if let Some(object) = value.as_object() {
            let calendar = self.calendar_of(object)?;
            let wanted = Wanted {
                time: true,
                ..Wanted::DATE
            };
            let mut fields = self.read_fields(object, calendar, wanted, false)?;
            let overflow = self.overflow_of(options)?;
            let local = self.date_time_from(&mut fields, calendar, overflow)?;
            return Ok((self.timed(local.check())?, calendar));
        }
        let text = self.need_string(value, "date and time")?.to_string();
        let parsed = self.timed(time::parse::parse_plain(&text))?;
        let calendar = self.parsed_calendar(&parsed)?;
        self.overflow_of(options)?;
        let date = parsed
            .date
            .ok_or_else(|| self.fail(ErrorKind::Range, "The text has no date"))?;
        let local = date.at(parsed.time.unwrap_or_default());
        Ok((self.timed(local.check())?, calendar))
    }
}

/// Returns the date and time a method was called on.
fn this(vm: &Vm, args: &Args) -> Result<(DateTime, Calendar)> {
    match slot(args.this) {
        Some(Slot::DateTime(local, calendar)) => Ok((local, calendar)),
        _ => Err(vm.fail(ErrorKind::Type, "this is not a Temporal.PlainDateTime")),
    }
}

/// Returns the date of what a method was called on.
fn this_date(vm: &Vm, args: &Args) -> Result<(Date, Calendar)> {
    this(vm, args).map(|(local, calendar)| (local.date, calendar))
}

/// Returns the time of what a method was called on.
fn this_time(vm: &Vm, args: &Args) -> Result<Time> {
    this(vm, args).map(|(local, _)| local.time)
}

/// Makes a `Temporal.PlainDateTime`.
fn make(vm: &Vm, local: DateTime, calendar: Calendar) -> Result {
    let local = vm.timed(local.check())?;
    Ok(vm.new_temporal(Slot::DateTime(local, calendar)))
}

/// `new Temporal.PlainDateTime()`
fn construct(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.PlainDateTime")?;
    let mut numbers = [0.0; 9];
    for (at, number) in numbers.iter_mut().enumerate() {
        *number = if at < 3 {
            vm.whole(args.get(at))?
        } else {
            vm.whole_or(args, at, 0.0)?
        };
    }
    let calendar = vm.calendar_argument(args.get(9))?;
    let [year, month, day, hour, minute, second, ms, us, ns] = numbers;
    let overflow = time::plain::Overflow::Reject;
    let date = vm.timed(Date::regulate(year, month, day, overflow))?;
    let time = vm.timed(Time::regulate([hour, minute, second, ms, us, ns], overflow))?;
    let local = vm.timed(date.at(time).check())?;
    vm.new_temporal_for(args, Slot::DateTime(local, calendar))
}

/// `Temporal.PlainDateTime.from`
fn from(vm: &Vm, args: &Args) -> Result {
    let (local, calendar) = vm.to_date_time(args.get(0), args.get(1))?;
    make(vm, local, calendar)
}

/// `Temporal.PlainDateTime.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let (one, _) = vm.to_date_time(args.get(0), Value::UNDEFINED)?;
    let (two, _) = vm.to_date_time(args.get(1), Value::UNDEFINED)?;
    Ok(Value::int(one.cmp(&two) as i32))
}

/// `Temporal.PlainDateTime.prototype.with`
fn with(vm: &Vm, args: &Args) -> Result {
    let (local, calendar) = this(vm, args)?;
    let object = vm.partial_object(args.get(0))?;
    let wanted = Wanted {
        time: true,
        ..Wanted::DATE
    };
    let new = vm.read_fields(object, calendar, wanted, true)?;
    let mut fields = Fields::of_date(local.date, calendar);
    fields.set_time(local.time);
    fields.merge(new, calendar);
    let overflow = vm.overflow_of(args.get(1))?;
    let local = vm.date_time_from(&mut fields, calendar, overflow)?;
    make(vm, local, calendar)
}

/// `Temporal.PlainDateTime.prototype.withPlainTime`
fn with_time(vm: &Vm, args: &Args) -> Result {
    let (local, calendar) = this(vm, args)?;
    let time = vm.to_time_or_midnight(args.get(0))?;
    make(vm, local.date.at(time), calendar)
}

/// `Temporal.PlainDateTime.prototype.withCalendar`
fn with_calendar(vm: &Vm, args: &Args) -> Result {
    let (local, _) = this(vm, args)?;
    let calendar = vm.to_calendar(args.get(0))?;
    make(vm, local, calendar)
}

/// Adds a duration to a date and time.
fn move_by(vm: &Vm, args: &Args, change: fn(&Duration) -> Duration) -> Result {
    let (local, calendar) = this(vm, args)?;
    let duration = change(&vm.to_duration(args.get(0))?);
    let overflow = vm.overflow_of(args.get(1))?;
    let ns = duration.exact_with_days().time + i128::from(local.time.nanoseconds());
    let (days, time) = Time::balance(ns);
    let mut gap = duration.exact().date;
    gap[3] = days;
    let date = vm.timed(calendar.add(local.date, gap, overflow))?;
    make(vm, date.at(time), calendar)
}

/// `Temporal.PlainDateTime.prototype.add`
fn add(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, |duration| *duration)
}

/// `Temporal.PlainDateTime.prototype.subtract`
fn subtract(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, Duration::negated)
}

/// Returns the difference to another date and time.
fn difference(vm: &Vm, args: &Args, is_since: bool) -> Result {
    let (local, calendar) = this(vm, args)?;
    let (other, other_calendar) = vm.to_date_time(args.get(0), Value::UNDEFINED)?;
    vm.need_same_calendar(calendar, other_calendar)?;
    let units = [Unit::Nanosecond, Unit::Day];
    let rounding = vm.difference_options(args.get(1), is_since, Group::Both, &[], units)?;
    let gap = Origin::plain(local, calendar).until(other, &rounding);
    let duration = vm.timed(gap.and_then(|gap| gap.spread(rounding.largest)))?;
    Ok(vm.new_duration(if is_since {
        duration.negated()
    } else {
        duration
    }))
}

/// `Temporal.PlainDateTime.prototype.until`
fn until(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, false)
}

/// `Temporal.PlainDateTime.prototype.since`
fn since(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, true)
}

/// `Temporal.PlainDateTime.prototype.round`
fn round(vm: &Vm, args: &Args) -> Result {
    let (local, calendar) = this(vm, args)?;
    let (step, mode, _) = vm.round_options(args.get(0), false, true)?;
    let ns = round_upwards(local.nanoseconds(), step.into(), mode);
    make(vm, DateTime::from_nanoseconds(ns), calendar)
}

/// `Temporal.PlainDateTime.prototype.equals`
fn equals(vm: &Vm, args: &Args) -> Result {
    let this = this(vm, args)?;
    Ok((this == vm.to_date_time(args.get(0), Value::UNDEFINED)?).into())
}

/// Writes a date and time.
fn write(local: DateTime, calendar: Calendar, precision: &Precision, shows: Shows) -> String {
    format!(
        "{}T{}{}",
        date_text(local.date),
        precision.write(local.time),
        calendar_text(calendar, shows)
    )
}

/// `Temporal.PlainDateTime.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let (local, calendar) = this(vm, args)?;
    let options = vm.to_options(args.get(0))?;
    let shows = vm.calendar_option(options)?;
    let digits = vm.digits_option(options)?;
    let mode = vm.mode_option(options, Mode::Trunc)?;
    let smallest = vm.unit_option(options, "smallestUnit")?;
    let precision = vm.precision(smallest, digits, true)?;
    let ns = round_upwards(local.nanoseconds(), precision.step.into(), mode);
    let local = vm.timed(DateTime::from_nanoseconds(ns).check())?;
    Ok(vm.text(&write(local, calendar, &precision, shows)))
}

/// `Temporal.PlainDateTime.prototype.toJSON`
fn to_json(vm: &Vm, args: &Args) -> Result {
    let (local, calendar) = this(vm, args)?;
    Ok(vm.text(&write(local, calendar, &Precision::ALL, Shows::Auto)))
}

/// `Temporal.PlainDateTime.prototype.toZonedDateTime`
fn to_zoned(vm: &Vm, args: &Args) -> Result {
    let (local, calendar) = this(vm, args)?;
    let zone = vm.to_zone(args.get(0))?;
    let options = vm.to_options(args.get(1))?;
    let how = vm.disambiguation_option(options)?;
    let ns = vm.timed(zone.instant_for(local, how))?;
    Ok(vm.new_temporal(Slot::Zoned(ns, zone, calendar)))
}

/// `Temporal.PlainDateTime.prototype.toPlainDate`
fn to_plain_date(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    Ok(vm.new_temporal(Slot::Date(date, calendar)))
}

/// `Temporal.PlainDateTime.prototype.toPlainTime`
fn to_plain_time(vm: &Vm, args: &Args) -> Result {
    Ok(vm.new_time(this_time(vm, args)?))
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (class, proto) = vm.add_temporal_class(space, Proto::PlainDateTime, 3, construct);
    vm.add_methods(class, &[("compare", 2, compare), ("from", 1, from)]);
    vm.add_getters(proto, date_getters!(this_date), None);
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
            ("toPlainDate", 0, to_plain_date),
            ("toPlainTime", 0, to_plain_time),
            ("toString", 0, to_string),
            ("toZonedDateTime", 1, to_zoned),
            ("until", 1, until),
            ("with", 1, with),
            ("withCalendar", 1, with_calendar),
            ("withPlainTime", 0, with_time),
        ],
    );
}
