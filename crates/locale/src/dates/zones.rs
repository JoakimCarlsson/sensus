//! Names of time zones.

use crate::data::{Table, find, shared};
use crate::negotiate::folder;
use crate::tag::Tag;
use std::rc::Rc;
use time::instant::TimeZone;

/// Seconds before and after a moment in which clocks may change for the name of
/// a zone to tell winter from summer.
const NEAR: i64 = 184 * 86_400;

/// Tells the names of time zones in a language.
pub(super) struct ZoneNames {
    /// The names of zones and cities.
    table: Rc<Table>,
    /// The names of regions.
    regions: Rc<Table>,
    /// The digits from 0 to 9.
    figures: Vec<char>,
}

/// Returns the short code of a zone and the name CLDR has for it.
fn known(name: &str) -> Option<(&'static str, &'static str)> {
    shared("zone/ids").lines().find_map(|line| {
        let (code, names) = line.split_once('\t')?;
        let mut all = names.split(' ');
        let first = all.next()?;
        let is_own = first == name || all.any(|other| other == name);
        is_own.then_some((code, first))
    })
}

/// Returns the group of zones with the same names that a zone belongs to at a
/// second.
fn group(name: &str, second: i64) -> Option<&'static str> {
    if second < 0 {
        return None;
    }
    let mut spans = find("meta", name)?.split('\t');
    spans.find_map(|span| match span.split_once(' ') {
        Some((group, until)) => {
            let until: i64 = until.parse().ok()?;
            (second < until * 60).then_some(group)
        }
        None => Some(span),
    })
}

/// Returns the region of a zone if its name can stand for the zone.
fn region(code: &str, name: &str) -> Option<String> {
    let region = code.get(..2).filter(|_| code.len() == 5)?;
    let upper = region.to_ascii_uppercase();
    if let Some(primary) = find("territories", &upper) {
        return (primary == name).then_some(upper);
    }
    let lines = shared("zone/ids").lines();
    let others = lines.filter(|line| {
        let code = line.split('\t').next().unwrap_or_default();
        code.len() == 5 && code.starts_with(region)
    });
    (others.count() == 1).then_some(upper)
}

impl ZoneNames {
    /// Prepares to tell names in a language with some digits.
    pub(super) fn new(tag: &Tag, figures: &[char]) -> ZoneNames {
        let folder = folder(tag);
        ZoneNames {
            table: Table::load("zones", &folder),
            regions: Table::load("names", &folder),
            figures: figures.to_vec(),
        }
    }

    /// Writes an offset in seconds, such as `GMT+5:30`, for a letter of a pattern.
    fn offset(&self, seconds: i64, letter: char, is_long: bool) -> String {
        if seconds == 0 && letter == 'z' {
            return self.table.get("zero").unwrap_or("GMT").to_owned();
        }
        let formats = self.table.get("hour").unwrap_or("+HH:mm;-HH:mm");
        let (east, west) = formats.split_once(';').unwrap_or((formats, formats));
        let format = if seconds < 0 { west } else { east };
        let size = seconds.abs();
        let (hours, minutes, rest) = (size / 3600, size / 60 % 60, size % 60);
        let start = format.find('H').unwrap_or(0);
        let end = format.rfind('m').map_or(format.len(), |at| at + 1);
        let middle = format[start..end].trim_matches(['H', 'm']);
        let mut text = if is_long {
            format!("{hours:02}{middle}{minutes:02}")
        } else if minutes == 0 && rest == 0 {
            hours.to_string()
        } else {
            format!("{hours}{middle}{minutes:02}")
        };
        if rest != 0 {
            text.push_str(&format!("{middle}{rest:02}"));
        }
        let own = text.chars().map(|c| match c.to_digit(10) {
            Some(digit) => self.figures[digit as usize],
            None => c,
        });
        let own: String = own.collect();
        let shown = format!("{}{own}{}", &format[..start], &format[end..]);
        let whole = self.table.get("gmt").unwrap_or("GMT{0}");
        whole.replace("{0}", &shown)
    }

    /// Returns a name of a zone or its group.
    fn get(&self, name: &str, group: Option<&str>, width: &str, kind: &str) -> Option<String> {
        let own = self.table.get(&format!("zone/{name}/{width}/{kind}"));
        let shared = || self.table.get(&format!("meta/{}/{width}/{kind}", group?));
        own.or_else(shared).map(str::to_owned)
    }

    /// Returns the name of a zone by where it is.
    fn place(&self, code: &str, name: &str) -> Option<String> {
        if name.starts_with("Etc/") {
            return None;
        }
        let country = region(code, name);
        let country =
            country.and_then(|region| Some(self.regions.get(&format!("region/{region}"))?.into()));
        let city = || {
            let own = self.table.get(&format!("city/{name}"));
            own.map_or_else(
                || name.rsplit('/').next().unwrap_or(name).replace('_', " "),
                str::to_owned,
            )
        };
        let place = country.unwrap_or_else(city);
        let pattern = self.table.get("region").unwrap_or("{0}");
        Some(pattern.replace("{0}", &place))
    }

    /// Returns the name of a zone at a second since 1970, as a letter of a
    /// pattern repeated some times asks for it.
    pub(super) fn name(&self, zone: &TimeZone, second: i64, letter: char, count: usize) -> String {
        let is_long = count >= 4;
        let offset = zone.offset_at(i128::from(second) * 1_000_000_000) / 1_000_000_000;
        let by_offset = || self.offset(offset, letter, is_long);
        let TimeZone::Named(own) = zone else {
            return by_offset();
        };
        if letter == 'O' {
            return by_offset();
        }
        let (code, name) = known(&own.name)
            .or_else(|| known(&own.primary))
            .unwrap_or(("", own.primary.as_str()));
        let width = if is_long { "long" } else { "short" };
        let group = group(name, second);
        let is_summer = own.at(second).is_dst;
        let found = if letter == 'z' {
            let kind = if is_summer { "daylight" } else { "standard" };
            self.get(name, group, width, kind)
        } else {
            let changes = is_summer || own.at(second - NEAR).is_dst || own.at(second + NEAR).is_dst;
            let named = |kind| self.get(name, Some(group?), width, kind);
            let (standard, generic) = (|| named("standard"), || named("generic"));
            let usual = if changes { None } else { standard() };
            usual.or_else(generic).or_else(|| self.place(code, name))
        };
        found.unwrap_or_else(by_offset)
    }
}
