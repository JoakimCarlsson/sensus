//! Durations and the difference between two times.

use crate::calendar::{Calendar, Gap, Largest};
use crate::instant::{Disambiguation, TimeZone};
use crate::plain::{
    DAY_NS, Date, DateTime, Fault, LAST_INSTANT, Outcome, Overflow, Time, check_instant,
};
use crate::round::{Mode, ratio, round};
use std::cmp::Ordering;

/// Units of time from the largest to the smallest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[allow(missing_docs)]
pub enum Unit {
    Year,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    Microsecond,
    Nanosecond,
}

impl Unit {
    /// All units with their names.
    pub const ALL: [(&'static str, Unit); 10] = [
        ("year", Unit::Year),
        ("month", Unit::Month),
        ("week", Unit::Week),
        ("day", Unit::Day),
        ("hour", Unit::Hour),
        ("minute", Unit::Minute),
        ("second", Unit::Second),
        ("millisecond", Unit::Millisecond),
        ("microsecond", Unit::Microsecond),
        ("nanosecond", Unit::Nanosecond),
    ];

    /// Returns its name.
    pub fn name(self) -> &'static str {
        Self::ALL[self as usize].0
    }

    /// Returns its nanoseconds, with days of 24 hours.
    pub fn nanoseconds(self) -> i128 {
        match self {
            Unit::Year | Unit::Month => 0,
            Unit::Week => 7 * DAY_NS,
            Unit::Day => DAY_NS,
            Unit::Hour => 3_600_000_000_000,
            Unit::Minute => 60_000_000_000,
            Unit::Second => 1_000_000_000,
            Unit::Millisecond => 1_000_000,
            Unit::Microsecond => 1000,
            Unit::Nanosecond => 1,
        }
    }

    /// Reports whether its length depends on the calendar.
    pub fn needs_calendar(self) -> bool {
        self <= Unit::Week
    }

    /// Reports whether it counts days.
    pub fn is_date(self) -> bool {
        self <= Unit::Day
    }

    /// Returns the unit for differences between dates.
    fn largest(self) -> Largest {
        match self {
            Unit::Year => Largest::Year,
            Unit::Month => Largest::Month,
            Unit::Week => Largest::Week,
            _ => Largest::Day,
        }
    }

    /// Returns how many of the unit the next larger one has, for units smaller
    /// than days.
    pub fn limit(self) -> Option<i64> {
        match self {
            Unit::Hour => Some(24),
            Unit::Minute | Unit::Second => Some(60),
            Unit::Millisecond | Unit::Microsecond | Unit::Nanosecond => Some(1000),
            _ => None,
        }
    }
}

/// How something is rounded.
#[derive(Clone, Copy, Debug)]
pub struct Rounding {
    /// The largest unit of the result.
    pub largest: Unit,
    /// The unit to round to.
    pub smallest: Unit,
    /// A multiple of which the result is.
    pub step: i64,
    /// The direction.
    pub mode: Mode,
}

impl Rounding {
    /// Reports whether it changes nothing.
    fn is_exact(&self) -> bool {
        self.smallest == Unit::Nanosecond && self.step == 1
    }

    /// Returns the nanoseconds the result is a multiple of.
    fn step_ns(&self) -> i128 {
        self.smallest.nanoseconds() * i128::from(self.step)
    }
}

/// A duration as programs see it: the numbers of all units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Duration(pub [f64; 10]);

/// A duration to calculate with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exact {
    /// Years, months, weeks and days.
    pub date: Gap,
    /// The nanoseconds beside them.
    pub time: i128,
}

/// Nanoseconds a duration stays below.
const MOST_TIME: i128 = (1 << 53) * 1_000_000_000;

/// What is said about durations that are too long.
const TOO_LONG: Fault = Fault::Range("The duration is outside the supported range");

impl Duration {
    /// Returns its sign.
    pub fn sign(&self) -> i64 {
        let first = self.0.iter().find(|part| **part != 0.0);
        first.map_or(0, |part| if *part < 0.0 { -1 } else { 1 })
    }

