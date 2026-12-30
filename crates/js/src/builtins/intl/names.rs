//! `Intl.DisplayNames`.

use super::{is_type, number::WIDTHS, number::is_currency, number::name_of, resolve};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use ::locale::names::{Names, Subject};
use ::locale::negotiate::Service;
use ::locale::number::Width;
use ::locale::tag::{Tag, canonical_type, is_region, is_script};

/// The data of an `Intl.DisplayNames`.
struct DisplayNames {
    /// The tag of the language.
    tag: String,
    /// What the names are for.
    subject: Subject,
    /// How long the names are.
    width: Width,
    /// Whether dialects have names of their own.
    has_dialects: bool,
    /// Whether codes without a name are returned.
    has_codes: bool,
    /// The names.
    names: Names,
}

/// The names of what names are for.
const SUBJECTS: [(&str, Subject); 6] = [
    ("language", Subject::Language),
    ("region", Subject::Region),
    ("script", Subject::Script),
    ("currency", Subject::Currency),
    ("calendar", Subject::Calendar),
    ("dateTimeField", Subject::DateTimeField),
];

/// The fields of dates that have names.
const FIELDS: [&str; 12] = [
    "era",
    "year",
    "quarter",
    "month",
    "weekOfYear",
    "weekday",
    "day",
    "dayPeriod",
    "hour",
    "minute",
    "second",
    "timeZoneName",
];

/// `new Intl.DisplayNames()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Intl.DisplayNames"));
    }
    let object = vm.new_intl(args, Proto::DisplayNames, ())?;
    let requested = vm.read_tags(args.get(0))?;
    let options = args.get(1);
    if options.is_undefined() {
        let message = "Cannot convert undefined or null to object";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let options = vm.to_options(options)?;
    vm.matcher_option(options)?;
    let width = vm.choice(options, "style", &WIDTHS, Some(Width::Long))?;
    if vm.option(options, "type")?.is_undefined() {
        let message = "Required option \"type\" must not be undefined";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let subject = vm.choice(options, "type", &SUBJECTS, None)?;
    let choices = [("code", true), ("none", false)];
    let has_codes = vm.choice(options, "fallback", &choices, Some(true))?;
    let choices = [("dialect", true), ("standard", false)];
    let has_dialects = vm.choice(options, "languageDisplay", &choices, Some(true))?;
    let tag = resolve(vm, Service::Common, &requested, &[]).tag;
    let data = DisplayNames {
        tag: tag.to_string(),
        subject,
        width,
        has_dialects,
        has_codes,
        names: Names::new(&tag, subject, width, has_dialects),
    };
    let proto = vm.proto_of(object)?;
    Ok(vm.intl_object(proto, data).into())
}

/// Returns the canonical form of a code with its name, or nothing if the code
/// is not valid.
fn look_up(data: &DisplayNames, code: &str) -> Option<(String, Option<String>)> {
    let names = &data.names;
    Some(match data.subject {
        Subject::Language => {
            let tag = Tag::parse(code)?;
            if tag != tag.base() || code.eq_ignore_ascii_case("root") {
                return None;
            }
            let tag = tag.canonical();
            (tag.to_string(), names.language(&tag))
        }
        Subject::Region => {
            let code = is_region(code).then(|| code.to_ascii_uppercase())?;
            let name = names.region(&code);
            (code, name)
        }
        Subject::Script => {
            let lower = is_script(code).then(|| code.to_ascii_lowercase())?;
            let code = lower[..1].to_ascii_uppercase() + &lower[1..];
            let name = names.script(&code);
            (code, name)
        }
        Subject::Currency => {
            let code = is_currency(code).then(|| code.to_ascii_uppercase())?;
            let name = names.currency(&code);
            (code, name)
        }
        Subject::Calendar => {
            let code = is_type(code).then(|| code.to_ascii_lowercase())?;
            let code = canonical_type("ca", &code).map_or(code, str::to_owned);
            let name = names.calendar(&code);
            (code, name)
        }
        Subject::DateTimeField => {
            let code = FIELDS.iter().find(|field| **field == code)?;
            ((*code).to_owned(), names.field(code))
        }
    })
}

/// `Intl.DisplayNames.prototype.of`
fn of(vm: &Vm, args: &Args) -> Result {
    vm.with_intl(args, Proto::DisplayNames, "of", |data: &DisplayNames| {
        let code = vm.to_str(args.get(0))?.to_string();
        let Some((code, name)) = look_up(data, &code) else {
            let message = "Invalid argument to Intl.DisplayNames.prototype.of";
            return Err(vm.fail(ErrorKind::Range, message));
        };
        let name = name.or_else(|| data.has_codes.then_some(code));
        Ok(name.map_or(Value::UNDEFINED, |name| vm.text(&name)))
    })
}

/// `Intl.DisplayNames.prototype.resolvedOptions`
fn resolved_options(vm: &Vm, args: &Args) -> Result {
    let name = "resolvedOptions";
    vm.with_intl(args, Proto::DisplayNames, name, |data: &DisplayNames| {
        let object = vm.new_object();
        vm.put_text(object, "locale", &data.tag);
        vm.put_text(object, "style", data.width.name());
        vm.put_text(object, "type", name_of(&SUBJECTS, &data.subject));
        let fallback = if data.has_codes { "code" } else { "none" };
        vm.put_text(object, "fallback", fallback);
        if data.subject == Subject::Language {
            let display = if data.has_dialects {
                "dialect"
            } else {
                "standard"
            };
            vm.put_text(object, "languageDisplay", display);
        }
        Ok(object.into())
    })
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::DisplayNames, construct);
    vm.add_methods(
        proto,
        &[("of", 1, of), ("resolvedOptions", 0, resolved_options)],
    );
}
