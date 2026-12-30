//! `Intl.DateTimeFormat`, and how `Date` and `Temporal` write themselves.

use super::super::temporal::{Slot, slot};
use super::{Keyword, Stored, is_type, resolve};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use ::locale::dates::{Cycle, DateFormatter, Moment, Pattern, Skeleton, usual_calendar};
use ::locale::negotiate::Service;
use ::locale::number::{figures, usual_system};
use ::locale::part::{Part, join};
use time::calendar::Calendar;
use time::instant::TimeZone;
use time::plain::{Date, DateTime, Time};

/// The fields of dates and times that programs can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::builtins) enum Fields {
    /// Those of dates and times.
    Any,
    /// Those of dates.
    Date,
    /// Those of times.
    Time,
    /// The year and month.
    YearMonth,
    /// The month and day.
    MonthDay,
    /// Those of dates and times, with the time zone.
    Zoned,
}

impl Fields {
    /// Returns the letters of the fields one of which must be wanted.
    fn needed(self) -> &'static str {
        match self {
            Fields::Any | Fields::Zoned => "EyMdahmsS",
            Fields::Date => "EyMd",
            Fields::Time => "ahmsS",
            Fields::YearMonth => "yM",
            Fields::MonthDay => "Md",
        }
    }

    /// Returns the letters of the fields to show if none is wanted.
    fn usual(self) -> &'static str {
        match self {
            Fields::Any | Fields::Zoned => "yMdhms",
            Fields::Date => "yMd",
            Fields::Time => "hms",
            Fields::YearMonth => "yM",
            Fields::MonthDay => "Md",
        }
    }

    /// Returns the letters of the fields a style may show.
    fn styled(self) -> &'static str {
        match self {
            Fields::Any | Fields::Zoned => "GEyMdahmsS",
            Fields::Date => "GEyMd",
            Fields::Time => "ahmsS",
            Fields::YearMonth => "GyM",
            Fields::MonthDay => "Md",
        }
    }
}

/// The lengths of dates and times.
const LENGTHS: [(&str, Option<&str>); 4] = [
    ("full", Some("full")),
    ("long", Some("long")),
    ("medium", Some("medium")),
    ("short", Some("short")),
];

/// A letter of a pattern and how often it is repeated.
type Letters = (char, usize);

/// The options for fields in the order they are read, with their values.
const OPTIONS: [(&str, &[(&str, Letters)]); 11] = [
    (
        "weekday",
        &[
            ("narrow", ('E', 5)),
            ("short", ('E', 3)),
            ("long", ('E', 4)),
        ],
    ),
    (
        "era",
        &[
            ("narrow", ('G', 5)),
            ("short", ('G', 3)),
            ("long", ('G', 4)),
        ],
    ),
    ("year", &[("2-digit", ('y', 2)), ("numeric", ('y', 1))]),
    (
        "month",
        &[
            ("2-digit", ('M', 2)),
            ("numeric", ('M', 1)),
            ("narrow", ('M', 5)),
            ("short", ('M', 3)),
            ("long", ('M', 4)),
        ],
    ),
    ("day", &[("2-digit", ('d', 2)), ("numeric", ('d', 1))]),
    (
        "dayPeriod",
        &[
            ("narrow", ('B', 5)),
            ("short", ('B', 1)),
            ("long", ('B', 4)),
        ],
    ),
    ("hour", &[("2-digit", ('h', 2)), ("numeric", ('h', 1))]),
    ("minute", &[("2-digit", ('m', 2)), ("numeric", ('m', 1))]),
    ("second", &[("2-digit", ('s', 2)), ("numeric", ('s', 1))]),
    ("fractionalSecondDigits", &[]),
    (
        "timeZoneName",
        &[
            ("short", ('z', 1)),
            ("long", ('z', 4)),
            ("shortOffset", ('O', 1)),
            ("longOffset", ('O', 4)),
            ("shortGeneric", ('v', 1)),
            ("longGeneric", ('v', 4)),
        ],
    ),
];

