//! `Temporal.ZonedDateTime`.

use super::super::intl::temporal_to_locale;
use super::fields::{Fields, Given, HasOffset, Wanted};
use super::instant::instant_text;
use super::options::{Group, OffsetOption, Precision, Shows, calendar_text};
use super::{Slot, date_getters, slot, time_getters};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use time::calendar::Calendar;
use time::duration::{Duration, Origin, Unit, push_fraction};
use time::instant::{Disambiguation, TimeZone, offset_text};
use time::plain::{Date, Time, check_instant};
use time::round::{Mode, ratio, round_upwards};

/// An instant with a time zone and calendar.
type Zoned = (i128, TimeZone, Calendar);

impl Vm {
    /// Reads the options that tell which instant a local time stands for.
    fn zoned_options(
        &self,
        options: Value,
        default: OffsetOption,
    ) -> Result<(Disambiguation, OffsetOption, time::plain::Overflow)> {
        let options = self.to_options(options)?;
        let how = self.disambiguation_option(options)?;
        let offset = self.offset_option(options, default)?;
        Ok((how, offset, self.overflow_option(options)?))
    }

    /// Returns the instant with a time zone a value stands for.
    fn to_zoned(&self, value: Value, options: Value) -> Result<Zoned> {
        let default = OffsetOption::Reject;
        if let Some(Slot::Zoned(ns, zone, calendar)) = slot(value) {
            self.zoned_options(options, default)?;
            return Ok((ns, zone, calendar));
        }
        if let Some(object) = value.as_object() {
            let calendar = self.calendar_of(object)?;
            let wanted = Wanted {
                time: true,
                offset: true,
                zone: true,
                ..Wanted::DATE
            };
            let mut fields = self.read_fields(object, calendar, wanted, false)?;
            let Some(zone) = fields.zone.clone() else {
                return Err(self.fail(ErrorKind::Type, "The time zone is missing"));
            };
            let (how, option, overflow) = self.zoned_options(options, default)?;
            let local = self.date_time_from(&mut fields, calendar, overflow)?;
            let given = fields.given();
            let place = (local.date, Some(local.time));
            let ns = self.resolve_place(place, given, &zone, how, option)?;
            return Ok((ns, zone, calendar));
        }
        let text = self.need_string(value, "date with a time zone")?;
        let parsed = self.timed(time::parse::parse_date_time(&text.to_string()))?;
        let (Some(name), Some(date)) = (&parsed.zone, parsed.date) else {
            let message = "The text has no time zone in brackets";
            return Err(self.fail(ErrorKind::Range, message));
        };
        let zone = self.timed(TimeZone::find(name))?;
        let calendar = self.parsed_calendar(&parsed)?;
        let (how, option, _) = self.zoned_options(options, default)?;
        let ns = self.resolve_place((date, parsed.time), parsed.given(), &zone, how, option)?;
        Ok((ns, zone, calendar))
    }
}

impl HasOffset for Fields {
    fn given(&self) -> Given {
        self.offset
            .map_or(Given::Nothing, |offset| Given::Offset(offset, true))
    }
}

/// Returns what a method was called on.
fn this(vm: &Vm, args: &Args) -> Result<Zoned> {
    match slot(args.this) {
        Some(Slot::Zoned(ns, zone, calendar)) => Ok((ns, zone, calendar)),
        _ => Err(vm.fail(ErrorKind::Type, "this is not a Temporal.ZonedDateTime")),
    }
}

/// Returns the local date of what a method was called on.
fn this_date(vm: &Vm, args: &Args) -> Result<(Date, Calendar)> {
    let (ns, zone, calendar) = this(vm, args)?;
    Ok((zone.local(ns).date, calendar))
}

/// Returns the local time of what a method was called on.
fn this_time(vm: &Vm, args: &Args) -> Result<Time> {
    let (ns, zone, _) = this(vm, args)?;
    Ok(zone.local(ns).time)
}

/// Makes a `Temporal.ZonedDateTime`.
fn make(vm: &Vm, ns: i128, zone: TimeZone, calendar: Calendar) -> Result {
    let ns = vm.timed(check_instant(ns))?;
    Ok(vm.new_temporal(Slot::Zoned(ns, zone, calendar)))
}

