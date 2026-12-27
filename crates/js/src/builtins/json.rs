//! `JSON`.

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::{Builder, Chars, JsStr, Str};
use crate::symbol::Key;
use crate::value::{Kind, Result, Thrown, Value};
use crate::vm::{Args, Descriptor, ErrorKind, Vm};
use gc::{List, Marker, Trace};

/// The data of what `JSON.rawJSON` returns.
struct RawJson(JsStr);

unsafe impl Trace for RawJson {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Where the values of a source stand, for the function given to `parse`.
enum Source {
    /// A primitive value with its text and itself.
    Primitive(usize, usize, Value),
    /// The elements of an array.
    Array(Vec<Source>),
    /// The properties of an object.
    Object(Vec<(Key, Source)>),
}

/// Reads JSON.
struct Reader<'v, 's> {
    /// The engine.
    vm: &'v Vm,
    /// The text.
    text: Chars<'s>,
    /// The next position.
    at: usize,
    /// Whether positions are kept.
    keeps_source: bool,
    /// Values that are not part of another one yet.
    values: List<'v, Value>,
    /// How deep the current value is.
    depth: usize,
}

impl Reader<'_, '_> {
    /// Returns the next character that is no white space.
    fn peek(&mut self) -> Option<u16> {
        while let Some(unit) = self.text.get(self.at) {
            if !matches!(unit, 0x20 | 0x0a | 0x0d | 0x09) {
                return Some(unit);
            }
            self.at += 1;
        }
        None
    }

    /// Fails because of the next character.
    #[cold]
    fn fail<T>(&mut self) -> Result<T> {
        let message = match self.text.get(self.at) {
            None => "Unexpected end of JSON input".to_owned(),
            Some(unit) => {
                let c = String::from_utf16_lossy(&[unit]);
                let text = self.text.slice(0, self.text.len().min(40)).to_text();
                let dots = if self.text.len() > 40 { "..." } else { "" };
                format!("Unexpected token '{c}', \"{text}\"{dots} is not valid JSON")
            }
        };
        Err(self.vm.fail(ErrorKind::Syntax, &message))
    }

    /// Reads one character or fails.
    fn expect(&mut self, wanted: u8) -> Result<()> {
        if self.peek() != Some(wanted.into()) {
            return self.fail();
        }
        self.at += 1;
        Ok(())
    }

    /// Reads a word.
    fn word(&mut self, word: &str, value: Value) -> Result {
        for byte in word.bytes() {
            if self.text.get(self.at) != Some(byte.into()) {
                return self.fail();
            }
            self.at += 1;
        }
        Ok(value)
    }

    /// Reads a number.
    fn number(&mut self) -> Result {
        let start = self.at;
        let digits = |this: &mut Self| -> Result<()> {
            let from = this.at;
            while this.is_digit() {
                this.at += 1;
            }
            if this.at == from { this.fail() } else { Ok(()) }
        };
        if self.text.get(self.at) == Some(b'-'.into()) {
            self.at += 1;
        }
        if self.text.get(self.at) == Some(b'0'.into()) {
            self.at += 1;
        } else {
            digits(self)?;
        }
        if self.at - start < 10 && !matches!(self.text.get(self.at), Some(0x2e | 0x65 | 0x45)) {
            let mut value = 0;
            let mut is_negative = false;
            for unit in self.text.slice(start, self.at).units() {
                if unit == u16::from(b'-') {
                    is_negative = true;
                } else {
                    value = value * 10 + i32::from(unit - u16::from(b'0'));
                }
            }
            if is_negative && value == 0 {
                return Ok(Value::double(-0.0));
            }
            return Ok(Value::int(if is_negative { -value } else { value }));
        }
        if self.text.get(self.at) == Some(b'.'.into()) {
            self.at += 1;
            digits(self)?;
        }
        if matches!(self.text.get(self.at), Some(0x65 | 0x45)) {
            self.at += 1;
            if matches!(self.text.get(self.at), Some(0x2b | 0x2d)) {
                self.at += 1;
            }
            digits(self)?;
        }
        let text = self.text.slice(start, self.at).to_text();
        Ok(text.parse::<f64>().map_or(Value::NAN, Value::number))
    }

