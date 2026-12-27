//! Calendars other than the ISO 8601 one, which they are converted to.

use crate::days_from_civil;
use crate::is_leap;
use crate::plain::{Date, Fault, Outcome, Overflow, TOO_FAR};
use std::cmp::Ordering;

/// Calendars.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Calendar {
    Iso,
    Buddhist,
    Chinese,
    Coptic,
    Dangi,
    EthioAa,
    Ethiopic,
    Gregory,
    Hebrew,
    Indian,
    IslamicCivil,
    IslamicTbla,
    IslamicUmalqura,
    Japanese,
    Persian,
    Roc,
}

/// A month by its number and whether it is a leap month that comes after the
/// month with the number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonthCode {
    /// The number.
    pub number: u8,
    /// Whether it is a leap month.
    pub is_leap: bool,
}

impl MonthCode {
    /// Reads a code such as `M05L`.
    pub fn parse(text: &str) -> Option<MonthCode> {
        let rest = text.strip_prefix('M')?;
        let (digits, is_leap) = match rest.strip_suffix('L') {
            Some(digits) => (digits, true),
            None => (rest, false),
        };
        if digits.len() != 2 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number = digits.parse().ok()?;
        (number > 0 || is_leap).then_some(MonthCode { number, is_leap })
    }
}

impl std::fmt::Display for MonthCode {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let suffix = if self.is_leap { "L" } else { "" };
        write!(out, "M{:02}{suffix}", self.number)
    }
}

/// The months of a year.
#[derive(Clone, Copy, Debug)]
struct Year {
    /// The days from 1970 to its first day.
    start: i64,
    /// The lengths of its months.
    lengths: [u8; 13],
    /// How many months it has.
    months: u8,
    /// The number of the leap month among all months, or 0.
    leap: u8,
}

impl Year {
    /// Makes a year whose months have 30 days if their bit is set, or 29.
    fn of_moons(start: i64, long: u32, months: u8, leap: u8) -> Year {
        let mut lengths = [0; 13];
        for (at, length) in lengths.iter_mut().enumerate().take(months.into()) {
            *length = 29 + (long >> at & 1) as u8;
        }
        Year {
            start,
            lengths,
            months,
            leap,
        }
    }

    /// Returns the number of days.
    fn days(&self) -> i64 {
        self.lengths.iter().map(|length| i64::from(*length)).sum()
    }

    /// Returns the days before a month.
    fn before(&self, month: u8) -> i64 {
        let lengths = self.lengths.iter().take(usize::from(month) - 1);
        lengths.map(|length| i64::from(*length)).sum()
    }

    /// Returns the number of days of a month.
    fn length(&self, month: u8) -> u8 {
        self.lengths[usize::from(month) - 1]
    }

    /// Returns the code of a month.
    fn code(&self, month: u8) -> MonthCode {
        let is_later = self.leap != 0 && month >= self.leap;
        MonthCode {
            number: month - u8::from(is_later),
            is_leap: self.leap != 0 && month == self.leap,
        }
    }

    /// Returns the number of the month with a code, if the year has it.
    fn month(&self, code: MonthCode) -> Option<u8> {
        if code.is_leap {
            return (self.leap != 0 && code.number + 1 == self.leap).then_some(self.leap);
        }
        let is_later = self.leap != 0 && code.number >= self.leap;
        let month = code.number + u8::from(is_later);
        (code.number > 0 && month <= self.months).then_some(month)
    }
}

/// A date as a calendar shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The era.
    pub era: Option<&'static str>,
    /// The year of the era.
    pub era_year: Option<i32>,
    /// The year.
    pub year: i32,
    /// The number of the month among all months of the year.
    pub month: u8,
    /// The code of the month.
    pub code: MonthCode,
    /// The day.
    pub day: u8,
    /// The day of the year.
    pub day_of_year: u16,
    /// The number of days of the month.
    pub days_in_month: u8,
    /// The number of days of the year.
    pub days_in_year: u16,
    /// The number of months of the year.
    pub months_in_year: u8,
    /// Whether the year is longer than others.
    pub is_leap: bool,
}

/// Data made by `tools/calendars.mjs`.
static DATA: &[u8] = include_bytes!("calendars.bin");

/// The years of the Chinese and Korean calendars in the data.
const MOON_YEARS: std::ops::RangeInclusive<i32> = 1900..=2102;

/// The years of the calendar of Umm al-Qura in the data.
const QURA_YEARS: std::ops::RangeInclusive<i32> = 1300..=1600;