/// The data of an `Intl.DateTimeFormat`.
pub(super) struct DateFormat {
    /// The tag of the language.
    tag: String,
    /// The numbering system.
    system: String,
    /// What writes dates.
    formatter: DateFormatter,
    /// How hours are counted.
    cycle: Cycle,
    /// The fields the program wants.
    wanted: Skeleton,
    /// The lengths of the date and the time.
    styles: (Option<&'static str>, Option<&'static str>),
    /// The pattern for dates that are not of `Temporal`.
    pattern: Pattern,
}

/// Returns the fields to show, or nothing if none of those wanted fits. Fields
/// that were not `needed` stay only if `keeps_all`.
fn chosen(wanted: &Skeleton, needed: Fields, usual: Fields, keeps_all: bool) -> Option<Skeleton> {
    let own = wanted.only(needed.needed());
    let mut kept = needed.needed().to_owned();
    if matches!(needed, Fields::Any | Fields::Date | Fields::YearMonth) {
        kept.push('G');
    }
    let mut found = if keeps_all {
        wanted.clone()
    } else {
        wanted.only(&kept)
    };
    if own.is_empty() {
        if !keeps_all && !wanted.only(Fields::Any.needed()).is_empty() {
            return None;
        }
        usual
            .usual()
            .chars()
            .for_each(|letter| found.set(letter, 1));
        if usual == Fields::Zoned && found.get('z').is_none() {
            found.set('z', 1);
        }
    }
    Some(found)
}

impl DateFormat {
    /// Returns the pattern for objects of `Temporal` with some fields.
    fn pattern_for(&self, fields: Fields) -> Option<Pattern> {
        if self.styles == (None, None) {
            let wanted = chosen(&self.wanted, fields, fields, false)?;
            return Some(self.formatter.pattern(&wanted));
        }
        let (date, time) = self.styles;
        let (date, time) = match fields {
            Fields::Any | Fields::Zoned => (date, time),
            Fields::Time => (None, time),
            _ => (date, None),
        };
        if date.is_none() && time.is_none() {
            return None;
        }
        let styled = self.formatter.style(date, time);
        let skeleton = styled.skeleton();
        let allowed = skeleton.only(fields.styled());
        Some(if allowed == skeleton {
            styled
        } else {
            self.formatter.pattern(&allowed)
        })
    }
}

/// Something `Intl.DateTimeFormat` can write.
enum Formattable {
    /// Milliseconds since 1970.
    Number(f64),
    /// An object of `Temporal`.
    Temporal(Slot),
}

/// Returns the moment of a date and time without a time zone.
fn plain(date: Date, time: Time) -> Moment {
    let local = DateTime { date, time };
    Moment {
        local,
        second: local.seconds(),
    }
}

impl Vm {
    /// Reads the time zone to use, the local one if none is wanted.
    fn zone_option(&self, options: Option<Obj>, own: Option<TimeZone>) -> Result<TimeZone> {
        let name = self.option(options, "timeZone")?;
        if name.is_undefined() {
            return Ok(own.unwrap_or_else(|| TimeZone::Named(self.zone.borrow().clone())));
        }
        if own.is_some() {
            let message = "The time zone of a Temporal.ZonedDateTime cannot be changed";
            return Err(self.fail(ErrorKind::Type, message));
        }
        let name = self.to_str(name)?.to_string();
        TimeZone::find(&name).map_err(|_| {
            let message = format!("Invalid time zone specified: {name}");
            self.fail(ErrorKind::Range, &message)
        })
    }

    /// Reads the fields a program wants.
    fn field_options(&self, options: Option<Obj>) -> Result<Skeleton> {
        let mut wanted = Skeleton::default();
        for (name, values) in OPTIONS {
            if values.is_empty() {
                let value = self.option(options, name)?;
                if let Some(count) = self.number_in(value, name, 1.0, 3.0)? {
                    wanted.set('S', count);
                }
                continue;
            }
            let is_known = |text: &str| values.iter().any(|(value, _)| *value == text);
            let text = self.checked_option(options, name, is_known)?;
            let found = text.and_then(|text| values.iter().find(|(value, _)| *value == text));
            if let Some((_, (letter, count))) = found {
                wanted.set(*letter, *count);
            }
        }
        Ok(wanted)
    }