    /// Reports whether the next character is a digit.
    fn is_digit(&self) -> bool {
        self.text
            .get(self.at)
            .is_some_and(|unit| (0x30..0x3a).contains(&unit))
    }

    /// Reads the rest of a string after its quote and calls a function with its
    /// characters.
    fn string<R>(&mut self, make: impl FnOnce(&Vm, Chars) -> R) -> Result<R> {
        let start = self.at;
        loop {
            match self.text.get(self.at) {
                Some(0x22) => {
                    let result = make(self.vm, self.text.slice(start, self.at));
                    self.at += 1;
                    return Ok(result);
                }
                Some(0x5c) => break,
                Some(unit) if unit >= 0x20 => self.at += 1,
                _ => return self.fail(),
            }
        }
        let mut result = Builder::with_capacity(self.at - start + 16);
        result.push_chars(self.text.slice(start, self.at));
        loop {
            let Some(unit) = self.text.get(self.at).filter(|unit| *unit >= 0x20) else {
                return self.fail();
            };
            self.at += 1;
            if unit == 0x22 {
                return Ok(make(self.vm, result.chars()));
            }
            if unit != 0x5c {
                result.push(unit);
                continue;
            }
            let escaped = self.text.get(self.at);
            let unit = match escaped.and_then(|unit| u8::try_from(unit).ok()) {
                Some(byte @ (b'"' | b'\\' | b'/')) => byte.into(),
                Some(b'b') => 0x08,
                Some(b'f') => 0x0c,
                Some(b'n') => 0x0a,
                Some(b'r') => 0x0d,
                Some(b't') => 0x09,
                Some(b'u') => {
                    let mut value = 0;
                    for _ in 0..4 {
                        self.at += 1;
                        let digit = self.text.get(self.at).and_then(|unit| {
                            char::from_u32(unit.into()).and_then(|c| c.to_digit(16))
                        });
                        let Some(digit) = digit else {
                            return self.fail();
                        };
                        value = value * 16 + digit as u16;
                    }
                    value
                }
                _ => return self.fail(),
            };
            self.at += 1;
            result.push(unit);
        }
    }

    /// Reads a value.
    fn value(&mut self) -> Result<(Value, Option<Source>)> {
        let Some(unit) = self.peek() else {
            return self.fail();
        };
        let start = self.at;
        let value = match u8::try_from(unit).unwrap_or(0) {
            b'{' => return self.object(),
            b'[' => return self.array(),
            b'"' => {
                self.at += 1;
                self.string(|vm, chars| Str::from_chars(&vm.heap, chars))?
                    .into()
            }
            b't' => self.word("true", Value::TRUE)?,
            b'f' => self.word("false", Value::FALSE)?,
            b'n' => self.word("null", Value::NULL)?,
            b'-' | b'0'..=b'9' => self.number()?,
            _ => return self.fail(),
        };
        let source = self
            .keeps_source
            .then_some(Source::Primitive(start, self.at, value));
        Ok((value, source))
    }

    /// Notes that a value is inside of another one.
    fn enter(&mut self) -> Result<()> {
        self.at += 1;
        self.depth += 1;
        if self.depth.is_multiple_of(16) {
            self.vm.check_stack()?;
        }
        Ok(())
    }

    /// Reads an array.
    fn array(&mut self) -> Result<(Value, Option<Source>)> {
        self.enter()?;
        let first = self.values.len();
        let mut sources = Vec::new();
        if self.peek() == Some(b']'.into()) {
            self.at += 1;
        } else {
            loop {
                let (value, source) = self.value()?;
                self.values.push(value);
                sources.extend(source);
                match self.peek() {
                    Some(0x2c) => self.at += 1,
                    Some(0x5d) => {
                        self.at += 1;
                        break;
                    }
                    _ => return self.fail(),
                }
            }
        }
        self.depth -= 1;
        let array = self.vm.new_array(&self.values[first..]);
        self.values.truncate(first);
        let source = self.keeps_source.then_some(Source::Array(sources));
        Ok((array.into(), source))
    }

