//! Turns values of programs into what the interfaces ask for.

use crate::idl::{
    Default, Interface, Reader, Signature, dictionary_name, each_field, enum_name, enum_values, tag,
};
use crate::object::is_a;
use crate::web::Web;
use gc::List;
use js::buffer::{BufferData, Element, ViewData};
use js::object::{Obj, Object};
use js::shape::Attributes;
use js::string::{Builder, Chars, JsStr};
use js::symbol::Key;
use js::value::{Kind, Result, Thrown, Value};
use js::vm::{ErrorKind, Hint};
use std::ops::Deref;

/// Most methods have no more parameters than this.
const FEW: usize = 6;

/// Arguments that were converted.
pub struct Converted<'w> {
    /// The first ones.
    few: [Value; FEW],
    /// How many of those there are.
    count: usize,
    /// All, if there are more.
    many: Option<List<'w, Value>>,
}

impl Deref for Converted<'_> {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        match &self.many {
            Some(many) => many,
            None => &self.few[..self.count],
        }
    }
}

impl<'w> Converted<'w> {
    /// Adds an argument.
    fn push(&mut self, web: &'w Web, value: Value) {
        if self.many.is_none() {
            if self.count < FEW {
                self.few[self.count] = value;
                self.count += 1;
                return;
            }
            let mut many = List::new(&web.heap);
            many.extend_from_slice(&self.few);
            self.many = Some(many);
        }
        if let Some(many) = &mut self.many {
            many.push(value);
        }
    }
}

/// One of several methods with the same name.
#[derive(Clone, Copy)]
struct Overload {
    /// The number of parameters.
    count: u8,
    /// Whether the last parameter takes any number of arguments.
    is_variadic: bool,
    /// The number of arguments that must be given.
    required: u8,
    /// The parameters.
    reader: Reader,
}

/// Reads a method and moves behind it.
fn read_overload(reader: &mut Reader) -> Overload {
    reader.byte();
    let count = reader.byte();
    let mut overload = Overload {
        count,
        is_variadic: false,
        required: 0,
        reader: *reader,
    };
    for _ in 0..count {
        let flags = reader.byte();
        overload.is_variadic |= flags & 2 != 0;
        overload.required += u8::from(flags == 0);
        reader.skip_type();
        reader.default();
    }
    overload
}

/// Returns the type of a parameter.
fn parameter(overload: &Overload, at: usize) -> Option<(u8, Reader)> {
    let last = usize::from(overload.count).checked_sub(1)?;
    if at > last && !overload.is_variadic {
        return None;
    }
    let mut reader = overload.reader;
    for _ in 0..at.min(last) {
        reader.byte();
        reader.skip_type();
        reader.default();
    }
    let flags = reader.byte();
    Some((flags, reader))
}

