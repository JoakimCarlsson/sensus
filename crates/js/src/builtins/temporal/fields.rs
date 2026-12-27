//! Objects of programs that name the parts of dates and times.

use super::options::OffsetOption;
use super::{Slot, slot};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{ErrorKind, Hint, Vm};
use time::calendar::{Calendar, MonthCode, Parts};
use time::duration::Origin;
use time::instant::{Disambiguation, TimeZone};
use time::parse::{Parsed, parse_date_time};
use time::plain::{DAY_NS, Date, DateTime, Fault, LAST_INSTANT, Overflow, Time, check_instant};
use time::round::{Mode, round};

/// The names of the parts, in the order in which they are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    /// `day`
    Day,
    /// `era`
    Era,
    /// `eraYear`
    EraYear,
    /// The part of the time with the number, from hours to nanoseconds.
    Time(usize),
    /// `month`
    Month,
    /// `monthCode`
    MonthCode,
    /// `offset`
    Offset,
    /// `timeZone`
    TimeZone,
    /// `year`
    Year,
}

/// All fields.
const ALL: [(&str, Field); 14] = [
    ("day", Field::Day),
    ("era", Field::Era),
    ("eraYear", Field::EraYear),
    ("hour", Field::Time(0)),
    ("microsecond", Field::Time(4)),
    ("millisecond", Field::Time(3)),
    ("minute", Field::Time(1)),
    ("month", Field::Month),
    ("monthCode", Field::MonthCode),
    ("nanosecond", Field::Time(5)),
    ("offset", Field::Offset),
    ("second", Field::Time(2)),
    ("timeZone", Field::TimeZone),
    ("year", Field::Year),
];

/// Which fields are read.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wanted {
    /// Whether the day is.
    pub day: bool,
    /// Whether the month is.
    pub month: bool,
    /// Whether the year is.
    pub year: bool,
    /// Whether the time is.
    pub time: bool,
    /// Whether the offset is.
    pub offset: bool,
    /// Whether the time zone is.
    pub zone: bool,
}

impl Wanted {
    /// Those of a date.
    pub const DATE: Wanted = Wanted {
        day: true,
        month: true,
        year: true,
        time: false,
        offset: false,
        zone: false,
    };

    /// Those of a time.
    pub const TIME: Wanted = Wanted {
        day: false,
        month: false,
        year: false,
        time: true,
        offset: false,
        zone: false,
    };

    /// Reports whether a field is read.
    fn has(&self, field: Field, calendar: Calendar) -> bool {
        match field {
            Field::Day => self.day,
            Field::Era | Field::EraYear => self.year && calendar.has_eras(),
            Field::Time(_) => self.time,
            Field::Month | Field::MonthCode => self.month,
            Field::Offset => self.offset,
            Field::TimeZone => self.zone,
            Field::Year => self.year,
        }
    }
}

/// The parts that were read.
#[derive(Clone, Debug, Default)]
pub(super) struct Fields {
    /// Those of the date.
    pub date: Parts,
    /// The hour to the nanosecond.
    pub time: [Option<f64>; 6],
    /// The nanoseconds from universal time.
    pub offset: Option<i64>,
    /// The time zone.
    pub zone: Option<TimeZone>,
    /// Whether nothing was there.
    is_empty: bool,
}

/// The offset text or an object has beside a time zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Given {
    /// None.
    Nothing,
    /// `Z`, which makes the time exact.
    Universal,
    /// Nanoseconds from universal time, and whether seconds were written, so
    /// that they must fit exactly.
    Offset(i64, bool),
}

impl Fields {
    /// Returns the time. Missing parts are 0.
    pub fn time(&self) -> [f64; 6] {
        self.time.map(|part| part.unwrap_or(0.0))
    }

    /// Returns the fields of a date.
    pub fn of_date(date: Date, calendar: Calendar) -> Fields {
        let shown = calendar.show(date);
        Fields {
            date: Parts {
                year: Some(shown.year.into()),
                code: Some(shown.code),
                day: Some(shown.day.into()),
                ..Parts::default()
            },
            ..Fields::default()
        }
    }

    /// Sets the time.
    pub fn set_time(&mut self, time: Time) {
        self.time = time.parts().map(|part| Some(part.into()));
    }

