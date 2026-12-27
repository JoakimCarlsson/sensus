//! `Intl.Locale`.

use super::{Stored, is_type};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use ::locale::data::{find, shared};
use ::locale::negotiate::available;
use ::locale::number::{native_system, usual_system};
use ::locale::tag::{Tag, is_language, is_region, is_script, is_variant};

/// Returns the tag of an `Intl.Locale`.
pub(super) fn tag_of(value: Value) -> Option<Tag> {
    let object = value.as_object()?;
    let stored = object.data::<Stored<Tag>>()?;
    Some((*stored.data).clone())
}

/// Returns the tag a method was called on.
fn this_tag(vm: &Vm, args: &Args, method: &str) -> Result<Tag> {
    tag_of(args.this).ok_or_else(|| vm.fail_receiver("Intl.Locale", method))
}

/// Reports whether a text is a list of different variants.
fn are_variants(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let all: Vec<&str> = lower.split('-').collect();
    let is_new = |at: usize| !all[..at].contains(&all[at]);
    (0..all.len()).all(|at| is_variant(all[at]) && is_new(at))
}

/// Returns the name of the day of the week an option stands for.
fn day_name(text: String) -> String {
    let days = ["sun", "mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let number = text
        .as_bytes()
        .first()
        .map(|byte| usize::from(byte.wrapping_sub(b'0')));
    match number.and_then(|number| days.get(number)) {
        Some(day) if text.len() == 1 => (*day).to_owned(),
        _ => text,
    }
}

/// `new Intl.Locale()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Intl.Locale"));
    }
    let value = args.get(0);
    if !value.is_string() && !value.is_object() {
        let message = "First argument to Intl.Locale constructor can't be empty or missing";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let given = match tag_of(value) {
        Some(tag) => tag,
        None => {
            let text = vm.to_str(value)?;
            let options = vm.coerce_options(args.get(1))?;
            return build(vm, args, vm.read_tag(text)?, options);
        }
    };
    let options = vm.coerce_options(args.get(1))?;
    build(vm, args, given, options)
}

/// Applies options to a tag and makes the object.
fn build(vm: &Vm, args: &Args, mut tag: Tag, options: Option<Obj>) -> Result {
    let language = vm.checked_option(options, "language", is_language)?;
    let script = vm.checked_option(options, "script", is_script)?;
    let region = vm.checked_option(options, "region", is_region)?;
    let variants = vm.checked_option(options, "variants", are_variants)?;
    if let Some(language) = language {
        tag.language = language.to_ascii_lowercase();
    }
    if let Some(script) = script {
        let (first, rest) = script.split_at(1);
        tag.script = Some(first.to_ascii_uppercase() + &rest.to_ascii_lowercase());
    }
    if let Some(region) = region {
        tag.region = Some(region.to_ascii_uppercase());
    }
    if let Some(variants) = variants {
        let lower = variants.to_ascii_lowercase();
        tag.variants = lower.split('-').map(str::to_owned).collect();
    }
    let mut set = |key: &str, value: Option<String>| {
        if let Some(value) = value {
            tag.set_keyword(key, &value.to_ascii_lowercase());
        }
    };
    set("ca", vm.checked_option(options, "calendar", is_type)?);
    set("co", vm.checked_option(options, "collation", is_type)?);
    let day = vm.text_option(options, "firstDayOfWeek")?.map(day_name);
    if let Some(day) = day.as_ref().filter(|day| !is_type(day)) {
        return Err(vm.fail_option(day, "firstDayOfWeek"));
    }
    set("fw", day);
    let is_cycle = |text: &str| matches!(text, "h11" | "h12" | "h23" | "h24");
    set("hc", vm.checked_option(options, "hourCycle", is_cycle)?);
    let is_case = |text: &str| matches!(text, "upper" | "lower" | "false");
    set("kf", vm.checked_option(options, "caseFirst", is_case)?);
    let numeric = vm.option(options, "numeric")?;
    if !numeric.is_undefined() {
        set("kn", Some(Vm::to_bool(numeric).to_string()));
    }
    set(
        "nu",
        vm.checked_option(options, "numberingSystem", is_type)?,
    );
    let object = vm.new_intl(args, Proto::Locale, tag.canonical())?;
    Ok(object.into())
}

