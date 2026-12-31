//! Values of controls, whether they are valid and which part is selected.

use crate::bind::{Class, both, call};
use crate::collection::{self, Filter};
use crate::event::{self, flag};
use crate::form::{attribute, control_type, is_checked, labeled, own_text, owner_of, value_of};
use crate::idl::Interface;
use crate::info::{Selected, info};
use crate::iterate::STORE;
use crate::node::{root, unit_count};
use crate::object::data;
use crate::reflect::parse_double;
use crate::web::Web;
use dom::{Atom, Namespace, NodeRef, Tree, name};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use regex::{Regex, Text};

/// Milliseconds of a day.
const DAY: f64 = 86_400_000.0;

/// What can be wrong with a control, one bit each.
mod wrong {
    #![allow(missing_docs)]
    pub const MISSING: u16 = 1;
    pub const TYPE: u16 = 2;
    pub const PATTERN: u16 = 4;
    pub const LONG: u16 = 8;
    pub const SHORT: u16 = 16;
    pub const UNDER: u16 = 32;
    pub const OVER: u16 = 64;
    pub const STEP: u16 = 128;
    pub const CUSTOM: u16 = 512;
}

/// The names of the bits.
const NAMES: [&str; 10] = [
    "valueMissing",
    "typeMismatch",
    "patternMismatch",
    "tooLong",
    "tooShort",
    "rangeUnderflow",
    "rangeOverflow",
    "stepMismatch",
    "badInput",
    "customError",
];