/// The Persian years that the rule of 33 years has as leap years though the one
/// after them is.
const PERSIAN_SHIFTS: [i32; 78] = [
    1502, 1601, 1634, 1667, 1700, 1733, 1766, 1799, 1832, 1865, 1898, 1931, 1964, 1997, 2030, 2059,
    2063, 2096, 2129, 2158, 2162, 2191, 2195, 2224, 2228, 2257, 2261, 2290, 2294, 2323, 2327, 2356,
    2360, 2389, 2393, 2422, 2426, 2455, 2459, 2488, 2492, 2521, 2525, 2554, 2558, 2587, 2591, 2620,
    2624, 2653, 2657, 2686, 2690, 2719, 2723, 2748, 2752, 2756, 2781, 2785, 2789, 2818, 2822, 2847,
    2851, 2855, 2880, 2884, 2888, 2913, 2917, 2921, 2946, 2950, 2954, 2979, 2983, 2987,
];

/// The eras of the Japanese calendar with their first day, the last one first.
const JAPANESE_ERAS: [(&str, Date); 5] = [
    ("reiwa", date(2019, 5, 1)),
    ("heisei", date(1989, 1, 8)),
    ("showa", date(1926, 12, 25)),
    ("taisho", date(1912, 7, 30)),
    ("meiji", date(1873, 1, 1)),
];

/// Makes a date.
const fn date(year: i32, month: u8, day: u8) -> Date {
    Date { year, month, day }
}

/// Milliseconds of a day.
const DAY_MS: i64 = 86_400_000;

/// Returns the last time a repeating event happened before the end of a day.
/// `first` is a time at which it happened, in milliseconds since 1970.
fn last_before(day: i64, first: i64, period: i64) -> i64 {
    let end = (day + 1) * DAY_MS - 1;
    first + (end - first).div_euclid(period) * period
}

/// Returns a year of the Chinese or Korean calendar with months of the average
/// length, for years where nobody knows better.
fn average_moons(year: i32, is_korean: bool) -> Year {
    const MOON: i64 = 2_551_442_876;
    const TERM: i64 = 31_556_952_000 / 12;
    let east = match (year < 1900, is_korean) {
        (true, _) => 27_940_000,
        (false, true) => 9 * 3_600_000,
        (false, false) => 8 * 3_600_000,
    };
    let solstice = days_from_civil(1999, 12, 22) * DAY_MS + (7 * 60 + 44) * 60_000 + east;
    let new_moon = days_from_civil(2000, 1, 6) * DAY_MS + (18 * 60 + 14) * 60_000 + east;
    let day_of = |time: i64| time.div_euclid(DAY_MS);
    let mut term = last_before(
        days_from_civil(year.into(), 1, 1) - 1,
        solstice,
        31_556_952_000,
    );
    let mut moon = last_before(day_of(term), new_moon, MOON);
    let mut number = -2;
    let mut had_leap = false;
    loop {
        let is_leap = day_of(moon + MOON) <= day_of(term) && !had_leap;
        if number >= 0 && !is_leap {
            break;
        }
        if is_leap {
            had_leap = true;
        } else {
            number += 1;
            term += TERM;
        }
        moon += MOON;
    }
    let start = day_of(moon);
    let (mut long, mut months, mut leap) = (0, 0, 0);
    loop {
        let is_leap = day_of(moon + MOON) <= day_of(term) && !had_leap;
        if number >= 12 && !is_leap {
            break;
        }
        long |= u32::from(day_of(moon + MOON) - day_of(moon) == 30) << months;
        months += 1;
        if is_leap {
            had_leap = true;
            leap = months;
        } else {
            number += 1;
            term += TERM;
        }
        moon += MOON;
        if number == 10 {
            had_leap = false;
        }
    }
    Year::of_moons(start, long, months, leap)
}

/// Returns a year of the Chinese calendar, or of the Korean one.
fn moons(year: i32, is_korean: bool) -> Year {
    if !MOON_YEARS.contains(&year) {
        return average_moons(year, is_korean);
    }
    let count = (MOON_YEARS.end() - MOON_YEARS.start() + 1) as usize;
    let at = (year - MOON_YEARS.start()) as usize + if is_korean { count } else { 0 };
    let packed = &DATA[at * 3..at * 3 + 3];
    let packed = u32::from_le_bytes([packed[0], packed[1], packed[2], 0]);
    let leap = (packed >> 13 & 15) as u8;
    let start = days_from_civil(year.into(), 1, 1) + i64::from(packed >> 17);
    Year::of_moons(start, packed, 12 + u8::from(leap != 0), leap)
}

/// Returns a year of an Islamic calendar that follows a cycle of 30 years.
fn hijri(year: i32, epoch: i64) -> Year {
    let year = i64::from(year);
    let is_leap = (14 + 11 * year).rem_euclid(30) < 11;
    let start = epoch + (year - 1) * 354 + (3 + 11 * year).div_euclid(30);
    let long = 0b0101_0101_0101 | u32::from(is_leap) << 11;
    Year::of_moons(start, long, 12, 0)
}