/// Returns text, or `undefined` if there is none.
fn maybe(vm: &Vm, text: Option<&str>) -> Value {
    text.map_or(Value::UNDEFINED, |text| vm.text(text))
}

/// Makes a locale with a changed tag.
fn changed(vm: &Vm, args: &Args, name: &str, change: fn(&Tag) -> Tag) -> Result {
    let tag = change(&this_tag(vm, args, name)?);
    let call = Args {
        this: Value::UNDEFINED,
        new_target: vm.class_of(Proto::Locale),
        callee: args.callee,
        list: &[],
    };
    vm.new_intl(&call, Proto::Locale, tag).map(Value::from)
}

/// Returns the entry of a table for the region of a tag or for the world.
fn by_region(table: &'static str, tag: &Tag) -> &'static str {
    let region = tag.habit_region();
    find(table, &region)
        .or_else(|| find(table, "001"))
        .unwrap_or_default()
}

/// `getCalendars`
fn get_calendars(vm: &Vm, args: &Args) -> Result {
    let tag = this_tag(vm, args, "getCalendars")?;
    if let Some(own) = tag.keyword("ca") {
        return Ok(vm.text_array([own]).into());
    }
    let names = by_region("preferred", &tag)
        .split(' ')
        .map(|name| match name {
            "gregorian" => "gregory",
            "ethiopic-amete-alem" => "ethioaa",
            other => other,
        });
    Ok(vm
        .text_array(names.filter(|name| *name != "islamic"))
        .into())
}

/// `getCollations`
fn get_collations(vm: &Vm, args: &Args) -> Result {
    let tag = this_tag(vm, args, "getCollations")?;
    if let Some(own) = tag.keyword("co") {
        return Ok(vm.text_array([own]).into());
    }
    let mut names = vec!["emoji", "eor"];
    for line in shared("sort").lines() {
        let mut parts = line.split('\t');
        let is_own = parts.next() == Some(&tag.language);
        let name = match parts.next() {
            Some("phonebook") => "phonebk",
            Some("traditional") => "trad",
            Some(other) => other,
            None => continue,
        };
        if is_own && !matches!(name, "standard" | "default") && !name.starts_with("private") {
            names.push(name);
        }
    }
    names.sort_unstable();
    names.dedup();
    Ok(vm.text_array(names).into())
}

/// `getHourCycles`
fn get_hour_cycles(vm: &Vm, args: &Args) -> Result {
    let tag = this_tag(vm, args, "getHourCycles")?;
    if let Some(own) = tag.keyword("hc") {
        return Ok(vm.text_array([own]).into());
    }
    let own = format!("{}-{}", tag.language, tag.habit_region());
    let hours = find("hours", &own).unwrap_or_else(|| by_region("hours", &tag));
    let cycle = match hours.split('\t').next() {
        Some("h") => "h12",
        Some("K") => "h11",
        Some("k") => "h24",
        _ => "h23",
    };
    Ok(vm.text_array([cycle]).into())
}

/// `getNumberingSystems`
fn get_numbering_systems(vm: &Vm, args: &Args) -> Result {
    let tag = this_tag(vm, args, "getNumberingSystems")?;
    if let Some(own) = tag.keyword("nu") {
        return Ok(vm.text_array([own]).into());
    }
    let mut systems = vec!["latn".to_owned()];
    if available(&tag).is_some() {
        systems = vec![usual_system(&tag)];
        let native = native_system(&tag).filter(|native| *native != systems[0]);
        systems.extend(native);
    }
    Ok(vm.text_array(systems.iter().map(String::as_str)).into())
}

/// `getTimeZones`
fn get_time_zones(vm: &Vm, args: &Args) -> Result {
    let tag = this_tag(vm, args, "getTimeZones")?;
    let Some(region) = &tag.region else {
        return Ok(Value::UNDEFINED);
    };
    let region = region.to_ascii_lowercase();
    let lines = shared("zones").lines();
    let names = lines.filter_map(|line| {
        let (id, names) = line.split_once('\t')?;
        let is_there = id.len() == 5 && id.starts_with(&region);
        is_there.then(|| names.split(' ').next().unwrap_or(names))
    });
    let mut names: Vec<&str> = names.collect();
    names.sort_unstable();
    Ok(vm.text_array(names).into())
}

/// `getTextInfo`
fn get_text_info(vm: &Vm, args: &Args) -> Result {
    let tag = this_tag(vm, args, "getTextInfo")?.maximized();
    let script = tag.script.unwrap_or_default();
    let direction = match find("directions", &script) {
        Some("YES") => vm.text("rtl"),
        Some("NO") => vm.text("ltr"),
        _ => Value::UNDEFINED,
    };
    Ok(vm.object_with(&[("direction", direction)]).into())
}

/// `getWeekInfo`
fn get_week_info(vm: &Vm, args: &Args) -> Result {
    let tag = this_tag(vm, args, "getWeekInfo")?;
    let number = |table| by_region(table, &tag).parse::<i32>().unwrap_or(1);
    let days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let own = tag.keyword("fw");
    let own = own.and_then(|own| days.iter().position(|day| *day == own));
    let first = own.map_or_else(|| number("week/first"), |at| at as i32 + 1);
    let (mut day, last) = (number("week/start"), number("week/end"));
    let weekend = vm.new_array(&[]);
    vm.push(weekend, Value::int(day));
    while day != last {
        day = day % 7 + 1;
        vm.push(weekend, Value::int(day));
    }
    let entries = [("firstDay", Value::int(first)), ("weekend", weekend.into())];
    Ok(vm.object_with(&entries).into())
}

/// A getter for the type of a key.
macro_rules! keyword {
    ($name:literal, $key:literal) => {
        ($name, |vm: &Vm, args: &Args| {
            let tag = this_tag(vm, args, $name)?;
            Ok(maybe(vm, tag.keyword($key)))
        })
    };
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::Locale, construct);
    vm.add_methods(
        proto,
        &[
            ("toString", 0, |vm, args| {
                Ok(vm.text(&this_tag(vm, args, "toString")?.to_string()))
            }),
            ("maximize", 0, |vm, args| {
                changed(vm, args, "maximize", Tag::maximized)
            }),
            ("minimize", 0, |vm, args| {
                changed(vm, args, "minimize", Tag::minimized)
            }),
            ("getCalendars", 0, get_calendars),
            ("getCollations", 0, get_collations),
            ("getHourCycles", 0, get_hour_cycles),
            ("getNumberingSystems", 0, get_numbering_systems),
            ("getTimeZones", 0, get_time_zones),
            ("getTextInfo", 0, get_text_info),
            ("getWeekInfo", 0, get_week_info),
        ],
    );
    let getters: &[(&str, crate::vm::NativeFn)] = &[
        ("baseName", |vm, args| {
            Ok(vm.text(&this_tag(vm, args, "baseName")?.base().to_string()))
        }),
        ("language", |vm, args| {
            Ok(vm.text(&this_tag(vm, args, "language")?.language))
        }),
        ("script", |vm, args| {
            Ok(maybe(vm, this_tag(vm, args, "script")?.script.as_deref()))
        }),
        ("region", |vm, args| {
            Ok(maybe(vm, this_tag(vm, args, "region")?.region.as_deref()))
        }),
        ("variants", |vm, args| {
            let variants = this_tag(vm, args, "variants")?.variants.join("-");
            Ok(maybe(vm, (!variants.is_empty()).then_some(&variants)))
        }),
        keyword!("calendar", "ca"),
        keyword!("caseFirst", "kf"),
        keyword!("collation", "co"),
        keyword!("firstDayOfWeek", "fw"),
        keyword!("hourCycle", "hc"),
        keyword!("numberingSystem", "nu"),
        ("numeric", |vm, args| {
            let tag = this_tag(vm, args, "numeric")?;
            Ok((tag.keyword("kn") == Some("")).into())
        }),
    ];
    for (name, getter) in getters {
        vm.add_getter(proto, vm.key(name), name, *getter);
    }
}
