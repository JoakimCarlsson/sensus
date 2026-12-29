//! Time zones.

use crate::{DAY, civil_from_days, days_from_civil, days_in_month, weekday};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

/// The database, see `tools/zones.py`.
static DATABASE: &[u8] = include_bytes!("zones.bin");

/// Zones that were read, by their name in lower case.
static KNOWN: LazyLock<Mutex<HashMap<String, Arc<Zone>>>> = LazyLock::new(Mutex::default);

/// A local time in a zone.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Local {
    /// Seconds to add to universal time.
    offset: i32,
    /// Whether it is daylight saving time.
    is_dst: bool,
    /// Its short name.
    name: String,
}

impl Local {
    /// Returns the span in which it holds.
    fn span(&self, start: i64, end: i64) -> Span<'_> {
        Span {
            start,
            end,
            offset: self.offset,
            is_dst: self.is_dst,
            name: &self.name,
        }
    }
}

/// A day of the year on which clocks change.
#[derive(Clone, Copy, Debug)]
enum Day {
    /// The day from 1 to 365, without counting February 29.
    Julian(i64),
    /// The day from 0 to 365.
    OfYear(i64),
    /// The month, the week from 1 to 5 for the last one, and the day of the
    /// week.
    OfMonth(u32, u32, u32),
}

/// When clocks change every year.
#[derive(Clone, Copy, Debug)]
struct Change {
    /// The day.
    day: Day,
    /// The seconds after its midnight in local time before the change.
    time: i64,
}

/// What holds after the last listed change.
#[derive(Clone, Debug)]
struct Rule {
    /// The time in winter.
    standard: Local,
    /// The time in summer with its start and end.
    summer: Option<(Local, Change, Change)>,
}

/// A time during which clocks do not change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span<'z> {
    /// Its first second, or the lowest number.
    pub start: i64,
    /// The second after it, or the highest number.
    pub end: i64,
    /// Seconds to add to universal time.
    pub offset: i32,
    /// Whether it is daylight saving time.
    pub is_dst: bool,
    /// The short name of the local time.
    pub name: &'z str,
}

/// A time zone.
#[derive(Debug)]
pub struct Zone {
    /// Its name.
    pub name: String,
    /// The name it is known by today.
    pub primary: String,
    /// The local times.
    locals: Vec<Local>,
    /// When clocks change, with the number of the local time after it.
    changes: Vec<(i64, u8)>,
    /// What holds after the last change.
    rule: Option<Rule>,
}

/// Returns the name of the zone of the system, which a link leads to.
#[cfg(unix)]
fn system_name() -> Option<String> {
    let path = std::fs::canonicalize("/etc/localtime").ok()?;
    let (_, name) = path.to_str()?.split_once("zoneinfo/")?;
    Some(name.to_owned())
}

/// What Windows calls zones, see `tools/windows_zones.py`.
#[cfg(any(windows, test))]
static WINDOWS: &str = include_str!("windows.txt");

/// Returns the name of a zone Windows has a name of its own for.
#[cfg(any(windows, test))]
fn from_windows(name: &str) -> Option<&'static str> {
    let mut pairs = WINDOWS.lines().filter_map(|line| line.split_once('\t'));
    pairs.find(|(own, _)| *own == name).map(|(_, zone)| zone)
}

/// Returns the name of the zone of the system.
#[cfg(windows)]
fn system_name() -> Option<String> {
    /// What the system tells of its zone. Only the key is looked at.
    #[repr(C)]
    struct Information {
        /// The offset, both names, when they change and by how much.
        rest: [u32; 43],
        /// The name that is the same in all languages.
        key: [u16; 128],
        /// Whether clocks are not changed.
        is_fixed: u8,
    }
    unsafe extern "system" {
        fn GetDynamicTimeZoneInformation(out: *mut Information) -> u32;
    }
    let mut own = Information {
        rest: [0; 43],
        key: [0; 128],
        is_fixed: 0,
    };
    unsafe { GetDynamicTimeZoneInformation(&mut own) };
    let end = own.key.iter().position(|unit| *unit == 0)?;
    let key = String::from_utf16_lossy(&own.key[..end]);
    from_windows(&key).map(str::to_owned)
}