    /// Reads an object.
    fn object(&mut self) -> Result<(Value, Option<Source>)> {
        self.enter()?;
        let object = self.vm.new_object();
        self.values.push(object.into());
        let mut sources: Vec<(Key, Source)> = Vec::new();
        if self.peek() == Some(b'}'.into()) {
            self.at += 1;
        } else {
            loop {
                self.expect(b'"')?;
                let key = self.string(|vm, chars| vm.atoms.key_from_chars(&vm.heap, chars))?;
                self.expect(b':')?;
                let (value, source) = self.value()?;
                if key.as_index().is_none() && object.find(key).is_none() {
                    object.add(self.vm, key, value, Attributes::ALL);
                } else {
                    self.vm.put(object, key, value, Attributes::ALL);
                }
                if let Some(source) = source {
                    sources.retain(|(known, _)| *known != key);
                    sources.push((key, source));
                }
                match self.peek() {
                    Some(0x2c) => {
                        self.at += 1;
                        self.peek();
                    }
                    Some(0x7d) => {
                        self.at += 1;
                        break;
                    }
                    _ => return self.fail(),
                }
            }
        }
        self.depth -= 1;
        self.values.pop();
        let source = self.keeps_source.then_some(Source::Object(sources));
        Ok((object.into(), source))
    }
}

impl Vm {
    /// Reads JSON.
    ///
    /// # Errors
    ///
    /// Fails when the text is not valid.
    pub fn parse_json(&self, text: JsStr) -> Result {
        self.read_json(text, false).map(|(value, _)| value)
    }

    /// Reads JSON, also with the positions of values.
    fn read_json(&self, text: JsStr, keeps_source: bool) -> Result<(Value, Option<Source>)> {
        let mut reader = Reader {
            vm: self,
            text: text.chars(),
            at: 0,
            keeps_source,
            values: List::new(&self.heap),
            depth: 0,
        };
        let result = reader.value()?;
        if reader.peek().is_some() {
            return reader.fail();
        }
        Ok(result)
    }

    /// Lets a function change a value and everything in it, the inside first.
    fn revive(
        &self,
        holder: Obj,
        key: Key,
        function: Value,
        text: JsStr,
        source: Option<&Source>,
    ) -> Result {
        self.check_stack()?;
        let value = self.get(holder, key)?;
        let context = self.new_object();
        if let Some(object) = value.as_object() {
            let revive = |key: Key, source: Option<&Source>| -> Result<()> {
                let new = self.revive(object, key, function, text, source)?;
                if new.is_undefined() {
                    self.delete(object, key)?;
                } else {
                    self.define(object, key, Descriptor::data(new, Attributes::ALL))?;
                }
                Ok(())
            };
            if self.is_array(value)? {
                let count = self.length_of(object)?;
                let mut at = 0.0;
                while at < count {
                    let source = match source {
                        Some(Source::Array(list)) => list.get(at as usize),
                        _ => None,
                    };
                    revive(self.index_key(at), source)?;
                    at += 1.0;
                }
            } else {
                let mut keys = gc::List::new(&self.heap);
                for key in self.own_keys(object)?.iter() {
                    if key.as_symbol().is_some() {
                        continue;
                    }
                    let own = self.own_property(object, *key)?;
                    if own.is_some_and(|own| own.attributes.is_enumerable()) {
                        keys.push(*key);
                    }
                }
                for key in keys.iter() {
                    let source = match source {
                        Some(Source::Object(list)) => list
                            .iter()
                            .find(|(known, _)| known == key)
                            .map(|(_, source)| source),
                        _ => None,
                    };
                    revive(*key, source)?;
                }
            }
        } else if let Some(Source::Primitive(start, end, before)) = source
            && Self::same_value(*before, value)
        {
            let part = Str::substring(&self.heap, text, *start, *end);
            self.put(context, self.key("source"), part.into(), Attributes::ALL);
        }
        let name = self.to_str(key.to_value(&self.heap))?;
        self.call(
            function,
            holder.into(),
            &[name.into(), value, context.into()],
        )
    }
}

/// `JSON.parse`
fn parse(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?;
    let function = args.get(1);
    if !function
        .as_object()
        .is_some_and(|function| function.is_callable())
    {
        return vm.parse_json(text);
    }
    let (value, source) = vm.read_json(text, true)?;
    let root = vm.new_object();
    let key = vm.key("");
    vm.put(root, key, value, Attributes::ALL);
    vm.revive(root, key, function, text, source.as_ref())
}

/// Writes JSON.
struct Writer<'v> {
    /// The engine.
    vm: &'v Vm,
    /// The text so far.
    text: Builder,
    /// The function that replaces values, or `undefined`.
    function: Value,
    /// The names of properties to write, if not all.
    names: Option<List<'v, Key>>,
    /// What each level is indented by.
    gap: JsStr,
    /// The indentation of the current level.
    indent: Vec<u16>,
    /// The objects around the current value.
    stack: List<'v, Value>,
}

