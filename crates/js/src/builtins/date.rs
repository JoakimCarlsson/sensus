//! `Date`.

use super::intl::Fields;
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, Hint, Proto, Vm};
use std::cell::Cell;
use time::{civil_from_days, days_from_civil, weekday};

/// Milliseconds of a day.
const DAY: f64 = 86_400_000.0;

/// The short names of the days of the week.
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// The short names of the months.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The time a date stands for, in milliseconds since 1970, or not a number.
pub struct DateData(pub Cell<f64>);

unsafe impl gc::Trace for DateData {
    fn trace(&self, _: &mut gc::Marker) {}
}

/// The parts of a time: year, month from 0, day, hour, minute, second and
/// millisecond.
type Parts = [f64; 7];

/// Returns the time in milliseconds since a day began for its parts.
fn make_time(hour: f64, minute: f64, second: f64, ms: f64) -> f64 {
    let whole = |value: f64| value.trunc();
    if ![hour, minute, second, ms]
        .iter()
        .all(|part| part.is_finite())
    {
        return f64::NAN;
    }
    whole(hour) * 3_600_000.0 + whole(minute) * 60_000.0 + whole(second) * 1000.0 + whole(ms)
}

/// Returns the days since 1970 of a date whose month and day may be out of
/// range.
fn make_day(year: f64, month: f64, day: f64) -> f64 {
    if !(year.is_finite() && month.is_finite() && day.is_finite()) {
        return f64::NAN;
    }
    let (year, month, day) = (year.trunc(), month.trunc(), day.trunc());
    let year = year + (month / 12.0).floor();
    if year.abs() > 400_000.0 {
        return f64::NAN;
    }
    let month = month.rem_euclid(12.0) as u32;
    days_from_civil(year as i64, month + 1, 1) as f64 + day - 1.0
}

/// Returns the time of a number of days and milliseconds.
fn make_date(day: f64, time: f64) -> f64 {
    let result = day * DAY + time;
    if result.is_finite() { result } else { f64::NAN }
}

/// Returns a time if it is in the range dates have.
pub(super) fn clip(time: f64) -> f64 {
    if time.abs() <= 8.64e15 {
        time.trunc() + 0.0
    } else {
        f64::NAN
    }
}

/// Returns the time of parts.
fn join(parts: Parts) -> f64 {
    let [year, month, day, hour, minute, second, ms] = parts;
    make_date(
        make_day(year, month, day),
        make_time(hour, minute, second, ms),
    )
}

/// Returns the parts of a time that is a number.
fn split(time: f64) -> Parts {
    let ms = time as i64;
    let days = ms.div_euclid(DAY as i64);
    let rest = ms.rem_euclid(DAY as i64);
    let (year, month, day) = civil_from_days(days);
    [
        year as f64,
        f64::from(month - 1),
        f64::from(day),
        (rest / 3_600_000) as f64,
        (rest / 60_000 % 60) as f64,
        (rest / 1000 % 60) as f64,
        (rest % 1000) as f64,
    ]
}

/// Adds zeros to a year.
fn year_text(year: f64) -> String {
    let sign = if year < 0.0 { "-" } else { "" };
    format!("{sign}{:04}", year.abs())
}

impl Vm {
    /// Returns the name of the local time at a second, in the language of the
    /// browser.
    fn zone_name(&self, second: i64) -> String {
        let mut known = self.zone_name.borrow_mut();
        if !(known.0..known.1).contains(&second) {
            let zone = self.zone.borrow();
            let span = zone.at(second);
            let tag = ::locale::Tag::parse(&self.language.borrow()).unwrap_or_default();
            let name = ::locale::dates::zone_name(&tag, &zone, second);
            *known = (span.start, span.end, name);
        }
        known.2.clone()
    }

    /// Returns the current time in milliseconds since 1970.
    pub fn now(&self) -> f64 {
        time::clock::date().as_millis() as f64
    }

