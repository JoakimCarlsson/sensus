//! Writing dates and times the way people of a language do.

mod skeleton;
mod zones;

use crate::data::{Table, find};
use crate::negotiate::folder;
use crate::number::{figures, symbol};
use crate::part::{Part, push};
use crate::tag::Tag;
use skeleton::{
    DATE_KINDS, Generator, Piece, TIME_KINDS, interval_distance, kind_of, pieces, unite, widen,
};
use std::cell::OnceCell;
use std::rc::Rc;
use std::sync::Arc;
use time::calendar::{Calendar, Shown};
use time::instant::TimeZone;
use time::plain::DateTime;
use zones::ZoneNames;

/// Returns the long name of the time in a zone at a second since 1970.
pub fn zone_name(tag: &Tag, zone: &Arc<time::Zone>, second: i64) -> String {
    let figures: Vec<char> = ('0'..='9').collect();
    let zone = TimeZone::Named(Arc::clone(zone));
    ZoneNames::new(tag, &figures).name(&zone, second, 'z', 4)
}

pub use skeleton::Skeleton;

/// How clocks count hours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Cycle {
    H11,
    H12,
    H23,
    H24,
}

impl Cycle {
    /// All of them with their names.
    pub const ALL: [(&'static str, Cycle); 4] = [
        ("h11", Cycle::H11),
        ("h12", Cycle::H12),
        ("h23", Cycle::H23),
        ("h24", Cycle::H24),
    ];

    /// Returns the letter patterns have for the hour.
    pub fn letter(self) -> char {
        match self {
            Cycle::H11 => 'K',
            Cycle::H12 => 'h',
            Cycle::H23 => 'H',
            Cycle::H24 => 'k',
        }
    }

    /// Reports whether hours are counted up to 12.
    pub fn is_half(self) -> bool {
        matches!(self, Cycle::H11 | Cycle::H12)
    }

    /// Returns how clocks count hours where people speak a language.
    pub fn usual(tag: &Tag) -> Cycle {
        let region = tag.habit_region();
        let line = find("hours", &format!("{}-{region}", tag.language))
            .or_else(|| find("hours", &region))
            .or_else(|| find("hours", "001"));
        match line.and_then(|line| line.chars().next()) {
            Some('h') => Cycle::H12,
            Some('K') => Cycle::H11,
            _ => Cycle::H23,
        }
    }

    /// Returns how clocks count hours where people speak a language if they
    /// count up to 12 or to 24.
    pub fn wanted(tag: &Tag, is_half: bool) -> Cycle {
        match (is_half, tag.habit_region().as_str()) {
            (true, "JP") => Cycle::H11,
            (true, _) => Cycle::H12,
            (false, _) => Cycle::H23,
        }
    }
}

/// Returns the calendar people use where they speak a language.
pub fn usual_calendar(tag: &Tag) -> Calendar {
    let line = find("preferred", &tag.habit_region()).unwrap_or_default();
    let mut names = line.split(' ');
    names
        .find_map(|name| Calendar::find(&name.replace("gregorian", "gregory")))
        .unwrap_or(Calendar::Gregory)
}

/// Returns the name the data has for a calendar.
fn data_name(calendar: Calendar) -> Option<&'static str> {
    Some(match calendar {
        Calendar::Iso | Calendar::Gregory => return None,
        Calendar::EthioAa => "ethiopic-amete-alem",
        Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::IslamicUmalqura => "islamic",
        other => other.name(),
    })
}

/// Reports whether a calendar follows the moon and has patterns of its own for
/// everything.
fn is_moon(name: &str) -> bool {
    matches!(name, "chinese" | "dangi")
}

/// The entries for how dates of a calendar are written.
struct Data {
    /// Those of the Gregorian calendar, which hold for others too.
    table: Rc<Table>,
    /// Those of other calendars, with the name of the calendar.
    own: Option<(Rc<Table>, &'static str)>,
}

impl Data {
    /// Returns a value.
    fn get(&self, key: &str) -> Option<&str> {
        let own = self.own.as_ref().and_then(|(table, name)| {
            let own = table.get(&format!("{name}/{key}"));
            let generic = || table.get(&format!("generic/{key}"));
            own.or_else(|| if is_moon(name) { None } else { generic() })
        });
        own.or_else(|| self.table.get(key))
    }