    /// Reads the length of the date or the time.
    fn length_option(&self, options: Option<Obj>, name: &str) -> Result<Option<&'static str>> {
        self.choice(options, name, &LENGTHS, Some(None))
    }

    /// Makes the data of an `Intl.DateTimeFormat` of its arguments. `needed` and
    /// `usual` are the fields one of which must be shown, and those shown if
    /// none is wanted. `zone` is the time zone of what is to be written.
    fn date_format(
        &self,
        tags: Value,
        options: Value,
        (needed, usual): (Fields, Fields),
        zone: Option<TimeZone>,
    ) -> Result<DateFormat> {
        let requested = self.read_tags(tags)?;
        let options = self.coerce_options(options)?;
        self.matcher_option(options)?;
        let calendar = self.checked_option(options, "calendar", is_type)?;
        let system = self.checked_option(options, "numberingSystem", is_type)?;
        let half = self.option(options, "hour12")?;
        let half = (!half.is_undefined()).then(|| Self::to_bool(half));
        let is_cycle = |text: &str| Cycle::ALL.iter().any(|(name, _)| *name == text);
        let cycle = self.checked_option(options, "hourCycle", is_cycle)?;
        let resolved = resolve(
            self,
            Service::Common,
            &requested,
            &[
                Keyword {
                    key: "ca",
                    option: calendar,
                    allows: &|name, _| Calendar::find(name).is_some(),
                },
                Keyword {
                    key: "nu",
                    option: system,
                    allows: &|name, _| figures(name).is_some(),
                },
                Keyword {
                    key: "hc",
                    option: cycle,
                    allows: &|name, _| half.is_none() && is_cycle(name),
                },
            ],
        );
        let [calendar, system, cycle] = <[_; 3]>::try_from(resolved.values).unwrap_or_default();
        let calendar = calendar.and_then(|name| Calendar::find(&name));
        let calendar = calendar.unwrap_or_else(|| usual_calendar(&resolved.tag));
        let system = system.unwrap_or_else(|| usual_system(&resolved.tag));
        let own = cycle.and_then(|own| Cycle::ALL.iter().find(|(name, _)| *name == own));
        let cycle = match (half, own) {
            (Some(is_half), _) => Cycle::wanted(&resolved.tag, is_half),
            (None, Some((_, own))) => *own,
            (None, None) => Cycle::usual(&resolved.tag),
        };
        let zone = self.zone_option(options, zone)?;
        let wanted = self.field_options(options)?;
        let matchers = [("basic", ()), ("best fit", ())];
        self.choice(options, "formatMatcher", &matchers, Some(()))?;
        let date = self.length_option(options, "dateStyle")?;
        let time = self.length_option(options, "timeStyle")?;
        let formatter = DateFormatter::new(&resolved.tag, &system, calendar, zone, cycle);
        let pattern = if date.is_none() && time.is_none() {
            let shown = chosen(&wanted, needed, usual, true).unwrap_or_default();
            formatter.pattern(&shown)
        } else {
            let has_time_only = matches!(needed, Fields::Time) && date.is_some();
            let has_date_only = !matches!(needed, Fields::Time | Fields::Any) && time.is_some();
            if !wanted.is_empty() || has_time_only || has_date_only {
                let name = if date.is_some() {
                    "dateStyle"
                } else {
                    "timeStyle"
                };
                let message = format!("Can't set these options when {name} is used");
                return Err(self.fail(ErrorKind::Type, &message));
            }
            formatter.style(date, time)
        };
        Ok(DateFormat {
            tag: resolved.tag.to_string(),
            system,
            formatter,
            cycle,
            wanted,
            styles: (date, time),
            pattern,
        })
    }

    /// Returns what to write for an argument.
    fn to_formattable(&self, value: Value) -> Result<Formattable> {
        match slot(value) {
            Some(slot) if !matches!(slot, Slot::Duration(_)) => Ok(Formattable::Temporal(slot)),
            _ => self.to_number(value).map(Formattable::Number),
        }
    }

    /// Returns the moment at some nanoseconds since 1970.
    fn moment_at(data: &DateFormat, ns: i128) -> Moment {
        Moment {
            local: data.formatter.zone().local(ns),
            second: ns.div_euclid(1_000_000_000) as i64,
        }
    }

    /// Fails unless a calendar is that of the format, or is allowed to be the
    /// ISO 8601 one.
    fn check_calendar(&self, data: &DateFormat, own: Calendar, allows_iso: bool) -> Result<()> {
        if own == data.formatter.calendar() || allows_iso && own == Calendar::Iso {
            return Ok(());
        }
        let message = format!(
            "Cannot write a date of the calendar {} in the calendar {}",
            own.name(),
            data.formatter.calendar().name()
        );
        Err(self.fail(ErrorKind::Range, &message))
    }

    /// Returns the pattern and the moment to write something with.
    fn prepare(&self, data: &DateFormat, value: &Formattable) -> Result<(Pattern, Moment)> {
        let (fields, moment) = match value {
            Formattable::Number(number) => {
                let time = super::super::date::clip(*number);
                if time.is_nan() {
                    return Err(self.fail(ErrorKind::Range, "Invalid time value"));
                }
                let moment = Self::moment_at(data, time as i128 * 1_000_000);
                return Ok((data.pattern.clone(), moment));
            }
            Formattable::Temporal(slot) => match slot {
                Slot::Instant(ns) => {
                    let moment = Self::moment_at(data, *ns);
                    if data.styles != (None, None) {
                        return Ok((data.pattern.clone(), moment));
                    }
                    let shown = chosen(&data.wanted, Fields::Any, Fields::Any, true);
                    let pattern = data.formatter.pattern(&shown.unwrap_or_default());
                    return Ok((pattern, moment));
                }
                Slot::Date(date, calendar) => {
                    self.check_calendar(data, *calendar, true)?;
                    (Fields::Date, plain(*date, Time::NOON))
                }
                Slot::DateTime(local, calendar) => {
                    self.check_calendar(data, *calendar, true)?;
                    (Fields::Any, plain(local.date, local.time))
                }
                Slot::YearMonth(date, calendar) => {
                    self.check_calendar(data, *calendar, false)?;
                    (Fields::YearMonth, plain(*date, Time::NOON))
                }
                Slot::MonthDay(date, calendar) => {
                    self.check_calendar(data, *calendar, false)?;
                    (Fields::MonthDay, plain(*date, Time::NOON))
                }
                Slot::Time(time) => {
                    let start = Date::from_days(0);
                    (Fields::Time, plain(start, *time))
                }
                Slot::Zoned(..) | Slot::Duration(_) => {
                    let message = "Use toLocaleString to write a Temporal.ZonedDateTime";
                    return Err(self.fail(ErrorKind::Type, message));
                }
            },
        };
        let pattern = data.pattern_for(fields).ok_or_else(|| {
            let message = "The options show no part of the Temporal object";
            self.fail(ErrorKind::Type, message)
        })?;
        Ok((pattern, moment))
    }

    /// Writes the time of a `Date` for its `toLocaleString` and the like.
    pub(in crate::builtins) fn date_to_locale(
        &self,
        time: f64,
        args: &Args,
        fields: Fields,
    ) -> Result {
        let data = self.date_format(args.get(0), args.get(1), (fields, fields), None)?;
        let (pattern, moment) = self.prepare(&data, &Formattable::Number(time))?;
        Ok(self.text(&join(&data.formatter.format(&pattern, &moment))))
    }
}

