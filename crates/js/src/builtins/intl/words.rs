//! `Intl.ListFormat` and `Intl.RelativeTimeFormat`.

use super::{is_type, number::WIDTHS, number::name_of, resolve};
use crate::object::Obj;
use crate::shape::Attributes;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use ::locale::negotiate::Service;
use ::locale::number::Width;
use ::locale::part::{Part, join};
use ::locale::words::{ListFormatter, RelativeFormatter};

/// The data of an `Intl.ListFormat`.
struct ListFormat {
    /// The tag of the language.
    tag: String,
    /// The name of the type.
    kind: &'static str,
    /// How long the words are.
    width: Width,
    /// What writes lists.
    formatter: ListFormatter,
}

/// The data of an `Intl.RelativeTimeFormat`.
struct RelativeTimeFormat {
    /// The tag of the language.
    tag: String,
    /// The numbering system.
    system: String,
    /// How long the words are.
    width: Width,
    /// Whether words such as yesterday are used.
    has_words: bool,
    /// What writes times.
    formatter: RelativeFormatter,
}

/// The types of lists with the names of their patterns.
const KINDS: [(&str, &str); 3] = [
    ("conjunction", "standard"),
    ("disjunction", "or"),
    ("unit", "unit"),
];

/// `new Intl.ListFormat()`
fn construct_list(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Intl.ListFormat"));
    }
    let requested = vm.read_tags(args.get(0))?;
    let options = vm.to_options(args.get(1))?;
    vm.matcher_option(options)?;
    let kind = vm.choice(options, "type", &KINDS, Some("standard"))?;
    let width = vm.choice(options, "style", &WIDTHS, Some(Width::Long))?;
    let tag = resolve(vm, Service::Lists, &requested, &[]).tag;
    let data = ListFormat {
        tag: tag.to_string(),
        kind: name_of(&KINDS, &kind),
        width,
        formatter: ListFormatter::new(&tag, kind, width),
    };
    vm.new_intl(args, Proto::ListFormat, data).map(Into::into)
}

/// Writes the list a method is given.
fn write_list(vm: &Vm, args: &Args, name: &str) -> Result<Vec<Part>> {
    vm.with_intl(args, Proto::ListFormat, name, |data: &ListFormat| {
        let mut items = Vec::new();
        if args.get(0).is_undefined() {
            return Ok(items.into_iter().flatten().collect());
        }
        let (iterator, next) = vm.get_iterator(args.get(0))?;
        while let Some(value) = vm.next_value(iterator, next)? {
            let Some(text) = value.as_string() else {
                let message = "Iterable yielded a value which is not a string";
                let error = vm.fail(ErrorKind::Type, message);
                vm.close_iterator(iterator, true)?;
                return Err(error);
            };
            items.push(vec![Part::new("element", text.to_string())]);
        }
        Ok(data.formatter.format(items))
    })
}

/// `Intl.ListFormat.prototype.resolvedOptions`
fn list_options(vm: &Vm, args: &Args) -> Result {
    let name = "resolvedOptions";
    vm.with_intl(args, Proto::ListFormat, name, |data: &ListFormat| {
        let object = vm.new_object();
        vm.put_text(object, "locale", &data.tag);
        vm.put_text(object, "type", data.kind);
        vm.put_text(object, "style", data.width.name());
        Ok(object.into())
    })
}

/// `new Intl.RelativeTimeFormat()`
fn construct_relative(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Intl.RelativeTimeFormat"));
    }
    let requested = vm.read_tags(args.get(0))?;
    let options = vm.coerce_options(args.get(1))?;
    vm.matcher_option(options)?;
    let system = vm.checked_option(options, "numberingSystem", is_type)?;
    let (resolved, system) = vm.resolve_system(&requested, system);
    let width = vm.choice(options, "style", &WIDTHS, Some(Width::Long))?;
    let numeric = [("always", false), ("auto", true)];
    let has_words = vm.choice(options, "numeric", &numeric, Some(false))?;
    let data = RelativeTimeFormat {
        tag: resolved.tag.to_string(),
        formatter: RelativeFormatter::new(&resolved.tag, &system, width, has_words),
        system,
        width,
        has_words,
    };
    let object = vm.new_intl(args, Proto::RelativeTimeFormat, data)?;
    Ok(object.into())
}

/// Returns the unit a word such as `days` stands for.
fn unit_of(vm: &Vm, value: Value) -> Result<&'static str> {
    let units = [
        "second", "minute", "hour", "day", "week", "month", "quarter", "year",
    ];
    let name = vm.to_str(value)?.to_string();
    let plain = name.strip_suffix('s').unwrap_or(&name);
    let unit = units.into_iter().find(|unit| *unit == plain);
    unit.ok_or_else(|| {
        let message = format!("Invalid unit argument for format() '{name}'");
        vm.fail(ErrorKind::Range, &message)
    })
}

/// Writes the time a method is given, and returns its unit too.
fn write_relative(vm: &Vm, args: &Args, name: &str) -> Result<(Vec<Part>, &'static str)> {
    let proto = Proto::RelativeTimeFormat;
    vm.with_intl(args, proto, name, |data: &RelativeTimeFormat| {
        let value = vm.to_number(args.get(0))?;
        let unit = unit_of(vm, args.get(1))?;
        if !value.is_finite() {
            let message = "Invalid number value";
            return Err(vm.fail(ErrorKind::Range, message));
        }
        Ok((data.formatter.format(value, unit), unit))
    })
}

/// `Intl.RelativeTimeFormat.prototype.formatToParts`
fn relative_parts(vm: &Vm, args: &Args) -> Result {
    let (parts, unit) = write_relative(vm, args, "formatToParts")?;
    let array = vm.new_array(&[]);
    for part in parts {
        let object = vm.new_object();
        vm.put_text(object, "type", part.kind);
        vm.put_text(object, "value", &part.text);
        if part.kind != "literal" {
            vm.put(object, vm.key("unit"), vm.text(unit), Attributes::ALL);
        }
        vm.push(array, object.into());
    }
    Ok(array.into())
}

/// `Intl.RelativeTimeFormat.prototype.resolvedOptions`
fn relative_options(vm: &Vm, args: &Args) -> Result {
    let (proto, name) = (Proto::RelativeTimeFormat, "resolvedOptions");
    vm.with_intl(args, proto, name, |data: &RelativeTimeFormat| {
        let object = vm.new_object();
        vm.put_text(object, "locale", &data.tag);
        vm.put_text(object, "style", data.width.name());
        let numeric = if data.has_words { "auto" } else { "always" };
        vm.put_text(object, "numeric", numeric);
        vm.put_text(object, "numberingSystem", &data.system);
        Ok(object.into())
    })
}

/// Adds the classes.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::ListFormat, construct_list);
    vm.add_methods(
        proto,
        &[
            ("resolvedOptions", 0, list_options),
            ("format", 1, |vm, args| {
                Ok(vm.text(&join(&write_list(vm, args, "format")?)))
            }),
            ("formatToParts", 1, |vm, args| {
                let parts = write_list(vm, args, "formatToParts")?;
                Ok(vm.part_array(&parts, false).into())
            }),
        ],
    );
    let class = Proto::RelativeTimeFormat;
    let (_, proto) = vm.add_intl_class(space, class, construct_relative);
    vm.add_methods(
        proto,
        &[
            ("resolvedOptions", 0, relative_options),
            ("format", 2, |vm, args| {
                Ok(vm.text(&join(&write_relative(vm, args, "format")?.0)))
            }),
            ("formatToParts", 2, relative_parts),
        ],
    );
}
