//! Instants in time zones.

use crate::Zone;
use crate::parse::{is_zone_name, parse_offset_zone};
use crate::plain::check_instant;
use crate::plain::{DAY_NS, Date, DateTime, Fault, LAST_INSTANT, Outcome, TOO_FAR, Time};
use std::sync::Arc;

/// Nanoseconds of a second.
const SECOND_NS: i128 = 1_000_000_000;

/// A time zone.
#[derive(Clone, Debug)]
pub enum TimeZone {
    /// One whose clocks are always some minutes from universal time.
    Offset(i32),
    /// One of the database.
    Named(Arc<Zone>),
}

/// Which instant a local time stands for that clocks show twice or never.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Disambiguation {
    Compatible,
    Earlier,
    Later,
    Reject,
}

/// Writes minutes as an offset.
pub fn offset_text(minutes: i32) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let size = minutes.abs();
    format!("{sign}{:02}:{:02}", size / 60, size % 60)
}

impl TimeZone {
    /// Finds a time zone by its name or offset.
    ///
    /// # Errors
    ///
    /// Fails when there is none.
    pub fn find(name: &str) -> Outcome<TimeZone> {
        if name.starts_with(['+', '-']) {
            let minutes = parse_offset_zone(name);
            return minutes
                .map(TimeZone::Offset)
                .ok_or(Fault::Range("The text is not a valid time zone offset"));
        }
        let zone = is_zone_name(name).then(|| Zone::find(name)).flatten();
        zone.map(TimeZone::Named)
            .ok_or(Fault::Range("There is no such time zone"))
    }

    /// Returns its name or offset.
    pub fn name(&self) -> String {
        match self {
            TimeZone::Offset(minutes) => offset_text(*minutes),
            TimeZone::Named(zone) => zone.name.clone(),
        }
    }

    /// Reports whether two time zones are the same one.
    pub fn is(&self, other: &TimeZone) -> bool {
        match (self, other) {
            (TimeZone::Offset(one), TimeZone::Offset(two)) => one == two,
            (TimeZone::Named(one), TimeZone::Named(two)) => one.primary == two.primary,
            _ => false,
        }
    }

    /// Returns the nanoseconds from universal time at an instant.
    pub fn offset_at(&self, ns: i128) -> i64 {
        match self {
            TimeZone::Offset(minutes) => i64::from(*minutes) * 60 * SECOND_NS as i64,
            TimeZone::Named(zone) => {
                let second = ns.div_euclid(SECOND_NS) as i64;
                i64::from(zone.at(second).offset) * SECOND_NS as i64
            }
        }
    }

    /// Returns what clocks show at an instant.
    pub fn local(&self, ns: i128) -> DateTime {
        DateTime::from_nanoseconds(ns + i128::from(self.offset_at(ns)))
    }

    /// Returns the instants at which clocks show a date and time.
    ///
    /// # Errors
    ///
    /// Fails when they are out of range.
    pub fn instants_for(&self, local: DateTime) -> Outcome<Vec<i128>> {
        let ns = local.nanoseconds();
        if ns.abs() > LAST_INSTANT + DAY_NS {
            return Err(TOO_FAR);
        }
        let found = match self {
            TimeZone::Offset(minutes) => vec![ns - i128::from(*minutes) * 60 * SECOND_NS],
            TimeZone::Named(zone) => {
                let (offsets, count) = zone.offsets_for(ns.div_euclid(SECOND_NS) as i64);
                let offsets = offsets[..count].iter();
                offsets
                    .map(|offset| ns - i128::from(*offset) * SECOND_NS)
                    .collect()
            }
        };
        for instant in &found {
            check_instant(*instant)?;
        }
        Ok(found)
    }

    /// Returns the instant a date and time stands for.
    ///
    /// # Errors
    ///
    /// Fails when it is out of range, or not clear and that is refused.
    pub fn instant_for(&self, local: DateTime, how: Disambiguation) -> Outcome<i128> {
        let found = self.instants_for(local)?;
        self.pick(&found, local, how)
    }

    /// Picks one of the instants at which clocks show a date and time.
    ///
    /// # Errors
    ///
    /// Fails when the choice is not clear and that is refused.
    pub fn pick(&self, found: &[i128], local: DateTime, how: Disambiguation) -> Outcome<i128> {
        match (found, how) {
            ([only], _) => Ok(*only),
            (_, Disambiguation::Reject) => Err(Fault::Range("Clocks show the time twice or never")),
            ([first, ..], Disambiguation::Compatible | Disambiguation::Earlier) => Ok(*first),
            ([.., last], Disambiguation::Later) => Ok(*last),
            ([], _) => {
                let ns = local.nanoseconds();
                let before = check_instant(ns - DAY_NS)?;
                let after = check_instant(ns + DAY_NS)?;
                let gap = i128::from(self.offset_at(after) - self.offset_at(before));
                let moved = if how == Disambiguation::Earlier {
                    -gap
                } else {
                    gap
                };
                let found = self.instants_for(DateTime::from_nanoseconds(ns + moved))?;
                let found = if how == Disambiguation::Earlier {
                    found.first()
                } else {
                    found.last()
                };
                found.copied().ok_or(TOO_FAR)
            }
        }
    }

    /// Returns the first instant of a day.
    ///
    /// # Errors
    ///
    /// Fails when it is out of range.
    pub fn start_of_day(&self, date: Date) -> Outcome<i128> {
        let midnight = date.at(Time::default());
        if let Some(first) = self.instants_for(midnight)?.first() {
            return Ok(*first);
        }
        let start = midnight.nanoseconds() - DAY_NS;
        self.next_change(start).ok_or(TOO_FAR)
    }

    /// Returns the first instant after another one at which the offset changes.
    pub fn next_change(&self, ns: i128) -> Option<i128> {
        let TimeZone::Named(zone) = self else {
            return None;
        };
        let second = ns.div_euclid(SECOND_NS) as i64;
        let found = zone.next_change(second)?;
        Some(i128::from(found) * SECOND_NS).filter(|ns| *ns <= LAST_INSTANT)
    }

    /// Returns the last instant before another one at which the offset changed.
    pub fn previous_change(&self, ns: i128) -> Option<i128> {
        let TimeZone::Named(zone) = self else {
            return None;
        };
        let second = (ns - 1).div_euclid(SECOND_NS) as i64 + 1;
        let found = zone.previous_change(second)?;
        Some(i128::from(found) * SECOND_NS).filter(|ns| *ns >= -LAST_INSTANT)
    }
}