    /// Returns the duration if it is valid.
    ///
    /// # Errors
    ///
    /// Fails when its numbers have different signs or are too large.
    pub fn check(self) -> Outcome<Duration> {
        let sign = self.sign() as f64;
        if self.0.iter().any(|part| part * sign < 0.0) {
            return Err(Fault::Range("The parts of a duration must have one sign"));
        }
        let [years, months, weeks, ..] = self.0;
        let is_long = [years, months, weeks]
            .iter()
            .any(|part| part.abs() >= 4_294_967_296.0);
        let is_huge = self.0.iter().any(|part| part.abs() >= 1e25);
        if is_long || is_huge || self.time_with_days().abs() >= MOST_TIME {
            return Err(TOO_LONG);
        }
        Ok(Duration(self.0.map(|part| part + 0.0)))
    }

    /// Returns the nanoseconds of hours and smaller units.
    pub fn time(&self) -> i128 {
        let small = Unit::ALL.iter().zip(self.0).skip(4);
        small
            .map(|((_, unit), part)| part as i128 * unit.nanoseconds())
            .sum()
    }

    /// Returns the nanoseconds of days and smaller units.
    fn time_with_days(&self) -> i128 {
        self.0[3] as i128 * DAY_NS + self.time()
    }

    /// Returns the duration to calculate with.
    pub fn exact(&self) -> Exact {
        let [years, months, weeks, days, ..] = self.0;
        Exact {
            date: [years, months, weeks, days].map(|part| part as i64),
            time: self.time(),
        }
    }

    /// Returns the duration to calculate with, where days have 24 hours.
    pub fn exact_with_days(&self) -> Exact {
        let mut exact = self.exact();
        exact.date[3] = 0;
        exact.time = self.time_with_days();
        exact
    }

    /// Returns its largest unit that is not zero.
    pub fn largest(&self) -> Unit {
        let units = Unit::ALL.iter().zip(self.0);
        let mut present = units.filter(|(_, part)| *part != 0.0);
        present
            .next()
            .map_or(Unit::Nanosecond, |((_, unit), _)| *unit)
    }

    /// Returns the duration in the other direction.
    #[must_use]
    pub fn negated(&self) -> Duration {
        Duration(self.0.map(|part| if part == 0.0 { 0.0 } else { -part }))
    }

    /// Adds another duration.
    ///
    /// # Errors
    ///
    /// Fails when the length of units depends on the calendar.
    pub fn plus(&self, other: &Duration) -> Outcome<Duration> {
        let largest = self.largest().min(other.largest());
        if largest.needs_calendar() {
            let message = "Years, months and weeks cannot be added without a date";
            return Err(Fault::Range(message));
        }
        let time = self.time_with_days() + other.time_with_days();
        if time.abs() >= MOST_TIME {
            return Err(TOO_LONG);
        }
        Exact { date: [0; 4], time }.spread(largest)
    }
}

/// Reads and writes the parts of a duration.
impl std::fmt::Display for Duration {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.text(None))
    }
}

impl Duration {
    /// Writes it as ISO 8601 has it, with some digits after the second or as
    /// many as needed.
    pub fn text(&self, digits: Option<u8>) -> String {
        use std::fmt::Write;
        let mut text = String::new();
        if self.sign() < 0 {
            text.push('-');
        }
        text.push('P');
        let start = text.len();
        for (part, letter) in self.0.iter().zip(["Y", "M", "W", "D"]) {
            if *part != 0.0 {
                let _ = write!(text, "{}{letter}", part.abs() as i128);
            }
        }
        let small: i128 = Unit::ALL
            .iter()
            .zip(self.0)
            .skip(6)
            .map(|((_, unit), part)| part.abs() as i128 * unit.nanoseconds())
            .sum();
        let has_date = text.len() > start;
        let (hours, minutes) = (self.0[4].abs(), self.0[5].abs());
        let is_short = has_date || hours != 0.0 || minutes != 0.0;
        let needs_seconds = small != 0 || digits.is_some() || !is_short;
        if hours != 0.0 || minutes != 0.0 || needs_seconds {
            text.push('T');
        }
        if hours != 0.0 {
            let _ = write!(text, "{}H", hours as i128);
        }
        if minutes != 0.0 {
            let _ = write!(text, "{}M", minutes as i128);
        }
        if needs_seconds {
            let _ = write!(text, "{}", small / 1_000_000_000);
            push_fraction(&mut text, (small % 1_000_000_000) as u32, digits);
            text.push('S');
        }
        text
    }
}

