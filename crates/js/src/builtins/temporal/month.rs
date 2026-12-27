//! `Temporal.PlainYearMonth` and `Temporal.PlainMonthDay`.

use super::super::intl::temporal_to_locale;
use super::fields::{Fields, Wanted};
use super::options::{Group, Shows, calendar_text, date_text};
use super::{Slot, date_getters, slot};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use time::calendar::Calendar;
use time::duration::{Duration, Origin, Unit};
use time::plain::{Date, Fault, Overflow, TOO_FAR, Time};

/// The fields of a month of a year.
const YEAR_MONTH: Wanted = Wanted {
    day: false,
    ..Wanted::DATE
};

impl Vm {
    /// Returns the month a value stands for.
    fn to_year_month(&self, value: Value, options: Value) -> Result<(Date, Calendar)> {
        if let Some(Slot::YearMonth(date, calendar)) = slot(value) {
            self.overflow_of(options)?;
            return Ok((date, calendar));
        }
        if let Some(object) = value.as_object() {
            let calendar = self.calendar_of(object)?;
            let mut fields = self.read_fields(object, calendar, YEAR_MONTH, false)?;
            let overflow = self.overflow_of(options)?;
            let date = self.timed(calendar.year_month_from(&mut fields.date, overflow))?;
            return Ok((date, calendar));
        }
        let text = self.need_string(value, "month")?.to_string();
        let parsed = self.timed(time::parse::parse_year_month(&text))?;
        let calendar = self.parsed_calendar(&parsed)?;
        self.overflow_of(options)?;
        let date = self.timed(parsed.date.ok_or(TOO_FAR))?;
        if !date.is_valid_month() {
            return self.timed(Err(TOO_FAR));
        }
        let mut fields = Fields::of_date(date, calendar);
        let first = calendar.year_month_from(&mut fields.date, Overflow::Constrain);
        Ok((self.timed(first)?, calendar))
    }

    /// Returns the day of a month a value stands for.
    fn to_month_day(&self, value: Value, options: Value) -> Result<(Date, Calendar)> {
        if let Some(Slot::MonthDay(date, calendar)) = slot(value) {
            self.overflow_of(options)?;
            return Ok((date, calendar));
        }
        if let Some(object) = value.as_object() {
            let calendar = self.calendar_of(object)?;
            let mut fields = self.read_fields(object, calendar, Wanted::DATE, false)?;
            let overflow = self.overflow_of(options)?;
            let date = self.timed(calendar.month_day_from(&mut fields.date, overflow))?;
            return Ok((date, calendar));
        }
        let text = self.need_string(value, "day")?.to_string();
        let parsed = self.timed(time::parse::parse_month_day(&text))?;
        let calendar = self.parsed_calendar(&parsed)?;
        self.overflow_of(options)?;
        let date = self.timed(parsed.date.ok_or(TOO_FAR))?;
        if calendar == Calendar::Iso {
            return Ok((Date { year: 1972, ..date }, calendar));
        }
        let mut fields = Fields::of_date(self.timed(date.check())?, calendar);
        let day = calendar.month_day_from(&mut fields.date, Overflow::Constrain);
        Ok((self.timed(day)?, calendar))
    }
}

/// Returns the month a method was called on.
fn this_month(vm: &Vm, args: &Args) -> Result<(Date, Calendar)> {
    match slot(args.this) {
        Some(Slot::YearMonth(date, calendar)) => Ok((date, calendar)),
        _ => Err(vm.fail(ErrorKind::Type, "this is not a Temporal.PlainYearMonth")),
    }
}

/// Returns the day a method was called on.
fn this_day(vm: &Vm, args: &Args) -> Result<(Date, Calendar)> {
    match slot(args.this) {
        Some(Slot::MonthDay(date, calendar)) => Ok((date, calendar)),
        _ => Err(vm.fail(ErrorKind::Type, "this is not a Temporal.PlainMonthDay")),
    }
}

/// `new Temporal.PlainYearMonth()`
fn construct_month(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.PlainYearMonth")?;
    let year = vm.whole(args.get(0))?;
    let month = vm.whole(args.get(1))?;
    let calendar = vm.calendar_argument(args.get(2))?;
    let day = vm.whole_or(args, 3, 1.0)?;
    let date = vm.timed(Date::regulate(year, month, day, Overflow::Reject))?;
    if !date.is_valid_month() {
        return vm.timed(Err(TOO_FAR));
    }
    vm.new_temporal_for(args, Slot::YearMonth(date, calendar))
}

/// `new Temporal.PlainMonthDay()`
fn construct_day(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.PlainMonthDay")?;
    let month = vm.whole(args.get(0))?;
    let day = vm.whole(args.get(1))?;
    let calendar = vm.calendar_argument(args.get(2))?;
    let year = vm.whole_or(args, 3, 1972.0)?;
    let date = Date::regulate(year, month, day, Overflow::Reject);
    let date = vm.timed(date.and_then(Date::check))?;
    vm.new_temporal_for(args, Slot::MonthDay(date, calendar))
}