    /// Returns a value of the calendar itself.
    fn strict(&self, key: &str) -> Option<&str> {
        match &self.own {
            Some((table, name)) => table.get(&format!("{name}/{key}")),
            None => self.table.get(key),
        }
    }

    /// Returns the values whose names start with a text, without that text, the
    /// more general ones first.
    fn under(&self, prefix: &str) -> Vec<(String, String)> {
        let copy = |(key, value): (&str, &str)| (key.to_owned(), value.to_owned());
        let Some((table, name)) = &self.own else {
            return self.table.under(prefix).map(copy).collect();
        };
        let general = format!("generic/{prefix}");
        let generic = table.under(&general);
        let mut found: Vec<_> = generic.filter(|_| !is_moon(name)).map(copy).collect();
        found.extend(table.under(&format!("{name}/{prefix}")).map(copy));
        found
    }

    /// Returns a name in the widths and uses that come next if there is none.
    /// `kind` is what it names, and `key` which one.
    fn name(&self, kind: &str, is_alone: bool, count: usize, key: &str) -> Option<&str> {
        let widths: &[&str] = match count {
            4 => &["w", "a"],
            5 => &["n", "a", "w"],
            6 => &["s", "a", "w"],
            _ => &["a", "w"],
        };
        let uses = if is_alone { ["s", "f"] } else { ["f", "s"] };
        let mut tries = widths.iter().flat_map(|width| uses.map(|own| (own, width)));
        tries.find_map(|(own, width)| self.get(&format!("{kind}/{own}/{width}/{key}")))
    }
}

/// A moment as clocks and calendars show it.
#[derive(Clone, Copy, Debug)]
pub struct Moment {
    /// The date and time.
    pub local: DateTime,
    /// The second since 1970, for the name of the time zone.
    pub second: i64,
}

/// A pattern with the numerals it needs.
#[derive(Clone, Debug, Default)]
pub struct Pattern {
    /// The pattern.
    pub text: String,
    /// The numerals of dates: a system, or a letter and a system.
    numerals: Option<String>,
}

impl Pattern {
    /// Returns the fields it has.
    pub fn skeleton(&self) -> Skeleton {
        Skeleton::of(&self.text)
    }
}

/// Writes dates.
pub struct DateFormatter {
    /// The language.
    tag: Tag,
    /// How dates are written.
    data: Data,
    /// The names of fields.
    words: Rc<Table>,
    /// The digits from 0 to 9.
    figures: Vec<char>,
    /// What separates seconds from their fractions.
    decimal: String,
    /// The calendar.
    calendar: Calendar,
    /// The time zone.
    zone: TimeZone,
    /// How hours are counted.
    cycle: Cycle,
    /// What finds patterns.
    generator: OnceCell<Generator>,
    /// The names of time zones.
    zones: OnceCell<ZoneNames>,
}

/// Writes a number with Hebrew letters.
fn hebrew(number: u32) -> String {
    let mut rest = number % 1000;
    let mut letters = String::new();
    while rest >= 400 {
        letters.push('ת');
        rest -= 400;
    }
    if rest >= 100 {
        letters.push(['ק', 'ר', 'ש'][rest as usize / 100 - 1]);
        rest %= 100;
    }
    if rest == 15 || rest == 16 {
        letters.push('ט');
        rest -= 9;
    }
    if rest >= 10 {
        const TENS: [char; 9] = ['י', 'כ', 'ל', 'מ', 'נ', 'ס', 'ע', 'פ', 'צ'];
        letters.push(TENS[rest as usize / 10 - 1]);
        rest %= 10;
    }
    if rest > 0 {
        const ONES: [char; 9] = ['א', 'ב', 'ג', 'ד', 'ה', 'ו', 'ז', 'ח', 'ט'];
        letters.push(ONES[rest as usize - 1]);
    }
    match letters.pop() {
        Some(last) if letters.is_empty() => format!("{last}׳"),
        Some(last) => {
            let last = match last {
                'כ' => 'ך',
                'מ' => 'ם',
                'נ' => 'ן',
                'פ' => 'ף',
                'צ' => 'ץ',
                other => other,
            };
            format!("{letters}״{last}")
        }
        None => letters,
    }
}

/// Writes a day of a Chinese month.
fn chinese_day(day: u32) -> String {
    const ONES: [char; 10] = ['十', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    match day {
        20 => "二十".into(),
        30 => "三十".into(),
        _ => {
            let tens = match day {
                1..=10 => '初',
                11..=19 => '十',
                _ => '廿',
            };
            format!("{tens}{}", ONES[day as usize % 10])
        }
    }
}

/// Returns the time of day a language has a word for, such as `morning1`.
fn period_at(language: &str, hour: u8, is_exact: bool) -> Option<&'static str> {
    let rules = find("periods", language).or_else(|| find("periods", "und"))?;
    let hour_of = |text: &str| text.split(':').next()?.parse::<u8>().ok();
    let mut found = None;
    for rule in rules.split('\t') {
        let mut parts = rule.split(' ');
        let (name, from, before) = (parts.next()?, parts.next()?, parts.next()?);
        let (from, before) = (hour_of(from)?, hour_of(before)?);
        if from == before {
            if is_exact && hour == from && hour == 12 {
                return Some(name);
            }
        } else if from < before && (from..before).contains(&hour)
            || from > before && (hour >= from || hour < before)
        {
            found = Some(name);
        }
    }
    found
}

/// The largest field in which two moments differ, as intervals name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Change {
    Era,
    Year,
    Month,
    Day,
    Half,
    Hour,
    Minute,
    Second,
    Fraction(usize),
}