/// Writes the fraction of a second with some digits or as many as needed.
pub fn push_fraction(text: &mut String, ns: u32, digits: Option<u8>) {
    let all = format!("{ns:09}");
    let shown = match digits {
        Some(digits) => &all[..digits.into()],
        None => all.trim_end_matches('0'),
    };
    if !shown.is_empty() {
        text.push('.');
        text.push_str(shown);
    }
}

impl Exact {
    /// Returns its sign.
    pub fn sign(&self) -> i64 {
        let date = self.date.iter().find(|part| **part != 0);
        date.map_or(self.time.signum() as i64, |part| part.signum())
    }

    /// Reports whether the date part is zero.
    pub fn has_no_date(&self) -> bool {
        self.date == [0; 4]
    }

    /// Returns the numbers of all units, where time is counted in units up to
    /// the largest one.
    ///
    /// # Errors
    ///
    /// Fails when they are too large.
    pub fn spread(&self, largest: Unit) -> Outcome<Duration> {
        let [years, months, weeks, days] = self.date.map(|part| part as f64);
        let mut parts = [years, months, weeks, days, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut rest = self.time;
        for (_, unit) in &Unit::ALL[3..] {
            if *unit < largest {
                continue;
            }
            let size = unit.nanoseconds();
            parts[*unit as usize] += (rest / size) as f64;
            rest %= size;
        }
        Duration(parts).check()
    }
}

/// What a duration starts at.
#[derive(Clone, Debug)]
pub struct Origin {
    /// The date and time.
    pub local: DateTime,
    /// The nanoseconds since 1970, for dates without a time zone as if they
    /// were in universal time.
    pub ns: i128,
    /// The time zone.
    pub zone: Option<TimeZone>,
    /// The calendar.
    pub calendar: Calendar,
}

/// A rounded duration.
struct Nudged {
    /// The duration.
    duration: Exact,
    /// The unrounded number of units as a fraction.
    total: (i128, i128),
    /// The nanoseconds since 1970 of its end.
    end: i128,
    /// Whether a larger unit may be full now.
    has_grown: bool,
}

/// The two rounded durations around another one.
struct Window {
    /// The number of units of the shorter one.
    number: i64,
    /// The durations.
    dates: [Gap; 2],
    /// Where they end.
    ends: [i128; 2],
}

impl Origin {
    /// Makes the origin of durations for a date and time without a time zone.
    pub fn plain(local: DateTime, calendar: Calendar) -> Origin {
        Origin {
            local,
            ns: local.nanoseconds(),
            zone: None,
            calendar,
        }
    }

    /// Makes the origin of durations for an instant.
    pub fn zoned(ns: i128, zone: &TimeZone, calendar: Calendar) -> Origin {
        Origin {
            local: zone.local(ns),
            ns,
            zone: Some(zone.clone()),
            calendar,
        }
    }

    /// Returns the nanoseconds since 1970 of a date and time.
    fn instant(&self, local: DateTime) -> Outcome<i128> {
        match &self.zone {
            Some(zone) => zone.instant_for(local, Disambiguation::Compatible),
            None => Ok(local.nanoseconds()),
        }
    }

    /// Returns the date some years, months, weeks and days later.
    fn date_after(&self, gap: Gap) -> Outcome<Date> {
        self.calendar.add(self.local.date, gap, Overflow::Constrain)
    }