/// Adds text as a JSON string.
fn quote(text: &mut Builder, chars: Chars) {
    text.push(0x22);
    let is_plain = |unit: u16| unit >= 0x20 && unit != 0x22 && unit != 0x5c;
    let mut done = 0;
    let mut at = 0;
    while at < chars.len() {
        let unit = chars.at(at);
        let is_surrogate = (0xd800..0xe000).contains(&unit);
        if is_plain(unit) && !is_surrogate {
            at += 1;
            continue;
        }
        if is_surrogate && chars.code_point(at).1 == 2 {
            at += 2;
            continue;
        }
        text.push_chars(chars.slice(done, at));
        match unit {
            0x22 => text.push_text("\\\""),
            0x5c => text.push_text("\\\\"),
            0x08 => text.push_text("\\b"),
            0x0c => text.push_text("\\f"),
            0x0a => text.push_text("\\n"),
            0x0d => text.push_text("\\r"),
            0x09 => text.push_text("\\t"),
            _ => text.push_text(&format!("\\u{unit:04x}")),
        }
        at += 1;
        done = at;
    }
    text.push_chars(chars.slice(done, chars.len()));
    text.push(0x22);
}

impl Writer<'_> {
    /// Fails because an object contains itself.
    fn fail_cycle(&self) -> Thrown {
        let message = "Converting circular structure to JSON";
        self.vm.fail(ErrorKind::Type, message)
    }

    /// Starts a line at the current level.
    fn new_line(&mut self) {
        if !self.gap.is_empty() {
            self.text.push_text("\n");
            self.text.push_chars(Chars::Wide(&self.indent));
        }
    }

    /// Writes a value of an object. Returns whether there was something to
    /// write; `before` is called first in this case.
    fn property(
        &mut self,
        holder: Option<Obj>,
        key: Key,
        mut value: Value,
        before: impl FnOnce(&mut Self),
    ) -> Result<bool> {
        let vm = self.vm;
        if value.is_object() || value.is_bigint() {
            let method = vm.get_value(value, vm.state.keys.to_json)?;
            if method
                .as_object()
                .is_some_and(|method| method.is_callable())
            {
                let name = vm.to_str(key.to_value(&vm.heap))?;
                value = vm.call(method, value, &[name.into()])?;
            }
        }
        if !self.function.is_undefined() {
            let holder = holder.unwrap_or_else(|| {
                let root = vm.new_object();
                vm.put(root, key, value, Attributes::ALL);
                root
            });
            let name = vm.to_str(key.to_value(&vm.heap))?;
            value = vm.call(self.function, holder.into(), &[name.into(), value])?;
        }
        if let Some(object) = value.as_object() {
            if let Some(raw) = object.data::<RawJson>() {
                before(self);
                self.text.push_chars(raw.0.chars());
                return Ok(true);
            }
            if let Some(inner) = object.data::<Value>().copied() {
                if inner.is_number() {
                    value = Value::number(vm.to_number(value)?);
                } else if inner.is_string() {
                    value = vm.to_str(value)?.into();
                } else if inner.is_bool() || inner.is_bigint() {
                    value = inner;
                }
            }
        }
        if let Some(text) = value.as_string() {
            before(self);
            quote(&mut self.text, text.chars());
            return Ok(true);
        }
        if let Some(number) = value.as_number() {
            before(self);
            if number.is_finite() {
                self.text.push_chars(vm.to_str(value)?.chars());
            } else {
                self.text.push_text("null");
            }
            return Ok(true);
        }
        if value.is_null() || value.is_bool() {
            before(self);
            self.text.push_chars(vm.to_str(value)?.chars());
            return Ok(true);
        }
        if value.is_bigint() {
            let message = "Do not know how to serialize a BigInt";
            return Err(vm.fail(ErrorKind::Type, message));
        }
        let Some(object) = value.as_object().filter(|object| !object.is_callable()) else {
            return Ok(false);
        };
        before(self);
        vm.check_stack()?;
        if self.stack.contains(&value) {
            return Err(self.fail_cycle());
        }
        self.stack.push(value);
        let outer = self.indent.len();
        self.indent.extend(self.gap.chars().units());
        if vm.is_array(value)? {
            self.array(object, outer)?;
        } else {
            self.object(object, outer)?;
        }
        self.stack.pop();
        Ok(true)
    }

    /// Writes an array.
    fn array(&mut self, array: Obj, outer: usize) -> Result<()> {
        let vm = self.vm;
        let count = vm.length_of(array)?;
        self.text.push_text("[");
        let mut at = 0.0;
        while at < count {
            if at > 0.0 {
                self.text.push_text(",");
            }
            self.new_line();
            let key = vm.index_key(at);
            let value = vm.get(array, key)?;
            if !self.property(Some(array), key, value, |_| {})? {
                self.text.push_text("null");
            }
            at += 1.0;
        }
        self.indent.truncate(outer);
        if count > 0.0 {
            self.new_line();
        }
        self.text.push_text("]");
        Ok(())
    }

    /// Writes an object.
    fn object(&mut self, object: Obj, outer: usize) -> Result<()> {
        let vm = self.vm;
        self.text.push_text("{");
        let mut keys = List::new(&vm.heap);
        if let Some(names) = &self.names {
            keys.extend_from_slice(names);
        } else {
            for key in vm.own_keys(object)?.iter() {
                if key.as_symbol().is_some() {
                    continue;
                }
                let own = vm.own_property(object, *key)?;
                if own.is_some_and(|own| own.attributes.is_enumerable()) {
                    keys.push(*key);
                }
            }
        }
        let mut is_first = true;
        for key in keys.iter() {
            let value = vm.get(object, *key)?;
            let was_first = is_first;
            let written = self.property(Some(object), *key, value, |this| {
                if !was_first {
                    this.text.push_text(",");
                }
                this.new_line();
                if let Some(name) = key.to_value(&vm.heap).as_string() {
                    quote(&mut this.text, name.chars());
                } else {
                    let index = key.as_index().unwrap_or(0);
                    this.text.push_text(&format!("\"{index}\""));
                }
                this.text
                    .push_text(if this.gap.is_empty() { ":" } else { ": " });
            })?;
            is_first &= !written;
        }
        self.indent.truncate(outer);
        if !is_first {
            self.new_line();
        }
        self.text.push_text("}");
        Ok(())
    }
}

