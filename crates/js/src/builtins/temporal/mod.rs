//! `Temporal`.

mod date;
mod date_time;
mod duration;
mod fields;
mod instant;
mod month;
mod now;
mod options;
mod time_of_day;
mod zoned;

use crate::bigint::{BigInt, Number};
use crate::object::{Obj, Object};
use crate::string::JsStr;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, NativeFn, Proto, Vm};
use std::mem::ManuallyDrop;
use time::calendar::Calendar;
use time::duration::Duration;
use time::instant::TimeZone;
use time::plain::{Date, DateTime, Fault, Outcome, Time};

/// The data of the objects of `Temporal`.
#[derive(Clone, Debug)]
pub enum Slot {
    /// A `Temporal.Duration`.
    Duration(Duration),
    /// A `Temporal.Instant` in nanoseconds since 1970.
    Instant(i128),
    /// A `Temporal.PlainDate`.
    Date(Date, Calendar),
    /// A `Temporal.PlainTime`.
    Time(Time),
    /// A `Temporal.PlainDateTime`.
    DateTime(DateTime, Calendar),
    /// A `Temporal.PlainYearMonth`.
    YearMonth(Date, Calendar),
    /// A `Temporal.PlainMonthDay`.
    MonthDay(Date, Calendar),
    /// A `Temporal.ZonedDateTime` in nanoseconds since 1970.
    Zoned(i128, TimeZone, Calendar),
}

/// The data as objects hold it, aligned as the heap aligns.
#[repr(C, packed(8))]
struct Stored(Slot);

unsafe impl gc::Trace for Stored {
    fn trace(&self, _: &mut gc::Marker) {}
}

impl Stored {
    /// Returns a copy of the data.
    fn slot(&self) -> Slot {
        let slot = ManuallyDrop::new(unsafe { (&raw const self.0).read_unaligned() });
        (*slot).clone()
    }
}

impl Slot {
    /// Returns the prototype of objects with the data.
    fn proto(&self) -> Proto {
        match self {
            Slot::Duration(_) => Proto::Duration,
            Slot::Instant(_) => Proto::Instant,
            Slot::Date(..) => Proto::PlainDate,
            Slot::Time(_) => Proto::PlainTime,
            Slot::DateTime(..) => Proto::PlainDateTime,
            Slot::YearMonth(..) => Proto::PlainYearMonth,
            Slot::MonthDay(..) => Proto::PlainMonthDay,
            Slot::Zoned(..) => Proto::ZonedDateTime,
        }
    }

    /// Returns the calendar.
    fn calendar(&self) -> Option<Calendar> {
        match self {
            Slot::Duration(_) | Slot::Instant(_) | Slot::Time(_) => None,
            Slot::Date(_, calendar)
            | Slot::DateTime(_, calendar)
            | Slot::YearMonth(_, calendar)
            | Slot::MonthDay(_, calendar)
            | Slot::Zoned(_, _, calendar) => Some(*calendar),
        }
    }
}

/// Returns the data of an object of `Temporal`.
pub fn slot(value: Value) -> Option<Slot> {
    let object = value.as_object()?;
    object.data::<Stored>().map(Stored::slot)
}

