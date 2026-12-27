//! Options of the methods of `Temporal`, and dates and times as text.

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::value::{Result, Value};
use crate::vm::{ErrorKind, Vm};
use std::fmt::Write;
use time::calendar::Calendar;
use time::duration::{Rounding, Unit, push_fraction};
use time::instant::Disambiguation;
use time::plain::{Date, Overflow, Time};
use time::round::Mode;

/// A unit given as an option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnitOption {
    /// None was given.
    Missing,
    /// `auto` was.
    Auto,
    /// A unit was.
    Is(Unit),
}

/// The units a method knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    /// Units of days and more.
    Date,
    /// Units below a day.
    Time,
    /// All.
    Both,
}

impl Group {
    /// Reports whether a unit belongs to the group.
    fn has(self, unit: Unit) -> bool {
        match self {
            Group::Date => unit.is_date(),
            Group::Time => !unit.is_date(),
            Group::Both => true,
        }
    }
}

/// What a time zone with an offset that does not fit means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OffsetOption {
    /// The offset counts if it fits.
    Prefer,
    /// The offset counts.
    Use,
    /// The time zone counts.
    Ignore,
    /// It is an error.
    Reject,
}

/// When something is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shows {
    /// If it says something.
    Auto,
    /// Always.
    Always,
    /// Never.
    Never,
    /// Always, and programs that do not know it must refuse the text.
    Critical,
}

/// How exactly a time is written.
#[derive(Clone, Copy, Debug)]
pub(super) struct Precision {
    /// Whether seconds are left out.
    pub lacks_seconds: bool,
    /// The digits after the second, or nothing for as many as needed.
    pub digits: Option<u8>,
    /// Nanoseconds the time is rounded to.
    pub step: i64,
}

impl Precision {
    /// All that is needed.
    pub const ALL: Precision = Precision {
        lacks_seconds: false,
        digits: None,
        step: 1,
    };

    /// Returns the precision for a number of digits.
    fn of_digits(digits: Option<u8>) -> Precision {
        Precision {
            lacks_seconds: false,
            digits,
            step: digits.map_or(1, |digits| 10i64.pow(9 - u32::from(digits))),
        }
    }

    /// Writes a time.
    pub fn write(&self, time: Time) -> String {
        let mut text = format!("{:02}:{:02}", time.hour, time.minute);
        if !self.lacks_seconds {
            let _ = write!(text, ":{:02}", time.second);
            let ns = time.nanoseconds() % 1_000_000_000;
            push_fraction(&mut text, ns as u32, self.digits);
        }
        text
    }
}

/// Writes a year.
pub(super) fn year_text(year: i32) -> String {
    if (0..=9999).contains(&year) {
        return format!("{year:04}");
    }
    let sign = if year < 0 { '-' } else { '+' };
    format!("{sign}{:06}", year.abs())
}

/// Writes a date.
pub(super) fn date_text(date: Date) -> String {
    format!("{}-{:02}-{:02}", year_text(date.year), date.month, date.day)
}

/// Writes a calendar in brackets if it is to be shown.
pub(super) fn calendar_text(calendar: Calendar, shows: Shows) -> String {
    match shows {
        Shows::Never => String::new(),
        Shows::Auto if calendar == Calendar::Iso => String::new(),
        Shows::Critical => format!("[!u-ca={}]", calendar.name()),
        _ => format!("[u-ca={}]", calendar.name()),
    }
}

/// Whether a missing option is an error or stands for something.
pub(in crate::builtins) type Default<T> = Option<T>;

impl Vm {
    /// Returns options, which may be missing.
    pub(in crate::builtins) fn to_options(&self, value: Value) -> Result<Option<Obj>> {
        if value.is_undefined() {
            return Ok(None);
        }
        let message = "The options must be an object or undefined";
        value
            .as_object()
            .map(Some)
            .ok_or_else(|| self.fail(ErrorKind::Type, message))
    }

    /// Returns the options of a method for which a string means one of them.
    pub(super) fn options_or(&self, value: Value, name: &str) -> Result<Option<Obj>> {
        if value.is_undefined() {
            return Err(self.fail(ErrorKind::Type, "The options are missing"));
        }
        if value.is_string() {
            let options = Object::plain(self, self.root_shape(None), 1);
            self.put(options, self.key(name), value, Attributes::ALL);
            return Ok(Some(options));
        }
        self.to_options(value)
    }

