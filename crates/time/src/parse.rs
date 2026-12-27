//! Dates and times as text, as RFC 9557 and ISO 8601 write them.

use crate::days_in_month;
use crate::plain::{Date, Fault, Outcome, Time};

/// What a text says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    /// The date. A missing year is 1972, a missing day is 1.
    pub date: Option<Date>,
    /// The time.
    pub time: Option<Time>,
    /// Whether `Z` stands for universal time.
    pub is_universal: bool,
    /// The nanoseconds from universal time, and whether seconds were written.
    pub offset: Option<(i64, bool)>,
    /// The time zone in brackets.
    pub zone: Option<String>,
    /// The calendar in brackets.
    pub calendar: Option<String>,
    /// Whether the year is missing.
    pub lacks_year: bool,
    /// Whether the day is missing.
    pub lacks_day: bool,
}

/// What is said about text that means nothing.
const BAD: Fault = Fault::Range("The text is not a valid date or time");

/// Reads text from the start.
#[derive(Clone)]
struct Reader<'t> {
    /// What is left.
    rest: &'t [u8],
}

impl<'t> Reader<'t> {
    /// Returns the next character.
    fn peek(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    /// Skips a character if it comes next.
    fn skip(&mut self, wanted: u8) -> bool {
        let is_next = self.peek() == Some(wanted);
        if is_next {
            self.rest = &self.rest[1..];
        }
        is_next
    }

    /// Reads a number with a fixed count of digits.
    fn digits(&mut self, count: usize) -> Option<u32> {
        let digits = self.rest.get(..count)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.rest = &self.rest[count..];
        let add = |value, digit: &u8| value * 10 + u32::from(digit - b'0');
        Some(digits.iter().fold(0, add))
    }

    /// Reads a number of two digits that is at most `limit`.
    fn pair(&mut self, limit: u32) -> Option<u8> {
        self.digits(2)
            .filter(|value| *value <= limit)
            .map(|value| value as u8)
    }

    /// Reads a sign.
    fn sign(&mut self) -> Option<i32> {
        if self.skip(b'+') {
            return Some(1);
        }
        self.skip(b'-').then_some(-1)
    }

    /// Reads a year.
    fn year(&mut self) -> Option<i32> {
        let Some(sign) = self.sign() else {
            return self.digits(4).map(|year| year as i32);
        };
        let year = self.digits(6)? as i32;
        (sign > 0 || year != 0).then_some(sign * year)
    }

    /// Reads a month.
    fn month(&mut self) -> Option<u8> {
        self.pair(12).filter(|month| *month > 0)
    }

    /// Reads a date.
    fn date(&mut self) -> Option<Date> {
        let year = self.year()?;
        let has_dash = self.skip(b'-');
        let month = self.month()?;
        if self.skip(b'-') != has_dash {
            return None;
        }
        let day = self.pair(days_in_month(year.into(), month.into()))?;
        (day > 0).then_some(Date { year, month, day })
    }

    /// Reads a fraction of a second as nanoseconds.
    fn fraction(&mut self) -> Option<u32> {
        if !self.skip(b'.') && !self.skip(b',') {
            return Some(0);
        }
        let digits = self.rest.iter().take_while(|byte| byte.is_ascii_digit());
        let count = digits.count();
        if !(1..=9).contains(&count) {
            return None;
        }
        let value = self.digits(count)?;
        Some(value * 10u32.pow(9 - count as u32))
    }

    /// Reads a time.
    fn time(&mut self) -> Option<Time> {
        let hour = self.pair(23)?;
        let mut time = Time {
            hour,
            ..Time::default()
        };
        let has_colon = self.skip(b':');
        if !has_colon && !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return Some(time);
        }
        time.minute = self.pair(59)?;
        let goes_on = if has_colon {
            self.skip(b':')
        } else {
            self.peek().is_some_and(|byte| byte.is_ascii_digit())
        };
        if !goes_on {
            return Some(time);
        }
        time.second = self.pair(60)?.min(59);
        let ns = self.fraction()?;
        time.ms = (ns / 1_000_000) as u16;
        time.us = (ns / 1000 % 1000) as u16;
        time.ns = (ns % 1000) as u16;
        Some(time)
    }