/// The first day of the Islamic calendar if it was a Friday.
const HIJRA: i64 = days_from_civil(622, 7, 19);

/// Returns a year of the calendar of Umm al-Qura.
fn umm_al_qura(year: i32) -> Year {
    if !QURA_YEARS.contains(&year) {
        return hijri(year, HIJRA);
    }
    let count = (MOON_YEARS.end() - MOON_YEARS.start() + 1) as usize;
    let data = &DATA[count * 6..];
    let at = (year - QURA_YEARS.start()) as usize;
    let bits = |at: usize| u32::from(u16::from_le_bytes([data[at * 2], data[at * 2 + 1]]));
    let long_months: u32 = (0..at).map(|at| bits(at).count_ones()).sum();
    let start = days_from_civil(1882, 11, 12) + at as i64 * 348 + i64::from(long_months);
    Year::of_moons(start, bits(at), 12, 0)
}

/// Returns the days from the first day of the Hebrew calendar to a year.
fn hebrew_start(year: i64) -> i64 {
    let months = (235 * year - 234).div_euclid(19);
    let parts = 12_084 + 13_753 * months;
    let day = months * 29 + parts.div_euclid(25_920);
    if (3 * (day + 1)).rem_euclid(7) < 3 {
        day + 1
    } else {
        day
    }
}

/// Returns the first day of a Hebrew year since 1970.
fn hebrew_new_year(year: i64) -> i64 {
    const EPOCH: i64 = days_from_civil(-3760, 9, 7);
    let [before, this, after] = [year - 1, year, year + 1].map(hebrew_start);
    let delay = if after - this == 356 {
        2
    } else {
        i64::from(this - before == 382)
    };
    EPOCH + this + delay
}

/// Returns a year of the Hebrew calendar.
fn hebrew(year: i32) -> Year {
    let year = i64::from(year);
    let start = hebrew_new_year(year);
    let days = hebrew_new_year(year + 1) - start;
    let is_leap = (7 * year + 1).rem_euclid(19) < 7;
    let is_full = days % 10 == 5;
    let is_short = days % 10 == 3;
    let mut long = 0b0101_0101_0101;
    if is_full {
        long |= 0b10;
    }
    if is_short {
        long &= !0b100;
    }
    if is_leap {
        long = long & 0b1_1111 | 1 << 5 | (long & !0b1_1111) << 1;
        return Year::of_moons(start, long, 13, 6);
    }
    Year::of_moons(start, long, 12, 0)
}

/// Returns a year of the Persian calendar.
fn persian(year: i32) -> Year {
    let is_leap = |year: i32| {
        let by_rule = |year: i32| (25 * i64::from(year) + 11).rem_euclid(33) < 8;
        if PERSIAN_SHIFTS.binary_search(&year).is_ok() {
            return false;
        }
        PERSIAN_SHIFTS.binary_search(&(year - 1)).is_ok() || by_rule(year)
    };
    let number = i64::from(year);
    let mut start = days_from_civil(622, 3, 21) + 365 * (number - 1);
    start += (8 * number + 21).div_euclid(33);
    if PERSIAN_SHIFTS.binary_search(&(year - 1)).is_ok() {
        start -= 1;
    }
    let mut lengths = [31, 31, 31, 31, 31, 31, 30, 30, 30, 30, 30, 29, 0];
    lengths[11] += u8::from(is_leap(year));
    Year {
        start,
        lengths,
        months: 12,
        leap: 0,
    }
}

/// Returns a year of the Indian national calendar.
fn indian(year: i32) -> Year {
    let gregorian = i64::from(year) + 78;
    let is_leap = is_leap(gregorian);
    let start = days_from_civil(gregorian, 3, 22) - i64::from(is_leap);
    let first = 30 + u8::from(is_leap);
    Year {
        start,
        lengths: [first, 31, 31, 31, 31, 31, 30, 30, 30, 30, 30, 30, 0],
        months: 12,
        leap: 0,
    }
}

/// Returns a year of the Coptic calendar or one that differs in the first day.
fn coptic(year: i32, epoch: i64) -> Year {
    let year = i64::from(year);
    let mut lengths = [30; 13];
    lengths[12] = 5 + u8::from(year.rem_euclid(4) == 3);
    Year {
        start: epoch + 365 * (year - 1) + year.div_euclid(4),
        lengths,
        months: 13,
        leap: 0,
    }
}

/// Returns a year of the Gregorian calendar.
fn gregorian(year: i32) -> Year {
    let year = i64::from(year);
    let february = 28 + u8::from(is_leap(year));
    Year {
        start: days_from_civil(year, 1, 1),
        lengths: [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31, 0],
        months: 12,
        leap: 0,
    }
}