    /// Makes a date.
    pub fn new_date(&self, time: f64) -> Obj {
        let shape = self.root_shape(Some(self.proto(Proto::Date)));
        Object::with(self, Kind::Object, shape, DateData(Cell::new(clip(time))))
    }

    /// Returns the milliseconds to add to a time to get local time.
    fn local_offset(&self, time: f64) -> f64 {
        let second = (time / 1000.0).floor() as i64;
        let (start, end, offset) = self.zone_span.get();
        if start <= second && second < end {
            return offset;
        }
        let zone = self.zone.borrow();
        let span = zone.at(second);
        let offset = f64::from(span.offset) * 1000.0;
        self.zone_span.set((span.start, span.end, offset));
        offset
    }

    /// Returns a time as local time.
    fn to_local(&self, time: f64) -> f64 {
        time + self.local_offset(time)
    }

    /// Returns the time for a local time.
    fn to_universal(&self, local: f64) -> f64 {
        if local.is_nan() || local.abs() > 8.65e15 {
            return f64::NAN;
        }
        let second = (local / 1000.0).floor() as i64;
        local - f64::from(self.zone.borrow().offset_for(second)) * 1000.0
    }

    /// Changes the local time zone, to the one of the machine for an empty name.
    /// Returns `false` if there is none with the name.
    pub fn set_zone(&self, name: &str) -> bool {
        let found = match name {
            "" => Some(time::Zone::local()),
            name => time::Zone::find(name).or_else(|| time::Zone::shifted(name)),
        };
        let Some(zone) = found else {
            return false;
        };
        *self.zone.borrow_mut() = zone;
        self.zone_span.set((0, 0, 0.0));
        self.zone_name.take();
        true
    }

    /// Returns the time of a date, or nothing for other values.
    pub fn date_of(value: Value) -> Option<f64> {
        let object = value.as_object()?;
        object.data::<DateData>().map(|data| data.0.get())
    }

    /// Returns a date as `toISOString` writes it.
    pub fn iso_of(object: Obj) -> Option<String> {
        let time = Vm::date_of(object.into())?;
        time.is_finite().then(|| iso_text(time))
    }

    /// Returns the time of the date a method was called on.
    fn this_time(&self, args: &Args) -> Result<f64> {
        Self::date_of(args.this)
            .ok_or_else(|| self.fail(ErrorKind::Type, "this is not a Date object."))
    }

    /// Changes the time of the date a method was called on.
    fn set_this_time(&self, args: &Args, time: f64) -> Value {
        let time = clip(time);
        if let Some(object) = args.this.as_object()
            && let Some(data) = object.data::<DateData>()
        {
            data.0.set(time);
        }
        Value::number(time)
    }

    /// Returns the date as `toString` writes it.
    fn date_text(time: f64) -> String {
        let [year, month, day, ..] = split(time);
        let name = DAYS[weekday((time / DAY).floor() as i64) as usize];
        let month = MONTHS[month as usize];
        format!("{name} {month} {day:02} {}", year_text(year))
    }

    /// Returns the time with its zone as `toString` writes it.
    fn time_text(&self, time: f64) -> String {
        let [.., hour, minute, second, _] = split(self.to_local(time));
        let offset = (self.local_offset(time) / 60_000.0) as i64;
        let sign = if offset < 0 { '-' } else { '+' };
        let (hours, minutes) = (offset.abs() / 60, offset.abs() % 60);
        let name = self.zone_name((time / 1000.0).floor() as i64);
        format!("{hour:02}:{minute:02}:{second:02} GMT{sign}{hours:02}{minutes:02} ({name})")
    }

    /// Returns a date as `toString` writes it.
    pub(super) fn date_string(&self, time: f64) -> String {
        if time.is_nan() {
            return "Invalid Date".to_owned();
        }
        let date = Self::date_text(self.to_local(time));
        format!("{date} {}", self.time_text(time))
    }