/// Returns the lines of the index and the data behind it.
fn database() -> (&'static str, &'static [u8]) {
    let (length, rest) = DATABASE.split_at(4);
    let length = u32::from_le_bytes([length[0], length[1], length[2], length[3]]);
    let (index, data) = rest.split_at(length as usize);
    (std::str::from_utf8(index).unwrap_or_default(), data)
}

/// Reads data piece by piece.
struct Reader<'d>(&'d [u8]);

impl<'d> Reader<'d> {
    /// Returns the next bytes.
    fn take(&mut self, count: usize) -> Option<&'d [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    /// Returns the next number, whose bytes are in network order.
    fn number(&mut self, size: usize) -> Option<i64> {
        let bytes = self.take(size)?;
        let first = i64::from(bytes[0] as i8);
        let rest = bytes[1..].iter();
        Some(rest.fold(first, |value, byte| value << 8 | i64::from(*byte)))
    }

    /// Reads a header. Returns the numbers of flags for universal and standard
    /// time, leap seconds, changes, local times and characters.
    fn header(&mut self) -> Option<[usize; 6]> {
        if self.take(4)? != b"TZif" {
            return None;
        }
        self.take(16)?;
        let mut counts = [0; 6];
        for count in &mut counts {
            *count = usize::try_from(self.number(4)?).ok()?;
        }
        Some(counts)
    }
}

/// Reads the text form of rules.
struct RuleReader<'t>(&'t [u8]);

impl RuleReader<'_> {
    /// Skips a character if it comes next.
    fn skip(&mut self, wanted: u8) -> bool {
        let is_next = self.0.first() == Some(&wanted);
        if is_next {
            self.0 = &self.0[1..];
        }
        is_next
    }

    /// Reads the name of a local time.
    fn name(&mut self) -> Option<String> {
        let is_quoted = self.skip(b'<');
        let is_part = |byte: &&u8| {
            if is_quoted {
                **byte != b'>'
            } else {
                byte.is_ascii_alphabetic()
            }
        };
        let length = self.0.iter().take_while(is_part).count();
        let (name, rest) = self.0.split_at(length);
        self.0 = rest;
        if is_quoted && !self.skip(b'>') {
            return None;
        }
        (length > 0).then(|| String::from_utf8_lossy(name).into_owned())
    }

    /// Reads digits.
    fn number(&mut self) -> Option<i64> {
        let digits = self.0.iter().take_while(|byte| byte.is_ascii_digit());
        let length = digits.count();
        let (digits, rest) = self.0.split_at(length);
        self.0 = rest;
        std::str::from_utf8(digits).ok()?.parse().ok()
    }

    /// Reads hours, minutes and seconds as seconds.
    fn time(&mut self) -> Option<i64> {
        let sign = if self.skip(b'-') { -1 } else { 1 };
        self.skip(b'+');
        let mut seconds = self.number()? * 3600;
        if self.skip(b':') {
            seconds += self.number()? * 60;
            if self.skip(b':') {
                seconds += self.number()?;
            }
        }
        Some(sign * seconds)
    }

    /// Reads when clocks change.
    fn change(&mut self) -> Option<Change> {
        if !self.skip(b',') {
            return None;
        }
        let day = if self.skip(b'J') {
            Day::Julian(self.number()?)
        } else if self.skip(b'M') {
            let month = self.number()?;
            self.skip(b'.');
            let week = self.number()?;
            self.skip(b'.');
            Day::OfMonth(month as u32, week as u32, self.number()? as u32)
        } else {
            Day::OfYear(self.number()?)
        };
        let time = if self.skip(b'/') { self.time()? } else { 7200 };
        Some(Change { day, time })
    }

    /// Reads all of it.
    fn rule(&mut self) -> Option<Rule> {
        let local = |name, offset: i64, is_dst| Local {
            offset: offset as i32,
            is_dst,
            name,
        };
        let name = self.name()?;
        let offset = -self.time()?;
        let standard = local(name, offset, false);
        let Some(name) = self.name() else {
            return Some(Rule {
                standard,
                summer: None,
            });
        };
        let summer_offset = match self.0.first() {
            Some(b',') | None => offset + 3600,
            _ => -self.time()?,
        };
        let summer = local(name, summer_offset, true);
        let (start, end) = (self.change()?, self.change()?);
        Some(Rule {
            standard,
            summer: Some((summer, start, end)),
        })
    }
}