/// Marks the parts of a range that repeat as its start and end.
fn sources(pieces: &[Piece]) -> Vec<&'static str> {
    let mut found = vec!["shared"; pieces.len()];
    let kinds: Vec<(usize, Option<usize>)> = pieces
        .iter()
        .enumerate()
        .filter_map(|(at, piece)| match piece {
            Piece::Field(letter, _) => Some((at, kind_of(*letter))),
            Piece::Text(_) => None,
        })
        .collect();
    let pair = (0..kinds.len()).find_map(|one| {
        let two = (one + 1..kinds.len()).find(|two| kinds[*two].1 == kinds[one].1)?;
        Some((one, two))
    });
    let Some((one, two)) = pair else {
        return found;
    };
    let same = (0..two - one).take_while(|step| {
        let other = kinds.get(two + step);
        other.is_some_and(|other| other.1 == kinds[one + step].1)
    });
    let last = same.count() - 1;
    found[kinds[one].0..=kinds[one + last].0].fill("startRange");
    found[kinds[two].0..=kinds[two + last].0].fill("endRange");
    found
}

/// Returns the place at which the second moment of an interval starts: the first
/// field that was there before.
fn second_start(pieces: &[Piece]) -> usize {
    let mut seen = 0u32;
    for (at, piece) in pieces.iter().enumerate() {
        if let Piece::Field(letter, _) = piece
            && let Some(kind) = kind_of(*letter)
        {
            if seen & 1 << kind != 0 {
                return at;
            }
            seen |= 1 << kind;
        }
    }
    pieces.len()
}

impl DateFormatter {
    /// Prepares to write dates of a calendar with the digits of a numbering
    /// system.
    pub fn new(
        tag: &Tag,
        system: &str,
        calendar: Calendar,
        zone: TimeZone,
        cycle: Cycle,
    ) -> DateFormatter {
        let folder = folder(tag);
        let decimal = symbol(tag, system, "decimal");
        DateFormatter {
            data: Data {
                table: Table::load("dates", &folder),
                own: data_name(calendar).map(|name| (Table::load("calendars", &folder), name)),
            },
            words: Table::load("words", &folder),
            figures: figures(system).unwrap_or_else(|| ('0'..='9').collect()),
            decimal: decimal.unwrap_or_else(|| ".".into()),
            tag: tag.clone(),
            calendar,
            zone,
            cycle,
            generator: OnceCell::new(),
            zones: OnceCell::new(),
        }
    }