/// The parts of a date given to a calendar. Numbers may be out of range.
#[derive(Clone, Debug, Default)]
pub struct Parts {
    /// The era.
    pub era: Option<String>,
    /// The year of the era.
    pub era_year: Option<f64>,
    /// The year.
    pub year: Option<f64>,
    /// The number of the month.
    pub month: Option<f64>,
    /// The code of the month.
    pub code: Option<MonthCode>,
    /// The day.
    pub day: Option<f64>,
}

/// What a date is made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// A whole date.
    Date,
    /// A month of a year.
    YearMonth,
    /// A day of a month.
    MonthDay,
}

/// Years, months, weeks and days between two dates.
pub type Gap = [i64; 4];

/// The largest part of a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Largest {
    /// Years.
    Year,
    /// Months.
    Month,
    /// Weeks.
    Week,
    /// Days.
    Day,
}

/// The largest number of a year any calendar has.
const MOST_YEARS: f64 = 400_000.0;

impl Calendar {
    /// All calendars with their names.
    pub const ALL: [(&'static str, Calendar); 16] = [
        ("buddhist", Calendar::Buddhist),
        ("chinese", Calendar::Chinese),
        ("coptic", Calendar::Coptic),
        ("dangi", Calendar::Dangi),
        ("ethioaa", Calendar::EthioAa),
        ("ethiopic", Calendar::Ethiopic),
        ("gregory", Calendar::Gregory),
        ("hebrew", Calendar::Hebrew),
        ("indian", Calendar::Indian),
        ("islamic-civil", Calendar::IslamicCivil),
        ("islamic-tbla", Calendar::IslamicTbla),
        ("islamic-umalqura", Calendar::IslamicUmalqura),
        ("iso8601", Calendar::Iso),
        ("japanese", Calendar::Japanese),
        ("persian", Calendar::Persian),
        ("roc", Calendar::Roc),
    ];

    /// Finds a calendar by its name in any case.
    pub fn find(name: &str) -> Option<Calendar> {
        let lower = name.to_ascii_lowercase();
        let lower = match lower.as_str() {
            "islamicc" => "islamic-civil",
            "ethiopic-amete-alem" => "ethioaa",
            other => other,
        };
        let found = Self::ALL.iter().find(|(known, _)| *known == lower);
        found.map(|(_, calendar)| *calendar)
    }

    /// Returns its name.
    pub fn name(self) -> &'static str {
        let found = Self::ALL.iter().find(|(_, known)| *known == self);
        found.map_or("iso8601", |(name, _)| name)
    }

    /// Returns what to add to a Gregorian year, for calendars that share all
    /// else.
    fn gregorian_shift(self) -> Option<i32> {
        match self {
            Calendar::Iso | Calendar::Gregory | Calendar::Japanese => Some(0),
            Calendar::Buddhist => Some(543),
            Calendar::Roc => Some(-1911),
            _ => None,
        }
    }

    /// Reports whether its dates have eras.
    pub fn has_eras(self) -> bool {
        !matches!(self, Calendar::Iso | Calendar::Chinese | Calendar::Dangi)
    }

    /// Reports whether it has leap months.
    fn has_leap_months(self) -> bool {
        matches!(self, Calendar::Chinese | Calendar::Dangi | Calendar::Hebrew)
    }

    /// Returns the months of a year.
    fn year(self, year: i32) -> Year {
        if let Some(shift) = self.gregorian_shift() {
            return gregorian(year - shift);
        }
        match self {
            Calendar::Chinese => moons(year, false),
            Calendar::Dangi => moons(year, true),
            Calendar::Hebrew => hebrew(year),
            Calendar::Indian => indian(year),
            Calendar::Persian => persian(year),
            Calendar::IslamicTbla => hijri(year, HIJRA - 1),
            Calendar::IslamicUmalqura => umm_al_qura(year),
            Calendar::Coptic => coptic(year, days_from_civil(284, 8, 29)),
            Calendar::Ethiopic => coptic(year, days_from_civil(8, 8, 27)),
            Calendar::EthioAa => coptic(year, days_from_civil(-5492, 7, 17)),
            _ => hijri(year, HIJRA),
        }
    }