/// `toLocaleString` of the objects of `Temporal` that show dates or times.
pub(in crate::builtins) fn temporal_to_locale(vm: &Vm, args: &Args) -> Result {
    let fail = || vm.fail_receiver("Temporal", "toLocaleString");
    let own = slot(args.this).ok_or_else(fail)?;
    let (tags, options) = (args.get(0), args.get(1));
    let (fields, usual) = match &own {
        Slot::Duration(_) => return Err(fail()),
        Slot::Instant(_) | Slot::DateTime(..) => (Fields::Any, Fields::Any),
        Slot::Date(..) => (Fields::Date, Fields::Date),
        Slot::Time(_) => (Fields::Time, Fields::Time),
        Slot::YearMonth(..) => (Fields::YearMonth, Fields::YearMonth),
        Slot::MonthDay(..) => (Fields::MonthDay, Fields::MonthDay),
        Slot::Zoned(..) => (Fields::Any, Fields::Zoned),
    };
    let zone = match &own {
        Slot::Zoned(_, zone, _) => Some(zone.clone()),
        _ => None,
    };
    let data = vm.date_format(tags, options, (fields, usual), zone)?;
    let (pattern, moment) = if let Slot::Zoned(ns, _, calendar) = &own {
        vm.check_calendar(&data, *calendar, true)?;
        (data.pattern.clone(), Vm::moment_at(&data, *ns))
    } else {
        vm.prepare(&data, &Formattable::Temporal(own))?
    };
    Ok(vm.text(&join(&data.formatter.format(&pattern, &moment))))
}