impl Change {
    /// Returns the second of the change in local time of a year.
    fn in_year(self, year: i64) -> i64 {
        let start = days_from_civil(year, 1, 1);
        let day = match self.day {
            Day::Julian(day) => {
                let is_after = day >= 60 && crate::is_leap(year);
                start + day - 1 + i64::from(is_after)
            }
            Day::OfYear(day) => start + day,
            Day::OfMonth(month, week, wanted) => {
                let first = days_from_civil(year, month, 1);
                let skipped = (wanted + 7 - weekday(first)) % 7;
                let mut day = skipped + (week - 1) * 7;
                while day >= days_in_month(year, month) {
                    day -= 7;
                }
                first + i64::from(day)
            }
        };
        day * DAY + self.time
    }
}

impl Rule {
    /// Returns the span around a second.
    fn at(&self, second: i64) -> Span<'_> {
        let Some((summer, start, end)) = &self.summer else {
            return self.standard.span(i64::MIN, i64::MAX);
        };
        let (year, ..) = civil_from_days(second.div_euclid(DAY));
        let mut changes = Vec::with_capacity(6);
        for year in year - 1..=year + 1 {
            let begin = start.in_year(year) - i64::from(self.standard.offset);
            let finish = end.in_year(year) - i64::from(summer.offset);
            changes.push((begin, summer));
            changes.push((finish, &self.standard));
        }
        changes.sort_by_key(|(at, _)| *at);
        let next = changes.partition_point(|(at, _)| *at <= second);
        let (from, local) = next
            .checked_sub(1)
            .map_or((i64::MIN, &self.standard), |last| changes[last]);
        let until = changes.get(next).map_or(i64::MAX, |(at, _)| *at);
        local.span(from, until)
    }
}

impl Zone {
    /// Reads a zone from its data.
    fn read(name: &str, primary: &str, data: &[u8]) -> Option<Zone> {
        let mut reader = Reader(data);
        let [universal, standard, leaps, changes, locals, chars] = reader.header()?;
        reader.take(changes * 5 + locals * 6 + chars + leaps * 8 + standard + universal)?;
        let [universal, standard, leaps, changes, locals, chars] = reader.header()?;
        let times: Option<Vec<i64>> = (0..changes).map(|_| reader.number(8)).collect();
        let kinds = reader.take(changes)?;
        let list = reader.take(locals * 6)?;
        let names = reader.take(chars)?;
        reader.take(leaps * 12 + standard + universal)?;
        let locals = list
            .chunks(6)
            .map(|local| {
                let name = names.get(usize::from(local[5])..).unwrap_or_default();
                let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
                Local {
                    offset: i32::from_be_bytes([local[0], local[1], local[2], local[3]]),
                    is_dst: local[4] != 0,
                    name: String::from_utf8_lossy(name).into_owned(),
                }
            })
            .collect();
        let footer = reader.0.strip_prefix(b"\n")?;
        let footer = footer.split(|byte| *byte == b'\n').next()?;
        Some(Zone {
            name: name.to_owned(),
            primary: primary.to_owned(),
            locals,
            changes: times?.into_iter().zip(kinds.iter().copied()).collect(),
            rule: RuleReader(footer).rule(),
        })
    }