    /// Returns the calendar.
    pub fn calendar(&self) -> Calendar {
        self.calendar
    }

    /// Returns the time zone.
    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    /// Returns what finds patterns.
    fn generator(&self) -> &Generator {
        self.generator.get_or_init(|| {
            let lengths = ["full", "long", "medium", "short"];
            let kinds = ["date", "time"].iter();
            let plain = kinds.flat_map(|kind| lengths.map(|length| format!("{kind}/{length}")));
            let plain: Vec<String> = plain.collect();
            let plain = plain.iter().filter_map(|key| self.data.get(key));
            let named = self.data.under("skeleton/");
            Generator::new(
                plain,
                named.iter().map(|(key, value)| (&key[..], &value[..])),
                |key| Some(self.data.get(&format!("append/{key}"))?.to_owned()),
                |field| {
                    let key = format!("field/{field}/long");
                    Some(self.words.get(&key)?.to_owned())
                },
                &self.decimal,
            )
        })
    }

    /// Returns the pattern that joins a date `{1}` and a time `{0}`.
    fn glue(&self, length: &str) -> String {
        let own = self.data.get(&format!("at/{length}"));
        let own = own.or_else(|| self.data.get(&format!("both/{length}")));
        own.unwrap_or("{1} {0}").to_owned()
    }

    /// Puts the letter for how hours are counted in a pattern.
    fn with_cycle(&self, pattern: &str) -> String {
        let mut all = pieces(pattern);
        for piece in &mut all {
            if let Piece::Field(letter @ ('h' | 'H' | 'k' | 'K'), _) = piece {
                *letter = self.cycle.letter();
            }
        }
        unite(&all)
    }

    /// Returns the pattern for fields.
    pub fn pattern(&self, wanted: &Skeleton) -> Pattern {
        let mut wanted = wanted.clone();
        if let Some((_, count)) = wanted.get('h') {
            wanted.set(if self.cycle.is_half() { 'h' } else { 'H' }, count);
        }
        let text = self.generator().best(&wanted, |length| self.glue(length));
        Pattern {
            text: self.with_cycle(&text),
            numerals: None,
        }
    }

    /// Returns the pattern for a date and a time of some lengths, such as
    /// `medium`.
    pub fn style(&self, date: Option<&str>, time: Option<&str>) -> Pattern {
        let get = |kind: &str, length: Option<&str>| self.data.get(&format!("{kind}/{}", length?));
        let numerals = date.and_then(|length| self.data.get(&format!("date/{length}/digits")));
        let text = match (get("date", date), get("time", time)) {
            (Some(own), Some(time)) => self
                .glue(date.unwrap_or("medium"))
                .replace("{1}", own)
                .replace("{0}", time),
            (date, time) => date.or(time).unwrap_or_default().to_owned(),
        };
        let skeleton = Skeleton::of(&text);
        let has_other_hours = skeleton
            .get('h')
            .is_some_and(|(letter, _)| matches!(letter, 'h' | 'K') != self.cycle.is_half());
        if has_other_hours {
            let mut wanted = skeleton;
            if let Some((_, count)) = wanted.get('h') {
                wanted.set(self.cycle.letter(), count);
            }
            return self.pattern(&wanted);
        }
        Pattern {
            text: self.with_cycle(&text),
            numerals: numerals.map(str::to_owned),
        }
    }

    /// Writes a number with at least some digits.
    fn number(&self, number: i64, least: usize) -> String {
        let text = format!("{:0least$}", number.abs());
        let digits = text
            .bytes()
            .map(|byte| self.figures[usize::from(byte - b'0')]);
        let digits: String = digits.collect();
        if number < 0 {
            format!("-{digits}")
        } else {
            digits
        }
    }