/// `new Temporal.ZonedDateTime()`
fn construct(vm: &Vm, args: &Args) -> Result {
    vm.need_new(args, "Temporal.ZonedDateTime")?;
    let ns = vm.big_instant(args.get(0))?;
    let name = vm.need_string(args.get(1), "time zone")?.to_string();
    let zone = vm.timed(TimeZone::find(&name))?;
    let calendar = vm.calendar_argument(args.get(2))?;
    vm.new_temporal_for(args, Slot::Zoned(ns, zone, calendar))
}

/// `Temporal.ZonedDateTime.from`
fn from(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = vm.to_zoned(args.get(0), args.get(1))?;
    make(vm, ns, zone, calendar)
}

/// `Temporal.ZonedDateTime.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let one = vm.to_zoned(args.get(0), Value::UNDEFINED)?.0;
    let two = vm.to_zoned(args.get(1), Value::UNDEFINED)?.0;
    Ok(Value::int(one.cmp(&two) as i32))
}

/// `Temporal.ZonedDateTime.prototype.with`
fn with(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let object = vm.partial_object(args.get(0))?;
    let wanted = Wanted {
        time: true,
        offset: true,
        ..Wanted::DATE
    };
    let new = vm.read_fields(object, calendar, wanted, true)?;
    let local = zone.local(ns);
    let mut fields = Fields::of_date(local.date, calendar);
    fields.set_time(local.time);
    fields.offset = Some(zone.offset_at(ns));
    fields.merge(new, calendar);
    let (how, option, overflow) = vm.zoned_options(args.get(1), OffsetOption::Prefer)?;
    let local = vm.date_time_from(&mut fields, calendar, overflow)?;
    let place = (local.date, Some(local.time));
    let ns = vm.resolve_place(place, fields.given(), &zone, how, option)?;
    make(vm, ns, zone, calendar)
}

/// `Temporal.ZonedDateTime.prototype.withPlainTime`
fn with_time(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let date = zone.local(ns).date;
    let ns = if args.get(0).is_undefined() {
        zone.start_of_day(date)
    } else {
        let time = vm.to_time(args.get(0), Value::UNDEFINED)?;
        zone.instant_for(date.at(time), Disambiguation::Compatible)
    };
    make(vm, vm.timed(ns)?, zone, calendar)
}

/// `Temporal.ZonedDateTime.prototype.withTimeZone`
fn with_zone(vm: &Vm, args: &Args) -> Result {
    let (ns, _, calendar) = this(vm, args)?;
    let zone = vm.to_zone(args.get(0))?;
    make(vm, ns, zone, calendar)
}

/// `Temporal.ZonedDateTime.prototype.withCalendar`
fn with_calendar(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, _) = this(vm, args)?;
    let calendar = vm.to_calendar(args.get(0))?;
    make(vm, ns, zone, calendar)
}

/// Adds a duration.
fn move_by(vm: &Vm, args: &Args, change: fn(&Duration) -> Duration) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let duration = change(&vm.to_duration(args.get(0))?);
    let overflow = vm.overflow_of(args.get(1))?;
    let origin = Origin::zoned(ns, &zone, calendar);
    let ns = vm.timed(origin.plus(&duration.exact(), overflow))?;
    make(vm, ns, zone, calendar)
}

/// `Temporal.ZonedDateTime.prototype.add`
fn add(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, |duration| *duration)
}

/// `Temporal.ZonedDateTime.prototype.subtract`
fn subtract(vm: &Vm, args: &Args) -> Result {
    move_by(vm, args, Duration::negated)
}

/// Returns the difference to another instant with a time zone.
fn difference(vm: &Vm, args: &Args, is_since: bool) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let (other, other_zone, other_calendar) = vm.to_zoned(args.get(0), Value::UNDEFINED)?;
    vm.need_same_calendar(calendar, other_calendar)?;
    let units = [Unit::Nanosecond, Unit::Hour];
    let rounding = vm.difference_options(args.get(1), is_since, Group::Both, &[], units)?;
    if rounding.largest.is_date() && !zone.is(&other_zone) {
        let message = "Days and larger units need both time zones to be the same";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    let gap = Origin::zoned(ns, &zone, calendar).until_instant(other, &rounding);
    let largest = rounding.largest.max(Unit::Hour);
    let duration = vm.timed(gap.and_then(|gap| gap.spread(largest)))?;
    Ok(vm.new_duration(if is_since {
        duration.negated()
    } else {
        duration
    }))
}