    /// Reads an offset from universal time. Returns its nanoseconds and whether
    /// seconds were written.
    fn offset(&mut self) -> Option<(i64, bool)> {
        let sign = i64::from(self.sign()?);
        let mut seconds = i64::from(self.pair(23)?) * 3600;
        let has_colon = self.skip(b':');
        if !has_colon && !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return Some((sign * seconds * 1_000_000_000, false));
        }
        seconds += i64::from(self.pair(59)?) * 60;
        let goes_on = if has_colon {
            self.skip(b':')
        } else {
            self.peek().is_some_and(|byte| byte.is_ascii_digit())
        };
        if !goes_on {
            return Some((sign * seconds * 1_000_000_000, false));
        }
        seconds += i64::from(self.pair(59)?);
        let ns = i64::from(self.fraction()?);
        Some((sign * (seconds * 1_000_000_000 + ns), true))
    }

    /// Reads a date with an optional time and offset.
    fn date_time(&mut self, parsed: &mut Parsed) -> Option<()> {
        parsed.date = Some(self.date()?);
        if !self.skip(b'T') && !self.skip(b't') && !self.skip(b' ') {
            return Some(());
        }
        parsed.time = Some(self.time()?);
        self.zone_offset(parsed)
    }

    /// Reads `Z` or an offset if there is one.
    fn zone_offset(&mut self, parsed: &mut Parsed) -> Option<()> {
        if self.skip(b'Z') || self.skip(b'z') {
            parsed.is_universal = true;
        } else if matches!(self.peek(), Some(b'+' | b'-')) {
            parsed.offset = Some(self.offset()?);
        }
        Some(())
    }

    /// Reads what stands in brackets.
    fn annotations(&mut self, parsed: &mut Parsed) -> Option<()> {
        let mut is_first = true;
        let mut calendars = 0;
        let mut is_critical = false;
        while self.skip(b'[') {
            let critical = self.skip(b'!');
            let end = self.rest.iter().position(|byte| *byte == b']')?;
            let (inside, rest) = self.rest.split_at(end);
            self.rest = &rest[1..];
            let inside = std::str::from_utf8(inside).ok()?;
            match inside.split_once('=') {
                None if is_first && is_zone(inside) => parsed.zone = Some(inside.to_owned()),
                None => return None,
                Some((key, value)) => {
                    if !is_key(key) || !is_annotation(value) {
                        return None;
                    }
                    if key == "u-ca" {
                        calendars += 1;
                        is_critical |= critical;
                        parsed.calendar.get_or_insert_with(|| value.to_owned());
                    } else if critical {
                        return None;
                    }
                }
            }
            is_first = false;
        }
        let is_clear = calendars < 2 || !is_critical;
        (is_clear && self.rest.is_empty()).then_some(())
    }
}

/// Reports whether text can be the name of a time zone.
fn is_zone(text: &str) -> bool {
    if text.starts_with(['+', '-']) {
        return parse_offset_zone(text).is_some();
    }
    is_zone_name(text)
}

/// Reports whether text has the form of a name in the time zone database.
pub fn is_zone_name(text: &str) -> bool {
    text.split('/').all(|part| {
        let is_first = |c: char| c.is_ascii_alphabetic() || c == '.' || c == '_';
        let is_next = |c: char| is_first(c) || c.is_ascii_digit() || c == '+' || c == '-';
        part.starts_with(is_first) && part.chars().all(is_next)
    })
}

/// Reports whether text can be the key of an annotation.
fn is_key(text: &str) -> bool {
    let is_first = |c: char| c.is_ascii_lowercase() || c == '_';
    text.starts_with(is_first)
        && text
            .chars()
            .all(|c| is_first(c) || c.is_ascii_digit() || c == '-')
}

/// Reports whether text can be the value of an annotation.
pub fn is_annotation(text: &str) -> bool {
    text.split('-')
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Reads the offset of a time zone whose clocks never change. Returns its
/// minutes.
pub fn parse_offset_zone(text: &str) -> Option<i32> {
    let mut reader = Reader {
        rest: text.as_bytes(),
    };
    let (ns, has_seconds) = reader.offset()?;
    (reader.rest.is_empty() && !has_seconds).then_some((ns / 60_000_000_000) as i32)
}

/// Reads an offset from universal time in nanoseconds.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_offset(text: &str) -> Outcome<i64> {
    let mut reader = Reader {
        rest: text.as_bytes(),
    };
    match reader.offset() {
        Some((ns, _)) if reader.rest.is_empty() => Ok(ns),
        _ => Err(Fault::Range("The text is not a valid offset")),
    }
}