/// `Temporal.PlainYearMonth.from`
fn month_from(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = vm.to_year_month(args.get(0), args.get(1))?;
    Ok(vm.new_temporal(Slot::YearMonth(date, calendar)))
}

/// `Temporal.PlainMonthDay.from`
fn day_from(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = vm.to_month_day(args.get(0), args.get(1))?;
    Ok(vm.new_temporal(Slot::MonthDay(date, calendar)))
}

/// `Temporal.PlainYearMonth.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let (one, _) = vm.to_year_month(args.get(0), Value::UNDEFINED)?;
    let (two, _) = vm.to_year_month(args.get(1), Value::UNDEFINED)?;
    Ok(Value::int(one.cmp(&two) as i32))
}

/// `Temporal.PlainYearMonth.prototype.with`
fn month_with(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_month(vm, args)?;
    let object = vm.partial_object(args.get(0))?;
    let new = vm.read_fields(object, calendar, YEAR_MONTH, true)?;
    let mut fields = Fields::of_date(date, calendar);
    fields.merge(new, calendar);
    let overflow = vm.overflow_of(args.get(1))?;
    let date = vm.timed(calendar.year_month_from(&mut fields.date, overflow))?;
    Ok(vm.new_temporal(Slot::YearMonth(date, calendar)))
}

/// `Temporal.PlainMonthDay.prototype.with`
fn day_with(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_day(vm, args)?;
    let object = vm.partial_object(args.get(0))?;
    let new = vm.read_fields(object, calendar, Wanted::DATE, true)?;
    let mut fields = Fields::of_date(date, calendar);
    fields.date.year = None;
    fields.merge(new, calendar);
    let overflow = vm.overflow_of(args.get(1))?;
    let date = vm.timed(calendar.month_day_from(&mut fields.date, overflow))?;
    Ok(vm.new_temporal(Slot::MonthDay(date, calendar)))
}

/// Adds a duration to a month.
fn move_by(vm: &Vm, args: &Args, change: fn(&Duration) -> Duration) -> Result {
    let (date, calendar) = this_month(vm, args)?;
    let duration = change(&vm.to_duration(args.get(0))?);
    let overflow = vm.overflow_of(args.get(1))?;
    let exact = duration.exact();
    let [years, months, weeks, days] = exact.date;
    if weeks != 0 || days != 0 || exact.time != 0 {
        let message = "Only years and months can be added to a month";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    let mut fields = Fields::of_date(date, calendar);
    fields.date.day = Some(1.0);
    let first = vm.timed(calendar.date_from(&mut fields.date, Overflow::Constrain))?;
    let moved = vm.timed(calendar.add(first, [years, months, 0, 0], overflow))?;
    let mut fields = Fields::of_date(moved, calendar);
    let date = vm.timed(calendar.year_month_from(&mut fields.date, overflow))?;
    Ok(vm.new_temporal(Slot::YearMonth(date, calendar)))
}

/// `Temporal.PlainYearMonth.prototype.add`
fn add(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, |duration| *duration)
}

/// `Temporal.PlainYearMonth.prototype.subtract`
fn subtract(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, Duration::negated)
}

/// Returns the difference to another month.
fn difference(vm: &Vm, args: &Args, is_since: bool) -> Result {
    let (date, calendar) = this_month(vm, args)?;
    let (other, other_calendar) = vm.to_year_month(args.get(0), Value::UNDEFINED)?;
    vm.need_same_calendar(calendar, other_calendar)?;
    let units = [Unit::Month, Unit::Year];
    let refused = [Unit::Week, Unit::Day];
    let mut rounding =
        vm.difference_options(args.get(1), is_since, Group::Date, &refused, units)?;
    if rounding.smallest == Unit::Month && rounding.step == 1 {
        rounding.smallest = Unit::Day;
    }
    if date == other {
        return Ok(vm.new_duration(Duration::default()));
    }
    let first = |date| {
        let mut fields = Fields::of_date(date, calendar);
        fields.date.day = Some(1.0);
        vm.timed(calendar.date_from(&mut fields.date, Overflow::Constrain))
    };
    let (from, to) = (first(date)?, first(other)?);
    let origin = Origin::plain(from.at(Time::default()), calendar);
    let mut gap = vm.timed(origin.until_date(to, &rounding))?;
    (gap.date[2], gap.date[3]) = (0, 0);
    let duration = vm.timed(gap.spread(Unit::Day))?;
    Ok(vm.new_duration(if is_since {
        duration.negated()
    } else {
        duration
    }))
}

/// `Temporal.PlainYearMonth.prototype.until`
fn until(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, false)
}

/// `Temporal.PlainYearMonth.prototype.since`
fn since(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, true)
}

/// `Temporal.PlainYearMonth.prototype.equals`
fn month_equals(vm: &Vm, args: &Args) -> Result {
    let this = this_month(vm, args)?;
    Ok((this == vm.to_year_month(args.get(0), Value::UNDEFINED)?).into())
}