/// `Temporal.ZonedDateTime.prototype.until`
fn until(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, false)
}

/// `Temporal.ZonedDateTime.prototype.since`
fn since(vm: &Vm, args: &Args) -> Result {
    difference(vm, args, true)
}

/// `Temporal.ZonedDateTime.prototype.round`
fn round(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let (step, mode, unit) = vm.round_options(args.get(0), false, true)?;
    let local = zone.local(ns);
    if step == 1 {
        return make(vm, ns, zone, calendar);
    }
    if unit == Unit::Day {
        let start = vm.timed(zone.start_of_day(local.date))?;
        let end = vm.timed(zone.start_of_day(local.date.plus(1)))?;
        let since = (ns - start).min(end - start - 1);
        let rounded = start + round_upwards(since, end - start, mode);
        return make(vm, rounded, zone, calendar);
    }
    let rounded = round_upwards(local.nanoseconds(), step.into(), mode);
    let local = time::plain::DateTime::from_nanoseconds(rounded);
    let given = Given::Offset(zone.offset_at(ns), true);
    let place = (local.date, Some(local.time));
    let how = Disambiguation::Compatible;
    let ns = vm.resolve_place(place, given, &zone, how, OffsetOption::Prefer)?;
    make(vm, ns, zone, calendar)
}

/// `Temporal.ZonedDateTime.prototype.equals`
fn equals(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let (other, other_zone, other_calendar) = vm.to_zoned(args.get(0), Value::UNDEFINED)?;
    let is_same = ns == other && zone.is(&other_zone) && calendar == other_calendar;
    Ok(is_same.into())
}

/// What is written beside the date and time.
struct Parts {
    /// When the calendar is.
    calendar: Shows,
    /// When the offset is.
    offset: Shows,
    /// When the time zone is.
    zone: Shows,
}

/// Writes an instant with a time zone.
fn write((ns, zone, calendar): &Zoned, precision: &Precision, parts: &Parts) -> String {
    let mut text = instant_text(*ns, Some(zone), precision);
    if parts.offset == Shows::Never {
        text.truncate(text.len() - 6);
    }
    match parts.zone {
        Shows::Never => {}
        Shows::Critical => text += &format!("[!{}]", zone.name()),
        _ => text += &format!("[{}]", zone.name()),
    }
    text + &calendar_text(*calendar, parts.calendar)
}

/// `Temporal.ZonedDateTime.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let options = vm.to_options(args.get(0))?;
    let shows_calendar = vm.calendar_option(options)?;
    let digits = vm.digits_option(options)?;
    let choices = [("auto", Shows::Auto), ("never", Shows::Never)];
    let shows_offset = vm.choice(options, "offset", &choices, Some(Shows::Auto))?;
    let mode = vm.mode_option(options, Mode::Trunc)?;
    let smallest = vm.unit_option(options, "smallestUnit")?;
    let choices = [
        ("auto", Shows::Auto),
        ("never", Shows::Never),
        ("critical", Shows::Critical),
    ];
    let shows_zone = vm.choice(options, "timeZoneName", &choices, Some(Shows::Auto))?;
    let precision = vm.precision(smallest, digits, true)?;
    let ns = round_upwards(ns, precision.step.into(), mode);
    let ns = vm.timed(check_instant(ns))?;
    let parts = Parts {
        calendar: shows_calendar,
        offset: shows_offset,
        zone: shows_zone,
    };
    Ok(vm.text(&write(&(ns, zone, calendar), &precision, &parts)))
}

/// `Temporal.ZonedDateTime.prototype.toJSON`
fn to_json(vm: &Vm, args: &Args) -> Result {
    let parts = Parts {
        calendar: Shows::Auto,
        offset: Shows::Auto,
        zone: Shows::Auto,
    };
    Ok(vm.text(&write(&this(vm, args)?, &Precision::ALL, &parts)))
}