    /// Writes a number of a date in the numerals of the pattern.
    fn numeral(&self, pattern: &Pattern, letter: char, number: i64, least: usize) -> String {
        let system = pattern.numerals.as_deref().and_then(|numerals| {
            let own = numerals
                .split(';')
                .find_map(|part| match part.split_once('=') {
                    Some((own, system)) => own.starts_with(letter).then_some(system),
                    None => Some(part),
                });
            own.filter(|_| number > 0)
        });
        let is_first = self.calendar == Calendar::Japanese
            && self.tag.language == "ja"
            && letter == 'y'
            && number == 1
            && pattern.text.contains('年');
        match system {
            _ if is_first => "元".into(),
            Some("hebr") => hebrew(number as u32),
            Some("hanidays") if number <= 30 => chinese_day(number as u32),
            Some("hanidec") => {
                let digits = figures("hanidec").unwrap_or_default();
                let text = number.to_string();
                let digits = text
                    .bytes()
                    .filter_map(|byte| digits.get(usize::from(byte - b'0')));
                digits.collect()
            }
            _ => self.number(number, least),
        }
    }

    /// Returns the number of an era and the year in it.
    fn era(&self, shown: &Shown) -> (&'static str, i32) {
        let year = shown.era_year.unwrap_or(shown.year);
        let number = match (self.calendar, shown.era) {
            (Calendar::Iso, _) if shown.year <= 0 => return ("0", 1 - shown.year),
            (Calendar::Iso | Calendar::Gregory | Calendar::Japanese, None | Some("ce")) => "1",
            (Calendar::Japanese, Some("meiji")) => "232",
            (Calendar::Japanese, Some("taisho")) => "233",
            (Calendar::Japanese, Some("showa")) => "234",
            (Calendar::Japanese, Some("heisei")) => "235",
            (Calendar::Japanese, Some("reiwa")) => "236",
            (Calendar::Coptic | Calendar::Ethiopic, Some("am")) => "1",
            (Calendar::Roc, Some("roc")) => "1",
            (_, Some("bh")) => "1",
            _ => "0",
        };
        (number, year)
    }

    /// Returns the name of the era.
    fn era_name(&self, shown: &Shown, count: usize) -> String {
        let (number, _) = self.era(shown);
        let widths = match count {
            4 => ["w", "a"],
            5 => ["n", "a"],
            _ => ["a", "w"],
        };
        let get = |width: &str| {
            let key = format!("era/{width}/{number}");
            let is_common = matches!(shown.era, Some("ce" | "bce"));
            let shared = is_common.then(|| self.data.table.get(&key)).flatten();
            shared.or_else(|| self.data.strict(&key))
        };
        let found = widths.iter().find_map(|width| get(width));
        found.unwrap_or_default().to_owned()
    }

    /// Writes the month.
    fn month(&self, pattern: &Pattern, shown: &Shown, letter: char, count: usize) -> String {
        let is_moon = matches!(self.calendar, Calendar::Chinese | Calendar::Dangi);
        let is_alone = letter == 'L';
        let leap = |text: String| {
            if !(is_moon && shown.code.is_leap) {
                return text;
            }
            let own = if count < 3 {
                self.data.get("leap/number")
            } else {
                let width = ["a", "w", "n"][count.clamp(3, 5) - 3];
                let place = if is_alone { "s" } else { "f" };
                self.data.get(&format!("leap/{place}/{width}"))
            };
            own.unwrap_or("{0}bis").replace("{0}", &text)
        };
        let number = if is_moon {
            shown.code.number
        } else {
            shown.month
        };
        if count >= 3 {
            let key = match (self.calendar, shown.code.number, shown.code.is_leap) {
                (Calendar::Hebrew, 5, true) => "6".into(),
                (Calendar::Hebrew, 6, _) if shown.is_leap => "7-yeartype-leap".into(),
                (Calendar::Hebrew, number @ 6.., _) => (number + 1).to_string(),
                (_, number, _) => number.to_string(),
            };
            if let Some(name) = self.data.name("month", is_alone, count, &key) {
                return leap(name.to_owned());
            }
        }
        leap(self.numeral(pattern, 'M', number.into(), count.min(2)))
    }

