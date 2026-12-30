//! `Intl.PluralRules`.

use super::{Stored, resolve};
use crate::object::Obj;
use crate::value::Result;
use crate::vm::{Args, Proto, Vm};
use ::locale::negotiate::Service;
use ::locale::number::{Digits, Formatter, Grouping, Kind, Notation, Options, SignDisplay};
use ::locale::plural::Rules;

/// The data of an `Intl.PluralRules`.
struct PluralRules {
    /// The tag of the language.
    tag: String,
    /// Whether the forms are for places in an order.
    is_ordinal: bool,
    /// How numbers are written.
    notation: Notation,
    /// How many digits they have.
    digits: Digits,
    /// What rounds numbers.
    formatter: Formatter,
    /// The rules.
    rules: Rules,
}

/// `new Intl.PluralRules()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Intl.PluralRules"));
    }
    let requested = vm.read_tags(args.get(0))?;
    let options = vm.coerce_options(args.get(1))?;
    vm.matcher_option(options)?;
    let types = [("cardinal", false), ("ordinal", true)];
    let is_ordinal = vm.choice(options, "type", &types, Some(false))?;
    let notation = vm.notation_option(options)?;
    let notation = vm.compact_option(options, notation)?;
    let is_compact = matches!(notation, Notation::Compact { .. });
    let digits = vm.digit_options(options, (0, 3), is_compact)?;
    let tag = resolve(vm, Service::Plurals, &requested, &[]).tag;
    let options = Options {
        kind: Kind::Plain,
        notation,
        digits,
        grouping: Grouping::Never,
        sign: SignDisplay::Auto,
    };
    let data = PluralRules {
        formatter: Formatter::new(&tag, "latn", options),
        rules: Rules::new(&tag, is_ordinal),
        tag: tag.to_string(),
        is_ordinal,
        notation,
        digits,
    };
    vm.new_intl(args, Proto::PluralRules, data).map(Into::into)
}

/// Calls a function with the data of an `Intl.PluralRules`.
fn with(vm: &Vm, args: &Args, name: &str, call: impl FnOnce(&PluralRules) -> Result) -> Result {
    let object = args.this.as_object();
    match object
        .as_ref()
        .and_then(|object| object.data::<Stored<PluralRules>>())
    {
        Some(stored) => call(&stored.data),
        None => Err(vm.fail_receiver("Intl.PluralRules", name)),
    }
}

/// `Intl.PluralRules.prototype.select`
fn select(vm: &Vm, args: &Args) -> Result {
    with(vm, args, "select", |data| {
        let amount = vm.to_amount(args.get(0))?;
        Ok(vm.text(data.formatter.plural(&amount, data.rules).name()))
    })
}

/// `Intl.PluralRules.prototype.selectRange`
fn select_range(vm: &Vm, args: &Args) -> Result {
    with(vm, args, "selectRange", |data| {
        let (start, end) = vm.to_range(args)?;
        let one = data.formatter.plural(&start, data.rules);
        let two = data.formatter.plural(&end, data.rules);
        let is_same = data.formatter.format(&start) == data.formatter.format(&end);
        let found = if is_same {
            one
        } else {
            data.rules.select_range(one, two)
        };
        Ok(vm.text(found.name()))
    })
}

/// `Intl.PluralRules.prototype.resolvedOptions`
fn resolved_options(vm: &Vm, args: &Args) -> Result {
    with(vm, args, "resolvedOptions", |data| {
        let object = vm.new_object();
        vm.put_text(object, "locale", &data.tag);
        let kind = if data.is_ordinal {
            "ordinal"
        } else {
            "cardinal"
        };
        vm.put_text(object, "type", kind);
        vm.put_notation(object, data.notation);
        vm.put_digits(object, &data.digits);
        let forms = data.rules.forms();
        let forms = vm.text_array(forms.iter().map(|form| form.name()));
        vm.put_some(object, "pluralCategories", Some(forms.into()));
        vm.put_rounding(object, &data.digits);
        Ok(object.into())
    })
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::PluralRules, construct);
    vm.add_methods(
        proto,
        &[
            ("resolvedOptions", 0, resolved_options),
            ("select", 1, select),
            ("selectRange", 2, select_range),
        ],
    );
}