/// Reads text with a way to read all but its annotations.
fn read<'t>(
    text: &'t str,
    body: impl FnOnce(&mut Reader<'t>, &mut Parsed) -> Option<()>,
) -> Outcome<Parsed> {
    let mut reader = Reader {
        rest: text.as_bytes(),
    };
    let mut parsed = Parsed::default();
    body(&mut reader, &mut parsed)
        .and_then(|()| reader.annotations(&mut parsed))
        .ok_or(BAD)?;
    Ok(parsed)
}

/// Reads a date with an optional time and time zone.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_date_time(text: &str) -> Outcome<Parsed> {
    read(text, Reader::date_time)
}

/// Reads a date with an optional time where `Z` has no place.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_plain(text: &str) -> Outcome<Parsed> {
    let parsed = parse_date_time(text)?;
    if parsed.is_universal {
        let message = "Z is not allowed because the result has no time zone";
        return Err(Fault::Range(message));
    }
    Ok(parsed)
}

/// Reads an instant.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_instant(text: &str) -> Outcome<Parsed> {
    let parsed = parse_date_time(text)?;
    if parsed.time.is_none() || !parsed.is_universal && parsed.offset.is_none() {
        return Err(Fault::Range("An instant needs a time and an offset"));
    }
    Ok(parsed)
}

/// Reads a month with a year.
fn year_month(reader: &mut Reader, parsed: &mut Parsed) -> Option<()> {
    let year = reader.year()?;
    reader.skip(b'-');
    let month = reader.month()?;
    parsed.date = Some(Date {
        year,
        month,
        day: 1,
    });
    parsed.lacks_day = true;
    Some(())
}

/// Reads a day of a month.
fn month_day(reader: &mut Reader, parsed: &mut Parsed) -> Option<()> {
    if reader.skip(b'-') && !reader.skip(b'-') {
        return None;
    }
    let month = reader.month()?;
    reader.skip(b'-');
    let day = reader.pair(days_in_month(1972, month.into()))?;
    if day == 0 {
        return None;
    }
    parsed.date = Some(Date {
        year: 1972,
        month,
        day,
    });
    parsed.lacks_year = true;
    Some(())
}

/// Checks that text without a year or day has no calendar that needs it.
fn check_short(parsed: Parsed) -> Outcome<Parsed> {
    let calendar = parsed.calendar.as_deref();
    if calendar.is_some_and(|name| !name.eq_ignore_ascii_case("iso8601")) {
        let message = "A calendar other than iso8601 needs the whole date";
        return Err(Fault::Range(message));
    }
    Ok(parsed)
}

/// Reads a month with a year or a whole date.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_year_month(text: &str) -> Outcome<Parsed> {
    parse_plain(text).or_else(|fault| {
        let parsed = read(text, year_month).map_err(|_| fault)?;
        check_short(parsed)
    })
}

/// Reads a day of a month or a whole date.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_month_day(text: &str) -> Outcome<Parsed> {
    parse_plain(text).or_else(|fault| {
        let parsed = read(text, month_day).map_err(|_| fault)?;
        check_short(parsed)
    })
}

/// Reads a time or a date with a time.
///
/// # Errors
///
/// Fails for other text and for times that could also be a date.
pub fn parse_time(text: &str) -> Outcome<Parsed> {
    let only_time = |reader: &mut Reader, parsed: &mut Parsed| {
        parsed.time = Some(reader.time()?);
        reader.zone_offset(parsed)
    };
    let with_letter = |reader: &mut Reader, parsed: &mut Parsed| {
        if !reader.skip(b'T') && !reader.skip(b't') {
            return None;
        }
        only_time(reader, parsed)
    };
    let mut parsed = read(text, with_letter);
    if parsed.is_err() {
        parsed = read(text, only_time);
        if parsed.is_ok() && (read(text, month_day).is_ok() || read(text, year_month).is_ok()) {
            return Err(Fault::Range("The time could also be a date and needs a T"));
        }
    }
    let parsed = parsed.or_else(|_| parse_date_time(text))?;
    if parsed.time.is_none() {
        return Err(Fault::Range("The text has no time"));
    }
    if parsed.is_universal {
        let message = "Z is not allowed because the result has no time zone";
        return Err(Fault::Range(message));
    }
    Ok(parsed)
}