/// Calls a function with the data of an `Intl.DateTimeFormat`.
fn with<T>(
    vm: &Vm,
    value: Value,
    name: &str,
    call: impl FnOnce(&DateFormat) -> Result<T>,
) -> Result<T> {
    let object = vm.unwrap_intl::<DateFormat>(value, Proto::DateTimeFormat, name)?;
    match object.data::<Stored<DateFormat>>() {
        Some(stored) => call(&stored.data),
        None => Err(vm.fail_receiver("Intl.DateTimeFormat", name)),
    }
}

/// `Intl.DateTimeFormat()`, with or without `new`
fn construct(vm: &Vm, args: &Args) -> Result {
    let fields = (Fields::Any, Fields::Date);
    let data = vm.date_format(args.get(0), args.get(1), fields, None)?;
    let object = vm.new_intl(args, Proto::DateTimeFormat, data)?;
    vm.chain_intl(args, Proto::DateTimeFormat, object)
}

/// Writes the date given to a function, or the present one.
fn parts(vm: &Vm, data: &DateFormat, value: Value) -> Result<Vec<Part>> {
    let value = if value.is_undefined() {
        Formattable::Number(vm.now())
    } else {
        vm.to_formattable(value)?
    };
    let (pattern, moment) = vm.prepare(data, &value)?;
    Ok(data.formatter.format(&pattern, &moment))
}

/// The function `format` returns.
fn format_bound(vm: &Vm, args: &Args) -> Result {
    with(vm, args.capture(0), "format", |data| {
        Ok(vm.text(&join(&parts(vm, data, args.get(0))?)))
    })
}

/// `Intl.DateTimeFormat.prototype.format`
fn format(vm: &Vm, args: &Args) -> Result {
    let object = vm.unwrap_intl::<DateFormat>(args.this, Proto::DateTimeFormat, "format")?;
    let Some(stored) = object.data::<Stored<DateFormat>>() else {
        return Ok(Value::UNDEFINED);
    };
    if stored.bound.get().is_undefined() {
        let bound = vm.new_native(vm.key(""), 1, format_bound, vec![object.into()]);
        stored.bound.set(bound.into());
    }
    Ok(stored.bound.get())
}

/// `Intl.DateTimeFormat.prototype.formatToParts`
fn format_to_parts(vm: &Vm, args: &Args) -> Result {
    with(vm, args.this, "formatToParts", |data| {
        let parts = parts(vm, data, args.get(0))?;
        Ok(vm.part_array(&parts, false).into())
    })
}