    /// Reads arguments as the parts of a time.
    fn read_parts(&self, args: &Args) -> Result<Parts> {
        let mut parts = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        for (part, value) in parts.iter_mut().zip(args.list) {
            *part = self.to_number(*value)?;
        }
        let year = parts[0].trunc();
        if (0.0..=99.0).contains(&year) {
            parts[0] = 1900.0 + year;
        }
        Ok(parts)
    }

    /// Returns the local time of a date text as `MM/DD/YYYY hh:mm:ss`. Text
    /// that is no date stands for the current time.
    pub fn stamp(&self, text: &str) -> String {
        let time = self.parse_date(text);
        let time = if time.is_nan() { self.now() } else { time };
        let [year, month, day, hour, minute, second, _] = split(self.to_local(time));
        let month = month as u32 + 1;
        format!("{month:02}/{day:02}/{year:04} {hour:02}:{minute:02}:{second:02}")
    }

    /// Returns the time text stands for, or not a number.
    pub fn parse_date(&self, text: &str) -> f64 {
        if text.trim_start().starts_with("-000000") {
            return f64::NAN;
        }
        let parsed = parse_iso(text.trim()).or_else(|| Legacy::parse(text));
        let Some((parts, offset)) = parsed else {
            return f64::NAN;
        };
        let local = join(parts);
        clip(match offset {
            Some(offset) => local - offset * 60_000.0,
            None => self.to_universal(local),
        })
    }
}

/// Reads a number with a fixed count of digits from the start of text.
fn take_digits(text: &mut &[u8], count: usize) -> Option<f64> {
    let digits = text.get(..count)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    *text = &text[count..];
    Some(
        digits
            .iter()
            .fold(0.0, |value, digit| value * 10.0 + f64::from(digit - b'0')),
    )
}

/// Skips a character. Returns `false` if another one comes next.
fn skip(text: &mut &[u8], wanted: u8) -> bool {
    let is_next = text.first() == Some(&wanted);
    if is_next {
        *text = &text[1..];
    }
    is_next
}

/// Reports whether text starts with a year of six digits, which a sign comes
/// before.
fn starts_with_year(text: &[u8]) -> bool {
    let count = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    count == 6
}

/// Reads the format of `toISOString` and its shorter forms. Returns the parts
/// and the minutes from universal time, or nothing for local time.
fn parse_iso(text: &str) -> Option<(Parts, Option<f64>)> {
    let mut rest = text.as_bytes();
    let mut parts = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    let is_negative = rest.first() == Some(&b'-');
    if is_negative || rest.first() == Some(&b'+') {
        rest = &rest[1..];
        let year = take_digits(&mut rest, 6)?;
        if is_negative && year == 0.0 {
            return None;
        }
        parts[0] = if is_negative { -year } else { year };
    } else {
        parts[0] = take_digits(&mut rest, 4)?;
    }
    if skip(&mut rest, b'-') {
        parts[1] = take_digits(&mut rest, 2)? - 1.0;
        if skip(&mut rest, b'-') {
            parts[2] = take_digits(&mut rest, 2)?;
        }
    }
    let is_date = (0.0..12.0).contains(&parts[1])
        && parts[2] >= 1.0
        && parts[2] <= time::days_in_month(parts[0] as i64, parts[1] as u32 + 1).into();
    if !is_date {
        return None;
    }
    if rest.is_empty() {
        return Some((parts, Some(0.0)));
    }
    if !skip(&mut rest, b'T') && !skip(&mut rest, b't') && !skip(&mut rest, b' ') {
        return None;
    }
    parts[3] = take_digits(&mut rest, 2)?;
    if !skip(&mut rest, b':') {
        return None;
    }
    parts[4] = take_digits(&mut rest, 2)?;
    if skip(&mut rest, b':') {
        parts[5] = take_digits(&mut rest, 2)?;
        if skip(&mut rest, b'.') {
            let count = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
            let (digits, after) = rest.split_at(count);
            rest = after;
            if digits.is_empty() {
                return None;
            }
            let digits = std::str::from_utf8(digits).ok()?;
            let fraction: String = format!("{digits:0<3}").chars().take(3).collect();
            parts[6] = fraction.parse().ok()?;
        }
    }
    let after_minutes = parts[4] + parts[5] + parts[6];
    let is_time = (parts[3] < 24.0 || (parts[3] == 24.0 && after_minutes == 0.0))
        && parts[4] < 60.0
        && parts[5] < 60.0;
    if !is_time {
        return None;
    }
    if rest.is_empty() {
        return Some((parts, None));
    }
    let mut offset = 0.0;
    if !skip(&mut rest, b'Z') && !skip(&mut rest, b'z') {
        let sign = match rest.first()? {
            b'+' => 1.0,
            b'-' => -1.0,
            _ => return None,
        };
        rest = &rest[1..];
        let hours = take_digits(&mut rest, 2)?;
        skip(&mut rest, b':');
        let minutes = take_digits(&mut rest, 2)?;
        if hours > 23.0 || minutes > 59.0 {
            return None;
        }
        offset = sign * (hours * 60.0 + minutes);
    }
    rest.is_empty().then_some((parts, Some(offset)))
}