/// Returns the names of properties given as an array to `JSON.stringify`.
fn wanted_names<'v>(vm: &'v Vm, list: Obj) -> Result<List<'v, Key>> {
    let mut names = List::new(&vm.heap);
    let count = vm.length_of(list)?;
    let mut at = 0.0;
    while at < count {
        let item = vm.get(list, vm.index_key(at))?;
        at += 1.0;
        let object = item.as_object();
        let inner = object
            .as_ref()
            .and_then(|object| object.data::<Value>())
            .copied()
            .unwrap_or(item);
        if !inner.is_string() && !inner.is_number() {
            continue;
        }
        let key = vm.atoms.key(&vm.heap, vm.to_str(item)?);
        if !names.contains(&key) {
            names.push(key);
        }
    }
    Ok(names)
}

/// Returns the indentation given to `JSON.stringify`.
fn gap(vm: &Vm, value: Value) -> Result<JsStr> {
    let mut value = value;
    if let Some(object) = value.as_object()
        && let Some(inner) = object.data::<Value>()
    {
        if inner.is_number() {
            value = Value::number(vm.to_number(value)?);
        } else if inner.is_string() {
            value = vm.to_str(value)?.into();
        }
    }
    if let Some(text) = value.as_string() {
        let end = text.len().min(10);
        return Ok(Str::substring(&vm.heap, text, 0, end));
    }
    let mut count = 0;
    if value.is_number() {
        count = vm.to_integer(value)?.clamp(0.0, 10.0) as usize;
    }
    Ok(Str::latin1(&vm.heap, &vec![b' '; count]))
}