    /// Writes the half or part of the day.
    fn period(&self, moment: &Moment, letter: char, count: usize) -> String {
        let time = moment.local.time;
        let half = if time.hour < 12 { "am" } else { "pm" };
        let is_exact = time.minute == 0 && time.second == 0;
        let own = match letter {
            'B' => period_at(&self.tag.language, time.hour, is_exact),
            'b' if is_exact && time.hour == 12 => Some("noon"),
            'b' if is_exact && time.hour == 0 => Some("midnight"),
            _ => None,
        };
        let name = |key: &str| self.data.name("period", false, count, key);
        let found = own.and_then(name).or_else(|| name(half));
        found.unwrap_or_default().to_owned()
    }

    /// Writes a field of a pattern, with what `formatToParts` calls it.
    fn field(
        &self,
        pattern: &Pattern,
        (letter, count): (char, usize),
        moment: &Moment,
        shown: &Shown,
    ) -> Part {
        let (date, time) = (moment.local.date, moment.local.time);
        let pad = |number: u8| self.number(number.into(), count);
        match letter {
            'G' => Part::new("era", self.era_name(shown, count)),
            'r' => Part::new(
                "relatedYear",
                self.numeral(pattern, 'r', shown.year.into(), count),
            ),
            'U' => {
                let place = (shown.year - 4).rem_euclid(60) + 1;
                let name = self.data.get(&format!("cycle/{place}"));
                Part::new("yearName", name.unwrap_or_default())
            }
            'y' | 'Y' | 'u' => {
                let is_moon = matches!(self.calendar, Calendar::Chinese | Calendar::Dangi);
                let year = if is_moon {
                    (shown.year - 4).rem_euclid(60) + 1
                } else {
                    self.era(shown).1
                };
                let year = if count == 2 { year % 100 } else { year };
                Part::new("year", self.numeral(pattern, 'y', year.into(), count))
            }
            'M' | 'L' => Part::new("month", self.month(pattern, shown, letter, count)),
            'd' => Part::new("day", self.numeral(pattern, 'd', shown.day.into(), count)),
            'E' | 'c' | 'e' => {
                let key = (date.weekday() % 7).to_string();
                let name = self.data.name("day", letter == 'c', count, &key);
                Part::new("weekday", name.unwrap_or_default())
            }
            'a' | 'b' | 'B' => Part::new("dayPeriod", self.period(moment, letter, count)),
            'H' => Part::new("hour", pad(time.hour)),
            'k' => Part::new("hour", pad(if time.hour == 0 { 24 } else { time.hour })),
            'K' => Part::new("hour", pad(time.hour % 12)),
            'h' => Part::new("hour", pad((time.hour + 11) % 12 + 1)),
            'm' => Part::new("minute", pad(time.minute)),
            's' => Part::new("second", pad(time.second)),
            'S' => {
                let digits = format!("{:03}{:03}{:03}", time.ms, time.us, time.ns);
                let digits = digits.bytes().chain(std::iter::repeat(b'0')).take(count);
                let digits = digits.map(|byte| self.figures[usize::from(byte - b'0')]);
                Part::new("fractionalSecond", digits.collect::<String>())
            }
            _ => {
                let zones = self
                    .zones
                    .get_or_init(|| ZoneNames::new(&self.tag, &self.figures));
                let name = zones.name(&self.zone, moment.second, letter, count);
                Part::new("timeZoneName", name)
            }
        }
    }