/// `Temporal.PlainMonthDay.prototype.equals`
fn day_equals(vm: &Vm, args: &Args) -> Result {
    let this = this_day(vm, args)?;
    Ok((this == vm.to_month_day(args.get(0), Value::UNDEFINED)?).into())
}

/// Reads the part of a date that is missing and returns the whole date.
fn complete(
    vm: &Vm,
    args: &Args,
    mut fields: Fields,
    calendar: Calendar,
    wanted: Wanted,
) -> Result {
    let Some(object) = args.get(0).as_object() else {
        let fault = Fault::Type("The rest of the date must be an object");
        return vm.timed(Err(fault));
    };
    let new = vm.read_fields(object, calendar, wanted, false)?;
    fields.merge(new, calendar);
    let date = vm.timed(calendar.date_from(&mut fields.date, Overflow::Constrain))?;
    Ok(vm.new_temporal(Slot::Date(date, calendar)))
}

/// `Temporal.PlainYearMonth.prototype.toPlainDate`
fn month_to_date(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_month(vm, args)?;
    let mut fields = Fields::of_date(date, calendar);
    fields.date.day = None;
    let wanted = Wanted {
        month: false,
        year: false,
        ..Wanted::DATE
    };
    complete(vm, args, fields, calendar, wanted)
}

/// `Temporal.PlainMonthDay.prototype.toPlainDate`
fn day_to_date(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_day(vm, args)?;
    let mut fields = Fields::of_date(date, calendar);
    fields.date.year = None;
    let wanted = Wanted {
        month: false,
        day: false,
        ..Wanted::DATE
    };
    complete(vm, args, fields, calendar, wanted)
}

/// Writes a date without one of its parts if nobody needs it.
fn write(date: Date, calendar: Calendar, shows: Shows, short: fn(&str) -> &str) -> String {
    let text = date_text(date);
    let is_short = calendar == Calendar::Iso && matches!(shows, Shows::Auto | Shows::Never);
    let shown = if is_short { short(&text) } else { &text };
    shown.to_owned() + &calendar_text(calendar, shows)
}

/// Returns the year and month of a date as text.
fn without_day(text: &str) -> &str {
    &text[..text.len() - 3]
}

/// Returns the month and day of a date as text.
fn without_year(text: &str) -> &str {
    &text[text.len() - 5..]
}

/// `Temporal.PlainYearMonth.prototype.toString`
fn month_to_string(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_month(vm, args)?;
    let shows = vm.calendar_option(vm.to_options(args.get(0))?)?;
    Ok(vm.text(&write(date, calendar, shows, without_day)))
}

/// `Temporal.PlainMonthDay.prototype.toString`
fn day_to_string(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_day(vm, args)?;
    let shows = vm.calendar_option(vm.to_options(args.get(0))?)?;
    Ok(vm.text(&write(date, calendar, shows, without_year)))
}

/// `Temporal.PlainYearMonth.prototype.toJSON`
fn month_to_json(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_month(vm, args)?;
    Ok(vm.text(&write(date, calendar, Shows::Auto, without_day)))
}

/// `Temporal.PlainMonthDay.prototype.toJSON`
fn day_to_json(vm: &Vm, args: &Args) -> Result {
    let (date, calendar) = this_day(vm, args)?;
    Ok(vm.text(&write(date, calendar, Shows::Auto, without_year)))
}

/// Adds the classes.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (class, proto) = vm.add_temporal_class(space, Proto::PlainYearMonth, 2, construct_month);
    vm.add_methods(class, &[("compare", 2, compare), ("from", 1, month_from)]);
    let names = [
        "calendarId",
        "era",
        "eraYear",
        "year",
        "month",
        "monthCode",
        "daysInMonth",
        "daysInYear",
        "monthsInYear",
        "inLeapYear",
    ];
    vm.add_getters(proto, date_getters!(this_month), Some(&names));
    vm.add_methods(
        proto,
        &[
            ("add", 1, add),
            ("equals", 1, month_equals),
            ("since", 1, since),
            ("subtract", 1, subtract),
            ("toJSON", 0, month_to_json),
            ("toLocaleString", 0, temporal_to_locale),
            ("toPlainDate", 1, month_to_date),
            ("toString", 0, month_to_string),
            ("until", 1, until),
            ("with", 1, month_with),
        ],
    );
    let (class, proto) = vm.add_temporal_class(space, Proto::PlainMonthDay, 2, construct_day);
    vm.add_methods(class, &[("from", 1, day_from)]);
    let names = ["calendarId", "monthCode", "day"];
    vm.add_getters(proto, date_getters!(this_day), Some(&names));
    vm.add_methods(
        proto,
        &[
            ("equals", 1, day_equals),
            ("toJSON", 0, day_to_json),
            ("toLocaleString", 0, temporal_to_locale),
            ("toPlainDate", 1, day_to_date),
            ("toString", 0, day_to_string),
            ("with", 1, day_with),
        ],
    );
}