    /// Returns the year a day belongs to.
    fn year_of(self, days: i64) -> (i32, Year) {
        let (first, length) = match self {
            Calendar::Chinese | Calendar::Dangi => (days_from_civil(1, 2, 10), 365.2425),
            Calendar::Hebrew => (days_from_civil(-3760, 9, 7), 365.2468),
            Calendar::Indian => (days_from_civil(79, 3, 22), 365.2425),
            Calendar::Persian => (days_from_civil(622, 3, 21), 365.2424),
            Calendar::Coptic => (days_from_civil(284, 8, 29), 365.25),
            Calendar::Ethiopic => (days_from_civil(8, 8, 27), 365.25),
            Calendar::EthioAa => (days_from_civil(-5492, 7, 17), 365.25),
            _ => (HIJRA, 354.36667),
        };
        let mut number = ((days - first) as f64 / length).floor() as i32 + 1;
        let mut year = self.year(number);
        while days < year.start {
            number -= 1;
            year = self.year(number);
        }
        while days >= year.start + year.days() {
            number += 1;
            year = self.year(number);
        }
        (number, year)
    }

    /// Returns a date as the calendar shows it.
    pub fn show(self, date: Date) -> Shown {
        let days = date.days();
        let (number, year) = match self.gregorian_shift() {
            Some(shift) => (date.year + shift, gregorian(date.year)),
            None => self.year_of(days),
        };
        let mut day = days - year.start;
        let mut month = 1;
        while day >= i64::from(year.length(month)) {
            day -= i64::from(year.length(month));
            month += 1;
        }
        let days_in_year = year.days() as u16;
        let (era, era_year) = self.era(number, date);
        let is_leap = match self {
            Calendar::Chinese | Calendar::Dangi | Calendar::Hebrew => year.leap != 0,
            Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::IslamicUmalqura => {
                days_in_year == 355
            }
            _ => days_in_year == 366,
        };
        Shown {
            era,
            era_year,
            year: number,
            month,
            code: year.code(month),
            day: day as u8 + 1,
            day_of_year: (days - year.start) as u16 + 1,
            days_in_month: year.length(month),
            days_in_year,
            months_in_year: year.months,
            is_leap,
        }
    }

    /// Returns the era of a year and the year in it.
    fn era(self, year: i32, date: Date) -> (Option<&'static str>, Option<i32>) {
        let split = |after, before| {
            if year > 0 {
                (Some(after), Some(year))
            } else {
                (Some(before), Some(1 - year))
            }
        };
        match self {
            Calendar::Iso | Calendar::Chinese | Calendar::Dangi => (None, None),
            Calendar::Gregory => split("ce", "bce"),
            Calendar::Japanese => {
                let era = JAPANESE_ERAS.iter().find(|(_, start)| date >= *start);
                match era {
                    Some(("meiji", _)) => (Some("meiji"), Some(year - 1867)),
                    Some((name, start)) => (Some(name), Some(year - start.year + 1)),
                    None => split("ce", "bce"),
                }
            }
            Calendar::Roc => split("roc", "broc"),
            Calendar::Ethiopic if year <= 0 => (Some("aa"), Some(year + 5500)),
            Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::IslamicUmalqura => {
                split("ah", "bh")
            }
            Calendar::Buddhist => (Some("be"), Some(year)),
            Calendar::EthioAa => (Some("aa"), Some(year)),
            Calendar::Indian => (Some("shaka"), Some(year)),
            Calendar::Persian => (Some("ap"), Some(year)),
            Calendar::Coptic | Calendar::Ethiopic | Calendar::Hebrew => (Some("am"), Some(year)),
        }
    }

    /// Returns the year for the year of an era.
    fn year_in_era(self, era: &str, year: f64) -> Outcome<f64> {
        let found = match (self, era) {
            (Calendar::Gregory | Calendar::Japanese, "ce" | "ad")
            | (Calendar::Roc, "roc")
            | (Calendar::Buddhist, "be")
            | (Calendar::EthioAa, "aa")
            | (Calendar::Indian, "shaka")
            | (Calendar::Persian, "ap")
            | (Calendar::Coptic | Calendar::Ethiopic | Calendar::Hebrew, "am")
            | (Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::IslamicUmalqura, "ah") => {
                Some(year)
            }
            (Calendar::Gregory | Calendar::Japanese, "bce" | "bc")
            | (Calendar::Roc, "broc")
            | (Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::IslamicUmalqura, "bh") => {
                Some(1.0 - year)
            }
            (Calendar::Ethiopic, "aa") => Some(year - 5500.0),
            (Calendar::Japanese, "meiji") => Some(year + 1867.0),
            (Calendar::Japanese, _) => JAPANESE_ERAS
                .iter()
                .find(|(name, _)| *name == era)
                .map(|(_, start)| year + f64::from(start.year) - 1.0),
            _ => None,
        };
        found.ok_or(Fault::Range("The calendar has no such era"))
    }

    /// Reports whether some year has a month with a code.
    fn knows(self, code: MonthCode) -> bool {
        match self {
            Calendar::Chinese | Calendar::Dangi => (1..=12).contains(&code.number),
            Calendar::Hebrew if code.is_leap => code.number == 5,
            Calendar::Coptic | Calendar::Ethiopic | Calendar::EthioAa => {
                !code.is_leap && (1..=13).contains(&code.number)
            }
            _ => !code.is_leap && (1..=12).contains(&code.number),
        }
    }