    /// Adds a piece of a pattern to a text.
    fn write(
        &self,
        parts: &mut Vec<Part>,
        pattern: &Pattern,
        (piece, source): (&Piece, &'static str),
        (moment, shown): &(Moment, Shown),
    ) {
        let mut part = match piece {
            Piece::Text(text) => Part::new("literal", text.as_str()),
            Piece::Field(letter, count) => self.field(pattern, (*letter, *count), moment, shown),
        };
        if part.text.contains('\u{202f}') {
            part.text = part.text.replace('\u{202f}', " ");
        }
        push(parts, Part { source, ..part });
    }

    /// Returns a moment with what the calendar shows of it.
    fn show(&self, moment: &Moment) -> (Moment, Shown) {
        (*moment, self.calendar.show(moment.local.date))
    }

    /// Writes a moment, all of it with a source.
    fn whole(&self, pattern: &Pattern, moment: &Moment, source: &'static str) -> Vec<Part> {
        let shown = self.show(moment);
        let mut parts = Vec::new();
        for piece in pieces(&pattern.text) {
            self.write(&mut parts, pattern, (&piece, source), &shown);
        }
        parts
    }

    /// Writes a moment.
    pub fn format(&self, pattern: &Pattern, moment: &Moment) -> Vec<Part> {
        self.whole(pattern, moment, "shared")
    }

    /// Returns the largest field in which two moments differ.
    fn change(&self, one: &Moment, two: &Moment, skeleton: &Skeleton) -> Option<Change> {
        let (first, second) = (
            self.calendar.show(one.local.date),
            self.calendar.show(two.local.date),
        );
        let (from, to) = (one.local.time, two.local.time);
        let places = skeleton.get('S').map_or(0, |(_, count)| count);
        let fraction = |ms: u16| ms / 10u16.pow(3 - places.min(3) as u32);
        let tests = [
            (self.era(&first).0 != self.era(&second).0, Change::Era),
            (first.year != second.year, Change::Year),
            (first.month != second.month, Change::Month),
            (first.day != second.day, Change::Day),
            ((from.hour < 12) != (to.hour < 12), Change::Half),
            (from.hour != to.hour, Change::Hour),
            (from.minute != to.minute, Change::Minute),
            (from.second != to.second, Change::Second),
            (
                fraction(from.ms) != fraction(to.ms),
                Change::Fraction(places),
            ),
        ];
        let found = tests.into_iter().find(|(is_other, _)| *is_other);
        found.map(|(_, change)| change)
    }

    /// Reports whether a pattern with some fields shows a change.
    fn shows(skeleton: &Skeleton, change: Change) -> bool {
        match change {
            Change::Second => skeleton.get('s').is_some(),
            Change::Fraction(places) => places > 0,
            Change::Minute => skeleton.get('m').is_some() || skeleton.get('s').is_some(),
            Change::Half | Change::Hour => !skeleton.only("hms").is_empty(),
            Change::Day => !skeleton.only("Edhms").is_empty(),
            Change::Month => !skeleton.only("MEdhms").is_empty(),
            Change::Era | Change::Year => true,
        }
    }

    /// Finds how the language writes an interval of some fields that starts to
    /// differ in one of them.
    fn interval(&self, wanted: &Skeleton, change: Change) -> Option<Vec<Piece>> {
        let mut wanted = wanted.clone();
        if let Some((_, count)) = wanted.get('h') {
            wanted.set(if self.cycle.is_half() { 'h' } else { 'H' }, count);
        }
        let is_moon = self
            .data
            .own
            .as_ref()
            .is_some_and(|(_, name)| is_moon(name));
        if is_moon && let Some((_, count)) = wanted.get('y') {
            wanted.set('r', count);
        }
        let is_plain_half = wanted.get('a').is_some_and(|(letter, _)| letter == 'a');
        if is_plain_half || !self.cycle.is_half() {
            wanted = wanted.only("GyMEdhmsSv");
        }
        let hour = if self.cycle.is_half() { "h" } else { "H" };
        let half = if is_plain_half || wanted.get('a').is_none() {
            "a"
        } else {
            "B"
        };
        let key = match change {
            Change::Era => "G",
            Change::Year => "y",
            Change::Month => "M",
            Change::Day => "d",
            Change::Half if self.cycle.is_half() => half,
            Change::Half | Change::Hour => hour,
            Change::Minute => "m",
            Change::Second | Change::Fraction(_) => return None,
        };
        let mut best: Option<(usize, Skeleton, String)> = None;
        for (name, pattern) in self.data.under("interval/") {
            let Some((skeleton, own)) = name.split_once('/') else {
                continue;
            };
            let skeleton = Skeleton::of(skeleton);
            if own == key
                && let Some(distance) = interval_distance(&wanted, &skeleton)
                && best.as_ref().is_none_or(|(least, ..)| distance <= *least)
            {
                best = Some((distance, skeleton, pattern));
            }
        }
        let (_, own, pattern) = best?;
        Some(widen(&self.with_cycle(&pattern), &wanted, &own))
    }

    /// Writes the pieces of an interval.
    fn write_interval(
        &self,
        pattern: &Pattern,
        pieces: &[Piece],
        one: &Moment,
        two: &Moment,
    ) -> Vec<Part> {
        let (one, two) = (self.show(one), self.show(two));
        let start = second_start(pieces);
        let mut parts = Vec::new();
        for (at, (piece, source)) in pieces.iter().zip(sources(pieces)).enumerate() {
            let shown = if at < start { &one } else { &two };
            self.write(&mut parts, pattern, (piece, source), shown);
        }
        parts
    }

    /// Writes both moments of a range in full.
    fn both(&self, pattern: &Pattern, one: &Moment, two: &Moment) -> Vec<Part> {
        let between = self.data.get("interval").unwrap_or("{0} – {1}");
        crate::part::fill(between, |at| {
            if at == 0 {
                self.whole(pattern, one, "startRange")
            } else {
                self.whole(pattern, two, "endRange")
            }
        })
    }

    /// Writes a range of moments.
    pub fn format_range(&self, pattern: &Pattern, one: &Moment, two: &Moment) -> Vec<Part> {
        let skeleton = pattern.skeleton();
        let change = self.change(one, two, &skeleton);
        let Some(change) = change.filter(|change| Self::shows(&skeleton, *change)) else {
            return self.format(pattern, one);
        };
        let skeleton = skeleton.plain();
        let (original, pattern) = (pattern, &self.pattern(&skeleton));
        let (date, time) = (skeleton.masked(DATE_KINDS), skeleton.masked(TIME_KINDS));
        if change <= Change::Day {
            let mut wider = skeleton.clone();
            if time.is_empty() {
                if let Some(found) = self.interval(&date, change) {
                    return self.write_interval(pattern, &found, one, two);
                }
                let is_open = date.get('E').is_none() && date.get('y').is_none();
                if is_open && change <= Change::Month && date.get('M').is_none() {
                    wider.set('M', 1);
                }
                if is_open && change <= Change::Year {
                    wider.set('y', 1);
                }
                let found = self.interval(&wider, change);
                return match found.filter(|_| wider != skeleton) {
                    Some(found) => self.write_interval(pattern, &found, one, two),
                    None => self.both(pattern, one, two),
                };
            }
            let fields = [
                ('d', Change::Day),
                ('M', Change::Month),
                ('y', Change::Year),
            ];
            for (letter, own) in fields {
                if (change <= own || date.is_empty()) && wider.get(letter).is_none() {
                    wider.set(letter, 1);
                }
            }
            if wider == skeleton {
                return self.both(original, one, two);
            }
            return self.both(&self.pattern(&wider), one, two);
        }
        if time.is_empty() {
            return self.format(pattern, one);
        }
        let Some(found) = self.interval(&time, change) else {
            if date.is_empty() {
                return self.both(pattern, one, two);
            }
            return self.join(&date, &self.both(&self.pattern(&time), one, two), one);
        };
        let times = self.write_interval(pattern, &found, one, two);
        if date.is_empty() {
            return times;
        }
        self.join(&date, &times, one)
    }

    /// Puts the date before or after a range of times.
    fn join(&self, date: &Skeleton, times: &[Part], moment: &Moment) -> Vec<Part> {
        let glue = self.data.get("both/medium").unwrap_or("{1} {0}");
        let glue = glue.replace('\'', "");
        let date = self.pattern(date);
        crate::part::fill(&glue, |at| {
            if at == 0 {
                times.to_vec()
            } else {
                self.format(&date, moment)
            }
        })
    }
}
