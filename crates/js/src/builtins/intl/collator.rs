//! `Intl.Collator`.

use super::{Keyword, Stored, is_type, number::name_of, resolve};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::{Args, Proto, Vm};
use ::locale::negotiate::{DEFAULT, Service};
use ::locale::sort::{self, CaseFirst, Sensitivity, Settings};
use std::cmp::Ordering;

/// The data of an `Intl.Collator`.
pub(super) struct Collator {
    /// The tag of the language.
    tag: String,
    /// Whether it is for searching.
    is_search: bool,
    /// The differences that count.
    sensitivity: Sensitivity,
    /// The name of the order.
    collation: String,
    /// Whether digits are compared as numbers.
    is_numeric: bool,
    /// What compares text.
    order: sort::Collator,
}

/// The names of the differences that count.
const SENSITIVITIES: [(&str, Sensitivity); 4] = [
    ("base", Sensitivity::Base),
    ("accent", Sensitivity::Accent),
    ("case", Sensitivity::Case),
    ("variant", Sensitivity::Variant),
];

/// The names of which case comes first.
const CASES: [(&str, CaseFirst); 3] = [
    ("upper", CaseFirst::Upper),
    ("lower", CaseFirst::Lower),
    ("false", CaseFirst::Off),
];

impl Vm {
    /// Makes the data of an `Intl.Collator` of its arguments.
    fn collator(&self, tags: Value, options: Value) -> Result<Collator> {
        let requested = self.read_tags(tags)?;
        let options = self.coerce_options(options)?;
        let usages = [("sort", false), ("search", true)];
        let is_search = self.choice(options, "usage", &usages, Some(false))?;
        self.matcher_option(options)?;
        let collation = self.checked_option(options, "collation", is_type)?;
        let numeric = self.option(options, "numeric")?;
        let numeric = (!numeric.is_undefined()).then(|| Vm::to_bool(numeric).to_string());
        let is_case = |text: &str| CASES.iter().any(|(name, _)| *name == text);
        let case = self.checked_option(options, "caseFirst", is_case)?;
        let resolved = resolve(
            self,
            Service::Sorting,
            &requested,
            &[
                Keyword {
                    key: "co",
                    option: collation,
                    allows: &|name, tag| sort::kinds(tag).contains(&name),
                },
                Keyword {
                    key: "kn",
                    option: numeric,
                    allows: &|value, _| matches!(value, "true" | "false"),
                },
                Keyword {
                    key: "kf",
                    option: case,
                    allows: &|value, _| is_case(value),
                },
            ],
        );
        let [collation, numeric, case] = <[_; 3]>::try_from(resolved.values).unwrap_or_default();
        let usual = Some(Sensitivity::Variant);
        let sensitivity = self.choice(options, "sensitivity", &SENSITIVITIES, usual)?;
        let ignores = self.option(options, "ignorePunctuation")?;
        let rules = match collation.as_deref() {
            None if is_search && sort::has_search(&resolved.tag) => Some("search"),
            other => other,
        };
        let is_numeric = numeric.as_deref() == Some("true");
        let case = case.and_then(|case| CASES.iter().find(|(name, _)| *name == case));
        let settings = Settings {
            sensitivity,
            is_numeric,
            case_first: case.map(|(_, case)| *case),
            ignores_marks: (!ignores.is_undefined()).then(|| Vm::to_bool(ignores)),
        };
        Ok(Collator {
            tag: resolved.tag.to_string(),
            is_search,
            sensitivity,
            order: sort::Collator::new(&resolved.tag, rules, settings),
            collation: collation.unwrap_or_else(|| "default".to_owned()),
            is_numeric,
        })
    }

    /// Compares two texts for `localeCompare`.
    pub(in crate::builtins) fn compare_in_locale(
        &self,
        (one, two): (&str, &str),
        tags: Value,
        options: Value,
    ) -> Result<Ordering> {
        if tags.is_undefined() && options.is_undefined() && *self.language.borrow() == DEFAULT {
            return Ok(sort::usual(|order| order.compare(one, two)));
        }
        Ok(self.collator(tags, options)?.order.compare(one, two))
    }
}

/// `Intl.Collator()`, with or without `new`
fn construct(vm: &Vm, args: &Args) -> Result {
    let data = vm.collator(args.get(0), args.get(1))?;
    vm.new_intl(args, Proto::Collator, data).map(Into::into)
}

/// The function `compare` returns.
fn compare_bound(vm: &Vm, args: &Args) -> Result {
    let (one, two) = (vm.to_str(args.get(0))?, vm.to_str(args.get(1))?);
    let object = args.capture(0).as_object();
    let stored = object
        .as_ref()
        .and_then(|object| object.data::<Stored<Collator>>());
    let order = stored.map_or(Ordering::Equal, |stored| {
        stored
            .data
            .order
            .compare(&one.to_string(), &two.to_string())
    });
    Ok(Value::int(order as i32))
}

/// `Intl.Collator.prototype.compare`
fn compare(vm: &Vm, args: &Args) -> Result {
    let object = args.this.as_object();
    let stored = object
        .as_ref()
        .and_then(|object| object.data::<Stored<Collator>>());
    let (Some(object), Some(stored)) = (object, stored) else {
        return Err(vm.fail_receiver("Intl.Collator", "compare"));
    };
    if stored.bound.get().is_undefined() {
        let bound = vm.new_native(vm.key(""), 2, compare_bound, vec![object.into()]);
        stored.bound.set(bound.into());
    }
    Ok(stored.bound.get())
}

/// `Intl.Collator.prototype.resolvedOptions`
fn resolved_options(vm: &Vm, args: &Args) -> Result {
    let name = "resolvedOptions";
    vm.with_intl(args, Proto::Collator, name, |data: &Collator| {
        let object = vm.new_object();
        vm.put_text(object, "locale", &data.tag);
        let usage = if data.is_search { "search" } else { "sort" };
        vm.put_text(object, "usage", usage);
        let sensitivity = name_of(&SENSITIVITIES, &data.sensitivity);
        vm.put_text(object, "sensitivity", sensitivity);
        let ignores = data.order.ignores_marks();
        vm.put_some(object, "ignorePunctuation", Some(ignores.into()));
        vm.put_text(object, "collation", &data.collation);
        vm.put_some(object, "numeric", Some(data.is_numeric.into()));
        let case = name_of(&CASES, &data.order.case_first());
        vm.put_text(object, "caseFirst", case);
        Ok(object.into())
    })
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::Collator, construct);
    vm.add_methods(proto, &[("resolvedOptions", 0, resolved_options)]);
    vm.add_getter(proto, vm.key("compare"), "compare", compare);
}