    /// Returns the number of the month with a code, or of the one that takes
    /// its place in a year without it.
    fn month_for(self, year: &Year, code: MonthCode, overflow: Overflow) -> Outcome<u8> {
        if let Some(month) = year.month(code) {
            return Ok(month);
        }
        if overflow == Overflow::Reject || !code.is_leap {
            return Err(Fault::Range("The year has no such month"));
        }
        let number = code.number + u8::from(self == Calendar::Hebrew);
        let other = MonthCode {
            number,
            is_leap: false,
        };
        year.month(other)
            .ok_or(Fault::Range("The year has no such month"))
    }

    /// Checks that all parts are there and agree. Finds out the year.
    ///
    /// # Errors
    ///
    /// Fails when one is missing or two contradict each other.
    fn resolve(self, parts: &mut Parts, purpose: Purpose) -> Outcome<()> {
        let has_year = parts.year.is_some() || parts.era_year.is_some();
        if parts.era.is_some() != parts.era_year.is_some() {
            return Err(Fault::Type("era and eraYear must be given together"));
        }
        let needs_year = purpose != Purpose::MonthDay
            || self != Calendar::Iso && (parts.month.is_some() || parts.code.is_none());
        if needs_year && !has_year {
            return Err(Fault::Type("The year is missing"));
        }
        if purpose != Purpose::YearMonth && parts.day.is_none() {
            return Err(Fault::Type("The day is missing"));
        }
        if parts.month.is_none() && parts.code.is_none() {
            return Err(Fault::Type("The month is missing"));
        }
        if let (Some(era), Some(era_year)) = (&parts.era, parts.era_year) {
            let year = self.year_in_era(era, era_year)?;
            if parts.year.is_some_and(|given| given != year) {
                return Err(Fault::Range("year and eraYear do not agree"));
            }
            parts.year = Some(year);
        }
        if parts.year.is_some_and(|year| year.abs() > MOST_YEARS) && self != Calendar::Iso {
            return Err(TOO_FAR);
        }
        if let Some(code) = parts.code {
            if !self.knows(code) {
                return Err(Fault::Range("The calendar has no such month code"));
            }
            if let Some(month) = parts.month {
                let expected = match parts.year {
                    Some(year) if self.has_leap_months() => {
                        self.month_for(&self.year(year as i32), code, Overflow::Constrain)?
                    }
                    _ => code.number,
                };
                if f64::from(expected) != month {
                    return Err(Fault::Range("month and monthCode do not agree"));
                }
            }
        }
        Ok(())
    }

    /// Returns the date for parts that were checked.
    fn build(self, parts: &Parts, day: f64, overflow: Overflow) -> Outcome<Date> {
        let number = parts.year.unwrap_or(0.0);
        if number.abs() > MOST_YEARS {
            return Err(TOO_FAR);
        }
        let year = self.year(number as i32);
        let mut month = match parts.code {
            Some(code) => f64::from(self.month_for(&year, code, overflow)?),
            None => parts.month.unwrap_or(1.0),
        };
        if overflow == Overflow::Constrain {
            month = month.clamp(1.0, year.months.into());
        }
        if !(1.0..=f64::from(year.months)).contains(&month) {
            return Err(Fault::Range("The month is out of range"));
        }
        let month = month as u8;
        let last = f64::from(year.length(month));
        let day = if overflow == Overflow::Constrain {
            day.clamp(1.0, last)
        } else {
            day
        };
        if !(1.0..=last).contains(&day) {
            return Err(Fault::Range("The day is out of range"));
        }
        let days = year.start + year.before(month) + day as i64 - 1;
        Ok(Date::from_days(days))
    }

    /// Returns the date with the given parts.
    ///
    /// # Errors
    ///
    /// Fails when they are missing, contradict each other or are out of range.
    pub fn date_from(self, parts: &mut Parts, overflow: Overflow) -> Outcome<Date> {
        self.resolve(parts, Purpose::Date)?;
        self.build(parts, parts.day.unwrap_or(1.0), overflow)?
            .check()
    }

    /// Returns the first day of the month with the given parts.
    ///
    /// # Errors
    ///
    /// Fails when they are missing, contradict each other or are out of range.
    pub fn year_month_from(self, parts: &mut Parts, overflow: Overflow) -> Outcome<Date> {
        self.resolve(parts, Purpose::YearMonth)?;
        let date = self.build(parts, 1.0, overflow)?;
        if date.is_valid_month() {
            Ok(date)
        } else {
            Err(TOO_FAR)
        }
    }

