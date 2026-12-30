//! `Intl`.

mod case;
mod collator;
mod date;
mod duration;
mod locale;
mod names;
mod number;
mod plural;
mod segment;
mod words;

pub(super) use date::{Fields, temporal_to_locale};
pub(super) use duration::duration_to_locale;

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::JsStr;
use crate::symbol::{Key, Symbol, SymbolUse};
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, NativeFn, Proto, Vm};
use ::locale::data::shared;
use ::locale::negotiate::{DEFAULT, Service};
use ::locale::part::Part;
use ::locale::tag::{Tag, canonical_type, is_type};
use std::cell::Cell;

/// The data of an object of `Intl`.
struct Stored<T> {
    /// What it knows.
    data: Box<T>,
    /// The function its getter returned, or `undefined`.
    bound: Cell<Value>,
}

unsafe impl<T: 'static> gc::Trace for Stored<T> {
    fn trace(&self, marker: &mut gc::Marker) {
        self.bound.trace(marker);
    }
}

/// A key of tags that means something to a class.
struct Keyword<'k> {
    /// The key.
    key: &'static str,
    /// What an option says.
    option: Option<String>,
    /// Reports whether a type is supported for a language.
    allows: &'k dyn Fn(&str, &Tag) -> bool,
}

/// The language a class uses.
struct Resolved {
    /// The tag with the keys that count.
    tag: Tag,
    /// The types of the keys, or nothing for the usual ones.
    values: Vec<Option<String>>,
}