/// Reads dates in the many formats people write.
#[derive(Default)]
struct Legacy {
    /// Numbers of the date with their count of digits.
    numbers: Vec<(f64, usize)>,
    /// The month from 0 if it has a name.
    month: Option<f64>,
    /// The hour, minute, second and millisecond.
    time: Vec<f64>,
    /// Whether `am` or `pm` was read, and which.
    is_afternoon: Option<bool>,
    /// The minutes from universal time.
    offset: Option<f64>,
}

impl Legacy {
    /// Reads a word. Returns `false` for one that does not belong into a date.
    fn word(&mut self, word: &str) -> bool {
        let word = word.to_ascii_lowercase();
        let start = word.get(..3).unwrap_or(&word);
        let is = |name: &&str| name.eq_ignore_ascii_case(start);
        if let Some(month) = MONTHS.iter().position(&is) {
            self.month = Some(month as f64);
            return true;
        }
        let zones = [
            ("z", 0.0),
            ("ut", 0.0),
            ("utc", 0.0),
            ("gmt", 0.0),
            ("est", -5.0),
            ("edt", -4.0),
            ("cst", -6.0),
            ("cdt", -5.0),
            ("mst", -7.0),
            ("mdt", -6.0),
            ("pst", -8.0),
            ("pdt", -7.0),
        ];
        if let Some((_, hours)) = zones.iter().find(|(name, _)| *name == word) {
            self.offset = Some(hours * 60.0);
            return true;
        }
        match word.as_str() {
            "am" => self.is_afternoon = Some(false),
            "pm" => self.is_afternoon = Some(true),
            _ => return DAYS.iter().any(is) || self.numbers.is_empty(),
        }
        true
    }