/// `Temporal.ZonedDateTime.prototype.startOfDay`
fn start_of_day(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let start = vm.timed(zone.start_of_day(zone.local(ns).date))?;
    make(vm, start, zone, calendar)
}

/// `Temporal.ZonedDateTime.prototype.getTimeZoneTransition`
fn transition(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, calendar) = this(vm, args)?;
    let options = vm.options_or(args.get(0), "direction")?;
    let choices = [("next", true), ("previous", false)];
    let is_next = vm.choice(options, "direction", &choices, None)?;
    let found = if is_next {
        zone.next_change(ns)
    } else {
        zone.previous_change(ns)
    };
    match found {
        Some(ns) => make(vm, ns, zone, calendar),
        None => Ok(Value::NULL),
    }
}

/// Writes the offset from universal time.
fn offset(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, _) = this(vm, args)?;
    let offset = zone.offset_at(ns);
    let seconds = offset.abs() / 1_000_000_000;
    let sign = if offset < 0 { -1 } else { 1 };
    let mut text = offset_text((sign * (seconds / 60)) as i32);
    if offset < 0 && seconds < 60 {
        text.replace_range(..1, "-");
    }
    if offset % 60_000_000_000 != 0 {
        text += &format!(":{:02}", seconds % 60);
        push_fraction(&mut text, (offset.abs() % 1_000_000_000) as u32, None);
    }
    Ok(vm.text(&text))
}

/// Returns the number of hours of the day.
fn hours_in_day(vm: &Vm, args: &Args) -> Result {
    let (ns, zone, _) = this(vm, args)?;
    let date = zone.local(ns).date;
    let start = vm.timed(zone.start_of_day(date))?;
    let end = vm.timed(zone.start_of_day(date.plus(1)))?;
    Ok(Value::number(ratio(end - start, 3_600_000_000_000)))
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (class, proto) = vm.add_temporal_class(space, Proto::ZonedDateTime, 2, construct);
    vm.add_methods(class, &[("compare", 2, compare), ("from", 1, from)]);
    vm.add_getters(proto, date_getters!(this_date), None);
    vm.add_getters(proto, time_getters!(this_time), None);
    let getters: &super::Getters = &[
        ("timeZoneId", |vm, args| {
            Ok(vm.text(&this(vm, args)?.1.name()))
        }),
        ("epochMilliseconds", |vm, args| {
            let (ns, ..) = this(vm, args)?;
            Ok(Value::number(ns.div_euclid(1_000_000) as f64))
        }),
        ("epochNanoseconds", |vm, args| Ok(vm.big(this(vm, args)?.0))),
        ("hoursInDay", hours_in_day),
        ("offsetNanoseconds", |vm, args| {
            let (ns, zone, _) = this(vm, args)?;
            Ok(Value::number(zone.offset_at(ns) as f64))
        }),
        ("offset", offset),
    ];
    vm.add_getters(proto, getters, None);
    vm.add_methods(
        proto,
        &[
            ("add", 1, add),
            ("equals", 1, equals),
            ("getTimeZoneTransition", 1, transition),
            ("round", 1, round),
            ("since", 1, since),
            ("startOfDay", 0, start_of_day),
            ("subtract", 1, subtract),
            ("toInstant", 0, |vm, args| {
                Ok(vm.new_instant(this(vm, args)?.0))
            }),
            ("toJSON", 0, to_json),
            ("toLocaleString", 0, temporal_to_locale),
            ("toPlainDate", 0, |vm, args| {
                let (date, calendar) = this_date(vm, args)?;
                Ok(vm.new_temporal(Slot::Date(date, calendar)))
            }),
            ("toPlainDateTime", 0, |vm, args| {
                let (ns, zone, calendar) = this(vm, args)?;
                Ok(vm.new_temporal(Slot::DateTime(zone.local(ns), calendar)))
            }),
            ("toPlainTime", 0, |vm, args| {
                Ok(vm.new_time(this_time(vm, args)?))
            }),
            ("toString", 0, to_string),
            ("until", 1, until),
            ("with", 1, with),
            ("withCalendar", 1, with_calendar),
            ("withPlainTime", 0, with_time),
            ("withTimeZone", 1, with_zone),
        ],
    );
}