    /// Returns the nanoseconds since 1970 some years, months, weeks and days
    /// later.
    fn after(&self, gap: Gap) -> Outcome<i128> {
        self.instant(self.date_after(gap)?.at(self.local.time))
    }

    /// Adds a duration to an instant.
    ///
    /// # Errors
    ///
    /// Fails when the result is out of range.
    pub fn plus(&self, duration: &Exact, overflow: Overflow) -> Outcome<i128> {
        let mut ns = self.ns;
        if !duration.has_no_date() {
            let date = self
                .calendar
                .add(self.local.date, duration.date, overflow)?;
            ns = self.instant(date.at(self.local.time).check()?)?;
        }
        check_instant(ns + duration.time)
    }

    /// Returns the difference to another date and time.
    fn difference(&self, to: DateTime, largest: Unit) -> Exact {
        let mut time = i128::from(to.time.nanoseconds() - self.local.time.nanoseconds());
        let mut end = to.date;
        let direction = to.date.cmp(&self.local.date) as i128;
        if time.signum() == -direction && direction != 0 {
            end = end.plus(-direction as i64);
            time += direction * DAY_NS;
        }
        let unit = largest.min(Unit::Day).largest();
        let mut date = self.calendar.until(self.local.date, end, unit);
        if !largest.is_date() {
            time += i128::from(date[3]) * DAY_NS;
            date[3] = 0;
        }
        Exact { date, time }
    }

    /// Returns the rounded difference to another date and time.
    ///
    /// # Errors
    ///
    /// Fails when something is out of range.
    pub fn until(&self, to: DateTime, rounding: &Rounding) -> Outcome<Exact> {
        if self.local == to {
            return Ok(Exact::default());
        }
        self.local.check()?;
        to.check()?;
        let gap = self.difference(to, rounding.largest);
        if rounding.is_exact() {
            return Ok(gap);
        }
        self.round(gap, to.nanoseconds(), rounding)
    }

    /// Returns the rounded difference to another date, for dates at midnight.
    ///
    /// # Errors
    ///
    /// Fails when something is out of range.
    pub fn until_date(&self, to: Date, rounding: &Rounding) -> Outcome<Exact> {
        if self.local.date == to {
            return Ok(Exact::default());
        }
        let unit = rounding.largest.largest();
        let gap = Exact {
            date: self.calendar.until(self.local.date, to, unit),
            time: 0,
        };
        if rounding.smallest == Unit::Day && rounding.step == 1 {
            return Ok(gap);
        }
        self.round(gap, to.at(Time::default()).nanoseconds(), rounding)
    }

    /// Returns the difference to an instant in the time zone.
    fn zoned_difference(&self, zone: &TimeZone, ns: i128, largest: Unit) -> Outcome<Exact> {
        if ns == self.ns {
            return Ok(Exact::default());
        }
        let end = zone.local(ns);
        if end.date == self.local.date {
            return Ok(Exact {
                date: [0; 4],
                time: ns - self.ns,
            });
        }
        let sign = if ns < self.ns { -1 } else { 1 };
        let clock = end.time.nanoseconds() - self.local.time.nanoseconds();
        let most = if sign > 0 { 2 } else { 1 };
        let mut back = i64::from(clock.signum() == -sign);
        let mut middle = end.date;
        let mut time = 0;
        while back <= most {
            middle = end.date.plus(-back * sign);
            time = ns - self.instant(middle.at(self.local.time))?;
            if time.signum() as i64 != -sign {
                break;
            }
            back += 1;
        }
        let unit = largest.min(Unit::Day).largest();
        let date = self.calendar.until(self.local.date, middle, unit);
        Ok(Exact { date, time })
    }