/// Reads text in any of the forms.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_any(text: &str) -> Outcome<Parsed> {
    parse_date_time(text)
        .or_else(|_| read(text, year_month))
        .or_else(|_| read(text, month_day))
        .or_else(|_| parse_time(text))
}

/// Reads a duration. Returns the numbers from years to nanoseconds.
///
/// # Errors
///
/// Fails for other text.
pub fn parse_duration(text: &str) -> Outcome<[f64; 10]> {
    let bad = Fault::Range("The text is not a valid duration");
    let mut reader = Reader {
        rest: text.as_bytes(),
    };
    let sign = f64::from(reader.sign().unwrap_or(1));
    if !reader.skip(b'P') && !reader.skip(b'p') {
        return Err(bad);
    }
    let mut parts = [0.0; 10];
    let mut next = 0;
    let mut is_time = false;
    let mut found = false;
    while !reader.rest.is_empty() {
        if !is_time && (reader.skip(b'T') || reader.skip(b't')) {
            is_time = true;
            next = 4;
        }
        let count = reader.rest.iter().take_while(|byte| byte.is_ascii_digit());
        let (digits, rest) = reader.rest.split_at(count.count());
        reader.rest = rest;
        let digits = std::str::from_utf8(digits).map_err(|_| bad)?;
        let value: f64 = digits.parse().map_err(|_| bad)?;
        let has_fraction = matches!(reader.peek(), Some(b'.' | b','));
        let fraction = i64::from(reader.fraction().ok_or(bad)?);
        let letters: &[u8] = if is_time { b"HMS" } else { b"YMWD" };
        let letter = reader.peek().ok_or(bad)?.to_ascii_uppercase();
        reader.rest = &reader.rest[1..];
        let place = letters.iter().position(|known| *known == letter);
        let place = place.ok_or(bad)? + if is_time { 4 } else { 0 };
        if place < next || has_fraction && (!is_time || !reader.rest.is_empty()) {
            return Err(bad);
        }
        parts[place] = value;
        if has_fraction {
            let small = fraction * [3600, 60, 1][place - 4];
            let mut rest = small;
            for (at, size) in [
                (5, 60_000_000_000),
                (6, 1_000_000_000),
                (7, 1_000_000),
                (8, 1000),
                (9, 1),
            ] {
                if at > place {
                    parts[at] = (rest / size) as f64;
                    rest %= size;
                }
            }
        }
        next = place + 1;
        found = true;
    }
    if !found {
        return Err(bad);
    }
    Ok(parts.map(|part| if part == 0.0 { 0.0 } else { part * sign }))
}

#[cfg(test)]
mod tests {
    use super::{parse_date_time, parse_duration, parse_month_day, parse_time, parse_year_month};

    #[test]
    fn text_is_read() {
        let parsed = parse_date_time("2020-02-29T12:30:01.5+01:00[Europe/Berlin][u-ca=hebrew]");
        let parsed = parsed.unwrap_or_default();
        assert_eq!(parsed.time.map(|time| time.ms), Some(500));
        assert_eq!(parsed.offset, Some((3_600_000_000_000, false)));
        assert_eq!(parsed.zone.as_deref(), Some("Europe/Berlin"));
        assert_eq!(parsed.calendar.as_deref(), Some("hebrew"));
        for bad in [
            "2021-02-29",
            "-000000-01-01",
            "2020-0101",
            "2020-01-01[!a=b]",
        ] {
            assert!(parse_date_time(bad).is_err(), "{bad}");
        }
        assert!(parse_month_day("--12-25").is_ok());
        assert!(parse_year_month("202012").is_ok());
        assert!(parse_time("1214").is_err());
        assert!(parse_time("T1214").is_ok());
        assert_eq!(
            parse_duration("-P1Y2M3W4DT1.5H"),
            Ok([-1.0, -2.0, -3.0, -4.0, -1.0, -30.0, 0.0, 0.0, 0.0, 0.0])
        );
        for bad in ["P", "PT", "P1DT", "P1H", "PT1.5H1M", "P1M1Y"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }
}