impl Vm {
    /// Makes an object of `Intl`.
    fn new_intl<T: 'static>(&self, args: &Args, proto: Proto, data: T) -> Result<Obj> {
        let target = if args.new_target.is_undefined() {
            args.callee.into()
        } else {
            args.new_target
        };
        let proto = self.proto_for(target, proto)?;
        Ok(self.intl_object(Some(proto), data))
    }

    /// Makes an object of `Intl` with a prototype.
    fn intl_object<T: 'static>(&self, proto: Option<Obj>, data: T) -> Obj {
        let shape = self.root_shape(proto);
        let stored = Stored {
            data: Box::new(data),
            bound: Cell::new(Value::UNDEFINED),
        };
        Object::with(self, Kind::Object, shape, stored)
    }

    /// Calls a function with the data of the object a method was called on.
    fn with_intl<T: 'static, R>(
        &self,
        args: &Args,
        proto: Proto,
        name: &str,
        call: impl FnOnce(&T) -> Result<R>,
    ) -> Result<R> {
        let object = args.this.as_object();
        let stored = object
            .as_ref()
            .and_then(|object| object.data::<Stored<T>>());
        match stored {
            Some(stored) => call(&stored.data),
            None => Err(self.fail_receiver(&format!("Intl.{proto:?}"), name)),
        }
    }

    /// Returns the object a method was called on, or the one an old constructor
    /// hid in it.
    fn unwrap_intl<T: 'static>(&self, value: Value, proto: Proto, name: &str) -> Result<Obj> {
        let is_own = |object: &Obj| object.data::<Stored<T>>().is_some();
        let object = value.as_object();
        if let Some(own) = object.filter(is_own) {
            return Ok(own);
        }
        if let Some(object) = object
            && matches!(proto, Proto::NumberFormat | Proto::DateTimeFormat)
            && let Some(class) = self.class_of(proto).as_object()
            && self.has_instance(class, value)?
        {
            let hidden = self.get(object, self.fallback_key())?;
            if let Some(own) = hidden.as_object().filter(is_own) {
                return Ok(own);
            }
        }
        Err(self.fail_receiver(&format!("Intl.{proto:?}"), name))
    }

    /// Returns the key under which old constructors keep their objects.
    fn fallback_key(&self) -> Key {
        let symbol = self.realm().fallback.get();
        self.to_key(symbol).unwrap_or(self.state.keys.constructor)
    }

    /// Returns the result of a constructor that can be called without `new`.
    fn chain_intl(&self, args: &Args, proto: Proto, object: Obj) -> Result {
        if args.new_target.is_undefined()
            && let Some(this) = args.this.as_object()
            && let Some(class) = self.class_of(proto).as_object()
            && self.has_instance(class, args.this)?
        {
            let hidden = crate::vm::Descriptor::data(object.into(), Attributes::NONE);
            self.define_or_fail(this, self.fallback_key(), hidden)?;
            return Ok(args.this);
        }
        Ok(object.into())
    }

    /// Reads a tag and makes it canonical.
    fn read_tag(&self, text: JsStr) -> Result<Tag> {
        let text = text.to_string();
        let tag = Tag::parse(&text).map(Tag::canonical);
        tag.ok_or_else(|| {
            let message = format!("Incorrect locale information provided: {text}");
            self.fail(ErrorKind::Range, &message)
        })
    }

    /// Returns the tags a program asks for.
    fn read_tags(&self, value: Value) -> Result<Vec<Tag>> {
        let mut tags: Vec<Tag> = Vec::new();
        if value.is_undefined() {
            return Ok(tags);
        }
        if let Some(tag) = locale::tag_of(value) {
            return Ok(vec![tag]);
        }
        if let Some(text) = value.as_string() {
            return Ok(vec![self.read_tag(text)?]);
        }
        let list = self.to_object(value)?;
        let length = self.length_of(list)?;
        let mut at = 0.0;
        while at < length {
            let key = self.to_key(Value::number(at))?;
            at += 1.0;
            if !self.has_property(list, key)? {
                continue;
            }
            let value = self.get(list, key)?;
            if !value.is_string() && !value.is_object() {
                let message = "Language ID should be string or object.";
                return Err(self.fail(ErrorKind::Type, message));
            }
            let tag = match locale::tag_of(value) {
                Some(tag) => tag,
                None => self.read_tag(self.to_str(value)?)?,
            };
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        Ok(tags)
    }

    /// Returns options as an object, which any value but `null` can be turned
    /// into.
    fn coerce_options(&self, value: Value) -> Result<Option<Obj>> {
        if value.is_undefined() {
            return Ok(None);
        }
        self.to_object(value).map(Some)
    }

    /// Returns an option as text.
    fn text_option(&self, options: Option<Obj>, name: &str) -> Result<Option<String>> {
        let value = self.option(options, name)?;
        if value.is_undefined() {
            return Ok(None);
        }
        Ok(Some(self.to_str(value)?.to_string()))
    }

    /// Returns an option as text that must pass a test.
    fn checked_option(
        &self,
        options: Option<Obj>,
        name: &str,
        is_valid: impl Fn(&str) -> bool,
    ) -> Result<Option<String>> {
        let text = self.text_option(options, name)?;
        match text {
            Some(text) if !is_valid(&text) => Err(self.fail_option(&text, name)),
            other => Ok(other),
        }
    }

    /// Fails because the value of an option is not valid.
    fn fail_option(&self, value: &str, name: &str) -> crate::value::Thrown {
        let message = format!("Value {value} out of range for Intl options property {name}");
        self.fail(ErrorKind::Range, &message)
    }

    /// Returns a value as a whole number in a range.
    fn number_in(&self, value: Value, name: &str, least: f64, most: f64) -> Result<Option<usize>> {
        if value.is_undefined() {
            return Ok(None);
        }
        let number = self.to_number(value)?;
        if !(least..=most).contains(&number) {
            let message = format!("{name} value is out of range.");
            return Err(self.fail(ErrorKind::Range, &message));
        }
        Ok(Some(number.floor() as usize))
    }

    /// Reads the option all classes have first, which changes nothing.
    fn matcher_option(&self, options: Option<Obj>) -> Result<()> {
        let choices = [("lookup", ()), ("best fit", ())];
        self.choice(options, "localeMatcher", &choices, Some(()))
    }

    /// Adds a property to a result unless there is no value.
    fn put_some(&self, object: Obj, name: &str, value: Option<Value>) {
        if let Some(value) = value {
            self.put(object, self.key(name), value, Attributes::ALL);
        }
    }

    /// Adds a text to a result.
    fn put_text(&self, object: Obj, name: &str, text: &str) {
        self.put_some(object, name, Some(self.text(text)));
    }

    /// Makes an array of texts.
    fn text_array<'t>(&self, texts: impl IntoIterator<Item = &'t str>) -> Obj {
        let array = self.new_array(&[]);
        for text in texts {
            self.push(array, self.text(text));
        }
        array
    }

    /// Makes an array of parts, with what they belong to if `has_source`.
    fn part_array(&self, parts: &[Part], has_source: bool) -> Obj {
        let array = self.new_array(&[]);
        for part in parts {
            let object = self.new_object();
            self.put_text(object, "type", part.kind);
            self.put_text(object, "value", &part.text);
            if has_source {
                self.put_text(object, "source", part.source);
            }
            self.push(array, object.into());
        }
        array
    }

    /// Adds a class to `Intl`.
    fn add_intl_class(&self, space: Obj, proto: Proto, construct: NativeFn) -> (Obj, Obj) {
        let name = format!("{proto:?}");
        let object = self.proto(proto);
        let length = match proto {
            Proto::Locale => 1,
            Proto::DisplayNames => 2,
            _ => 0,
        };
        let class = self.new_constructor(&name, length, construct, object);
        self.put(space, self.key(&name), class.into(), Attributes::HIDDEN);
        self.add_tag(object, &format!("Intl.{name}"));
        if proto != Proto::Locale {
            let service = match proto {
                Proto::PluralRules => Service::Plurals,
                Proto::Segmenter => Service::Segments,
                Proto::Collator => Service::Sorting,
                Proto::ListFormat => Service::Lists,
                _ => Service::Common,
            };
            let key = self.key("supportedLocalesOf");
            let host = (service as usize, 0);
            let method = self.new_host_native(key, 1, supported_locales_of, Vec::new(), host);
            self.put(class, key, method.into(), Attributes::HIDDEN);
        }
        (class, object)
    }
}