    /// Returns the rounded difference to an instant.
    ///
    /// # Errors
    ///
    /// Fails when something is out of range.
    pub fn until_instant(&self, ns: i128, rounding: &Rounding) -> Outcome<Exact> {
        let zone = match &self.zone {
            Some(zone) if rounding.largest.is_date() => zone,
            _ => {
                return Ok(Exact {
                    date: [0; 4],
                    time: round(ns - self.ns, rounding.step_ns(), rounding.mode),
                });
            }
        };
        let gap = self.zoned_difference(zone, ns, rounding.largest)?;
        if rounding.is_exact() {
            return Ok(gap);
        }
        self.round(gap, ns, rounding)
    }

    /// Returns the difference to an instant or date in one unit.
    ///
    /// # Errors
    ///
    /// Fails when something is out of range.
    pub fn total(&self, to: DateTime, ns: i128, unit: Unit) -> Outcome<f64> {
        let gap = match &self.zone {
            Some(_) if !unit.is_date() => Exact {
                date: [0; 4],
                time: ns - self.ns,
            },
            Some(zone) => self.zoned_difference(zone, ns, unit)?,
            None if self.local == to => return Ok(0.0),
            None => {
                self.local.check()?;
                to.check()?;
                self.difference(to, unit)
            }
        };
        if unit.needs_calendar() || self.zone.is_some() && unit == Unit::Day {
            let rounding = Rounding {
                largest: unit,
                smallest: unit,
                step: 1,
                mode: Mode::Trunc,
            };
            let (value, by) = self.nudge_date(&gap, ns, &rounding)?.total;
            return Ok(ratio(value, by));
        }
        let time = gap.time + i128::from(gap.date[3]) * DAY_NS;
        Ok(ratio(time, unit.nanoseconds()))
    }

    /// Returns the rounded durations around a duration. They are one step
    /// further away if `shifts` is set.
    fn window(&self, gap: &Exact, sign: i64, rounding: &Rounding, shifts: bool) -> Outcome<Window> {
        let [years, months, weeks, days] = gap.date;
        let down = |value: i64| value / rounding.step * rounding.step;
        let step = rounding.step * sign;
        let mut number = match rounding.smallest {
            Unit::Year => down(years),
            Unit::Month => down(months),
            Unit::Week => {
                let start = self.date_after([years, months, 0, 0])?;
                let more = self.calendar.until(start, start.plus(days), Largest::Week);
                down(weeks + more[2])
            }
            _ => down(days),
        };
        if shifts {
            number += step;
        }
        let with = |number: i64| match rounding.smallest {
            Unit::Year => [number, 0, 0, 0],
            Unit::Month => [years, number, 0, 0],
            Unit::Week => [years, months, number, 0],
            _ => [years, months, weeks, number],
        };
        let dates = [with(number), with(number + step)];
        let start = if dates[0] == [0; 4] {
            self.ns
        } else {
            self.after(dates[0])?
        };
        Ok(Window {
            number,
            dates,
            ends: [start, self.after(dates[1])?],
        })
    }

    /// Rounds a duration to units whose length depends on the date.
    fn nudge_date(&self, gap: &Exact, end: i128, rounding: &Rounding) -> Outcome<Nudged> {
        let sign = if gap.sign() < 0 { -1 } else { 1 };
        let is_inside = |window: &Window| {
            let [from, to] = window.ends;
            if sign > 0 {
                from <= end && end <= to
            } else {
                to <= end && end <= from
            }
        };
        let mut window = self.window(gap, sign, rounding, false)?;
        let mut has_grown = false;
        if !is_inside(&window) {
            window = self.window(gap, sign, rounding, true)?;
            has_grown = true;
        }
        let [from, to] = window.ends;
        if from == to || !is_inside(&window) {
            return Err(Fault::Range("The time zone makes the duration unclear"));
        }
        let (done, whole) = ((end - from).abs(), (to - from).abs());
        let step = i128::from(rounding.step * sign);
        let total = i128::from(window.number) * whole + done * step;
        let is_odd = window.number / rounding.step % 2 != 0;
        let half = (done * 2).cmp(&whole);
        let up = done == whole || rounding.mode.rounds_up(sign < 0, done != 0, half, is_odd);
        let at = usize::from(up);
        Ok(Nudged {
            duration: Exact {
                date: window.dates[at],
                time: 0,
            },
            total: (total, whole),
            end: window.ends[at],
            has_grown: has_grown || up,
        })
    }