    /// Returns an option.
    pub(in crate::builtins) fn option(&self, options: Option<Obj>, name: &str) -> Result {
        match options {
            Some(options) => self.get(options, self.key(name)),
            None => Ok(Value::UNDEFINED),
        }
    }

    /// Returns an option that is one of some strings.
    pub(in crate::builtins) fn choice<T: Copy>(
        &self,
        options: Option<Obj>,
        name: &str,
        choices: &[(&str, T)],
        default: Default<T>,
    ) -> Result<T> {
        let value = self.option(options, name)?;
        if value.is_undefined() {
            return default.ok_or_else(|| {
                let message = format!("The option {name} is missing");
                self.fail(ErrorKind::Range, &message)
            });
        }
        let text = self.to_str(value)?;
        let found = choices.iter().find(|(known, _)| text.is(known));
        found.map(|(_, choice)| *choice).ok_or_else(|| {
            let message = format!("{} is not a valid value for the option {name}", *text);
            self.fail(ErrorKind::Range, &message)
        })
    }

    /// Returns what to do with numbers out of range.
    pub(super) fn overflow_option(&self, options: Option<Obj>) -> Result<Overflow> {
        let choices = [
            ("constrain", Overflow::Constrain),
            ("reject", Overflow::Reject),
        ];
        self.choice(options, "overflow", &choices, Some(Overflow::Constrain))
    }

    /// Reads the options and returns what to do with numbers out of range.
    pub(super) fn overflow_of(&self, options: Value) -> Result<Overflow> {
        self.overflow_option(self.to_options(options)?)
    }

    /// Returns which instant a local time stands for.
    pub(super) fn disambiguation_option(&self, options: Option<Obj>) -> Result<Disambiguation> {
        let choices = [
            ("compatible", Disambiguation::Compatible),
            ("earlier", Disambiguation::Earlier),
            ("later", Disambiguation::Later),
            ("reject", Disambiguation::Reject),
        ];
        let default = Some(Disambiguation::Compatible);
        self.choice(options, "disambiguation", &choices, default)
    }

    /// Returns what an offset that does not fit means.
    pub(super) fn offset_option(
        &self,
        options: Option<Obj>,
        default: OffsetOption,
    ) -> Result<OffsetOption> {
        let choices = [
            ("prefer", OffsetOption::Prefer),
            ("use", OffsetOption::Use),
            ("ignore", OffsetOption::Ignore),
            ("reject", OffsetOption::Reject),
        ];
        self.choice(options, "offset", &choices, Some(default))
    }

    /// Returns when the calendar is written.
    pub(super) fn calendar_option(&self, options: Option<Obj>) -> Result<Shows> {
        let choices = [
            ("auto", Shows::Auto),
            ("always", Shows::Always),
            ("never", Shows::Never),
            ("critical", Shows::Critical),
        ];
        self.choice(options, "calendarName", &choices, Some(Shows::Auto))
    }

    /// Returns how to round.
    pub(super) fn mode_option(&self, options: Option<Obj>, default: Mode) -> Result<Mode> {
        self.choice(options, "roundingMode", &Mode::ALL, Some(default))
    }

    /// Returns the number of units to round to.
    pub(super) fn step_option(&self, options: Option<Obj>) -> Result<i64> {
        let value = self.option(options, "roundingIncrement")?;
        if value.is_undefined() {
            return Ok(1);
        }
        let step = self.whole(value)?;
        if !(1.0..=1e9).contains(&step) {
            let message = "roundingIncrement is out of range";
            return Err(self.fail(ErrorKind::Range, message));
        }
        Ok(step as i64)
    }

    /// Returns a unit.
    pub(super) fn unit_option(&self, options: Option<Obj>, name: &str) -> Result<UnitOption> {
        let value = self.option(options, name)?;
        if value.is_undefined() {
            return Ok(UnitOption::Missing);
        }
        let text = self.to_str(value)?.to_string();
        if text == "auto" {
            return Ok(UnitOption::Auto);
        }
        let singular = text.strip_suffix('s').unwrap_or(&text);
        let found = Unit::ALL.iter().find(|(known, _)| *known == singular);
        found.map(|(_, unit)| UnitOption::Is(*unit)).ok_or_else(|| {
            let message = format!("{text} is not a valid value for the option {name}");
            self.fail(ErrorKind::Range, &message)
        })
    }

