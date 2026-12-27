//! Dates and times without a time zone.

use crate::{DAY, civil_from_days, days_from_civil, days_in_month, weekday};

/// Nanoseconds of a day.
pub const DAY_NS: i128 = 86_400_000_000_000;

/// The largest number of days from 1970 to an instant.
const MOST_DAYS: i64 = 100_000_000;

/// The latest instant in nanoseconds since 1970. The earliest one is as far
/// away.
pub const LAST_INSTANT: i128 = MOST_DAYS as i128 * DAY_NS;

/// Why something cannot be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A number or text is out of range.
    Range(&'static str),
    /// Something has the wrong type or is missing.
    Type(&'static str),
}

/// The result of something that can fail.
pub type Outcome<T> = Result<T, Fault>;

/// What is said about dates that are too early or late.
pub const TOO_FAR: Fault = Fault::Range("The date is outside the supported range");

/// Whether numbers out of range are moved into it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// They are.
    Constrain,
    /// They are refused.
    Reject,
}

/// A date of the ISO 8601 calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    /// The year.
    pub year: i32,
    /// The month from 1.
    pub month: u8,
    /// The day from 1.
    pub day: u8,
}

/// A time of day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    /// The hour.
    pub hour: u8,
    /// The minute.
    pub minute: u8,
    /// The second.
    pub second: u8,
    /// The millisecond.
    pub ms: u16,
    /// The microsecond.
    pub us: u16,
    /// The nanosecond.
    pub ns: u16,
}

/// A date with a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime {
    /// The date.
    pub date: Date,
    /// The time.
    pub time: Time,
}

impl Date {
    /// Returns a date whose numbers may be out of range.
    ///
    /// # Errors
    ///
    /// Fails when they are out of range and must not be.
    pub fn regulate(year: f64, month: f64, day: f64, overflow: Overflow) -> Outcome<Date> {
        if year.abs() > 1_000_000.0 {
            return Err(TOO_FAR);
        }
        let (month, day) = match overflow {
            Overflow::Constrain => {
                let month = month.clamp(1.0, 12.0);
                let last = days_in_month(year as i64, month as u32);
                (month, day.clamp(1.0, f64::from(last)))
            }
            Overflow::Reject => (month, day),
        };
        if !(1.0..=12.0).contains(&month) {
            return Err(Fault::Range("The month is out of range"));
        }
        if !(1.0..=f64::from(days_in_month(year as i64, month as u32))).contains(&day) {
            return Err(Fault::Range("The day is out of range"));
        }
        Ok(Date {
            year: year as i32,
            month: month as u8,
            day: day as u8,
        })
    }

    /// Returns the days since 1970.
    pub fn days(self) -> i64 {
        days_from_civil(self.year.into(), self.month.into(), self.day.into())
    }

    /// Returns the date some days after 1970.
    pub fn from_days(days: i64) -> Date {
        let (year, month, day) = civil_from_days(days);
        Date {
            year: year as i32,
            month: month as u8,
            day: day as u8,
        }
    }

    /// Returns the date some days after this one.
    pub fn plus(self, days: i64) -> Date {
        Date::from_days(self.days() + days)
    }

    /// Reports whether the date is in the range dates have.
    pub fn is_valid(self) -> bool {
        (-MOST_DAYS - 1..=MOST_DAYS).contains(&self.days())
    }

    /// Returns the date if it is in the range dates have.
    ///
    /// # Errors
    ///
    /// Fails if it is not.
    pub fn check(self) -> Outcome<Date> {
        if self.is_valid() {
            Ok(self)
        } else {
            Err(TOO_FAR)
        }
    }

    /// Reports whether the month of the date is in the range months have.
    pub fn is_valid_month(self) -> bool {
        let month = (self.year, self.month);
        ((-271_821, 4)..=(275_760, 9)).contains(&month)
    }

    /// Returns the day of the week from 1 for Monday to 7.
    pub fn weekday(self) -> u32 {
        match weekday(self.days()) {
            0 => 7,
            day => day,
        }
    }

    /// Returns the day of the year from 1.
    pub fn day_of_year(self) -> i64 {
        self.days() - days_from_civil(self.year.into(), 1, 1) + 1
    }

    /// Returns the number of the week and the year it belongs to.
    pub fn week(self) -> (i64, i32) {
        let thursday = self.days() + 4 - i64::from(self.weekday());
        let year = Date::from_days(thursday).year;
        let first = days_from_civil(year.into(), 1, 1);
        ((thursday - first) / 7 + 1, year)
    }