/// A list of native getters.
type Getters = [(&'static str, NativeFn)];

impl Vm {
    /// Throws the exception for a fault.
    pub(super) fn timed<T>(&self, outcome: Outcome<T>) -> Result<T> {
        outcome.map_err(|fault| match fault {
            Fault::Range(message) => self.fail(ErrorKind::Range, message),
            Fault::Type(message) => self.fail(ErrorKind::Type, message),
        })
    }

    /// Makes an object of `Temporal`.
    pub(super) fn new_temporal(&self, slot: Slot) -> Value {
        let shape = self.root_shape(Some(self.proto(slot.proto())));
        Object::with(self, Kind::Object, shape, Stored(slot)).into()
    }

    /// Makes an object of `Temporal` for `new`.
    fn new_temporal_for(&self, args: &Args, slot: Slot) -> Result {
        let proto = self.proto_for(args.new_target, slot.proto())?;
        let shape = self.root_shape(Some(proto));
        Ok(Object::with(self, Kind::Object, shape, Stored(slot)).into())
    }

    /// Fails unless a constructor was called with `new`.
    fn need_new(&self, args: &Args, name: &str) -> Result<()> {
        if args.new_target.is_undefined() {
            return Err(self.fail_new(name));
        }
        Ok(())
    }

    /// Returns a value as an integer, refusing those that are infinite or not a
    /// number.
    fn whole(&self, value: Value) -> Result<f64> {
        let number = self.to_number(value)?;
        if !number.is_finite() {
            return Err(self.fail(ErrorKind::Range, "The number must be finite"));
        }
        Ok(number.trunc() + 0.0)
    }

    /// Returns a value as a positive integer.
    fn positive(&self, value: Value) -> Result<f64> {
        let number = self.whole(value)?;
        if number < 1.0 {
            return Err(self.fail(ErrorKind::Range, "The number must be positive"));
        }
        Ok(number)
    }

    /// Returns an argument as an integer, or another number if it is missing.
    fn whole_or(&self, args: &Args, at: usize, other: f64) -> Result<f64> {
        let value = args.get(at);
        if value.is_undefined() {
            return Ok(other);
        }
        self.whole(value)
    }

    /// Returns a value that must be a string.
    fn need_string(&self, value: Value, what: &str) -> Result<JsStr> {
        value.as_string().ok_or_else(|| {
            let message = format!("The {what} must be a string");
            self.fail(ErrorKind::Type, &message)
        })
    }

    /// Returns the calendar given to a constructor.
    fn calendar_argument(&self, value: Value) -> Result<Calendar> {
        if value.is_undefined() {
            return Ok(Calendar::Iso);
        }
        let name = self.need_string(value, "calendar")?;
        self.find_calendar(&name.to_string())
    }

    /// Returns the calendar with a name.
    fn find_calendar(&self, name: &str) -> Result<Calendar> {
        Calendar::find(name).ok_or_else(|| self.fail(ErrorKind::Range, "There is no such calendar"))
    }

    /// Returns the calendar text names, which may be a date with a calendar.
    fn calendar_in(&self, text: &str) -> Result<Calendar> {
        match time::parse::parse_any(text) {
            Ok(parsed) => match parsed.calendar {
                Some(name) => self.find_calendar(&name),
                None => Ok(Calendar::Iso),
            },
            Err(_) => self.find_calendar(text),
        }
    }

    /// Returns the calendar a value stands for.
    fn to_calendar(&self, value: Value) -> Result<Calendar> {
        if let Some(calendar) = slot(value).and_then(|slot| slot.calendar()) {
            return Ok(calendar);
        }
        let text = self.need_string(value, "calendar")?;
        self.calendar_in(&text.to_string())
    }

    /// Returns the time zone a value stands for.
    fn to_zone(&self, value: Value) -> Result<TimeZone> {
        if let Some(Slot::Zoned(_, zone, _)) = slot(value) {
            return Ok(zone);
        }
        let text = self.need_string(value, "time zone")?.to_string();
        if let Ok(zone) = TimeZone::find(&text) {
            return Ok(zone);
        }
        let missing = Fault::Range("There is no such time zone");
        let parsed = time::parse::parse_any(&text).map_err(|_| missing);
        let parsed = self.timed(parsed)?;
        let zone = match (&parsed.zone, parsed.offset) {
            (Some(name), _) => TimeZone::find(name),
            (None, Some((ns, false))) => Ok(TimeZone::Offset((ns / 60_000_000_000) as i32)),
            (None, None) if parsed.is_universal => TimeZone::find("UTC"),
            _ => Err(missing),
        };
        self.timed(zone)
    }

    /// Makes a big integer.
    fn big(&self, number: i128) -> Value {
        BigInt::alloc(&self.heap, Number::from_i128(number))
    }

    /// Adds a class to `Temporal`.
    fn add_temporal_class(
        &self,
        space: Obj,
        proto: Proto,
        length: u32,
        construct: NativeFn,
    ) -> (Obj, Obj) {
        let name = format!("{proto:?}");
        let object = self.proto(proto);
        let class = self.new_constructor(&name, length, construct, object);
        let hidden = crate::shape::Attributes::HIDDEN;
        self.put(space, self.key(&name), class.into(), hidden);
        self.add_tag(object, &format!("Temporal.{name}"));
        self.add_methods(object, &[("valueOf", 0, value_of)]);
        (class, object)
    }

    /// Adds getters to a prototype, or only those with some names.
    fn add_getters(&self, proto: Obj, getters: &Getters, names: Option<&[&str]>) {
        for (name, getter) in getters {
            if names.is_none_or(|names| names.contains(name)) {
                self.add_getter(proto, self.key(name), name, *getter);
            }
        }
    }
}

/// `valueOf`, which always throws, since comparing objects would do something
/// else than expected.
fn value_of(vm: &Vm, _: &Args) -> Result {
    let message = "Use compare() or equals() to compare Temporal objects";
    Err(vm.fail(ErrorKind::Type, message))
}

/// Getters for what a calendar shows of a date. `$this` returns the date and
/// calendar of the object a getter was called on.
macro_rules! date_getters {
    ($this:ident) => {
        &[
            ("calendarId", |vm, args| {
                Ok(vm.text($this(vm, args)?.1.name()))
            }),
            ("era", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                let era = calendar.show(date).era;
                Ok(era.map_or(Value::UNDEFINED, |era| vm.text(era)))
            }),
            ("eraYear", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                let year = calendar.show(date).era_year;
                Ok(year.map_or(Value::UNDEFINED, Value::from))
            }),
            ("year", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(calendar.show(date).year.into())
            }),
            ("month", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(u32::from(calendar.show(date).month).into())
            }),
            ("monthCode", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(vm.text(&calendar.show(date).code.to_string()))
            }),
            ("day", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(u32::from(calendar.show(date).day).into())
            }),
            ("dayOfWeek", |vm, args| {
                Ok($this(vm, args)?.0.weekday().into())
            }),
            ("dayOfYear", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(u32::from(calendar.show(date).day_of_year).into())
            }),
            ("weekOfYear", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                if calendar != time::calendar::Calendar::Iso {
                    return Ok(Value::UNDEFINED);
                }
                Ok(Value::int(date.week().0 as i32))
            }),
            ("yearOfWeek", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                if calendar != time::calendar::Calendar::Iso {
                    return Ok(Value::UNDEFINED);
                }
                Ok(date.week().1.into())
            }),
            ("daysInWeek", |vm, args| {
                $this(vm, args)?;
                Ok(Value::int(7))
            }),
            ("daysInMonth", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(u32::from(calendar.show(date).days_in_month).into())
            }),
            ("daysInYear", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(u32::from(calendar.show(date).days_in_year).into())
            }),
            ("monthsInYear", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(u32::from(calendar.show(date).months_in_year).into())
            }),
            ("inLeapYear", |vm, args| {
                let (date, calendar) = $this(vm, args)?;
                Ok(calendar.show(date).is_leap.into())
            }),
        ]
    };
}

/// Getters for the parts of a time. `$this` returns the time of the object a
/// getter was called on.
macro_rules! time_getters {
    ($this:ident) => {
        &[
            ("hour", |vm, args| {
                Ok(u32::from($this(vm, args)?.hour).into())
            }),
            ("minute", |vm, args| {
                Ok(u32::from($this(vm, args)?.minute).into())
            }),
            ("second", |vm, args| {
                Ok(u32::from($this(vm, args)?.second).into())
            }),
            ("millisecond", |vm, args| {
                Ok(u32::from($this(vm, args)?.ms).into())
            }),
            ("microsecond", |vm, args| {
                Ok(u32::from($this(vm, args)?.us).into())
            }),
            ("nanosecond", |vm, args| {
                Ok(u32::from($this(vm, args)?.ns).into())
            }),
        ]
    };
}

use {date_getters, time_getters};

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    let space = vm.add_namespace("Temporal");
    vm.add_tag(space, "Temporal");
    duration::install(vm, space);
    instant::install(vm, space);
    now::install(vm, space);
    date::install(vm, space);
    date_time::install(vm, space);
    time_of_day::install(vm, space);
    month::install(vm, space);
    zoned::install(vm, space);
}