/// Writes a range.
fn range(vm: &Vm, args: &Args, name: &str) -> Result<Vec<Part>> {
    with(vm, args.this, name, |data| {
        if args.get(0).is_undefined() || args.get(1).is_undefined() {
            let message = "The start and end of the range must be given";
            return Err(vm.fail(ErrorKind::Type, message));
        }
        let start = vm.to_formattable(args.get(0))?;
        let end = vm.to_formattable(args.get(1))?;
        let is_same = match (&start, &end) {
            (Formattable::Number(_), Formattable::Number(_)) => true,
            (Formattable::Temporal(one), Formattable::Temporal(two)) => {
                std::mem::discriminant(one) == std::mem::discriminant(two)
            }
            _ => false,
        };
        if !is_same {
            let message = "The start and end of the range must be of the same type";
            return Err(vm.fail(ErrorKind::Type, message));
        }
        let (pattern, one) = vm.prepare(data, &start)?;
        let (_, two) = vm.prepare(data, &end)?;
        Ok(data.formatter.format_range(&pattern, &one, &two))
    })
}

/// `Intl.DateTimeFormat.prototype.formatRange`
fn format_range(vm: &Vm, args: &Args) -> Result {
    Ok(vm.text(&join(&range(vm, args, "formatRange")?)))
}

/// `Intl.DateTimeFormat.prototype.formatRangeToParts`
fn format_range_to_parts(vm: &Vm, args: &Args) -> Result {
    let parts = range(vm, args, "formatRangeToParts")?;
    Ok(vm.part_array(&parts, true).into())
}

/// Returns the value of the option for a field that a pattern shows.
fn shown_value(name: &str, values: &[(&'static str, Letters)], own: Letters) -> &'static str {
    let (letter, count) = own;
    let found = values.iter().find(|(_, (known, width))| {
        let is_same = match name {
            "dayPeriod" => matches!(count, 4 | 5) == matches!(width, 4 | 5),
            "timeZoneName" => *known == letter,
            _ => true,
        };
        is_same && *width == count
    });
    let usual = match name {
        "weekday" | "era" | "dayPeriod" | "timeZoneName" => "short",
        _ => "numeric",
    };
    found.map_or(usual, |(value, _)| value)
}

/// `Intl.DateTimeFormat.prototype.resolvedOptions`
fn resolved_options(vm: &Vm, args: &Args) -> Result {
    with(vm, args.this, "resolvedOptions", |data| {
        let object = vm.new_object();
        vm.put_text(object, "locale", &data.tag);
        vm.put_text(object, "calendar", data.formatter.calendar().name());
        vm.put_text(object, "numberingSystem", &data.system);
        vm.put_text(object, "timeZone", &data.formatter.zone().name());
        let skeleton = data.pattern.skeleton();
        if skeleton.get('h').is_some() {
            let name = super::number::name_of(&Cycle::ALL, &data.cycle);
            vm.put_text(object, "hourCycle", name);
            vm.put_some(object, "hour12", Some(data.cycle.is_half().into()));
        }
        if data.styles == (None, None) {
            for (name, values) in OPTIONS {
                let letter = match name {
                    "fractionalSecondDigits" => 'S',
                    _ => values.first().map_or('S', |(_, (letter, _))| *letter),
                };
                let Some(own) = skeleton.get(letter) else {
                    continue;
                };
                if letter == 'S' {
                    vm.put_some(object, name, Some(Value::int(own.1 as i32)));
                } else if name != "dayPeriod" || own.0 == 'B' {
                    vm.put_text(object, name, shown_value(name, values, own));
                }
            }
        }
        let (date, time) = data.styles;
        vm.put_some(object, "dateStyle", date.map(|date| vm.text(date)));
        vm.put_some(object, "timeStyle", time.map(|time| vm.text(time)));
        Ok(object.into())
    })
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::DateTimeFormat, construct);
    vm.add_methods(
        proto,
        &[
            ("resolvedOptions", 0, resolved_options),
            ("formatToParts", 1, format_to_parts),
            ("formatRange", 2, format_range),
            ("formatRangeToParts", 2, format_range_to_parts),
        ],
    );
    vm.add_getter(proto, vm.key("format"), "format", format);
}