impl Web {
    /// Converts the arguments of a method.
    ///
    /// # Errors
    ///
    /// Fails when there are too few or one cannot be converted.
    pub(crate) fn convert_arguments(
        &self,
        signature: Signature,
        list: &[Value],
        name: &str,
    ) -> Result<Converted<'_>> {
        if list.len() < usize::from(signature.required()) {
            let message = format!(
                "Failed to execute '{name}': {} argument(s) required, but only {} present.",
                signature.required(),
                list.len()
            );
            return Err(self.fail(ErrorKind::Type, &message));
        }
        let mut reader = signature.reader();
        let count = reader.byte();
        reader.byte();
        let overload = if count == 1 {
            read_overload(&mut reader)
        } else {
            self.pick_overload(reader, count, list, name)?
        };
        let mut converted = Converted {
            few: [Value::UNDEFINED; FEW],
            count: 0,
            many: None,
        };
        let mut reader = overload.reader;
        for at in 0..usize::from(overload.count) {
            let flags = reader.byte();
            let start = reader;
            reader.skip_type();
            let default = reader.default();
            if flags & 2 != 0 {
                for value in list.iter().skip(at) {
                    let value = self.convert(&mut start.clone(), *value, name)?;
                    converted.push(self, value);
                }
                break;
            }
            let given = list.get(at).copied().unwrap_or(Value::UNDEFINED);
            let value = if flags & 1 != 0 && given.is_undefined() {
                self.default_value(start, default, name)?
            } else {
                self.convert(&mut start.clone(), given, name)?
            };
            converted.push(self, value);
        }
        Ok(converted)
    }

    /// Picks the method that fits the arguments best.
    fn pick_overload(
        &self,
        mut reader: Reader,
        count: u8,
        list: &[Value],
        name: &str,
    ) -> Result<Overload> {
        let all: Vec<Overload> = (0..count).map(|_| read_overload(&mut reader)).collect();
        let most = all.iter().map(|overload| {
            if overload.is_variadic {
                usize::MAX
            } else {
                overload.count.into()
            }
        });
        let given = list.len().min(most.max().unwrap_or(0));
        let fits = |overload: &&Overload| {
            given >= overload.required.into()
                && (overload.is_variadic || given <= overload.count.into())
        };
        let fitting: Vec<&Overload> = all.iter().filter(fits).collect();
        if fitting.is_empty() {
            let message = format!("Failed to execute '{name}': wrong number of arguments");
            return Err(self.fail(ErrorKind::Type, &message));
        }
        if fitting.len() == 1 {
            return Ok(*fitting[0]);
        }
        for (at, value) in list.iter().enumerate().take(given) {
            let mut tags = Vec::with_capacity(fitting.len());
            for overload in &fitting {
                let rank = match parameter(overload, at) {
                    Some((flags, _)) if flags & 1 != 0 && value.is_undefined() => 0,
                    Some((_, mut reader)) => self.rank(&mut reader, *value)?,
                    None => u8::MAX,
                };
                tags.push(rank);
            }
            let best = tags.iter().copied().min().unwrap_or(u8::MAX);
            if tags.iter().filter(|rank| **rank == best).count() == 1 {
                if best == u8::MAX {
                    break;
                }
                let found = tags.iter().position(|rank| *rank == best).unwrap_or(0);
                return Ok(*fitting[found]);
            }
            if best == u8::MAX {
                let message = format!("Failed to execute '{name}': the arguments fit no overload");
                return Err(self.fail(ErrorKind::Type, &message));
            }
        }
        Ok(*fitting[0])
    }

    /// Returns how well a value fits a type. Smaller numbers are better.
    fn rank(&self, reader: &mut Reader, value: Value) -> Result<u8> {
        const NEVER: u8 = u8::MAX;
        let object = value.as_object();
        let kind = reader.byte();
        Ok(match kind {
            tag::NULLABLE => {
                let rank = self.rank(reader, value)?;
                if value.is_nullish() { 0 } else { rank }
            }
            tag::CLAMP | tag::ENFORCE | tag::NULL_TO_EMPTY | tag::SHARED => {
                self.rank(reader, value)?
            }
            tag::UNION => {
                let mut best = NEVER;
                for _ in 0..reader.byte() {
                    best = best.min(self.rank(reader, value)?);
                }
                best
            }
            tag::INTERFACE => {
                let interface = Interface(reader.number(2) as u16);
                let fits = object.is_some_and(|object| self.is_instance(object, interface));
                if fits { 1 } else { NEVER }
            }
            tag::BUFFER_VIEW | tag::BUFFER | tag::TYPED => {
                let start = *reader;
                if kind != tag::BUFFER_VIEW {
                    reader.byte();
                }
                let fits = |any_buffer: bool| {
                    object.is_some_and(|own| fits_buffer(kind, &mut start.clone(), own, any_buffer))
                };
                if fits(false) {
                    1
                } else if fits(true) {
                    2
                } else {
                    NEVER
                }
            }
            tag::CALLBACK => {
                reader.byte();
                match object {
                    Some(object) if object.is_callable() => 2,
                    _ => NEVER,
                }
            }
            tag::SEQUENCE | tag::FROZEN | tag::ASYNC_SEQUENCE => {
                reader.skip_type();
                let Some(object) = object else {
                    return Ok(NEVER);
                };
                let mut method = self.get_method(object.into(), self.state.keys.iterator)?;
                if method.is_none() && kind == tag::ASYNC_SEQUENCE {
                    let key = self.state.keys.async_iterator;
                    method = self.get_method(object.into(), key)?;
                }
                if method.is_some() { 3 } else { NEVER }
            }
            tag::DICTIONARY | tag::RECORD | tag::CALLBACK_OBJECT | tag::OBJECT => {
                match kind {
                    tag::DICTIONARY => reader.skip(2),
                    tag::CALLBACK_OBJECT => reader.skip(1),
                    tag::RECORD => {
                        reader.skip_type();
                        reader.skip_type();
                    }
                    _ => {}
                }
                match object {
                    Some(_) => 4,
                    None if value.is_nullish() && kind == tag::DICTIONARY => 0,
                    None => NEVER,
                }
            }
            tag::PROMISE => {
                reader.skip_type();
                match object {
                    Some(_) => 1,
                    None => 9,
                }
            }
            tag::BOOLEAN => {
                if value.is_bool() {
                    5
                } else {
                    8
                }
            }
            tag::BYTE..=tag::UNRESTRICTED_DOUBLE => {
                if value.is_number() {
                    5
                } else {
                    7
                }
            }
            tag::BIGINT => {
                if value.is_bigint() {
                    5
                } else {
                    NEVER
                }
            }
            tag::ENUM => {
                reader.number(2);
                6
            }
            tag::STRING | tag::BYTE_STRING | tag::USV_STRING => 6,
            tag::SYMBOL => {
                if value.is_symbol() {
                    5
                } else {
                    NEVER
                }
            }
            tag::UNDEFINED => {
                if value.is_undefined() {
                    0
                } else {
                    NEVER
                }
            }
            tag::ANY => 9,
            tag::UNKNOWN => NEVER,
            _ => {
                if object.is_some() {
                    5
                } else {
                    NEVER
                }
            }
        })
    }

    /// Reports whether an object has an interface, looking behind the object
    /// that stands for a window.
    pub fn is_instance(&self, object: Obj, interface: Interface) -> bool {
        if object.kind() == Kind::Outer {
            return interface == Interface::named("Window")
                || interface == Interface::named("EventTarget");
        }
        is_a(object, interface)
    }

    /// Returns the value of something that is not given.
    fn default_value(&self, reader: Reader, default: Default, name: &str) -> Result {
        Ok(match default {
            Default::Missing => Value::UNDEFINED,
            Default::Null => Value::NULL,
            Default::Bool(value) => value.into(),
            Default::Number(number) => Value::number(number),
            Default::Text(text) => self.text(text),
            Default::List => self.new_array(&[]).into(),
            Default::Dictionary => return self.default_dictionary(reader, name),
        })
    }

    /// Returns a dictionary with nothing but defaults, whose type may be one of
    /// several.
    fn default_dictionary(&self, mut reader: Reader, name: &str) -> Result {
        loop {
            match reader.peek() {
                tag::DICTIONARY => return self.convert(&mut reader, Value::UNDEFINED, name),
                tag::UNION => {
                    reader.byte();
                    for _ in 0..reader.byte() {
                        if reader.peek() == tag::DICTIONARY {
                            break;
                        }
                        reader.skip_type();
                    }
                }
                _ => return Ok(self.new_object().into()),
            }
        }
    }

    /// Fails because a value does not have the right type.
    #[cold]
    fn fail_type(&self, name: &str, wanted: &str) -> Thrown {
        let message = format!("Failed to execute '{name}': the value is not of type '{wanted}'.");
        self.fail(ErrorKind::Type, &message)
    }

    /// Converts the value for an attribute. Returns nothing for a value that is
    /// to be ignored.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be converted.
    pub(crate) fn convert_attribute(
        &self,
        reader: &mut Reader,
        value: Value,
        name: &str,
    ) -> Result<Option<Value>> {
        let mut inner = *reader;
        let is_nullable = inner.peek() == tag::NULLABLE;
        if is_nullable {
            inner.byte();
        }
        if inner.peek() == tag::ENUM {
            if is_nullable && value.is_nullish() {
                return Ok(Some(Value::NULL));
            }
            inner.byte();
            let number = inner.number(2) as u16;
            let text = self.to_str(value)?;
            let is_known = enum_values(number).any(|known| text.is(known));
            return Ok(is_known.then_some(text.into()));
        }
        self.convert(reader, value, name).map(Some)
    }

    /// Converts a value to a type and moves the reader behind the type.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be converted.
    pub(crate) fn convert(&self, reader: &mut Reader, value: Value, name: &str) -> Result {
        match reader.byte() {
            tag::ANY => Ok(value),
            tag::UNDEFINED => Ok(Value::UNDEFINED),
            tag::BOOLEAN => Ok(js::vm::Vm::to_bool(value).into()),
            kind @ tag::BYTE..=tag::UNSIGNED_LONG_LONG => {
                if let Some(int) = value.as_int()
                    && (kind == 7 || kind >= 8 && int >= 0)
                {
                    return Ok(value);
                }
                Ok(Value::number(wrap(kind, self.to_number(value)?)))
            }
            kind @ tag::FLOAT..=tag::UNRESTRICTED_DOUBLE => {
                let number = self.to_number(value)?;
                let is_float = kind <= tag::UNRESTRICTED_FLOAT;
                let number = if is_float {
                    f64::from(number as f32)
                } else {
                    number
                };
                let is_loose = kind == tag::UNRESTRICTED_FLOAT || kind == tag::UNRESTRICTED_DOUBLE;
                if !is_loose && !number.is_finite() {
                    let message = format!("Failed to execute '{name}': the value is not finite");
                    return Err(self.fail(ErrorKind::Type, &message));
                }
                Ok(Value::number(number))
            }
            tag::STRING => self.to_str(value).map(Value::from),
            tag::BYTE_STRING => {
                let text = self.to_str(value)?;
                if text.chars().units().any(|unit| unit > 255) {
                    let message = format!("Failed to execute '{name}': a character is too large");
                    return Err(self.fail(ErrorKind::Type, &message));
                }
                Ok(text.into())
            }
            tag::USV_STRING => self.to_scalars(value).map(Value::from),
            tag::OBJECT | tag::UNKNOWN => match value.as_object() {
                Some(_) => Ok(value),
                None => Err(self.fail_type(name, "object")),
            },
            tag::SYMBOL => match value.is_symbol() {
                true => Ok(value),
                false => Err(self.fail_type(name, "symbol")),
            },
            tag::BIGINT => self.to_primitive(value, Hint::Number),
            tag::NULLABLE => {
                if value.is_nullish() {
                    let is_dictionary = reader.peek() == tag::DICTIONARY;
                    reader.skip_type();
                    debug_assert!(!is_dictionary);
                    return Ok(Value::NULL);
                }
                let callback = {
                    let mut inner = *reader;
                    inner.byte() == tag::CALLBACK && inner.byte() == 1
                };
                if callback && !value.is_object() {
                    reader.skip_type();
                    return Ok(Value::NULL);
                }
                self.convert(reader, value, name)
            }
            tag::NULL_TO_EMPTY => {
                if value.is_null() {
                    reader.skip_type();
                    return Ok(self.text(""));
                }
                self.convert(reader, value, name)
            }
            tag::SHARED => self.convert(reader, value, name),
            tag::CLAMP => {
                let kind = reader.byte();
                let number = self.to_number(value)?;
                let (low, high) = limits(kind);
                let number = if number.is_nan() {
                    0.0
                } else {
                    number.clamp(low, high).round_ties_even() + 0.0
                };
                Ok(Value::number(number))
            }
            tag::ENFORCE => {
                let kind = reader.byte();
                let number = self.to_number(value)?;
                let (low, high) = limits(kind);
                let whole = number.trunc() + 0.0;
                if !number.is_finite() || whole < low || whole > high {
                    let message = format!("Failed to execute '{name}': the value is out of range");
                    return Err(self.fail(ErrorKind::Type, &message));
                }
                Ok(Value::number(whole))
            }
            tag::SEQUENCE | tag::FROZEN => self.convert_sequence(reader, value, name),
            tag::ASYNC_SEQUENCE => {
                reader.skip_type();
                match value.as_object() {
                    Some(_) => Ok(value),
                    None => Err(self.fail_type(name, "async iterable")),
                }
            }
            tag::RECORD => self.convert_record(reader, value, name),
            tag::PROMISE => {
                reader.skip_type();
                self.promise_of(value).map(Value::from)
            }
            tag::UNION => self.convert_union(reader, value, name),
            tag::INTERFACE => {
                let interface = Interface(reader.number(2) as u16);
                match value.as_object() {
                    Some(object) if self.is_instance(object, interface) => Ok(value),
                    _ => Err(self.fail_type(name, interface.name())),
                }
            }
            tag::DICTIONARY => {
                let number = reader.number(2) as u16;
                self.convert_dictionary(number, value, name)
            }
            tag::ENUM => {
                let number = reader.number(2) as u16;
                let text = self.to_str(value)?;
                let is_old = text.is("none") && enum_name(number) == "ImageOrientation";
                if is_old || enum_values(number).any(|known| text.is(known)) {
                    return Ok(text.into());
                }
                let message = format!(
                    "Failed to execute '{name}': '{}' is not a valid value for {}",
                    *text,
                    enum_name(number)
                );
                Err(self.fail(ErrorKind::Type, &message))
            }
            tag::CALLBACK => {
                let takes_any = reader.byte() == 1;
                match value.as_object() {
                    Some(object) if takes_any || object.is_callable() => Ok(value),
                    _ => Err(self.fail_type(name, "Function")),
                }
            }
            tag::CALLBACK_OBJECT => {
                reader.byte();
                match value.as_object() {
                    Some(_) => Ok(value),
                    None => Err(self.fail_type(name, "object")),
                }
            }
            kind @ (tag::BUFFER_VIEW | tag::BUFFER | tag::TYPED) => {
                let mut start = *reader;
                if kind != tag::BUFFER_VIEW {
                    reader.byte();
                }
                match value.as_object() {
                    Some(object) if fits_buffer(kind, &mut start, object, false) => Ok(value),
                    _ => Err(self.fail_type(name, "BufferSource")),
                }
            }
            _ => Ok(value),
        }
    }

    /// Returns a value as text without halves of pairs.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be turned into text.
    pub fn to_scalars(&self, value: Value) -> Result<JsStr> {
        let text = self.to_str(value)?;
        let chars = text.chars();
        if let Chars::Latin1(_) = chars {
            return Ok(text);
        }
        if !chars.code_points().any(|c| (0xd800..0xe000).contains(&c)) {
            return Ok(text);
        }
        let mut fixed = Builder::with_capacity(chars.len());
        for c in chars.code_points() {
            let is_half = (0xd800..0xe000).contains(&c);
            fixed.push_code_point(if is_half { 0xfffd } else { c });
        }
        Ok(fixed.build(&self.heap))
    }

    /// Converts all a value goes over to an array.
    fn convert_sequence(&self, reader: &mut Reader, value: Value, name: &str) -> Result {
        let start = *reader;
        reader.skip_type();
        let is_iterable = match value.as_object() {
            Some(_) => self.get_method(value, self.state.keys.iterator)?.is_some(),
            None => false,
        };
        if !is_iterable {
            return Err(self.fail_type(name, "sequence"));
        }
        let (iterator, next) = self.get_iterator(value)?;
        let list = self.new_array(&[]);
        while let Some(item) = self.next_value(iterator, next)? {
            let item = self.convert(&mut start.clone(), item, name)?;
            self.push(list, item);
        }
        Ok(list.into())
    }

    /// Converts the properties of an object to an array of keys and values in
    /// turn.
    fn convert_record(&self, reader: &mut Reader, value: Value, name: &str) -> Result {
        let keys = *reader;
        reader.skip_type();
        let values = *reader;
        reader.skip_type();
        let Some(object) = value.as_object() else {
            return Err(self.fail_type(name, "record"));
        };
        let list = self.new_array(&[]);
        let mut seen: Vec<(Value, u32)> = Vec::new();
        for key in self.own_keys(object)?.iter() {
            let own = self.own_property(object, *key)?;
            if !own.is_some_and(|own| own.attributes.is_enumerable()) {
                continue;
            }
            let text = self.convert(&mut keys.clone(), key.to_value(&self.heap), name)?;
            let value = self.get(object, *key)?;
            let value = self.convert(&mut values.clone(), value, name)?;
            let same = |(known, _): &&(Value, u32)| js::vm::Vm::strict_equals(*known, text);
            if let Some((_, place)) = seen.iter().find(same) {
                self.put(list, Key::index(place + 1), value, Attributes::ALL);
                continue;
            }
            seen.push((text, list.dense().len() as u32));
            self.push(list, text);
            self.push(list, value);
        }
        Ok(list.into())
    }

    /// Converts a value to the type of several that fits best. The tables have
    /// older types for `srcObject`, which checks its values itself.
    fn convert_union(&self, reader: &mut Reader, value: Value, name: &str) -> Result {
        let count = reader.byte();
        let mut best = (u8::MAX, *reader);
        for _ in 0..count {
            let start = *reader;
            let rank = self.rank(reader, value)?;
            if rank < best.0 {
                best = (rank, start);
            }
        }
        if best.0 == u8::MAX && name == "srcObject" {
            return Ok(value);
        }
        if best.0 == u8::MAX {
            return Err(self.fail_type(name, "one of several types"));
        }
        self.convert(&mut best.1, value, name)
    }

    /// Converts an object to one without a prototype that has the members of a
    /// dictionary and nothing else.
    pub(crate) fn convert_dictionary(&self, number: u16, value: Value, name: &str) -> Result {
        let source = value.as_object();
        if source.is_none() && !value.is_nullish() {
            return Err(self.fail_type(name, dictionary_name(number)));
        }
        let made = Object::plain(self, self.bare_shape, 4);
        each_field(number, &mut |mut field| {
            let key = self.key(field.name);
            let given = match source {
                Some(source) => self.get(source, key)?,
                None => Value::UNDEFINED,
            };
            let value = if !given.is_undefined() {
                self.convert(&mut field.value, given, name)?
            } else if field.is_required {
                let message = format!(
                    "Failed to execute '{name}': the member {} is required",
                    field.name
                );
                return Err(self.fail(ErrorKind::Type, &message));
            } else if field.default == Default::Missing {
                return Ok(());
            } else {
                self.default_value(field.value, field.default, name)?
            };
            made.add(self, key, value, Attributes::ALL);
            Ok(())
        })?;
        Ok(made.into())
    }

    /// Converts the first argument of a method that takes any value the way
    /// another method of an interface does.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be converted.
    pub(crate) fn options_of(&self, interface: Interface, method: &str, value: Value) -> Result {
        let member = interface.members_named(method.as_bytes()).next();
        let signature = member.expect("the method is known").signature();
        let converted = self.convert_arguments(signature, &[value], method)?;
        Ok(converted.first().copied().unwrap_or(Value::UNDEFINED))
    }

    /// Returns a member of a dictionary, or `undefined`.
    pub fn field(&self, dictionary: Value, name: &str) -> Value {
        let found = dictionary.as_object().and_then(|object| {
            let place = object.find(self.key(name))?;
            Some(object.load(place.slot))
        });
        found.unwrap_or(Value::UNDEFINED)
    }

    /// Returns a member of a dictionary as a truth value.
    pub fn flag(&self, dictionary: Value, name: &str) -> bool {
        self.field(dictionary, name) == Value::TRUE
    }

    /// Returns a member of a dictionary as text.
    pub fn string_field(&self, dictionary: Value, name: &str) -> Option<String> {
        let text = self.field(dictionary, name).as_string()?;
        Some(text.to_string())
    }
}