    /// Returns the date at a time.
    pub fn at(self, time: Time) -> DateTime {
        DateTime { date: self, time }
    }
}

impl Time {
    /// Noon.
    pub const NOON: Time = Time {
        hour: 12,
        minute: 0,
        second: 0,
        ms: 0,
        us: 0,
        ns: 0,
    };

    /// Returns the time for its parts, which may be out of range.
    ///
    /// # Errors
    ///
    /// Fails when they are out of range and must not be.
    pub fn regulate(parts: [f64; 6], overflow: Overflow) -> Outcome<Time> {
        let mut fixed = parts;
        let limits = [23.0, 59.0, 59.0, 999.0, 999.0, 999.0];
        for (part, limit) in fixed.iter_mut().zip(limits) {
            if overflow == Overflow::Constrain {
                *part = part.clamp(0.0, limit);
            } else if !(0.0..=limit).contains(part) {
                return Err(Fault::Range("The time is out of range"));
            }
        }
        let [hour, minute, second, ms, us, ns] = fixed;
        Ok(Time {
            hour: hour as u8,
            minute: minute as u8,
            second: second as u8,
            ms: ms as u16,
            us: us as u16,
            ns: ns as u16,
        })
    }

    /// Returns the nanoseconds since midnight.
    pub fn nanoseconds(self) -> i64 {
        let seconds =
            (i64::from(self.hour) * 60 + i64::from(self.minute)) * 60 + i64::from(self.second);
        let small = (i64::from(self.ms) * 1000 + i64::from(self.us)) * 1000 + i64::from(self.ns);
        seconds * 1_000_000_000 + small
    }

    /// Returns the time some nanoseconds after midnight of the same day.
    pub fn from_nanoseconds(ns: i64) -> Time {
        let seconds = ns / 1_000_000_000;
        Time {
            hour: (seconds / 3600) as u8,
            minute: (seconds / 60 % 60) as u8,
            second: (seconds % 60) as u8,
            ms: (ns / 1_000_000 % 1000) as u16,
            us: (ns / 1000 % 1000) as u16,
            ns: (ns % 1000) as u16,
        }
    }

    /// Returns the time that many nanoseconds after midnight and the days that
    /// went by.
    pub fn balance(ns: i128) -> (i64, Time) {
        let time = Time::from_nanoseconds(ns.rem_euclid(DAY_NS) as i64);
        (ns.div_euclid(DAY_NS) as i64, time)
    }

    /// Returns the parts from hours to nanoseconds.
    pub fn parts(self) -> [u16; 6] {
        [
            self.hour.into(),
            self.minute.into(),
            self.second.into(),
            self.ms,
            self.us,
            self.ns,
        ]
    }
}

impl DateTime {
    /// Returns the nanoseconds since 1970 as if it were in universal time.
    pub fn nanoseconds(self) -> i128 {
        i128::from(self.date.days()) * DAY_NS + i128::from(self.time.nanoseconds())
    }

    /// Returns the date and time some nanoseconds after 1970.
    pub fn from_nanoseconds(ns: i128) -> DateTime {
        let (days, time) = Time::balance(ns);
        Date::from_days(days).at(time)
    }

    /// Returns the seconds since 1970 as if it were in universal time.
    pub fn seconds(self) -> i64 {
        self.date.days() * DAY + self.time.nanoseconds() / 1_000_000_000
    }

    /// Reports whether it is in the range dates with times have.
    pub fn is_valid(self) -> bool {
        self.date.year.abs() < 300_000 && self.nanoseconds().abs() < LAST_INSTANT + DAY_NS
    }

    /// Returns the date and time if it is in the range they have.
    ///
    /// # Errors
    ///
    /// Fails if it is not.
    pub fn check(self) -> Outcome<DateTime> {
        if self.is_valid() {
            Ok(self)
        } else {
            Err(TOO_FAR)
        }
    }
}

/// Returns an instant if it is in the range instants have.
///
/// # Errors
///
/// Fails if it is not.
pub fn check_instant(ns: i128) -> Outcome<i128> {
    if ns.abs() <= LAST_INSTANT {
        Ok(ns)
    } else {
        Err(Fault::Range("The instant is outside the supported range"))
    }
}