    /// Rounds the time of a duration in a time zone, whose days have different
    /// lengths.
    fn nudge_zoned(&self, gap: &Exact, rounding: &Rounding) -> Outcome<Nudged> {
        let sign = if gap.sign() < 0 { -1 } else { 1 };
        let start = self.date_after(gap.date)?;
        let from = self.instant(start.at(self.local.time))?;
        let to = self.instant(start.plus(sign).at(self.local.time))?;
        let span = to - from;
        if span.signum() as i64 != sign {
            return Err(Fault::Range("The time zone makes the duration unclear"));
        }
        let mut time = round(gap.time, rounding.step_ns(), rounding.mode);
        let beyond = time - span;
        let mut date = gap.date;
        let has_grown = beyond.signum() as i64 != -sign;
        let mut end = from + time;
        if has_grown {
            date[3] += sign;
            time = round(beyond, rounding.step_ns(), rounding.mode);
            end = to + time;
        }
        Ok(Nudged {
            duration: Exact { date, time },
            total: (0, 1),
            end,
            has_grown,
        })
    }

    /// Rounds a duration rounding to units of a fixed length.
    fn nudge_time(gap: &Exact, end: i128, rounding: &Rounding) -> Nudged {
        let time = gap.time + i128::from(gap.date[3]) * DAY_NS;
        let rounded = round(time, rounding.step_ns(), rounding.mode);
        let days = rounded / DAY_NS;
        let more = days - time / DAY_NS;
        let mut date = gap.date;
        let mut rest = rounded;
        date[3] = 0;
        if rounding.largest.is_date() {
            date[3] = days as i64;
            rest -= days * DAY_NS;
        }
        Nudged {
            duration: Exact { date, time: rest },
            total: (0, 1),
            end: end + rounded - time,
            has_grown: more != 0 && more.signum() == time.signum(),
        }
    }

    /// Turns full smaller units into larger ones.
    fn bubble(&self, nudged: &Nudged, sign: i64, largest: Unit, smallest: Unit) -> Outcome<Exact> {
        let mut duration = nudged.duration;
        let units = Unit::ALL[largest as usize..smallest as usize].iter();
        for (_, unit) in units.rev() {
            if *unit == Unit::Week && largest != Unit::Week {
                continue;
            }
            let [years, months, weeks, _] = duration.date;
            let date = match unit {
                Unit::Year => [years + sign, 0, 0, 0],
                Unit::Month => [years, months + sign, 0, 0],
                _ => [years, months, weeks + sign, 0],
            };
            let beyond = (nudged.end - self.after(date)?).signum() as i64;
            if beyond == -sign {
                break;
            }
            duration = Exact { date, time: 0 };
        }
        Ok(duration)
    }