/// Finds the language to use and the types of keys: those of options, then those
/// of the tag. The language of the browser is used if none is asked for.
fn resolve(vm: &Vm, service: Service, requested: &[Tag], keywords: &[Keyword]) -> Resolved {
    let found = requested
        .iter()
        .find_map(|tag| Some((service.available(tag)?, tag)));
    let (mut tag, wanted) = match found {
        Some((name, wanted)) => (Tag::parse(&name).unwrap_or_default(), Some(wanted)),
        None => {
            let usual = Tag::parse(&vm.language.borrow());
            let usual = usual.and_then(|tag| service.available(&tag));
            let usual = usual.as_deref().unwrap_or(DEFAULT);
            (Tag::parse(usual).unwrap_or_default(), None)
        }
    };
    let base = tag.clone();
    let mut values = Vec::new();
    for keyword in keywords {
        let is_allowed = |value: &String| (keyword.allows)(value, &base);
        let own = wanted.and_then(|wanted| wanted.keyword(keyword.key));
        let own = own.map(|own| if own.is_empty() { "true" } else { own }.to_owned());
        let own = own.filter(is_allowed);
        let option = keyword.option.as_ref().map(|option| {
            let lower = option.to_ascii_lowercase();
            canonical_type(keyword.key, &lower).map_or(lower, str::to_owned)
        });
        let option = option.filter(is_allowed);
        if let Some(own) = &own
            && option.as_ref().is_none_or(|option| option == own)
        {
            tag.set_keyword(keyword.key, own);
        }
        values.push(option.or(own));
    }
    Resolved { tag, values }
}

/// `supportedLocalesOf` of all classes.
fn supported_locales_of(vm: &Vm, args: &Args) -> Result {
    let tags = vm.read_tags(args.get(0))?;
    let options = vm.coerce_options(args.get(1))?;
    vm.matcher_option(options)?;
    let service = Service::of(args.host().0);
    let tags = tags.iter().filter(|tag| service.available(tag).is_some());
    let texts: Vec<String> = tags.map(ToString::to_string).collect();
    Ok(vm.text_array(texts.iter().map(String::as_str)).into())
}

/// `Intl.getCanonicalLocales`
fn get_canonical_locales(vm: &Vm, args: &Args) -> Result {
    let tags = vm.read_tags(args.get(0))?;
    let texts: Vec<String> = tags.iter().map(ToString::to_string).collect();
    Ok(vm.text_array(texts.iter().map(String::as_str)).into())
}

/// Returns the values of a kind that are supported.
fn supported(kind: &str) -> Option<&'static str> {
    Some(shared(match kind {
        "calendar" => "values/calendar",
        "collation" => "values/collation",
        "currency" => "values/currency",
        "numberingSystem" => "values/numberingSystem",
        "timeZone" => "values/timeZone",
        "unit" => "values/unit",
        _ => return None,
    }))
}

/// `Intl.supportedValuesOf`
fn supported_values_of(vm: &Vm, args: &Args) -> Result {
    let kind = vm.to_str(args.get(0))?.to_string();
    let Some(values) = supported(&kind) else {
        let message = format!("Invalid key : {kind}");
        return Err(vm.fail(ErrorKind::Range, &message));
    };
    Ok(vm.text_array(values.lines()).into())
}

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    let name = vm.text("IntlLegacyConstructedSymbol").as_string();
    let symbol = Symbol::new(&vm.heap, name, SymbolUse::Plain);
    vm.realm().fallback.set(symbol.into());
    let space = vm.add_namespace("Intl");
    vm.add_methods(
        space,
        &[
            ("getCanonicalLocales", 1, get_canonical_locales),
            ("supportedValuesOf", 1, supported_values_of),
        ],
    );
    locale::install(vm, space);
    number::install(vm, space);
    date::install(vm, space);
    duration::install(vm, space);
    plural::install(vm, space);
    collator::install(vm, space);
    words::install(vm, space);
    names::install(vm, space);
    segment::install(vm, space);
}