    /// Reads text. Returns its parts and the minutes from universal time.
    fn parse(text: &str) -> Option<(Parts, Option<f64>)> {
        let mut this = Legacy::default();
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let from = at;
            match bytes[at] {
                b'(' => {
                    let mut depth = 0;
                    while at < bytes.len() {
                        match bytes[at] {
                            b'(' => depth += 1,
                            b')' => depth -= 1,
                            _ => {}
                        }
                        at += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
                b'0'..=b'9' => {
                    while at < bytes.len() && bytes[at].is_ascii_digit() {
                        at += 1;
                    }
                    let value: f64 = text[from..at].parse().ok()?;
                    let after = bytes.get(at).copied();
                    let is_time = after == Some(b':') && this.time.is_empty()
                        || from > 0
                            && matches!(bytes[from - 1], b':' | b'.')
                            && !this.time.is_empty();
                    if is_time {
                        if bytes[from.max(1) - 1] == b'.' && from > 0 {
                            let digits: String =
                                format!("{:0<3}", &text[from..at]).chars().take(3).collect();
                            this.time.resize(3, 0.0);
                            this.time.push(digits.parse().ok()?);
                        } else {
                            this.time.push(value);
                        }
                    } else {
                        this.numbers.push((value, at - from));
                    }
                }
                sign @ (b'+' | b'-') if from == 0 && starts_with_year(&bytes[1..]) => {
                    let value: f64 = text[1..7].parse().ok()?;
                    this.numbers
                        .push((if sign == b'-' { -value } else { value }, 6));
                    at = 7;
                }
                sign @ (b'+' | b'-') => {
                    at += 1;
                    let has_clock = !this.time.is_empty() || this.offset.is_some();
                    let digits = bytes[at..].iter().take_while(|byte| byte.is_ascii_digit());
                    let count = digits.count();
                    if has_clock && count > 0 {
                        let value: f64 = text[at..at + count].parse().ok()?;
                        at += count;
                        let mut minutes = if count <= 2 {
                            value * 60.0
                        } else {
                            (value / 100.0).trunc() * 60.0 + value % 100.0
                        };
                        if count <= 2 && bytes.get(at) == Some(&b':') {
                            let mut rest = &bytes[at + 1..];
                            minutes += take_digits(&mut rest, 2)?;
                            at += 3;
                        }
                        this.offset = Some(if sign == b'-' { -minutes } else { minutes });
                    } else if sign == b'+' && !this.numbers.is_empty() {
                        return None;
                    }
                }
                byte if byte.is_ascii_alphabetic() => {
                    while at < bytes.len() && bytes[at].is_ascii_alphabetic() {
                        at += 1;
                    }
                    if !this.word(&text[from..at]) {
                        return None;
                    }
                }
                byte if byte.is_ascii() => at += 1,
                _ => at += text[at..].chars().next().map_or(1, char::len_utf8),
            }
        }
        this.finish()
    }

    /// Puts what was read together.
    fn finish(self) -> Option<(Parts, Option<f64>)> {
        let is_year = |(value, digits): (f64, usize)| digits >= 3 || value > 31.0;
        let missing = (2001.0, 4);
        let (year, month, day) = match (self.month, &self.numbers[..]) {
            (Some(month), [first]) if is_year(*first) => (*first, month, 1.0),
            (Some(month), [day]) => (missing, month, day.0),
            (Some(month), [first, second, ..]) => {
                if is_year(*first) {
                    (*first, month, second.0)
                } else {
                    (*second, month, first.0)
                }
            }
            (None, [first]) if is_year(*first) => (*first, 0.0, 1.0),
            (None, [month]) => (missing, month.0 - 1.0, 1.0),
            (None, [first, second]) if is_year(*first) => (*first, second.0 - 1.0, 1.0),
            (None, [month, day]) => (missing, month.0 - 1.0, day.0),
            (None, [first, second, third]) => {
                if is_year(*first) {
                    (*first, second.0 - 1.0, third.0)
                } else {
                    (*third, first.0 - 1.0, second.0)
                }
            }
            _ => return None,
        };
        let year = match year {
            (value, ..=2) if value < 50.0 => value + 2000.0,
            (value, ..=2) => value + 1900.0,
            (value, _) => value,
        };
        let part = |at: usize| self.time.get(at).copied().unwrap_or(0.0);
        let mut hour = part(0);
        if let Some(is_afternoon) = self.is_afternoon {
            if !(1.0..=12.0).contains(&hour) {
                return None;
            }
            hour = hour % 12.0 + if is_afternoon { 12.0 } else { 0.0 };
        }
        let is_valid = (0.0..12.0).contains(&month)
            && (1.0..=31.0).contains(&day)
            && (hour < 24.0 || (hour == 24.0 && part(1) + part(2) == 0.0))
            && part(1) < 60.0
            && part(2) < 60.0
            && self.time.len() <= 4;
        is_valid.then_some((
            [year, month, day, hour, part(1), part(2), part(3)],
            self.offset,
        ))
    }
}

/// `new Date()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Ok(vm.text(&vm.date_string(vm.now())));
    }
    let time = match args.list {
        [] => vm.now(),
        [only] => match Vm::date_of(*only) {
            Some(time) => time,
            None => {
                let value = vm.to_primitive(*only, Hint::Default)?;
                match value.as_string() {
                    Some(text) => vm.parse_date(&text.to_string()),
                    None => vm.to_number(value)?,
                }
            }
        },
        _ => vm.to_universal(join(vm.read_parts(args)?)),
    };
    let proto = vm.proto_for(args.new_target, Proto::Date)?;
    let data = DateData(Cell::new(clip(time)));
    Ok(Object::with(vm, Kind::Object, vm.root_shape(Some(proto)), data).into())
}