    /// Finds a zone by its name in any case.
    pub fn find(name: &str) -> Option<Arc<Zone>> {
        let lower = name.to_ascii_lowercase();
        let mut known = KNOWN.lock().ok()?;
        if let Some(zone) = known.get(&lower) {
            return Some(zone.clone());
        }
        let (index, data) = database();
        let line = index.lines().find(|line| {
            line.split('\t')
                .next()
                .is_some_and(|known| known.eq_ignore_ascii_case(name))
        })?;
        let mut fields = line.split('\t');
        let (name, primary) = (fields.next()?, fields.next()?);
        let start: usize = fields.next()?.parse().ok()?;
        let zone = Arc::new(Zone::read(name, primary, data.get(start..)?)?);
        known.insert(lower, zone.clone());
        Some(zone)
    }

    /// Makes a zone for a name such as `GMT+10:00`, which says how far it is
    /// from universal time.
    pub fn of_offset(name: &str) -> Option<Arc<Zone>> {
        let rest = name.strip_prefix("GMT")?;
        let (sign, clock) = match rest.split_at_checked(1)? {
            ("+", clock) => (1, clock),
            ("-", clock) => (-1, clock),
            _ => return None,
        };
        let (hours, minutes) = clock.split_once(':').unwrap_or((clock, "0"));
        let (hours, minutes) = (hours.parse::<u8>().ok()?, minutes.parse::<u8>().ok()?);
        let offset = sign * (i32::from(hours) * 3600 + i32::from(minutes) * 60);
        let is_possible = hours < 24 && minutes < 60;
        is_possible.then(|| Arc::new(Zone::fixed(name, offset)))
    }

    /// Returns the name of all zones with the name they are known by today.
    pub fn all() -> impl Iterator<Item = (&'static str, &'static str)> {
        database().0.lines().filter_map(|line| {
            let mut fields = line.split('\t');
            Some((fields.next()?, fields.next()?))
        })
    }

    /// Returns the zone of the machine, as the variable `TZ` or the system has
    /// it. Other names of universal time become `UTC`.
    pub fn local() -> Arc<Zone> {
        let from_name = std::env::var("TZ")
            .ok()
            .and_then(|name| Zone::find(name.trim_start_matches(':')));
        let from_system = || Zone::find(&system_name()?);
        from_name
            .or_else(from_system)
            .filter(|zone| zone.primary != "UTC")
            .or_else(|| Zone::find("UTC"))
            .unwrap_or_else(|| Arc::new(Zone::fixed("UTC", 0)))
    }

    /// Makes a zone that is as far from universal time all year as its name
    /// says, such as `GMT+10:00`.
    pub fn shifted(name: &str) -> Option<Arc<Zone>> {
        let minutes = crate::parse::parse_offset_zone(name.strip_prefix("GMT")?)?;
        Some(Arc::new(Zone::fixed(name, minutes * 60)))
    }

    /// Makes a zone whose clocks never change.
    fn fixed(name: &str, offset: i32) -> Zone {
        Zone {
            name: name.to_owned(),
            primary: name.to_owned(),
            locals: vec![Local {
                offset,
                is_dst: false,
                name: name.to_owned(),
            }],
            changes: Vec::new(),
            rule: None,
        }
    }