    /// Changes fields to those another object has.
    pub fn merge(&mut self, new: Fields, calendar: Calendar) {
        let (old, new_date) = (&mut self.date, new.date);
        let is_new_month = new_date.month.is_some() || new_date.code.is_some();
        let is_new_year =
            new_date.year.is_some() || new_date.era.is_some() || new_date.era_year.is_some();
        let moves_era = calendar == Calendar::Japanese && (is_new_month || new_date.day.is_some());
        if is_new_month {
            (old.month, old.code) = (new_date.month, new_date.code);
        }
        if is_new_year {
            (old.year, old.era, old.era_year) = (new_date.year, new_date.era, new_date.era_year);
        } else if moves_era {
            (old.era, old.era_year) = (None, None);
        }
        old.day = new_date.day.or(old.day);
        for (old, new) in self.time.iter_mut().zip(new.time) {
            *old = new.or(*old);
        }
        self.offset = new.offset.or(self.offset);
    }
}

impl Vm {
    /// Returns the calendar an object names, or the ISO 8601 one.
    pub(super) fn calendar_of(&self, object: Obj) -> Result<Calendar> {
        if let Some(calendar) = slot(object.into()).and_then(|slot| slot.calendar()) {
            return Ok(calendar);
        }
        let value = self.get(object, self.key("calendar"))?;
        if value.is_undefined() {
            return Ok(Calendar::Iso);
        }
        self.to_calendar(value)
    }

    /// Reads fields of an object. Fails if some must be there and none is.
    pub(super) fn read_fields(
        &self,
        object: Obj,
        calendar: Calendar,
        wanted: Wanted,
        is_partial: bool,
    ) -> Result<Fields> {
        let mut fields = Fields {
            is_empty: true,
            ..Fields::default()
        };
        for (name, field) in ALL {
            if !wanted.has(field, calendar) {
                continue;
            }
            let value = self.get(object, self.key(name))?;
            if value.is_undefined() {
                if field == Field::TimeZone && !is_partial {
                    fields.zone = None;
                }
                continue;
            }
            fields.is_empty = false;
            self.read_field(&mut fields, field, value)?;
        }
        if is_partial && fields.is_empty {
            let message = "The object has none of the parts of a date or time";
            return Err(self.fail(ErrorKind::Type, message));
        }
        Ok(fields)
    }

    /// Reads the value of a field.
    fn read_field(&self, fields: &mut Fields, field: Field, value: Value) -> Result<()> {
        let text = |what: &str| {
            let value = self.to_primitive(value, Hint::String)?;
            Ok(self.need_string(value, what)?.to_string())
        };
        match field {
            Field::Day => fields.date.day = Some(self.positive(value)?),
            Field::Era => fields.date.era = Some(self.to_str(value)?.to_string()),
            Field::EraYear => fields.date.era_year = Some(self.whole(value)?),
            Field::Time(at) => fields.time[at] = Some(self.whole(value)?),
            Field::Month => fields.date.month = Some(self.positive(value)?),
            Field::MonthCode => {
                let code = MonthCode::parse(&text("month code")?);
                let code = code.ok_or(Fault::Range("The month code is not valid"));
                fields.date.code = Some(self.timed(code)?);
            }
            Field::Offset => {
                let offset = time::parse::parse_offset(&text("offset")?);
                fields.offset = Some(self.timed(offset)?);
            }
            Field::TimeZone => fields.zone = Some(self.to_zone(value)?),
            Field::Year => fields.date.year = Some(self.whole(value)?),
        }
        Ok(())
    }

    /// Returns the object given to `with`, which must not be a date or time
    /// itself.
    pub(super) fn partial_object(&self, value: Value) -> Result<Obj> {
        let bad = |message| Err(self.fail(ErrorKind::Type, message));
        let Some(object) = value.as_object() else {
            return bad("The parts to change must be an object");
        };
        if slot(value).is_some_and(|slot| !matches!(slot, Slot::Duration(_) | Slot::Instant(_))) {
            return bad("The parts to change must be a plain object");
        }
        for name in ["calendar", "timeZone"] {
            if !self.get(object, self.key(name))?.is_undefined() {
                return bad("with() cannot change the calendar or time zone");
            }
        }
        Ok(object)
    }

    /// Returns the calendar of text that was read.
    pub(super) fn parsed_calendar(&self, parsed: &Parsed) -> Result<Calendar> {
        match &parsed.calendar {
            Some(name) => self.find_calendar(name),
            None => Ok(Calendar::Iso),
        }
    }