/// Reports whether an object is a buffer or view of the type a reader is at.
fn fits_buffer(kind: u8, reader: &mut Reader, object: Obj, any_buffer: bool) -> bool {
    let view = object.data::<ViewData>();
    let is_data_view = object.data::<js::DataViewData>().is_some();
    match kind {
        tag::BUFFER_VIEW => view.is_some() || is_data_view,
        tag::BUFFER => {
            let is_shared = reader.byte() == 1;
            let buffer = object.data::<BufferData>();
            buffer.is_some_and(|buffer| any_buffer || buffer.is_shared == is_shared)
        }
        _ => match reader.byte() {
            255 => is_data_view,
            number => {
                let wanted = Element::ALL
                    .get(usize::from(number))
                    .map(|kind| kind.name());
                object.kind() == Kind::TypedArray
                    && view.is_some_and(|view| Some(view.element.name()) == wanted)
            }
        },
    }
}

/// Returns the smallest and largest number of an integer type.
fn limits(kind: u8) -> (f64, f64) {
    match kind {
        3 => (-128.0, 127.0),
        4 => (0.0, 255.0),
        5 => (-32_768.0, 32_767.0),
        6 => (0.0, 65_535.0),
        7 => (-2_147_483_648.0, 2_147_483_647.0),
        8 => (0.0, 4_294_967_295.0),
        9 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
        _ => (0.0, 9_007_199_254_740_991.0),
    }
}

/// Brings a number into the range of an integer type by leaving out its upper
/// bits.
fn wrap(kind: u8, number: f64) -> f64 {
    if !number.is_finite() {
        return 0.0;
    }
    let bits = match kind {
        3 | 4 => 8,
        5 | 6 => 16,
        7 | 8 => 32,
        _ => 64,
    };
    let size = 2f64.powi(bits);
    let rest = js::number::remainder(number.trunc(), size);
    let is_signed = matches!(kind, 3 | 5 | 7 | 9);
    let half = size / 2.0;
    if is_signed && rest >= half || !is_signed && rest >= size {
        rest - size
    } else if is_signed && rest < -half || !is_signed && rest < 0.0 {
        rest + size
    } else {
        rest + 0.0
    }
}