    /// Rounds a duration that ends at some nanoseconds since 1970.
    fn round(&self, gap: Exact, end: i128, rounding: &Rounding) -> Outcome<Exact> {
        let smallest = rounding.smallest;
        let sign = if gap.sign() < 0 { -1 } else { 1 };
        let is_zoned = self.zone.is_some();
        let nudged = if smallest.needs_calendar() || is_zoned && smallest == Unit::Day {
            self.nudge_date(&gap, end, rounding)?
        } else if is_zoned {
            self.nudge_zoned(&gap, rounding)?
        } else {
            Self::nudge_time(&gap, end, rounding)
        };
        let first = smallest.min(Unit::Day);
        if !nudged.has_grown || smallest == Unit::Week || rounding.largest >= first {
            return Ok(nudged.duration);
        }
        self.bubble(&nudged, sign, rounding.largest, first)
    }
}

/// Compares two durations from the same origin, if one is needed.
///
/// # Errors
///
/// Fails when it is needed and missing or something is out of range.
pub fn compare(one: &Duration, two: &Duration, origin: Option<&Origin>) -> Outcome<Ordering> {
    let (first, second) = (one.exact(), two.exact());
    let largest = one.largest().min(two.largest());
    if let Some(origin) = origin
        && origin.zone.is_some()
        && largest.is_date()
    {
        let ends = [first, second].map(|gap| origin.plus(&gap, Overflow::Constrain));
        return Ok(ends[0]?.cmp(&ends[1]?));
    }
    let mut days = [first.date[3], second.date[3]];
    if largest.needs_calendar() {
        let origin = origin.ok_or(Fault::Range("The durations need relativeTo"))?;
        for (days, gap) in days.iter_mut().zip([first, second]) {
            *days = origin.date_after(gap.date)?.days() - origin.local.date.days();
        }
    }
    let total = |days: i64, gap: Exact| {
        let time = i128::from(days) * DAY_NS + gap.time;
        Some(time)
            .filter(|time| time.abs() < MOST_TIME)
            .ok_or(TOO_LONG)
    };
    Ok(total(days[0], first)?.cmp(&total(days[1], second)?))
}

impl Duration {
    /// Returns the date some time after a date at midnight, and the time.
    fn target(&self, origin: &Origin) -> Outcome<DateTime> {
        let exact = self.exact_with_days();
        let (days, time) = Time::balance(exact.time);
        let mut date = self.exact().date;
        date[3] = days;
        Ok(origin.date_after(date)?.at(time))
    }

    /// Rounds it, beginning at the origin if there is one.
    ///
    /// # Errors
    ///
    /// Fails when the origin is needed and missing or something is out of
    /// range.
    pub fn round(&self, rounding: &Rounding, origin: Option<&Origin>) -> Outcome<Duration> {
        let largest = rounding.largest;
        if let Some(origin) = origin {
            if origin.zone.is_some() {
                let end = origin.plus(&self.exact(), Overflow::Constrain)?;
                let rounded = origin.until_instant(end, rounding)?;
                return rounded.spread(largest.max(Unit::Hour));
            }
            let end = self.target(origin)?;
            return origin.until(end, rounding)?.spread(largest);
        }
        if self.largest().needs_calendar() || largest.needs_calendar() {
            let message = "Years, months and weeks need relativeTo";
            return Err(Fault::Range(message));
        }
        let time = round(self.time_with_days(), rounding.step_ns(), rounding.mode);
        if time.abs() >= MOST_TIME {
            return Err(TOO_LONG);
        }
        Exact { date: [0; 4], time }.spread(largest)
    }

    /// Returns it in one unit, beginning at the origin if there is one.
    ///
    /// # Errors
    ///
    /// Fails when the origin is needed and missing or something is out of
    /// range.
    pub fn total(&self, unit: Unit, origin: Option<&Origin>) -> Outcome<f64> {
        if let Some(origin) = origin {
            if origin.zone.is_some() {
                let end = origin.plus(&self.exact(), Overflow::Constrain)?;
                return origin.total(origin.local, end, unit);
            }
            let end = self.target(origin)?;
            return origin.total(end, end.nanoseconds(), unit);
        }
        if self.largest().needs_calendar() || unit.needs_calendar() {
            let message = "Years, months and weeks need relativeTo";
            return Err(Fault::Range(message));
        }
        Ok(ratio(self.time_with_days(), unit.nanoseconds()))
    }
}

/// Returns the rounded difference between two instants.
///
/// # Errors
///
/// Fails when it is too long.
pub fn between(one: i128, two: i128, rounding: &Rounding) -> Outcome<Duration> {
    debug_assert!(one.abs() <= LAST_INSTANT && two.abs() <= LAST_INSTANT);
    let time = round(two - one, rounding.step_ns(), rounding.mode);
    Exact { date: [0; 4], time }.spread(rounding.largest)
}