    /// Returns a unit a method knows, if one was given.
    pub(super) fn check_unit(&self, given: UnitOption, group: Group) -> Result<Option<Unit>> {
        match given {
            UnitOption::Missing => Ok(None),
            UnitOption::Is(unit) if group.has(unit) => Ok(Some(unit)),
            _ => Err(self.fail(ErrorKind::Range, "The unit is not allowed here")),
        }
    }

    /// Checks that a number of units divides the next larger unit.
    pub(super) fn check_step(&self, step: i64, limit: i64, inclusive: bool) -> Result<()> {
        let most = if inclusive { limit } else { (limit - 1).max(1) };
        if step > most || limit % step != 0 {
            let message = "roundingIncrement does not divide the next larger unit";
            return Err(self.fail(ErrorKind::Range, message));
        }
        Ok(())
    }

    /// Returns the digits after the second, or nothing for as many as needed.
    pub(super) fn digits_option(&self, options: Option<Obj>) -> Result<Option<u8>> {
        let value = self.option(options, "fractionalSecondDigits")?;
        if value.is_undefined() {
            return Ok(None);
        }
        let bad = || {
            let message = "fractionalSecondDigits must be auto or a number from 0 to 9";
            Err(self.fail(ErrorKind::Range, message))
        };
        let Some(number) = value.as_number() else {
            if self.to_str(value)?.is("auto") {
                return Ok(None);
            }
            return bad();
        };
        let number = number.floor();
        if (0.0..=9.0).contains(&number) {
            Ok(Some(number as u8))
        } else {
            bad()
        }
    }

    /// Returns how exactly a time is written.
    pub(super) fn precision(
        &self,
        smallest: UnitOption,
        digits: Option<u8>,
        allows_minutes: bool,
    ) -> Result<Precision> {
        let precision = match self.check_unit(smallest, Group::Time)? {
            None => Precision::of_digits(digits),
            Some(Unit::Minute) if allows_minutes => Precision {
                lacks_seconds: true,
                digits: None,
                step: 60_000_000_000,
            },
            Some(Unit::Hour | Unit::Minute) => {
                return Err(self.fail(ErrorKind::Range, "The unit is not allowed here"));
            }
            Some(Unit::Second) => Precision::of_digits(Some(0)),
            Some(Unit::Millisecond) => Precision::of_digits(Some(3)),
            Some(Unit::Microsecond) => Precision::of_digits(Some(6)),
            Some(_) => Precision::of_digits(Some(9)),
        };
        Ok(precision)
    }

    /// Reads the options of `since` and `until`.
    pub(super) fn difference_options(
        &self,
        options: Value,
        is_since: bool,
        group: Group,
        refused: &[Unit],
        [smallest_default, largest_default]: [Unit; 2],
    ) -> Result<Rounding> {
        let options = self.to_options(options)?;
        let largest = self.unit_option(options, "largestUnit")?;
        let step = self.step_option(options)?;
        let mode = self.mode_option(options, Mode::Trunc)?;
        let smallest = self.unit_option(options, "smallestUnit")?;
        let largest = match largest {
            UnitOption::Auto => None,
            other => self.check_unit(other, group)?,
        };
        let smallest = self.check_unit(smallest, group)?;
        let is_refused = |unit: Option<Unit>| unit.is_some_and(|unit| refused.contains(&unit));
        if is_refused(largest) || is_refused(smallest) {
            return Err(self.fail(ErrorKind::Range, "The unit is not allowed here"));
        }
        let smallest = smallest.unwrap_or(smallest_default);
        let largest = largest.unwrap_or(largest_default.min(smallest));
        if largest > smallest {
            let message = "largestUnit is smaller than smallestUnit";
            return Err(self.fail(ErrorKind::Range, message));
        }
        if let Some(limit) = smallest.limit() {
            self.check_step(step, limit, false)?;
        }
        Ok(Rounding {
            largest,
            smallest,
            step,
            mode: if is_since { mode.negated() } else { mode },
        })
    }
}