    /// Returns the date that stands for a day of a month in all years.
    ///
    /// # Errors
    ///
    /// Fails when parts are missing, contradict each other or are out of range.
    pub fn month_day_from(self, parts: &mut Parts, overflow: Overflow) -> Outcome<Date> {
        self.resolve(parts, Purpose::MonthDay)?;
        let day = parts.day.unwrap_or(1.0);
        if self == Calendar::Iso {
            let year = parts.year.unwrap_or(1972.0).rem_euclid(400.0);
            let month = parts.code.map(|code| f64::from(code.number));
            let month = month.or(parts.month).unwrap_or(1.0);
            let date = Date::regulate(year, month, day, overflow)?;
            return Ok(Date { year: 1972, ..date });
        }
        if parts.year.is_some() {
            let date = self.build(parts, day, overflow)?.check()?;
            let shown = self.show(date);
            return self.reference(shown.code, shown.day.into(), overflow);
        }
        let code = parts.code.unwrap_or(MonthCode {
            number: 1,
            is_leap: false,
        });
        self.reference(code, day, overflow)
    }

    /// Returns the date that stands for a day of a month in all years: the last
    /// one before 1973, or the first one after that.
    fn reference(self, code: MonthCode, day: f64, overflow: Overflow) -> Outcome<Date> {
        let last = date(1972, 12, 31).days();
        let (number, _) = self.year_of_any(last);
        let is_moon = matches!(self, Calendar::Chinese | Calendar::Dangi);
        let later = number + 1..=if is_moon { 2050 } else { number };
        let earliest = if is_moon {
            *MOON_YEARS.start()
        } else {
            number - 40
        };
        let find = |code: MonthCode, day: u8| {
            let on = |number: i32| {
                let year = self.year(number);
                let month = year.month(code)?;
                let days = year.start + year.before(month) + i64::from(day) - 1;
                (day <= year.length(month)).then_some(days)
            };
            let mut before = (earliest..=number).rev().filter_map(on);
            let found = before.find(|days| *days <= last);
            found.or_else(|| later.clone().find_map(on))
        };
        if day < 1.0 && overflow == Overflow::Reject {
            return Err(Fault::Range("The day is out of range"));
        }
        let first = day.clamp(1.0, 31.0) as u8;
        if first as f64 == day
            && let Some(days) = find(code, first)
        {
            return Ok(Date::from_days(days));
        }
        if overflow == Overflow::Reject {
            return Err(Fault::Range("The month has no such day"));
        }
        let mut first = first;
        let mut code = code;
        if is_moon {
            first = first.min(30);
            if code.is_leap && find(code, first).is_none() {
                code.is_leap = false;
            }
        }
        let found = (1..=first).rev().find_map(|day| find(code, day));
        let days = found.ok_or(Fault::Range("The calendar has no such month code"))?;
        Ok(Date::from_days(days))
    }

    /// Returns the year a day belongs to in any calendar.
    fn year_of_any(self, days: i64) -> (i32, Year) {
        match self.gregorian_shift() {
            Some(shift) => {
                let year = Date::from_days(days).year;
                (year + shift, gregorian(year))
            }
            None => self.year_of(days),
        }
    }

    /// Moves a month by a number of months.
    fn move_month(self, number: i32, month: u8, by: i64) -> Outcome<(i32, Year, u8)> {
        if by.abs() > 26 * MOST_YEARS as i64 {
            return Err(TOO_FAR);
        }
        let mut number = number;
        let mut month = i64::from(month) + by;
        if !self.has_leap_months() {
            let count = i64::from(self.year(number).months);
            number += (month - 1).div_euclid(count) as i32;
            month = (month - 1).rem_euclid(count) + 1;
            return Ok((number, self.year(number), month as u8));
        }
        let mut year = self.year(number);
        while month < 1 {
            number -= 1;
            year = self.year(number);
            month += i64::from(year.months);
        }
        while month > i64::from(year.months) {
            month -= i64::from(year.months);
            number += 1;
            year = self.year(number);
        }
        Ok((number, year, month as u8))
    }

    /// Adds years, months, weeks and days to a date.
    ///
    /// # Errors
    ///
    /// Fails when the result is out of range.
    pub fn add(self, date: Date, gap: Gap, overflow: Overflow) -> Outcome<Date> {
        let [years, months, weeks, days] = gap;
        let mut start = date;
        if years != 0 || months != 0 {
            let shown = self.show(date);
            if years.abs() > 2 * MOST_YEARS as i64 {
                return Err(TOO_FAR);
            }
            let number = shown.year + years as i32;
            if f64::from(number).abs() > MOST_YEARS {
                return Err(TOO_FAR);
            }
            let year = self.year(number);
            let month = self.month_for(&year, shown.code, overflow)?;
            let (_, year, month) = self.move_month(number, month, months)?;
            let last = year.length(month);
            if shown.day > last && overflow == Overflow::Reject {
                return Err(Fault::Range("The month has no such day"));
            }
            let day = i64::from(shown.day.min(last));
            start = Date::from_days(year.start + year.before(month) + day - 1);
        }
        let days = weeks
            .checked_mul(7)
            .and_then(|weeks| weeks.checked_add(days));
        let days = days
            .filter(|days| days.abs() < 1_000_000_000)
            .ok_or(TOO_FAR)?;
        start.plus(days).check()
    }