    /// Returns the instant for a date and time with an offset and a time zone.
    /// Without a time, it is the start of the day.
    pub(super) fn resolve_place(
        &self,
        (date, time): (Date, Option<Time>),
        given: Given,
        zone: &TimeZone,
        how: Disambiguation,
        option: OffsetOption,
    ) -> Result<i128> {
        let Some(time) = time else {
            return self.timed(zone.start_of_day(date));
        };
        let local = date.at(time);
        let ns = local.nanoseconds();
        let too_far = Fault::Range("The date is outside the supported range");
        let offset = match (given, option) {
            (Given::Nothing, _) | (Given::Offset(..), OffsetOption::Ignore) => {
                return self.timed(zone.instant_for(local, how));
            }
            (Given::Universal, _) => 0,
            (Given::Offset(offset, _), _) => offset,
        };
        let is_exact = given == Given::Universal || option == OffsetOption::Use;
        let exact = ns - i128::from(offset);
        if is_exact {
            return self.timed(check_instant(exact));
        }
        if (i128::from(date.days()) * DAY_NS).abs() > LAST_INSTANT {
            return self.timed(Err(too_far));
        }
        let found = self.timed(zone.instants_for(local))?;
        let must_fit = matches!(given, Given::Offset(_, true));
        for instant in &found {
            let actual = ns - *instant;
            let rounded = round(actual, 60_000_000_000, Mode::HalfExpand);
            let offset = i128::from(offset);
            if actual == offset || !must_fit && rounded == offset {
                return Ok(*instant);
            }
        }
        if option == OffsetOption::Reject {
            let message = "The offset does not fit the time zone";
            return Err(self.fail(ErrorKind::Range, message));
        }
        self.timed(zone.pick(&found, local, how))
    }

    /// Returns the date and time for fields.
    pub(super) fn date_time_from(
        &self,
        fields: &mut Fields,
        calendar: Calendar,
        overflow: Overflow,
    ) -> Result<DateTime> {
        let date = self.timed(calendar.date_from(&mut fields.date, overflow))?;
        let time = self.timed(Time::regulate(fields.time(), overflow))?;
        Ok(date.at(time))
    }

    /// Returns what the option `relativeTo` says durations start at.
    pub(super) fn origin_option(&self, options: Option<Obj>) -> Result<Option<Origin>> {
        let value = self.option(options, "relativeTo")?;
        if value.is_undefined() {
            return Ok(None);
        }
        let plain = |date: Date, calendar| {
            let midnight = date.at(Time::default());
            Ok(Some(Origin::plain(midnight, calendar)))
        };
        let (date, time, given, zone, calendar);
        if let Some(object) = value.as_object() {
            match slot(value) {
                Some(Slot::Zoned(ns, zone, calendar)) => {
                    return Ok(Some(Origin::zoned(ns, &zone, calendar)));
                }
                Some(Slot::Date(date, calendar)) => return plain(date, calendar),
                Some(Slot::DateTime(local, calendar)) => return plain(local.date, calendar),
                _ => {}
            }
            calendar = self.calendar_of(object)?;
            let wanted = Wanted {
                time: true,
                offset: true,
                zone: true,
                ..Wanted::DATE
            };
            let mut fields = self.read_fields(object, calendar, wanted, false)?;
            let local = self.date_time_from(&mut fields, calendar, Overflow::Constrain)?;
            date = local.date;
            time = Some(local.time);
            given = fields
                .offset
                .map_or(Given::Nothing, |offset| Given::Offset(offset, true));
            zone = fields.zone;
        } else {
            let text = self.need_string(value, "option relativeTo")?.to_string();
            let parsed = self.timed(parse_date_time(&text))?;
            zone = match &parsed.zone {
                Some(name) => Some(self.timed(TimeZone::find(name))?),
                None if parsed.is_universal => {
                    let message = "Z is not allowed without a time zone";
                    return Err(self.fail(ErrorKind::Range, message));
                }
                None => None,
            };
            calendar = self.parsed_calendar(&parsed)?;
            let Some(parsed_date) = parsed.date else {
                return Ok(None);
            };
            date = parsed_date;
            time = parsed.time;
            given = parsed.given();
        }
        let Some(zone) = zone else {
            return plain(self.timed(date.check())?, calendar);
        };
        let how = Disambiguation::Compatible;
        let ns = self.resolve_place((date, time), given, &zone, how, OffsetOption::Reject)?;
        Ok(Some(Origin::zoned(ns, &zone, calendar)))
    }
}

/// Returns the offset text has.
pub(super) trait HasOffset {
    /// Returns it.
    fn given(&self) -> Given;
}

impl HasOffset for Parsed {
    fn given(&self) -> Given {
        match self.offset {
            _ if self.is_universal => Given::Universal,
            Some((offset, is_exact)) => Given::Offset(offset, is_exact),
            None => Given::Nothing,
        }
    }
}