/// Returns the days from 1970 to a day.
fn days_from(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Returns the year, month and day of a day since 1970.
fn date_of(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// Returns the number of days of a month.
fn month_length(year: i64, month: i64) -> i64 {
    let (next_year, next) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    days_from(next_year, next, 1) - days_from(year, month, 1)
}

/// Returns the day on which the first week of a year starts.
fn first_week(year: i64) -> i64 {
    let fourth = days_from(year, 1, 4);
    fourth - (fourth + 3).rem_euclid(7)
}

/// Reads a number that has nothing but digits, and as many as asked for.
fn digits(text: &str, least: usize, exact: bool) -> Option<i64> {
    let fits = text.len() == least || (!exact && text.len() > least);
    let is_plain = text.bytes().all(|byte| byte.is_ascii_digit());
    (fits && is_plain).then(|| text.parse().ok())?
}

/// Reads a month such as `2024-02`.
fn parse_month(text: &str) -> Option<(i64, i64)> {
    let (year, month) = text.split_once('-')?;
    let (year, month) = (digits(year, 4, false)?, digits(month, 2, true)?);
    (year > 0 && year <= 275_760 && (1..=12).contains(&month)).then_some((year, month))
}

/// Reads a day as days since 1970.
fn parse_day(text: &str) -> Option<i64> {
    let (month, day) = text.rsplit_once('-')?;
    let (year, month) = parse_month(month)?;
    let day = digits(day, 2, true)?;
    let days = days_from(year, month, day);
    (day >= 1 && day <= month_length(year, month) && days <= 100_000_000).then_some(days)
}

/// Reads a time as milliseconds.
fn parse_time(text: &str) -> Option<f64> {
    let mut parts = text.split(':');
    let hour = digits(parts.next()?, 2, true).filter(|hour| *hour < 24)?;
    let minute = digits(parts.next()?, 2, true).filter(|minute| *minute < 60)?;
    let mut time = (hour * 60 + minute) as f64 * 60_000.0;
    if let Some(second) = parts.next() {
        let (whole, part) = match second.split_once('.') {
            Some((whole, part)) => (whole, Some(part)),
            None => (second, None),
        };
        time += digits(whole, 2, true).filter(|second| *second < 60)? as f64 * 1000.0;
        if let Some(part) = part {
            let number = digits(part, 1, false).filter(|_| part.len() <= 3)?;
            time += number as f64 * 10f64.powi(3 - part.len() as i32);
        }
    }
    parts.next().is_none().then_some(time)
}

/// Reads a week as days since 1970.
fn parse_week(text: &str) -> Option<i64> {
    let (year, week) = text.split_once("-W")?;
    let (year, week) = (digits(year, 4, false)?, digits(week, 2, true)?);
    let start = first_week(year);
    let count = (first_week(year + 1) - start) / 7;
    let fits = year > 0 && year <= 275_760 && (1..=count).contains(&week);
    fits.then_some(start + (week - 1) * 7)
}

/// Reports whether a text is a number as the standard writes them.
fn is_number(text: &str) -> bool {
    let rest = text.strip_prefix('-').unwrap_or(text);
    let (base, exponent) = match rest.find(['e', 'E']) {
        Some(at) => (&rest[..at], Some(&rest[at + 1..])),
        None => (rest, None),
    };
    let all = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let base_fits = match base.split_once('.') {
        Some((whole, part)) => (whole.is_empty() || all(whole)) && all(part),
        None => all(base),
    };
    let exponent_fits =
        exponent.is_none_or(|text| all(text.strip_prefix(['+', '-']).unwrap_or(text)));
    base_fits && exponent_fits && parse_double(text).is_some()
}

/// Returns the number a value of a type stands for.
fn to_number(kind: &str, value: &str) -> Option<f64> {
    match kind {
        "number" | "range" => is_number(value).then(|| parse_double(value))?,
        "date" => Some(parse_day(value)? as f64 * DAY),
        "month" => {
            let (year, month) = parse_month(value)?;
            Some(((year - 1970) * 12 + month - 1) as f64)
        }
        "week" => Some(parse_week(value)? as f64 * DAY),
        "time" => parse_time(value),
        "datetime-local" => {
            let (day, time) = value.split_once(['T', ' '])?;
            Some(parse_day(day)? as f64 * DAY + parse_time(time)?)
        }
        _ => None,
    }
}

/// Writes a time.
fn write_time(time: f64) -> String {
    let time = time as i64;
    let (hour, minute) = (time / 3_600_000, time / 60_000 % 60);
    let (second, part) = (time / 1000 % 60, time % 1000);
    let mut out = format!("{hour:02}:{minute:02}");
    if second != 0 || part != 0 {
        out.push_str(&format!(":{second:02}"));
    }
    if part != 0 {
        out.push_str(format!(".{part:03}").trim_end_matches('0'));
    }
    out
}

/// Writes a number as the value of a type.
fn from_number(web: &Web, kind: &str, number: f64) -> String {
    let day = |days: i64| {
        let (year, month, day) = date_of(days);
        format!("{year:04}-{month:02}-{day:02}")
    };
    let days = (number / DAY).floor() as i64;
    match kind {
        "date" => day(days),
        "month" => {
            let months = number.floor() as i64;
            format!(
                "{:04}-{:02}",
                1970 + months.div_euclid(12),
                months.rem_euclid(12) + 1
            )
        }
        "week" => {
            let monday = days - (days + 3).rem_euclid(7);
            let (year, ..) = date_of(monday + 3);
            format!("{year:04}-W{:02}", (monday - first_week(year)) / 7 + 1)
        }
        "time" => write_time(number.rem_euclid(DAY)),
        "datetime-local" => format!("{}T{}", day(days), write_time(number.rem_euclid(DAY))),
        _ => web.string(
            web.to_str(Value::number(number))
                .map_or(Value::NULL, Value::from),
        ),
    }
}

/// How far the values of a control are apart: the distance and one that is
/// valid.
fn steps(node: NodeRef, kind: &str) -> Option<(f64, f64)> {
    let (default, scale) = match kind {
        "date" => (1.0, DAY),
        "month" | "number" | "range" => (1.0, 1.0),
        "week" => (1.0, 7.0 * DAY),
        "time" | "datetime-local" => (60.0, 1000.0),
        _ => return None,
    };
    let text = attribute(node, name::step);
    if text
        .as_deref()
        .is_some_and(|text| text.eq_ignore_ascii_case("any"))
    {
        return None;
    }
    let own = text
        .filter(|text| is_number(text))
        .and_then(|text| parse_double(&text));
    let step = own.filter(|step| *step > 0.0).unwrap_or(default) * scale;
    let read = |local| to_number(kind, &attribute(node, local)?);
    let fallback = if kind == "week" { -259_200_000.0 } else { 0.0 };
    let base = read(name::min)
        .or_else(|| read(name::value))
        .unwrap_or(fallback);
    Some((step, base))
}

/// Returns the least and greatest number of a control.
fn range(node: NodeRef, kind: &str) -> (Option<f64>, Option<f64>) {
    let read = |local| to_number(kind, &attribute(node, local)?);
    let (min, max) = (read(name::min), read(name::max));
    if kind == "range" {
        return (Some(min.unwrap_or(0.0)), Some(max.unwrap_or(100.0)));
    }
    (min, max)
}

/// Returns the least distance of a number to one that is valid.
fn is_off_step(number: f64, step: f64, base: f64) -> bool {
    let count = (number - base) / step;
    let off = (count - count.round()).abs();
    off > 1e-7 && off * step > f64::EPSILON * number.abs()
}

/// Writes a CSS colour as the value of a colour control: `#rrggbb`, or with the
/// `color()` function where the control wants `display-p3` or how opaque the
/// colour is. Text that is no colour of its own gives black.
fn color_value(node: NodeRef, value: &str) -> String {
    let parsed = css::parse::parse_longhand(css::Property::COLOR, value);
    let own = parsed.filter(|parsed| {
        !parsed.word().is_some_and(css::Word::is_global) && !matches!(parsed, css::Value::Raw(_))
    });
    let around = css::color::Surroundings {
        basis: None,
        current: css::color::Rgba::BLACK.into(),
        is_dark: false,
    };
    let exact = own.and_then(|own| css::color::resolve(&own, &around));
    let exact = exact.unwrap_or_else(|| css::color::Rgba::BLACK.into());
    let wants_alpha = attribute(node, Atom::new("alpha")).is_some();
    let is_wide = attribute(node, Atom::new("colorspace"))
        .is_some_and(|space| space.eq_ignore_ascii_case("display-p3"));
    if !wants_alpha && !is_wide {
        let [red, green, blue, _] = exact.to_rgba().0;
        return format!("#{red:02x}{green:02x}{blue:02x}");
    }
    let (space, name) = match is_wide {
        true => (css::color::Space::DisplayP3, "display-p3"),
        false => (css::color::Space::Srgb, "srgb"),
    };
    let number = |part: f64| {
        let part = if part.is_nan() { 0.0 } else { part };
        let text = format!("{part:.6}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        if text == "-0" { "0" } else { text }.to_owned()
    };
    let [first, second, third] = exact.to(space).parts.map(number);
    let alpha = match wants_alpha && exact.alpha < 1.0 {
        true => format!(" / {}", number(exact.alpha)),
        false => String::new(),
    };
    format!("color({name} {first} {second} {third}{alpha})")
}

/// Brings a value into the form its type wants.
fn sanitize(node: NodeRef, kind: &str, value: &str) -> String {
    let plain = || value.replace(['\n', '\r'], "");
    let spaces = ['\t', '\n', '\x0c', '\r', ' '];
    match kind {
        "text" | "search" | "tel" | "password" => plain(),
        "url" => plain().trim_matches(spaces).to_owned(),
        "email" => {
            if attribute(node, name::multiple).is_some() {
                let parts = value.split(',').map(|part| part.trim_matches(spaces));
                return parts.collect::<Vec<&str>>().join(",");
            }
            plain().trim_matches(spaces).to_owned()
        }
        "date" | "month" | "week" | "time" | "number" => {
            let fits = to_number(kind, value).is_some();
            if fits {
                value.to_owned()
            } else {
                String::new()
            }
        }
        "datetime-local" => match to_number(kind, value) {
            Some(_) => {
                let (day, time) = value.split_once(['T', ' ']).unwrap_or((value, ""));
                format!("{day}T{}", write_time(parse_time(time).unwrap_or(0.0)))
            }
            None => String::new(),
        },
        "color" => color_value(node, value),
        "range" => {
            let (min, max) = range(node, kind);
            let (min, max) = (min.unwrap_or(0.0), max.unwrap_or(100.0));
            let own = to_number(kind, value);
            let middle = if max < min {
                min
            } else {
                min + (max - min) / 2.0
            };
            let mut number = own.unwrap_or(middle);
            number = if max < min {
                min
            } else {
                number.clamp(min, max)
            };
            if let Some((step, base)) = steps(node, kind)
                && is_off_step(number, step, base)
            {
                let mut near = base + ((number - base) / step + 0.5).floor() * step;
                if near > max {
                    near -= step;
                }
                number = near.max(min);
            }
            if own == Some(number) {
                return value.to_owned();
            }
            let text = format!("{number}");
            text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
        }
        _ => value.to_owned(),
    }
}

/// Reports whether the value of an `input` is not its attribute once changed.
fn has_own_value(kind: &str) -> bool {
    !matches!(
        kind,
        "hidden" | "submit" | "image" | "reset" | "button" | "checkbox" | "radio" | "file"
    )
}

/// Returns the value of an `input`.
pub fn input_value(node: NodeRef) -> String {
    let kind = control_type(node);
    let own = attribute(node, name::value);
    match kind.as_str() {
        "checkbox" | "radio" => own.unwrap_or_else(|| "on".to_owned()),
        "file" => {
            let files = info(node).and_then(|info| info.files.get());
            let first = files.and_then(|files| crate::files::files_of(&files).first().copied());
            let name = first.and_then(|file| Some(crate::files::blob_of(&file)?.name.clone()));
            name.map_or(String::new(), |name| format!("C:\\fakepath\\{name}"))
        }
        _ if !has_own_value(&kind) => own.unwrap_or_default(),
        _ => {
            let known = info(node).and_then(|info| info.value.borrow().clone());
            sanitize(node, &kind, &known.or(own).unwrap_or_default())
        }
    }
}

/// Follows a change of the type of an `input`, which had the given one before.
pub fn follow_type(web: &Web, node: NodeRef, old: Option<&str>) {
    let (kind, old) = (
        control_type(node),
        crate::form::input_type(old.map(str::to_ascii_lowercase)),
    );
    let Some(own) = info(node).filter(|_| kind != old) else {
        return;
    };
    let known = own.value.borrow_mut().take();
    if old == "file" {
        own.files.set(None);
    }
    if !has_own_value(&old) || kind == "file" {
        own.is_edited.set(false);
        own.selected.set(Selected::default());
        return;
    }
    let is_selectable = |kind: &str| matches!(kind, "text" | "search" | "tel" | "url" | "password");
    if !is_selectable(&old) && is_selectable(&kind) {
        own.selected.set(Selected::default());
    }
    let Some(known) = known else { return };
    let value = sanitize(node, &old, &known);
    if has_own_value(&kind) {
        *own.value.borrow_mut() = Some(sanitize(node, &kind, &value));
    } else if !value.is_empty() {
        web.set_attribute(node, name::value, &value);
    }
}

/// Returns how far a slider is, between 0 and 1.
pub fn share_of(node: NodeRef) -> f64 {
    let (min, max) = range(node, "range");
    let (min, max) = (min.unwrap_or(0.0), max.unwrap_or(100.0));
    let value = parse_double(&input_value(node)).unwrap_or(min);
    if max > min {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Returns the value of a text area with plain line breaks.
pub fn area_value(node: NodeRef) -> String {
    let known = info(node).and_then(|info| info.value.borrow().clone());
    let value = known.unwrap_or_else(|| own_text(node));
    value.replace("\r\n", "\n").replace('\r', "\n")
}

/// Changes the value of a control.
///
/// # Errors
///
/// Fails for files.
pub fn set_value(web: &Web, node: NodeRef, value: &str) -> Result<()> {
    if node.is_html(name::input) {
        let kind = control_type(node);
        if kind == "file" {
            if value.is_empty() {
                web.info(node).files.set(None);
                return Ok(());
            }
            let message = "This input element accepts a filename, which may only be programmatically set to the empty string.";
            return Err(web.fail_dom("InvalidStateError", message));
        }
        if !has_own_value(&kind) {
            web.set_attribute(node, name::value, value);
            return Ok(());
        }
    }
    let before = value_of(node);
    let own = web.info(node);
    *own.value.borrow_mut() = Some(value.to_owned());
    crate::info::bump();
    let now = value_of(node);
    if now != before {
        let end = unit_count(&now);
        own.selected.set(Selected {
            start: end,
            end,
            direction: 0,
        });
    }
    own.is_edited.set(false);
    node.touch();
    Ok(())
}

/// Notes the value of a control that gets the focus.
pub fn note_value(web: &Web, node: NodeRef) {
    if node.is_html(name::input) || node.is_html(name::textarea) {
        *web.info(node).noted.borrow_mut() = Some(value_of(node));
    }
}

/// Says that the user changed a control that loses the focus, if so.
pub fn commit(web: &Web, node: NodeRef) {
    let Some(own) = info(node) else { return };
    let noted = own.noted.borrow_mut().take();
    if own.is_edited.replace(false) && noted.is_some_and(|noted| noted != value_of(node)) {
        event::fire_at(web, node, "change", flag::BUBBLES);
    }
}

/// Reports whether a control is ever checked.
fn is_checked_at_all(node: NodeRef) -> bool {
    let kind = control_type(node);
    let is_candidate = if node.is_html(name::input) {
        !matches!(kind.as_str(), "hidden" | "reset" | "button")
            && attribute(node, name::readonly).is_none()
    } else if node.is_html(name::button) {
        kind == "submit"
    } else if node.is_html(name::textarea) {
        attribute(node, name::readonly).is_none()
    } else {
        node.is_html(name::select) || is_form_custom(node)
    };
    is_candidate
        && !crate::form::is_disabled(node)
        && !(is_form_custom(node) && attribute(node, name::readonly).is_some())
        && !node.ancestors().any(|node| node.is_html(name::datalist))
}

/// Reports whether a node is a custom element that takes part in forms.
fn is_form_custom(node: NodeRef) -> bool {
    info(node)
        .and_then(|info| info.definition.get())
        .is_some_and(|definition| definition.is_form)
}

/// Reports whether a text looks like a mail address.
fn is_mail(text: &str) -> bool {
    let Some((name, host)) = text.split_once('@') else {
        return false;
    };
    let fits = |byte: u8| byte.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&byte);
    let is_label = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    !name.is_empty() && name.bytes().all(fits) && host.split('.').all(is_label)
}

/// Reports whether a value does not fit the pattern of a control.
fn breaks_pattern(node: NodeRef, kind: &str, value: &str) -> bool {
    if !matches!(
        kind,
        "text" | "search" | "url" | "tel" | "email" | "password"
    ) {
        return false;
    }
    let Some(pattern) = attribute(node, name::pattern) else {
        return false;
    };
    if Regex::from_text(&pattern, "v").is_err() {
        return false;
    }
    let Ok(regex) = Regex::from_text(&format!("^(?:{pattern})$"), "v") else {
        return false;
    };
    let fits = |value: &str| {
        let units: Vec<u16> = value.encode_utf16().collect();
        let found = regex.find(Text::Wide(&units), 0, true, &|| false);
        found.is_ok_and(|found| found.is_some())
    };
    if kind == "email" && attribute(node, name::multiple).is_some() {
        return value.split(',').any(|part| !fits(part));
    }
    !fits(value)
}

/// Returns what is wrong with a control.
fn problems(node: NodeRef) -> u16 {
    let own = info(node);
    let mut found = own.as_ref().map_or(0, |own| own.problems.get());
    if own
        .as_ref()
        .is_some_and(|own| !own.complaint.borrow().is_empty())
    {
        found |= wrong::CUSTOM;
    }
    let is_input = node.is_html(name::input);
    let is_area = node.is_html(name::textarea);
    if !is_input && !is_area && !node.is_html(name::select) {
        return found;
    }
    let value = value_of(node);
    let kind = if is_input {
        control_type(node)
    } else {
        String::new()
    };
    let is_mutable = !css::is_disabled(node) && attribute(node, name::readonly).is_none();
    if attribute(node, name::required).is_some() {
        let is_missing = match kind.as_str() {
            "checkbox" => !is_checked(node),
            "radio" => {
                attribute(node, name::name).is_some_and(|name| !name.is_empty())
                    && !is_checked(node)
                    && crate::form::checked_in_group(node).is_none()
            }
            "hidden" | "range" | "color" | "submit" | "image" | "reset" | "button" => false,
            "file" => value.is_empty(),
            _ if node.is_html(name::select) => is_placeholder_chosen(node),
            _ => value.is_empty() && is_mutable,
        };
        found |= if is_missing { wrong::MISSING } else { 0 };
    } else if kind == "radio" && !is_checked(node) {
        let is_missing =
            crate::form::is_group_required(node) && crate::form::checked_in_group(node).is_none();
        found |= if is_missing { wrong::MISSING } else { 0 };
    }
    if node.is_html(name::select) || value.is_empty() {
        return found;
    }
    let is_bad = match kind.as_str() {
        "url" => url::Url::parse(&value, None).is_none(),
        "email" if attribute(node, name::multiple).is_some() => {
            value.split(',').any(|part| !is_mail(part))
        }
        "email" => !is_mail(&value),
        _ => false,
    };
    found |= if is_bad { wrong::TYPE } else { 0 };
    found |= if breaks_pattern(node, &kind, &value) {
        wrong::PATTERN
    } else {
        0
    };
    let is_edited = own.as_ref().is_some_and(|own| own.is_edited.get());
    let has_length = is_area
        || matches!(
            kind.as_str(),
            "text" | "search" | "url" | "tel" | "email" | "password"
        );
    if is_edited && has_length {
        let count = i64::from(unit_count(&value));
        let read = |local| {
            crate::reflect::parse_integer(&attribute(node, local)?).filter(|limit| *limit >= 0)
        };
        if read(name::maxlength).is_some_and(|limit| count > limit) {
            found |= wrong::LONG;
        }
        if read(name::minlength).is_some_and(|limit| count < limit) {
            found |= wrong::SHORT;
        }
    }
    let Some(number) = to_number(&kind, &value) else {
        return found;
    };
    let (min, max) = range(node, &kind);
    let is_reversed = kind == "time" && matches!((min, max), (Some(min), Some(max)) if max < min);
    if is_reversed {
        if max.is_some_and(|max| number > max) && min.is_some_and(|min| number < min) {
            found |= wrong::UNDER | wrong::OVER;
        }
    } else {
        found |= if min.is_some_and(|min| number < min) {
            wrong::UNDER
        } else {
            0
        };
        found |= if max.is_some_and(|max| number > max) {
            wrong::OVER
        } else {
            0
        };
    }
    if let Some((step, base)) = steps(node, &kind)
        && is_off_step(number, step, base)
    {
        found |= wrong::STEP;
    }
    found
}

/// Reports whether a list has nothing selected that counts.
fn is_placeholder_chosen(select: NodeRef) -> bool {
    let options = crate::select::options_of(select);
    let chosen: Vec<&NodeRef> = options
        .iter()
        .filter(|option| crate::form::is_selected(**option))
        .collect();
    if chosen.is_empty() {
        return true;
    }
    let is_plain = attribute(select, name::multiple).is_none()
        && attribute(select, name::size)
            .and_then(|size| crate::reflect::parse_integer(&size))
            .unwrap_or(1)
            <= 1;
    is_plain
        && chosen.iter().all(|option| {
            Some(**option) == options.first().copied()
                && option
                    .ancestors()
                    .take_while(|node| *node != select)
                    .all(|node| !node.is_html(name::optgroup))
                && value_of(**option).is_empty()
        })
}

/// Reports whether nothing is wrong with a control, or a form or group with all
/// inside. Nothing is known for other elements.
pub fn is_valid(node: NodeRef) -> Option<bool> {
    if node.is_html(name::form) {
        let mut controls = crate::form::controls(node).into_iter();
        return Some(controls.all(|node| is_valid(node) != Some(false)));
    }
    if node.is_html(name::fieldset) {
        let mut inside = node
            .descendants()
            .filter(|node| crate::form::is_listed(*node));
        return Some(
            inside.all(|node| node.is_html(name::fieldset) || is_valid(node) != Some(false)),
        );
    }
    is_checked_at_all(node).then(|| problems(node) == 0)
}

/// Reports whether the value of a control is within its limits, if it has any.
/// A control without a value is.
pub fn is_in_range(node: NodeRef) -> Option<bool> {
    let kind = control_type(node);
    if !node.is_html(name::input) || !has_number(&kind) || !is_checked_at_all(node) {
        return None;
    }
    if to_number(&kind, &input_value(node)).is_none() {
        return Some(true);
    }
    let (min, max) = range(node, &kind);
    let is_out = problems(node) & (wrong::UNDER | wrong::OVER) != 0;
    (min.is_some() || max.is_some()).then_some(!is_out)
}

/// Returns the value of a control whose direction follows from what is written
/// in it, or nothing if its direction does not.
pub fn directed_value(node: NodeRef) -> Option<String> {
    let is_text = node.is_html(name::textarea)
        || matches!(
            control_type(node).as_str(),
            "hidden"
                | "text"
                | "search"
                | "tel"
                | "url"
                | "email"
                | "password"
                | "submit"
                | "reset"
                | "button"
        );
    is_text.then(|| value_of(node))
}

/// Checks a control and tells it if something is wrong.
fn check(web: &Web, node: NodeRef) -> bool {
    if is_checked_at_all(node) && problems(node) != 0 {
        event::fire_at(web, node, "invalid", flag::CANCELABLE);
        return false;
    }
    true
}

/// Checks the controls of a form.
pub fn check_form(web: &Web, form: NodeRef) -> bool {
    let controls = web.hold(crate::form::controls(form));
    let mut is_fine = true;
    for node in controls.iter() {
        is_fine &= check(web, *node);
    }
    is_fine
}

/// Checks the controls of a form that is to be sent and brings the user to the
/// first one that is wrong, unless a listener takes care of it.
pub fn ask_form(web: &Web, form: NodeRef) -> bool {
    let controls = web.hold(crate::form::controls(form));
    let mut first = None;
    let mut is_fine = true;
    for node in controls.iter().copied() {
        if is_checked_at_all(node) && problems(node) != 0 {
            is_fine = false;
            if event::fire_at(web, node, "invalid", flag::CANCELABLE) {
                first = first.or(Some(node));
            }
        }
    }
    if let Some(first) = first.filter(|first| crate::node::is_connected(*first)) {
        web.focus(first);
    }
    is_fine
}

/// Returns a sentence that says what is wrong with a control.
fn message(node: NodeRef) -> String {
    if !is_checked_at_all(node) {
        return String::new();
    }
    let found = problems(node);
    if let Some(own) = info(node)
        && !own.complaint.borrow().is_empty()
    {
        return own.complaint.borrow().clone();
    }
    let read = |local| attribute(node, local).unwrap_or_default();
    let kind = control_type(node);
    let texts = [
        (
            wrong::MISSING,
            match kind.as_str() {
                "checkbox" if node.is_html(name::input) => {
                    "Please check this box if you want to proceed.".to_owned()
                }
                "radio" => "Please select one of these options.".to_owned(),
                "file" => "Please select a file.".to_owned(),
                _ if node.is_html(name::select) => "Please select an item in the list.".to_owned(),
                _ => "Please fill out this field.".to_owned(),
            },
        ),
        (
            wrong::TYPE,
            if kind == "url" {
                "Please enter a URL.".to_owned()
            } else {
                "Please enter an email address.".to_owned()
            },
        ),
        (
            wrong::PATTERN,
            "Please match the requested format.".to_owned(),
        ),
        (wrong::LONG, "Please shorten this text.".to_owned()),
        (wrong::SHORT, "Please lengthen this text.".to_owned()),
        (
            wrong::UNDER,
            format!(
                "Value must be greater than or equal to {}.",
                read(name::min)
            ),
        ),
        (
            wrong::OVER,
            format!("Value must be less than or equal to {}.", read(name::max)),
        ),
        (wrong::STEP, "Please enter a valid value.".to_owned()),
    ];
    let mut texts = texts.into_iter();
    let text = texts.find(|(bit, _)| found & bit != 0);
    text.map_or_else(String::new, |(_, text)| text)
}

/// The data of a `ValidityState`: the control.
struct ValidityData(NodeRef);

unsafe impl Trace for ValidityData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns a bit of a `ValidityState`.
fn read_wrong<const BIT: u16>(_: &Web, this: Obj, _: &[Value]) -> Result {
    let node = data::<ValidityData>(&this)
        .expect("the interface was checked")
        .0;
    Ok((problems(node) & BIT != 0).into())
}

/// Returns the labels of a control.
fn labels_of(node: NodeRef) -> Vec<NodeRef> {
    root(node)
        .descendants()
        .filter(|label| label.is_html(name::label) && labeled(*label) == Some(node))
        .collect()
}

/// Reports whether a part of a control can be selected.
fn has_selection(node: NodeRef) -> bool {
    node.is_html(name::textarea)
        || matches!(
            control_type(node).as_str(),
            "text" | "search" | "url" | "tel" | "password"
        )
}

/// Fails because nothing of a control can be selected.
#[cold]
fn fail_selection(web: &Web, node: NodeRef) -> js::value::Thrown {
    let kind = control_type(node);
    let message = format!("The input element's type ('{kind}') does not support selection.");
    web.fail_dom("InvalidStateError", &message)
}

/// Returns the selected part of a control within its value.
pub fn selection(node: NodeRef) -> Selected {
    let count = unit_count(&value_of(node));
    let own = info(node)
        .map(|info| info.selected.get())
        .unwrap_or_default();
    Selected {
        start: own.start.min(count),
        end: own.end.min(count),
        direction: own.direction,
    }
}

/// Selects a part of a control.
pub fn select_range(web: &Web, node: NodeRef, start: u32, end: u32, direction: u8) {
    let count = unit_count(&value_of(node));
    let end = end.min(count);
    let wanted = Selected {
        start: start.min(end),
        end,
        direction,
    };
    let own = web.info(node);
    if own.selected.replace(wanted) != wanted {
        web.queue_task(vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
            event::fire_at(web, node, "select", flag::BUBBLES);
        });
        web.queue_task(vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
            event::fire_at(web, node, "selectionchange", flag::BUBBLES);
        });
    }
}

/// Reads the name of a direction.
fn direction(web: &Web, value: Value) -> u8 {
    match web.string(value).as_str() {
        "forward" => 1,
        "backward" => 2,
        _ => 0,
    }
}

/// Replaces a part of the value of a control.
fn set_range_text(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    if !has_selection(node) {
        return Err(fail_selection(web, node));
    }
    let own = selection(node);
    let value: Vec<u16> = value_of(node).encode_utf16().collect();
    let count = value.len() as u32;
    let given: Vec<u16> = web.string(args[0]).encode_utf16().collect();
    let read = |at: usize| args.get(at).and_then(|value| value.as_number());
    let (start, end) = match (read(1), read(2)) {
        (Some(start), Some(end)) if start > end => {
            return Err(crate::exotic::fail_index(web));
        }
        (Some(start), Some(end)) => ((start as u32).min(count), (end as u32).min(count)),
        _ => (own.start, own.end),
    };
    let mut made = value[..start as usize].to_vec();
    made.extend_from_slice(&given);
    made.extend_from_slice(&value[end as usize..]);
    *web.info(node).value.borrow_mut() = Some(String::from_utf16_lossy(&made));
    let new_end = start + given.len() as u32;
    let mode = args
        .get(3)
        .map(|mode| web.string(*mode))
        .unwrap_or_default();
    let (from, to) = match mode.as_str() {
        "select" => (start, new_end),
        "start" => (start, start),
        "end" => (new_end, new_end),
        _ => {
            let change = i64::from(new_end) - i64::from(end);
            let keep = |at: u32, inside: u32| {
                if at > end {
                    (i64::from(at) + change).max(0) as u32
                } else if at > start {
                    inside
                } else {
                    at
                }
            };
            (keep(own.start, start), keep(own.end, new_end))
        }
    };
    node.touch();
    select_range(web, node, from, to, 0);
    Ok(Value::UNDEFINED)
}

/// Moves the value of a control by some steps.
fn step_by(web: &Web, this: Obj, count: f64) -> Result {
    let node = web.node(this);
    let kind = control_type(node);
    let Some((step, base)) = steps(node, &kind) else {
        let message = "This form element does not have an allowed value step.";
        return Err(web.fail_dom("InvalidStateError", message));
    };
    let (min, max) = range(node, &kind);
    if matches!((min, max), (Some(min), Some(max)) if min > max) || count == 0.0 {
        return Ok(Value::UNDEFINED);
    }
    let known = to_number(&kind, &value_of(node));
    let before = known.unwrap_or(0.0);
    let mut number = before;
    if is_off_step(number, step, base) {
        let place = (number - base) / step;
        let near = if count > 0.0 {
            place.ceil()
        } else {
            place.floor()
        };
        number = base + near * step + (count - count.signum()) * step;
    } else {
        number += count * step;
    }
    if let Some(min) = min
        && number < min
    {
        number = base + ((min - base) / step).ceil() * step;
    }
    if let Some(max) = max
        && number > max
    {
        number = base + ((max - base) / step).floor() * step;
    }
    let is_back = (count > 0.0 && number < before) || (count < 0.0 && number > before);
    if known.is_some() && is_back {
        return Ok(Value::UNDEFINED);
    }
    let digits = |text: &str| text.split_once('.').map_or(0, |(_, part)| part.len());
    let most = [name::step, name::min, name::value]
        .iter()
        .filter_map(|local| attribute(node, *local))
        .chain([value_of(node)])
        .map(|text| digits(&text))
        .max()
        .unwrap_or(0)
        .min(15);
    let scale = 10f64.powi(most as i32);
    let number = (number * scale).round() / scale;
    set_value(web, node, &from_number(web, &kind, number))?;
    Ok(Value::UNDEFINED)
}

/// Moves the value of a control by some steps for the user, who is told about
/// it like about anything typed.
pub fn step_for_user(web: &Web, node: NodeRef, count: f64) {
    let before = value_of(node);
    if attribute(node, name::readonly).is_some() {
        return;
    }
    if step_by(web, web.wrapper(node), count).is_err() {
        web.take_exception();
        return;
    }
    if value_of(node) != before {
        event::fire_at(web, node, "input", flag::BUBBLES | flag::COMPOSED);
        event::fire_at(web, node, "change", flag::BUBBLES);
    }
}

/// Moves a slider to a share between 0 and 1 for the user.
pub fn slide_to(web: &Web, node: NodeRef, share: f64) {
    let (min, max) = range(node, "range");
    let (min, max) = (min.unwrap_or(0.0), max.unwrap_or(100.0));
    let before = value_of(node);
    let number = min + (max - min) * share;
    if set_value(web, node, &format!("{number}")).is_err() {
        web.take_exception();
        return;
    }
    if value_of(node) != before {
        web.info(node).is_edited.set(true);
        event::fire_at(web, node, "input", flag::BUBBLES | flag::COMPOSED);
        event::fire_at(web, node, "change", flag::BUBBLES);
    }
}

/// The data of an `ElementInternals`: the element.
struct InternalsData(NodeRef);

unsafe impl Trace for InternalsData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the element of an `ElementInternals`.
fn inner(this: Obj) -> NodeRef {
    data::<InternalsData>(&this)
        .expect("the interface was checked")
        .0
}

/// Returns the element of an `ElementInternals` if it takes part in forms.
fn form_inner(web: &Web, this: Obj) -> Result<NodeRef> {
    let node = inner(this);
    if is_form_custom(node) {
        return Ok(node);
    }
    let message = "The target element is not a form-associated custom element.";
    Err(web.fail_dom("NotSupportedError", message))
}

/// The data of a `CustomStateSet`: the set behind it and the element whose
/// states it holds.
pub struct StatesData {
    /// The words.
    store: Obj,
    /// The element.
    pub node: NodeRef,
}

unsafe impl Trace for StatesData {
    fn trace(&self, marker: &mut Marker) {
        self.store.trace(marker);
        self.node.trace(marker);
    }
}

/// Returns the data of a `CustomStateSet`.
fn states(this: &Obj) -> &StatesData {
    data::<StatesData>(this).expect("the interface was checked")
}

/// Gives a custom element access to what only it may change.
fn attach_internals(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    let own = web.info(node);
    let definition = own.definition.get();
    let message = if !own.is.get().is_empty() {
        "Unable to attach ElementInternals to a customized built-in element."
    } else if definition.is_none() {
        "Unable to attach ElementInternals to non-custom elements."
    } else if definition.is_some_and(|definition| definition.no_internals) {
        "ElementInternals is disabled by disabledFeature static field."
    } else if own.has_internals.replace(true) {
        "ElementInternals for the specified element was already attached."
    } else {
        let interface = Interface::named("ElementInternals");
        return Ok(web.new_platform(interface, InternalsData(node)).into());
    };
    Err(web.fail_dom("NotSupportedError", message))
}

/// Says what is wrong with a custom element.
fn set_validity(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = form_inner(web, this)?;
    let bits = NAMES
        .iter()
        .enumerate()
        .filter(|(_, name)| web.flag(args[0], name))
        .fold(0u16, |sum, (at, _)| sum | 1 << at);
    let text = web.string(args[1]);
    if bits != 0 && text.is_empty() {
        let message = "The second argument should not be empty if one or more flags in the first argument are true.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    if let Some(anchor) = web.as_node(args[2])
        && !crate::node::contains_with_shadows(node, anchor)
    {
        let message =
            "The anchor element should be a shadow-including descendant of the target element.";
        return Err(web.fail_dom("NotFoundError", message));
    }
    let own = web.info(node);
    own.problems.set(bits);
    *own.complaint.borrow_mut() = if bits == 0 { String::new() } else { text };
    node.touch();
    Ok(Value::UNDEFINED)
}

/// Returns the labels of a control as a list.
fn get_labels(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    if node.is_html(name::input) && control_type(node) == "hidden" {
        return Ok(Value::NULL);
    }
    web.kept(this, "labels", || {
        Ok(collection::live(web, node, Filter::Listed(labels_of)))
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLInputElement HTMLTextAreaElement HTMLSelectElement HTMLButtonElement \
         HTMLOutputElement HTMLObjectElement HTMLFieldSetElement",
        &[
            call("willValidate", |web, this, _| {
                Ok(is_checked_at_all(web.node(this)).into())
            }),
            call("validity", |web, this, _| {
                web.kept(this, "validity", || {
                    let made = ValidityData(web.node(this));
                    Ok(web.new_platform(Interface::named("ValidityState"), made))
                })
            }),
            call("validationMessage", |web, this, _| {
                Ok(web.text(&message(web.node(this))))
            }),
            call("checkValidity", |web, this, _| {
                Ok(check(web, web.node(this)).into())
            }),
            call("reportValidity", |web, this, _| {
                Ok(check(web, web.node(this)).into())
            }),
            call("setCustomValidity", |web, this, args| {
                let node = web.node(this);
                let message = web
                    .string(args[0])
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                *web.info(node).complaint.borrow_mut() = message;
                node.touch();
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "HTMLFormElement",
        &[
            call("checkValidity", |web, this, _| {
                Ok(check_form(web, web.node(this)).into())
            }),
            call("reportValidity", |web, this, _| {
                Ok(check_form(web, web.node(this)).into())
            }),
        ],
    ),
    (
        "HTMLInputElement HTMLTextAreaElement HTMLSelectElement HTMLButtonElement \
         HTMLOutputElement HTMLMeterElement HTMLProgressElement",
        &[call("labels", get_labels)],
    ),
    (
        "HTMLLabelElement",
        &[call("form", |web, this, _| {
            Ok(web.wrap_or_null(labeled(web.node(this)).and_then(owner_of)))
        })],
    ),
    (
        "HTMLOutputElement",
        &[
            call("type", |web, _, _| Ok(web.text("output"))),
            both(
                "defaultValue",
                |web, this, _| {
                    let node = web.node(this);
                    let known = info(node).and_then(|info| info.value.borrow().clone());
                    Ok(web.text(&known.unwrap_or_else(|| node.text_content())))
                },
                |web, this, args| {
                    let node = web.node(this);
                    let text = web.string(args[0]);
                    let own = web.info(node);
                    if own.value.borrow().is_some() {
                        *own.value.borrow_mut() = Some(text);
                    } else {
                        crate::node::set_text(web, node, &text);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "value",
                |web, this, _| Ok(web.text(&web.node(this).text_content())),
                |web, this, args| {
                    let node = web.node(this);
                    let own = web.info(node);
                    let before = node.text_content();
                    own.value.borrow_mut().get_or_insert(before);
                    crate::node::set_text(web, node, &web.string(args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "ValidityState",
        &[
            call("valueMissing", read_wrong::<1>),
            call("typeMismatch", read_wrong::<2>),
            call("patternMismatch", read_wrong::<4>),
            call("tooLong", read_wrong::<8>),
            call("tooShort", read_wrong::<16>),
            call("rangeUnderflow", read_wrong::<32>),
            call("rangeOverflow", read_wrong::<64>),
            call("stepMismatch", read_wrong::<128>),
            call("badInput", read_wrong::<256>),
            call("customError", read_wrong::<512>),
            call("valid", |web, this, args| {
                let is_wrong = read_wrong::<{ u16::MAX }>(web, this, args)?;
                Ok((is_wrong == Value::FALSE).into())
            }),
        ],
    ),
    (
        "HTMLInputElement",
        &[
            both(
                "value",
                |web, this, _| Ok(web.text(&input_value(web.node(this)))),
                |web, this, args| {
                    set_value(web, web.node(this), &web.string(args[0]))?;
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "valueAsNumber",
                |web, this, _| {
                    let node = web.node(this);
                    let number = to_number(&control_type(node), &input_value(node));
                    Ok(Value::number(number.unwrap_or(f64::NAN)))
                },
                |web, this, args| {
                    let node = web.node(this);
                    let kind = control_type(node);
                    let number = args[0].as_number().unwrap_or(f64::NAN);
                    if number.is_infinite() {
                        let message = "The value provided is infinite.";
                        return Err(web.fail(ErrorKind::Type, message));
                    }
                    if steps(node, &kind).is_none() && !has_number(&kind) {
                        let message = "This input element does not support Number values.";
                        return Err(web.fail_dom("InvalidStateError", message));
                    }
                    let text = if number.is_nan() {
                        String::new()
                    } else {
                        from_number(web, &kind, number)
                    };
                    set_value(web, node, &text)?;
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "valueAsDate",
                |web, this, _| {
                    let node = web.node(this);
                    let kind = control_type(node);
                    if !has_date(&kind) {
                        return Ok(Value::NULL);
                    }
                    let number = to_number(&kind, &input_value(node)).map(|number| {
                        if kind == "month" {
                            let months = number as i64;
                            let (year, month) = (months.div_euclid(12), months.rem_euclid(12));
                            days_from(1970 + year, month + 1, 1) as f64 * DAY
                        } else {
                            number
                        }
                    });
                    Ok(number.map_or(Value::NULL, |number| web.new_date(number).into()))
                },
                |web, this, args| {
                    let node = web.node(this);
                    let kind = control_type(node);
                    if !has_date(&kind) {
                        let message = "This input element does not support Date values.";
                        return Err(web.fail_dom("InvalidStateError", message));
                    }
                    if !args[0].is_nullish() && js::vm::Vm::date_of(args[0]).is_none() {
                        return Err(web.fail(ErrorKind::Type, "The value is not a Date."));
                    }
                    let time = js::vm::Vm::date_of(args[0]).filter(|time| !time.is_nan());
                    let text = time.map_or_else(String::new, |time| {
                        if kind == "month" {
                            let (year, month, _) = date_of((time / DAY).floor() as i64);
                            format!("{year:04}-{month:02}")
                        } else {
                            from_number(web, &kind, time)
                        }
                    });
                    set_value(web, node, &text)?;
                    Ok(Value::UNDEFINED)
                },
            ),
            call("stepUp", |web, this, args| {
                step_by(web, this, args[0].as_number().unwrap_or(1.0))
            }),
            call("stepDown", |web, this, args| {
                step_by(web, this, -args[0].as_number().unwrap_or(1.0))
            }),
            call("list", |web, this, _| {
                let node = web.node(this);
                let id = attribute(node, name::list);
                let found = id.and_then(|id| crate::text::by_id(root(node), &id));
                Ok(web.wrap_or_null(found.filter(|found| found.is_html(name::datalist))))
            }),
            both(
                "webkitdirectory",
                |web, this, _| {
                    let own = attribute(web.node(this), Atom::new("webkitdirectory"));
                    Ok(own.is_some().into())
                },
                |web, this, args| {
                    let (node, local) = (web.node(this), Atom::new("webkitdirectory"));
                    if args[0] == Value::TRUE {
                        web.set_attribute(node, local, "");
                    } else {
                        web.drop_attribute(node, Namespace::None, local);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("showPicker", |web, this, _| {
                let node = web.node(this);
                if !web.use_activation() {
                    let message = "HTMLInputElement::showPicker() requires a user gesture.";
                    return Err(web.fail_dom("NotAllowedError", message));
                }
                if control_type(node) == "file" {
                    web.ask_watcher(|watcher| watcher.chooses_files(web, node));
                }
                Ok(Value::UNDEFINED)
            }),
            both(
                "files",
                |web, this, _| {
                    let node = web.node(this);
                    if control_type(node) != "file" {
                        return Ok(Value::NULL);
                    }
                    let own = web.info(node);
                    let files = own.files.get();
                    let files = files.unwrap_or_else(|| web.new_file_list(Vec::new()));
                    own.files.set(Some(files));
                    Ok(files.into())
                },
                |web, this, args| {
                    let node = web.node(this);
                    if let Some(files) = args[0].as_object()
                        && control_type(node) == "file"
                    {
                        web.info(node).files.set(Some(files));
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "HTMLTextAreaElement",
        &[
            call("type", |web, _, _| Ok(web.text("textarea"))),
            both(
                "defaultValue",
                |web, this, _| Ok(web.text(&own_text(web.node(this)))),
                |web, this, args| {
                    crate::node::set_text(web, web.node(this), &web.string(args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "value",
                |web, this, _| Ok(web.text(&area_value(web.node(this)))),
                |web, this, args| {
                    set_value(web, web.node(this), &web.string(args[0]))?;
                    Ok(Value::UNDEFINED)
                },
            ),
            call("textLength", |web, this, _| {
                Ok(unit_count(&area_value(web.node(this))).into())
            }),
        ],
    ),
    (
        "HTMLInputElement HTMLTextAreaElement",
        &[
            call("select", |web, this, _| {
                let node = web.node(this);
                if crate::editing::is_field(node) {
                    select_range(web, node, 0, u32::MAX, 0);
                }
                Ok(Value::UNDEFINED)
            }),
            both(
                "selectionStart",
                |web, this, _| {
                    let node = web.node(this);
                    if !has_selection(node) {
                        return Ok(Value::NULL);
                    }
                    Ok(selection(node).start.into())
                },
                |web, this, args| {
                    let node = web.node(this);
                    if !has_selection(node) {
                        return Err(fail_selection(web, node));
                    }
                    let start = args[0].as_number().unwrap_or(0.0) as u32;
                    let own = selection(node);
                    select_range(web, node, start, own.end.max(start), own.direction);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "selectionEnd",
                |web, this, _| {
                    let node = web.node(this);
                    if !has_selection(node) {
                        return Ok(Value::NULL);
                    }
                    Ok(selection(node).end.into())
                },
                |web, this, args| {
                    let node = web.node(this);
                    if !has_selection(node) {
                        return Err(fail_selection(web, node));
                    }
                    let end = args[0].as_number().unwrap_or(0.0) as u32;
                    let own = selection(node);
                    select_range(web, node, own.start, end, own.direction);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "selectionDirection",
                |web, this, _| {
                    let node = web.node(this);
                    if !has_selection(node) {
                        return Ok(Value::NULL);
                    }
                    let names = ["none", "forward", "backward"];
                    Ok(web.text(names[usize::from(selection(node).direction)]))
                },
                |web, this, args| {
                    let node = web.node(this);
                    if !has_selection(node) {
                        return Err(fail_selection(web, node));
                    }
                    let own = selection(node);
                    select_range(web, node, own.start, own.end, direction(web, args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("setSelectionRange", |web, this, args| {
                let node = web.node(this);
                if !has_selection(node) {
                    return Err(fail_selection(web, node));
                }
                let read = |value: Value| value.as_number().unwrap_or(0.0) as u32;
                let way = direction(web, args[2]);
                select_range(web, node, read(args[0]), read(args[1]), way);
                Ok(Value::UNDEFINED)
            }),
            call("setRangeText", set_range_text),
        ],
    ),
    ("HTMLElement", &[call("attachInternals", attach_internals)]),
    (
        "CustomStateSet",
        &[call(STORE, |_, this, _| Ok(states(&this).store.into()))],
    ),
    (
        "ElementInternals",
        &[
            call("states", |web, this, _| {
                web.kept(this, "states", || {
                    let node = inner(this);
                    let store = web.new_collection(false);
                    web.info(node).states.set(Some(store));
                    let interface = Interface::named("CustomStateSet");
                    Ok(web.new_platform(interface, StatesData { store, node }))
                })
            }),
            call("shadowRoot", |web, this, _| {
                Ok(web.wrap_or_null(inner(this).shadow()))
            }),
            call("setFormValue", |web, this, args| {
                let node = form_inner(web, this)?;
                let value = args[0];
                let object = value.as_object();
                let entries = object.as_ref().and_then(crate::formdata::entries_of);
                let value = match entries {
                    Some(entries) => web.new_form_data(entries.borrow().clone()).into(),
                    None => value,
                };
                web.info(node)
                    .submission
                    .set(Some(value).filter(|value| !value.is_null()));
                Ok(Value::UNDEFINED)
            }),
            call("form", |web, this, _| {
                Ok(web.wrap_or_null(owner_of(form_inner(web, this)?)))
            }),
            call("setValidity", set_validity),
            call("willValidate", |web, this, _| {
                Ok(is_checked_at_all(form_inner(web, this)?).into())
            }),
            call("validity", |web, this, _| {
                let node = form_inner(web, this)?;
                web.kept(this, "validity", || {
                    Ok(web.new_platform(Interface::named("ValidityState"), ValidityData(node)))
                })
            }),
            call("validationMessage", |web, this, _| {
                Ok(web.text(&message(form_inner(web, this)?)))
            }),
            call("checkValidity", |web, this, _| {
                Ok(check(web, form_inner(web, this)?).into())
            }),
            call("reportValidity", |web, this, _| {
                Ok(check(web, form_inner(web, this)?).into())
            }),
            call("labels", |web, this, _| {
                let node = form_inner(web, this)?;
                web.kept(this, "labels", || {
                    Ok(collection::live(web, node, Filter::Listed(labels_of)))
                })
            }),
        ],
    ),
];

/// Reports whether values of a type are numbers.
fn has_number(kind: &str) -> bool {
    has_date(kind) || matches!(kind, "number" | "range" | "datetime-local")
}

/// Reports whether values of a type are dates.
fn has_date(kind: &str) -> bool {
    matches!(kind, "date" | "month" | "week" | "time")
}