impl Vm {
    /// Returns a value as JSON, or nothing if it cannot be written.
    ///
    /// # Errors
    ///
    /// Fails when it contains itself or a function it calls does.
    pub fn stringify(&self, value: Value, replacer: Value, space: Value) -> Result {
        let mut function = Value::UNDEFINED;
        let mut names = None;
        if let Some(object) = replacer.as_object() {
            if object.is_callable() {
                function = replacer;
            } else if self.is_array(replacer)? {
                names = Some(wanted_names(self, object)?);
            }
        }
        let mut writer = Writer {
            vm: self,
            text: Builder::with_capacity(64),
            function,
            names,
            gap: gap(self, space)?,
            indent: Vec::new(),
            stack: List::new(&self.heap),
        };
        if !writer.property(None, self.key(""), value, |_| {})? {
            return Ok(Value::UNDEFINED);
        }
        Ok(writer.text.build(&self.heap).into())
    }
}

/// `JSON.stringify`
fn stringify(vm: &Vm, args: &Args) -> Result {
    vm.stringify(args.get(0), args.get(1), args.get(2))
}

/// `JSON.rawJSON`
fn raw_json(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?;
    let is_wrong = |unit: Option<u16>| {
        unit.is_none_or(|unit| matches!(unit, 0x09 | 0x0a | 0x0d | 0x20 | 0x5b | 0x7b))
    };
    let chars = text.chars();
    if is_wrong(chars.get(0)) || is_wrong(chars.get(chars.len().wrapping_sub(1))) {
        return Err(vm.fail(ErrorKind::Syntax, "Invalid value for JSON.rawJSON"));
    }
    vm.parse_json(text)?;
    let object = Object::with(vm, Kind::Object, vm.bare_shape, RawJson(text));
    vm.put(object, vm.key("rawJSON"), text.into(), Attributes::ALL);
    vm.freeze(object);
    Ok(object.into())
}

/// `JSON.isRawJSON`
fn is_raw_json(_: &Vm, args: &Args) -> Result {
    let object = args.get(0).as_object();
    Ok(object
        .is_some_and(|object| object.data::<RawJson>().is_some())
        .into())
}

/// Adds the object.
pub(super) fn install(vm: &Vm) {
    let json = vm.add_namespace("JSON");
    vm.add_methods(
        json,
        &[
            ("isRawJSON", 1, is_raw_json),
            ("parse", 2, parse),
            ("rawJSON", 1, raw_json),
            ("stringify", 3, stringify),
        ],
    );
}
