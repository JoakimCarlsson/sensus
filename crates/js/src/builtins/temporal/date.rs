//! `Temporal.PlainDate`.

use super::super::intl::temporal_to_locale;
use super::fields::{Fields, Wanted};
use super::options::{Group, calendar_text, date_text};
use super::{Slot, date_getters, slot};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use time::calendar::{Calendar, Gap};
use time::duration::{Duration, Origin, Unit};
use time::instant::Disambiguation;
use time::plain::{DAY_NS, Date, Overflow, Time};

impl Vm {
    /// Returns the date a value stands for.
    pub(super) fn to_date(&self, value: Value, options: Value) -> Result<(Date, Calendar)> {
        let known = match slot(value) {
            Some(Slot::Date(date, calendar)) => Some((date, calendar)),
            Some(Slot::DateTime(local, calendar)) => Some((local.date, calendar)),
            Some(Slot::Zoned(ns, zone, calendar)) => Some((zone.local(ns).date, calendar)),
            _ => None,
        };
        if let Some(known) = known {
            self.overflow_of(options)?;
            return Ok(known);
        }
        if let Some(object) = value.as_object() {
            let calendar = self.calendar_of(object)?;
            let mut fields = self.read_fields(object, calendar, Wanted::DATE, false)?;
            let overflow = self.overflow_of(options)?;
            let date = self.timed(calendar.date_from(&mut fields.date, overflow))?;
            return Ok((date, calendar));
        }
        let text = self.need_string(value, "date")?.to_string();
        let parsed = self.timed(time::parse::parse_plain(&text))?;
        let calendar = self.parsed_calendar(&parsed)?;
        self.overflow_of(options)?;
        let date = parsed
            .date
            .ok_or_else(|| self.fail(ErrorKind::Range, "The text has no date"))?;
        Ok((self.timed(date.check())?, calendar))
    }

    /// Fails unless two calendars are the same.
    pub(super) fn need_same_calendar(&self, one: Calendar, two: Calendar) -> Result<()> {
        if one == two {
            return Ok(());
        }
        let message = "The calendars are not the same";
        Err(self.fail(ErrorKind::Range, message))
    }
}

/// Returns the date a method was called on.
fn this_date(vm: &Vm, args: &Args) -> Result<(Date, Calendar)> {
    match slot(args.this) {
        Some(Slot::Date(date, calendar)) => Ok((date, calendar)),
        _ => Err(vm.fail(ErrorKind::Type, "this is not a Temporal.PlainDate")),
    }
}

/// `new Temporal.PlainDate()`
fn construct(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.PlainDate")?;
    let year = vm.whole(args.get(0))?;
    let month = vm.whole(args.get(1))?;
    let day = vm.whole(args.get(2))?;
    let calendar = vm.calendar_argument(args.get(3))?;
    let date = Date::regulate(year, month, day, Overflow::Reject);
    let date = vm.timed(date.and_then(Date::check))?;
    vm.new_temporal_for(args, Slot::Date(date, calendar))
}

/// `Temporal.PlainDate.from`
fn from(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = vm.to_date(args.get(0), args.get(1))?;
    Ok(vm.new_temporal(Slot::Date(date, calendar)))
}

/// `Temporal.PlainDate.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let (one, _) = vm.to_date(args.get(0), Value::UNDEFINED)?;
    let (two, _) = vm.to_date(args.get(1), Value::UNDEFINED)?;
    Ok(Value::int(one.cmp(&two) as i32))
}

/// `Temporal.PlainDate.prototype.toPlainYearMonth`
fn to_year_month(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let mut fields = Fields::of_date(date, calendar);
    let first = calendar.year_month_from(&mut fields.date, Overflow::Constrain);
    Ok(vm.new_temporal(Slot::YearMonth(vm.timed(first)?, calendar)))
}

/// `Temporal.PlainDate.prototype.toPlainMonthDay`
fn to_month_day(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let mut fields = Fields::of_date(date, calendar);
    let day = calendar.month_day_from(&mut fields.date, Overflow::Constrain);
    Ok(vm.new_temporal(Slot::MonthDay(vm.timed(day)?, calendar)))
}

/// Adds a duration to a date.
fn move_by(vm: &Vm, args: &Args, change: fn(&Duration) -> Duration) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let duration = change(&vm.to_duration(args.get(0))?);
    let overflow = vm.overflow_of(args.get(1))?;
    let mut gap: Gap = duration.exact().date;
    gap[3] = (duration.exact_with_days().time / DAY_NS) as i64;
    let date = vm.timed(calendar.add(date, gap, overflow))?;
    Ok(vm.new_temporal(Slot::Date(date, calendar)))
}

/// `Temporal.PlainDate.prototype.add`
fn add(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, |duration| *duration)
}