    /// Returns the span around a second since 1970 in universal time.
    pub fn at(&self, second: i64) -> Span<'_> {
        let next = self.changes.partition_point(|(at, _)| *at <= second);
        let last = self.changes.last().map_or(i64::MIN, |(at, _)| *at);
        if next == self.changes.len()
            && let Some(rule) = &self.rule
        {
            let mut span = rule.at(second);
            span.start = span.start.max(last);
            return span;
        }
        let local = match next.checked_sub(1) {
            Some(before) => &self.locals[usize::from(self.changes[before].1)],
            None => &self.locals[0],
        };
        let start = next.checked_sub(1).map(|before| self.changes[before].0);
        let end = self.changes.get(next).map(|(at, _)| *at);
        local.span(start.unwrap_or(i64::MIN), end.unwrap_or(i64::MAX))
    }

    /// Returns the offsets clocks can have when they show a local time, the
    /// one that comes first first. When clocks skip it, there are none.
    pub fn offsets_for(&self, local: i64) -> ([i32; 2], usize) {
        let mut found = ([0; 2], 0);
        let mut second = local.saturating_sub(DAY);
        loop {
            let span = self.at(second);
            let instant = local - i64::from(span.offset);
            let is_inside = span.start <= instant && instant < span.end;
            let is_new = found.1 == 0 || found.0[0] != span.offset;
            if is_inside && is_new && found.1 < 2 {
                found.0[found.1] = span.offset;
                found.1 += 1;
            }
            if span.end > local.saturating_add(DAY) {
                return found;
            }
            second = span.end;
        }
    }

    /// Returns the offset for a local time. Clocks that go back show some times
    /// twice, of which the first counts. For those they skip, the offset before
    /// the change counts.
    pub fn offset_for(&self, local: i64) -> i32 {
        let (offsets, count) = self.offsets_for(local);
        if count > 0 {
            return offsets[0];
        }
        self.at(local.saturating_sub(DAY)).offset
    }

    /// Returns the first second after another one at which the offset changes.
    pub fn next_change(&self, second: i64) -> Option<i64> {
        let mut span = self.at(second);
        let highest = second.saturating_add(400 * 366 * DAY);
        while span.end < highest {
            let next = self.at(span.end);
            if next.offset != span.offset {
                return Some(span.end);
            }
            span = next;
        }
        None
    }

    /// Returns the last second before another one at which the offset changed.
    pub fn previous_change(&self, second: i64) -> Option<i64> {
        let mut span = self.at(second.checked_sub(1)?);
        while span.start > i64::MIN {
            let previous = self.at(span.start - 1);
            if previous.offset != span.offset {
                return Some(span.start);
            }
            span = previous;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Zone;
    use super::{WINDOWS, from_windows};
    use crate::{DAY, days_from_civil};

    /// Returns the second of a date at an hour.
    fn second(year: i64, month: u32, day: i64, hour: i64) -> i64 {
        days_from_civil(year, month, day) * DAY + hour * 3600
    }

    /// All zones of Windows are known.
    #[test]
    fn finds_zones_of_windows() {
        for line in WINDOWS.lines() {
            let (name, zone) = line.split_once('\t').unwrap();
            assert_eq!(from_windows(name), Some(zone));
            assert!(Zone::find(zone).is_some(), "{zone}");
        }
    }

    #[test]
    fn clocks_change() -> Result<(), &'static str> {
        let zone = Zone::find("europe/STOCKHOLM").ok_or("missing")?;
        assert_eq!(zone.name, "Europe/Stockholm");
        assert_eq!(zone.at(second(2024, 1, 1, 0)).offset, 3600);
        assert_eq!(zone.at(second(2024, 7, 1, 0)).name, "CEST");
        let start = second(2060, 3, 28, 1);
        assert_eq!(zone.at(start - 1).offset, 3600);
        assert_eq!(zone.at(start).offset, 7200);
        assert_eq!(zone.offsets_for(second(2060, 3, 28, 2)).1, 0);
        assert_eq!(zone.offset_for(second(2060, 3, 28, 2)), 3600);
        let twice = second(2024, 10, 27, 2);
        assert_eq!(zone.offsets_for(twice), ([7200, 3600], 2));
        assert_eq!(zone.next_change(second(2060, 1, 1, 0)), Some(start));
        assert_eq!(zone.previous_change(start + 1), Some(start));
        assert!(zone.previous_change(start).is_some_and(|at| at < start));
        Ok(())
    }

    #[test]
    fn all_zones_can_be_read() {
        for (name, primary) in Zone::all() {
            let zone = Zone::find(name);
            assert!(zone.is_some_and(|zone| zone.rule.is_some()), "{name}");
            assert!(Zone::find(primary).is_some_and(|zone| zone.primary == primary));
        }
        assert!(Zone::find("Mars/Base").is_none());
        assert_eq!(
            Zone::find("Etc/GMT").map(|zone| zone.primary.clone()),
            Some("UTC".into())
        );
    }
}