/// `Date.now`
fn now(vm: &Vm, _: &Args) -> Result {
    Ok(Value::number(vm.now()))
}

/// `Date.parse`
fn parse(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?;
    Ok(Value::number(vm.parse_date(&text.to_string())))
}

/// `Date.UTC`
fn utc(vm: &Vm, args: &Args) -> Result {
    Ok(Value::number(clip(join(vm.read_parts(args)?))))
}

/// The getters: a part of the time by its number, the day of the week for 7.
fn get<const PART: usize, const LOCAL: bool>(vm: &Vm, args: &Args) -> Result {
    let mut time = vm.this_time(args)?;
    if time.is_nan() {
        return Ok(Value::NAN);
    }
    if LOCAL {
        time = vm.to_local(time);
    }
    if PART == 7 {
        return Ok(Value::int(weekday((time / DAY).floor() as i64) as i32));
    }
    Ok(Value::number(split(time)[PART]))
}

/// The setters: they change the parts from a number on, up to the end of the
/// date or time.
fn set<const PART: usize, const LOCAL: bool>(vm: &Vm, args: &Args) -> Result {
    let time = vm.this_time(args)?;
    let end = if PART < 3 { 3 } else { 7 };
    let mut given = [f64::NAN; 4];
    let count = args.list.len().clamp(1, end - PART);
    for (at, value) in given.iter_mut().enumerate().take(count) {
        *value = vm.to_number(args.get(at))?;
    }
    let mut parts = if time.is_nan() {
        if PART > 0 {
            return Ok(Value::NAN);
        }
        split(0.0)
    } else if LOCAL {
        split(vm.to_local(time))
    } else {
        split(time)
    };
    parts[PART..PART + count].copy_from_slice(&given[..count]);
    let mut time = join(parts);
    if LOCAL {
        time = vm.to_universal(time);
    }
    Ok(vm.set_this_time(args, time))
}

/// `Date.prototype.getTime` and `valueOf`
fn get_time(vm: &Vm, args: &Args) -> Result {
    vm.this_time(args).map(Value::number)
}

/// `Date.prototype.setTime`
fn set_time(vm: &Vm, args: &Args) -> Result {
    vm.this_time(args)?;
    let time = vm.to_number(args.get(0))?;
    Ok(vm.set_this_time(args, time))
}

/// `Date.prototype.getTimezoneOffset`
fn zone_offset(vm: &Vm, args: &Args) -> Result {
    let time = vm.this_time(args)?;
    if time.is_nan() {
        return Ok(Value::NAN);
    }
    Ok(Value::number(-vm.local_offset(time) / 60_000.0 + 0.0))
}

/// `Date.prototype.getYear`
fn get_year(vm: &Vm, args: &Args) -> Result {
    let time = vm.this_time(args)?;
    if time.is_nan() {
        return Ok(Value::NAN);
    }
    Ok(Value::number(split(vm.to_local(time))[0] - 1900.0))
}