    /// Reports whether years and months after a date lead beyond another one.
    fn passes(self, sign: i64, from: &Shown, to: &Shown, years: i64, months: i64) -> bool {
        let is_beyond = |order: Ordering| match order {
            Ordering::Equal => false,
            Ordering::Less => sign < 0,
            Ordering::Greater => sign > 0,
        };
        let number = from.year + years as i32;
        let by_code = (number, from.code, from.day).cmp(&(to.year, to.code, to.day));
        if is_beyond(by_code) {
            return true;
        }
        let year = self.year(number);
        let moved = self
            .month_for(&year, from.code, Overflow::Constrain)
            .and_then(|month| self.move_month(number, month, months));
        let Ok((number, _, month)) = moved else {
            return true;
        };
        is_beyond((number, month, from.day).cmp(&(to.year, to.month, to.day)))
    }

    /// Returns the years, months, weeks and days from a date to another.
    pub fn until(self, one: Date, two: Date, largest: Largest) -> Gap {
        let days = two.days() - one.days();
        match largest {
            _ if days == 0 => return [0; 4],
            Largest::Day => return [0, 0, 0, days],
            Largest::Week => return [0, 0, days / 7, days % 7],
            _ => {}
        }
        let sign = days.signum();
        let (from, to) = (self.show(one), self.show(two));
        let mut years = 0;
        let apart = i64::from(to.year - from.year);
        if largest == Largest::Year {
            let mut next = if apart == 0 {
                sign
            } else {
                (apart - sign) * i64::from(apart != sign)
            };
            if next == 0 {
                next = sign;
            }
            while !self.passes(sign, &from, &to, next, 0) {
                years = next;
                next += sign;
            }
        }
        let mut months = 0;
        let mut next = sign;
        if largest == Largest::Month {
            let whole = if self.has_leap_months() {
                days / 30 - days / 2000 * i64::from(days.abs() > 4000)
            } else {
                apart * i64::from(from.months_in_year) + i64::from(to.month)
                    - i64::from(from.month)
                    - sign
            };
            if whole * sign > 0 && !self.passes(sign, &from, &to, 0, whole) {
                months = whole;
                next = whole + sign;
            }
        }
        while !self.passes(sign, &from, &to, years, next) {
            months = next;
            next += sign;
        }
        let start = self.add(one, [years, months, 0, 0], Overflow::Constrain);
        let rest = two.days() - start.map_or(one.days(), Date::days);
        [years, months, 0, rest]
    }
}

#[cfg(test)]
mod tests {
    use super::{Calendar, Largest, Parts, date};
    use crate::plain::{Date, Overflow};

    #[test]
    fn years_follow_each_other() {
        for (name, calendar) in Calendar::ALL {
            for number in -300_000..300_000 {
                let year = calendar.year(number);
                let next = calendar.year(number + 1);
                assert_eq!(year.start + year.days(), next.start, "{name} {number}");
            }
        }
    }

    #[test]
    fn dates_round_trip() {
        for (name, calendar) in Calendar::ALL {
            let mut days = -99_000_000;
            while days < 99_000_000 {
                let date = Date::from_days(days);
                let shown = calendar.show(date);
                let mut parts = Parts {
                    year: Some(shown.year.into()),
                    code: Some(shown.code),
                    month: Some(shown.month.into()),
                    day: Some(shown.day.into()),
                    ..Parts::default()
                };
                let back = calendar.date_from(&mut parts, Overflow::Reject);
                assert_eq!(back, Ok(date), "{name} {shown:?}");
                days += if days.abs() < 80_000 { 1 } else { 99_991 };
            }
        }
    }

    #[test]
    fn gaps_and_sums_match() {
        let (one, two) = (date(1983, 11, 27), date(2031, 4, 2));
        for (name, calendar) in Calendar::ALL {
            for largest in [Largest::Year, Largest::Month, Largest::Week, Largest::Day] {
                for (from, to) in [(one, two), (two, one)] {
                    let gap = calendar.until(from, to, largest);
                    let sum = calendar.add(from, gap, Overflow::Constrain);
                    assert_eq!(sum, Ok(to), "{name} {gap:?}");
                }
            }
        }
    }
}