/// `Temporal.PlainDate.prototype.subtract`
fn subtract(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, Duration::negated)
}

/// `Temporal.PlainDate.prototype.with`
fn with(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let object = vm.partial_object(args.get(0))?;
    let new = vm.read_fields(object, calendar, Wanted::DATE, true)?;
    let mut fields = Fields::of_date(date, calendar);
    fields.merge(new, calendar);
    let overflow = vm.overflow_of(args.get(1))?;
    let date = vm.timed(calendar.date_from(&mut fields.date, overflow))?;
    Ok(vm.new_temporal(Slot::Date(date, calendar)))
}

/// `Temporal.PlainDate.prototype.withCalendar`
fn with_calendar(vm: &Vm, args: &Args) -> Result {
    let (date, _) = this_date(vm, args)?;
    let calendar = vm.to_calendar(args.get(0))?;
    Ok(vm.new_temporal(Slot::Date(date, calendar)))
}

/// Returns the difference to another date.
fn difference(vm: &Vm, args: &Args, is_since: bool) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let (other, other_calendar) = vm.to_date(args.get(0), Value::UNDEFINED)?;
    vm.need_same_calendar(calendar, other_calendar)?;
    let units = [Unit::Day, Unit::Day];
    let rounding = vm.difference_options(args.get(1), is_since, Group::Date, &[], units)?;
    let origin = Origin::plain(date.at(Time::default()), calendar);
    let gap = origin.until_date(other, &rounding);
    let duration = vm.timed(gap.and_then(|gap| gap.spread(Unit::Day)))?;
    Ok(vm.new_duration(if is_since {
        duration.negated()
    } else {
        duration
    }))
}

/// `Temporal.PlainDate.prototype.until`
fn until(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, false)
}

/// `Temporal.PlainDate.prototype.since`
fn since(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, true)
}

/// `Temporal.PlainDate.prototype.equals`
fn equals(vm: &Vm, args: &Args) -> Result {
    let this = this_date(vm, args)?;
    Ok((this == vm.to_date(args.get(0), Value::UNDEFINED)?).into())
}

/// `Temporal.PlainDate.prototype.toPlainDateTime`
fn to_date_time(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let time = vm.to_time_or_midnight(args.get(0))?;
    let local = vm.timed(date.at(time).check())?;
    Ok(vm.new_temporal(Slot::DateTime(local, calendar)))
}

/// `Temporal.PlainDate.prototype.toZonedDateTime`
fn to_zoned(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let mut zone = args.get(0);
    let mut time = Value::UNDEFINED;
    if let Some(object) = zone.as_object() {
        let named = vm.get(object, vm.key("timeZone"))?;
        if !named.is_undefined() {
            zone = named;
            time = Value::EMPTY;
        }
    }
    let zone = vm.to_zone(zone)?;
    if time.is_empty()
        && let Some(object) = args.get(0).as_object()
    {
        time = vm.get(object, vm.key("plainTime"))?;
    }
    let ns = if time.is_undefined() {
        vm.timed(zone.start_of_day(date))?
    } else {
        let time = vm.to_time(time, Value::UNDEFINED)?;
        let local = vm.timed(date.at(time).check())?;
        vm.timed(zone.instant_for(local, Disambiguation::Compatible))?
    };
    Ok(vm.new_temporal(Slot::Zoned(ns, zone, calendar)))
}

/// `Temporal.PlainDate.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let shows = vm.calendar_option(vm.to_options(args.get(0))?)?;
    let text = date_text(date) + &calendar_text(calendar, shows);
    Ok(vm.text(&text))
}

/// `Temporal.PlainDate.prototype.toJSON`
fn to_json(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_date(vm, args)?;
    let text = date_text(date) + &calendar_text(calendar, super::options::Shows::Auto);
    Ok(vm.text(&text))
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (class, proto) = vm.add_temporal_class(space, Proto::PlainDate, 3, construct);
    vm.add_methods(class, &[("compare", 2, compare), ("from", 1, from)]);
    vm.add_getters(proto, date_getters!(this_date), None);
    vm.add_methods(
        proto,
        &[
            ("add", 1, add),
            ("equals", 1, equals),
            ("since", 1, since),
            ("subtract", 1, subtract),
            ("toJSON", 0, to_json),
            ("toLocaleString", 0, temporal_to_locale),
            ("toPlainDateTime", 0, to_date_time),
            ("toPlainMonthDay", 0, to_month_day),
            ("toPlainYearMonth", 0, to_year_month),
            ("toString", 0, to_string),
            ("toZonedDateTime", 1, to_zoned),
            ("until", 1, until),
            ("with", 1, with),
            ("withCalendar", 1, with_calendar),
        ],
    );
}