/// `Date.prototype.setYear`
fn set_year(vm: &Vm, args: &Args) -> Result {
    let time = vm.this_time(args)?;
    let year = vm.to_number(args.get(0))?;
    if year.is_nan() {
        return Ok(vm.set_this_time(args, f64::NAN));
    }
    let mut parts = if time.is_nan() {
        split(0.0)
    } else {
        split(vm.to_local(time))
    };
    let year = year.trunc();
    parts[0] = if (0.0..=99.0).contains(&year) {
        year + 1900.0
    } else {
        year
    };
    Ok(vm.set_this_time(args, vm.to_universal(join(parts))))
}

/// Returns text about a date, or `Invalid Date`.
fn written(vm: &Vm, args: &Args, write: impl Fn(f64) -> String) -> Result {
    let time = vm.this_time(args)?;
    if time.is_nan() {
        return Ok(vm.text("Invalid Date"));
    }
    Ok(vm.text(&write(time)))
}

/// `Date.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    written(vm, args, |time| vm.date_string(time))
}

/// `Date.prototype.toDateString`
fn to_date_string(vm: &Vm, args: &Args) -> Result {
    written(vm, args, |time| Vm::date_text(vm.to_local(time)))
}

/// `Date.prototype.toTimeString`
fn to_time_string(vm: &Vm, args: &Args) -> Result {
    written(vm, args, |time| vm.time_text(time))
}

/// Writes a date as people of a language do, with some of its fields.
fn to_locale(vm: &Vm, args: &Args, fields: Fields) -> Result {
    let time = vm.this_time(args)?;
    if time.is_nan() {
        return Ok(vm.text("Invalid Date"));
    }
    vm.date_to_locale(time, args, fields)
}

/// `Date.prototype.toUTCString`
fn to_utc_string(vm: &Vm, args: &Args) -> Result {
    written(vm, args, |time| {
        let [year, month, day, hour, minute, second, _] = split(time);
        let name = DAYS[weekday((time / DAY).floor() as i64) as usize];
        let (month, year) = (MONTHS[month as usize], year_text(year));
        format!("{name}, {day:02} {month} {year} {hour:02}:{minute:02}:{second:02} GMT")
    })
}

/// Returns a time in the format all programs understand.
pub(super) fn iso_text(time: f64) -> String {
    let [year, month, day, hour, minute, second, ms] = split(time);
    let year = if (0.0..=9999.0).contains(&year) {
        format!("{year:04}")
    } else {
        let sign = if year < 0.0 { '-' } else { '+' };
        format!("{sign}{:06}", year.abs())
    };
    let month = month + 1.0;
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

/// `Date.prototype.toISOString`
fn to_iso_string(vm: &Vm, args: &Args) -> Result {
    let time = vm.this_time(args)?;
    if time.is_nan() {
        return Err(vm.fail(ErrorKind::Range, "Invalid time value"));
    }
    Ok(vm.text(&iso_text(time)))
}

/// `Date.prototype.toJSON`
fn to_json(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.this)?;
    let value = vm.to_primitive(object.into(), Hint::Number)?;
    if value.as_number().is_some_and(|number| !number.is_finite()) {
        return Ok(Value::NULL);
    }
    let method = vm.get(object, vm.key("toISOString"))?;
    vm.call(method, object.into(), &[])
}

/// `Date.prototype[Symbol.toPrimitive]`
fn to_primitive(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.this.as_object() else {
        let message = "Date.prototype[Symbol.toPrimitive] was called on a non-object";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let hint = args.get(0).as_string();
    let is = |text: &str| hint.is_some_and(|hint| hint.is(text));
    let keys = &vm.state.keys;
    let order = if is("string") || is("default") {
        [keys.to_string, keys.value_of]
    } else if is("number") {
        [keys.value_of, keys.to_string]
    } else {
        let message = format!("Invalid hint: {}", vm.show(args.get(0)));
        return Err(vm.fail(ErrorKind::Type, &message));
    };
    for key in order {
        let method = vm.get(object, key)?;
        if method
            .as_object()
            .is_some_and(|method| method.is_callable())
        {
            let result = vm.call(method, args.this, &[])?;
            if !result.is_object() {
                return Ok(result);
            }
        }
    }
    Err(vm.fail(ErrorKind::Type, "Cannot convert object to primitive value"))
}

/// `Date.prototype.toTemporalInstant`
fn to_instant(vm: &Vm, args: &Args) -> Result {
    let time = vm.this_time(args)?;
    if time.is_nan() {
        return Err(vm.fail(ErrorKind::Range, "Invalid time value"));
    }
    Ok(vm.new_instant(time as i128 * 1_000_000))
}

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    let proto = vm.proto(Proto::Date);
    let class = vm.add_constructor("Date", 7, construct, proto);
    vm.add_methods(
        class,
        &[("now", 0, now), ("parse", 1, parse), ("UTC", 7, utc)],
    );
    vm.add_methods(
        proto,
        &[
            ("getDate", 0, get::<2, true>),
            ("getDay", 0, get::<7, true>),
            ("getFullYear", 0, get::<0, true>),
            ("getHours", 0, get::<3, true>),
            ("getMilliseconds", 0, get::<6, true>),
            ("getMinutes", 0, get::<4, true>),
            ("getMonth", 0, get::<1, true>),
            ("getSeconds", 0, get::<5, true>),
            ("getTime", 0, get_time),
            ("getTimezoneOffset", 0, zone_offset),
            ("getUTCDate", 0, get::<2, false>),
            ("getUTCDay", 0, get::<7, false>),
            ("getUTCFullYear", 0, get::<0, false>),
            ("getUTCHours", 0, get::<3, false>),
            ("getUTCMilliseconds", 0, get::<6, false>),
            ("getUTCMinutes", 0, get::<4, false>),
            ("getUTCMonth", 0, get::<1, false>),
            ("getUTCSeconds", 0, get::<5, false>),
            ("getYear", 0, get_year),
            ("setDate", 1, set::<2, true>),
            ("setFullYear", 3, set::<0, true>),
            ("setHours", 4, set::<3, true>),
            ("setMilliseconds", 1, set::<6, true>),
            ("setMinutes", 3, set::<4, true>),
            ("setMonth", 2, set::<1, true>),
            ("setSeconds", 2, set::<5, true>),
            ("setTime", 1, set_time),
            ("setUTCDate", 1, set::<2, false>),
            ("setUTCFullYear", 3, set::<0, false>),
            ("setUTCHours", 4, set::<3, false>),
            ("setUTCMilliseconds", 1, set::<6, false>),
            ("setUTCMinutes", 3, set::<4, false>),
            ("setUTCMonth", 2, set::<1, false>),
            ("setUTCSeconds", 2, set::<5, false>),
            ("setYear", 1, set_year),
            ("toDateString", 0, to_date_string),
            ("toLocaleDateString", 0, |vm, args| {
                to_locale(vm, args, Fields::Date)
            }),
            ("toLocaleString", 0, |vm, args| {
                to_locale(vm, args, Fields::Any)
            }),
            ("toLocaleTimeString", 0, |vm, args| {
                to_locale(vm, args, Fields::Time)
            }),
            ("toISOString", 0, to_iso_string),
            ("toTemporalInstant", 0, to_instant),
            ("toJSON", 1, to_json),
            ("toString", 0, to_string),
            ("toTimeString", 0, to_time_string),
            ("toUTCString", 0, to_utc_string),
            ("valueOf", 0, get_time),
        ],
    );
    let key = vm.key("toUTCString");
    if let Some(method) = vm.own_ordinary(proto, key) {
        vm.put(
            proto,
            vm.key("toGMTString"),
            method.value,
            Attributes::HIDDEN,
        );
    }
    let name = vm.key("[Symbol.toPrimitive]");
    let method = vm.new_native(name, 1, to_primitive, Vec::new());
    let key = vm.state.keys.to_primitive;
    vm.put(proto, key, method.into(), Attributes::CONFIGURABLE);
}
