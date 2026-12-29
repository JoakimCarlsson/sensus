//! `Symbol`, `Boolean`, `Number`, `BigInt` and the functions that read numbers.

use crate::bigint::{BigInt, Number};
use crate::number;
use crate::object::Object;
use crate::shape::Attributes;
use crate::string::Chars;
use crate::symbol::{Sym, Symbol, SymbolUse};
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, Hint, NativeFn, Proto, Vm};

impl Vm {
    /// Returns the primitive value a method was called on, or that of the
    /// object around one.
    fn this_value(
        &self,
        args: &Args,
        is_wanted: fn(Value) -> bool,
        method: &str,
        class: &str,
    ) -> Result {
        if is_wanted(args.this) {
            return Ok(args.this);
        }
        let object = args.this.as_object();
        let inner = object
            .as_ref()
            .and_then(|object| object.data::<Value>())
            .copied()
            .filter(|value| is_wanted(*value));
        inner.ok_or_else(|| {
            let message = format!("{class}.prototype.{method} requires that 'this' be a {class}");
            self.fail(ErrorKind::Type, &message)
        })
    }

    /// Makes an object around a primitive value.
    pub(super) fn wrap(&self, value: Value, new_target: Value, proto: Proto) -> Result {
        let proto = self.proto_for(new_target, proto)?;
        let kind = if value.is_string() {
            Kind::StringObject
        } else {
            Kind::Object
        };
        Ok(Object::with(self, kind, self.root_shape(Some(proto)), value).into())
    }
}

/// `Symbol()`
fn symbol(vm: &Vm, args: &Args) -> Result {
    if !args.new_target.is_undefined() {
        return Err(vm.fail(ErrorKind::Type, "Symbol is not a constructor"));
    }
    let description = args.get(0);
    let description = if description.is_undefined() {
        None
    } else {
        Some(vm.to_str(description)?)
    };
    Ok(Symbol::new(&vm.heap, description, SymbolUse::Plain).into())
}

/// `Symbol.for`
fn symbol_for(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?;
    let key = vm.atoms.key(&vm.heap, text);
    let known = vm.state.symbols.borrow().get(&key).copied();
    if let Some(symbol) = known {
        return Ok(symbol.into());
    }
    let symbol = Symbol::new(&vm.heap, Some(text), SymbolUse::Registered);
    vm.state.symbols.borrow_mut().insert(key, symbol);
    Ok(symbol.into())
}

/// `Symbol.keyFor`
fn symbol_key_for(vm: &Vm, args: &Args) -> Result {
    let Some(symbol) = args.get(0).as_symbol() else {
        let message = format!("{} is not a symbol", vm.show(args.get(0)));
        return Err(vm.fail(ErrorKind::Type, &message));
    };
    let text = symbol
        .description
        .filter(|_| symbol.usage == SymbolUse::Registered);
    Ok(text.map_or(Value::UNDEFINED, Value::from))
}

/// Returns the symbol a method was called on.
fn this_symbol(vm: &Vm, args: &Args, method: &str) -> Result<Sym> {
    let value = vm.this_value(args, Value::is_symbol, method, "Symbol")?;
    value
        .as_symbol()
        .ok_or_else(|| vm.fail(ErrorKind::Type, "The value is not a symbol"))
}

/// `Symbol.prototype.toString`
fn symbol_to_string(vm: &Vm, args: &Args) -> Result {
    let symbol = this_symbol(vm, args, "toString")?;
    let mut text = crate::string::Builder::with_capacity(16);
    text.push_text("Symbol(");
    if let Some(description) = symbol.description {
        text.push_chars(description.chars());
    }
    text.push_text(")");
    Ok(text.build(&vm.heap).into())
}

/// `Symbol.prototype.valueOf`
fn symbol_value_of(vm: &Vm, args: &Args) -> Result {
    this_symbol(vm, args, "valueOf").map(Value::from)
}

/// `Symbol.prototype.description`
fn symbol_description(vm: &Vm, args: &Args) -> Result {
    let symbol = this_symbol(vm, args, "description")?;
    Ok(symbol.description.map_or(Value::UNDEFINED, Value::from))
}

/// Adds `Symbol`.
pub(super) fn install_symbol(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::Symbol);
    let symbol = vm.add_constructor("Symbol", 0, symbol, proto);
    let known = [
        ("asyncDispose", keys.async_dispose),
        ("asyncIterator", keys.async_iterator),
        ("dispose", keys.dispose),
        ("hasInstance", keys.has_instance),
        ("isConcatSpreadable", keys.is_concat_spreadable),
        ("iterator", keys.iterator),
        ("match", keys.match_),
        ("matchAll", keys.match_all),
        ("replace", keys.replace),
        ("search", keys.search),
        ("species", keys.species),
        ("split", keys.split),
        ("toPrimitive", keys.to_primitive),
        ("toStringTag", keys.to_string_tag),
        ("unscopables", keys.unscopables),
    ];
    for (name, key) in known {
        let value = key.to_value(&vm.heap);
        vm.put(symbol, vm.key(name), value, Attributes::NONE);
    }
    vm.add_methods(
        symbol,
        &[("for", 1, symbol_for), ("keyFor", 1, symbol_key_for)],
    );
    vm.add_methods(
        proto,
        &[
            ("toString", 0, symbol_to_string),
            ("valueOf", 0, symbol_value_of),
        ],
    );
    let key = vm.key("description");
    vm.add_getter(proto, key, "description", symbol_description);
    let name = "[Symbol.toPrimitive]";
    let method = vm.new_native(vm.key(name), 1, symbol_value_of, Vec::new());
    let fixed = Attributes::CONFIGURABLE;
    vm.put(proto, keys.to_primitive, method.into(), fixed);
    vm.add_tag(proto, "Symbol");
}

/// `Boolean()`
fn boolean(vm: &Vm, args: &Args) -> Result {
    let value = Value::bool(Vm::to_bool(args.get(0)));
    if args.new_target.is_undefined() {
        return Ok(value);
    }
    vm.wrap(value, args.new_target, Proto::Boolean)
}

/// `Boolean.prototype.toString`
fn boolean_to_string(vm: &Vm, args: &Args) -> Result {
    let value = vm.this_value(args, Value::is_bool, "toString", "Boolean")?;
    vm.to_str(value).map(Value::from)
}

/// `Boolean.prototype.valueOf`
fn boolean_value_of(vm: &Vm, args: &Args) -> Result {
    vm.this_value(args, Value::is_bool, "valueOf", "Boolean")
}

/// `Number()`
fn number(vm: &Vm, args: &Args) -> Result {
    let mut value = Value::ZERO;
    if let Some(first) = args.list.first() {
        value = vm.to_numeric(*first)?;
        if let Some(big) = BigInt::of(value) {
            value = big.number.to_f64().into();
        }
    }
    if args.new_target.is_undefined() {
        return Ok(value);
    }
    vm.wrap(value, args.new_target, Proto::Number)
}

/// `Number.isFinite`
fn is_finite(_: &Vm, args: &Args) -> Result {
    let number = args.get(0).as_number();
    Ok(number.is_some_and(f64::is_finite).into())
}

/// `Number.isInteger`
fn is_integer(_: &Vm, args: &Args) -> Result {
    let number = args.get(0).as_number();
    Ok(number.is_some_and(|number| number.fract() == 0.0).into())
}

/// `Number.isNaN`
fn is_nan(_: &Vm, args: &Args) -> Result {
    Ok(args.get(0).as_number().is_some_and(f64::is_nan).into())
}

/// `Number.isSafeInteger`
fn is_safe_integer(_: &Vm, args: &Args) -> Result {
    let is_safe = |number: f64| number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0;
    Ok(args.get(0).as_number().is_some_and(is_safe).into())
}

/// `isFinite`
fn global_is_finite(vm: &Vm, args: &Args) -> Result {
    Ok(vm.to_number(args.get(0))?.is_finite().into())
}

/// `isNaN`
fn global_is_nan(vm: &Vm, args: &Args) -> Result {
    Ok(vm.to_number(args.get(0))?.is_nan().into())
}

/// `parseFloat`
fn parse_float(vm: &Vm, args: &Args) -> Result {
    if args.get(0).is_int() {
        return Ok(args.get(0));
    }
    let text = vm.to_str(args.get(0))?;
    let chars = text.chars();
    let (start, end) = number::trim(chars);
    let ascii: Vec<u8> = chars
        .slice(start, end)
        .units()
        .map_while(|unit| u8::try_from(unit).ok().filter(u8::is_ascii))
        .collect();
    let (sign, digits) = match ascii.first() {
        Some(b'-') => (-1.0, &ascii[1..]),
        Some(b'+') => (1.0, &ascii[1..]),
        _ => (1.0, &ascii[..]),
    };
    if digits.starts_with(b"Infinity") {
        return Ok((sign * f64::INFINITY).into());
    }
    let parsed = number::parse_decimal(digits);
    Ok(parsed.map_or(Value::NAN, |(value, _)| (sign * value).into()))
}

/// `parseInt`
fn parse_int(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?;
    let mut radix = number::to_int32(vm.to_number(args.get(1))?);
    let chars = text.chars();
    let (start, end) = number::trim(chars);
    let units: Vec<u16> = chars.slice(start, end).to_units();
    let mut units = &units[..];
    let mut sign = 1.0;
    if let Some(first) = units.first()
        && [u16::from(b'-'), u16::from(b'+')].contains(first)
    {
        if *first == u16::from(b'-') {
            sign = -1.0;
        }
        units = &units[1..];
    }
    if radix != 0 && !(2..=36).contains(&radix) {
        return Ok(Value::NAN);
    }
    let has_prefix = units.first() == Some(&u16::from(b'0'))
        && units
            .get(1)
            .is_some_and(|x| [u16::from(b'x'), u16::from(b'X')].contains(x));
    if (radix == 0 || radix == 16) && has_prefix {
        units = &units[2..];
        radix = 16;
    }
    let radix = if radix == 0 { 10 } else { radix as u32 };
    let digits: Vec<u8> = units
        .iter()
        .map_while(|unit| {
            let c = char::from_u32(u32::from(*unit))?;
            c.is_digit(radix).then_some(c as u8)
        })
        .collect();
    if digits.is_empty() {
        return Ok(Value::NAN);
    }
    if radix == 10 {
        let value = number::parse_decimal(&digits).map_or(0.0, |(value, _)| value);
        return Ok((sign * value).into());
    }
    let mut value = 0.0;
    for digit in &digits {
        let digit = char::from(*digit).to_digit(radix).unwrap_or(0);
        value = value * f64::from(radix) + f64::from(digit);
    }
    if value >= 9_007_199_254_740_992.0
        && let Some(exact) = Number::parse(&digits, radix)
    {
        value = exact.to_f64();
    }
    Ok((sign * value).into())
}

/// Returns the number a method was called on.
fn this_number(vm: &Vm, args: &Args, method: &str) -> Result<f64> {
    let value = vm.this_value(args, Value::is_number, method, "Number")?;
    vm.to_number(value)
}

/// Returns a number of digits, which must be in a range.
fn digits(vm: &Vm, value: Value, from: f64, to: f64, method: &str) -> Result<f64> {
    let count = vm.to_integer(value)?;
    if count < from || count > to {
        let message = format!("{method} argument must be between {from} and {to}");
        return Err(vm.fail(ErrorKind::Range, &message));
    }
    Ok(count)
}

/// `Number.prototype.toExponential`
fn to_exponential(vm: &Vm, args: &Args) -> Result {
    let value = this_number(vm, args, "toExponential")?;
    let wanted = args.get(0);
    let count = vm.to_integer(wanted)?;
    if !value.is_finite() {
        return Ok(vm.text(&number::to_string(value)));
    }
    digits(vm, Value::number(count), 0.0, 100.0, "toExponential()")?;
    let count = (!wanted.is_undefined()).then_some(count as usize);
    Ok(vm.text(&number::to_exponential(value, count)))
}

/// `Number.prototype.toFixed`
fn to_fixed(vm: &Vm, args: &Args) -> Result {
    let value = this_number(vm, args, "toFixed")?;
    let count = digits(vm, args.get(0), 0.0, 100.0, "toFixed() digits")?;
    if !value.is_finite() || value.abs() >= 1e21 {
        return Ok(vm.text(&number::to_string(value)));
    }
    Ok(vm.text(&number::to_fixed(value, count as usize)))
}

/// `Number.prototype.toPrecision`
fn to_precision(vm: &Vm, args: &Args) -> Result {
    let value = this_number(vm, args, "toPrecision")?;
    if args.get(0).is_undefined() {
        return Ok(vm.text(&number::to_string(value)));
    }
    let count = vm.to_integer(args.get(0))?;
    if !value.is_finite() {
        return Ok(vm.text(&number::to_string(value)));
    }
    digits(vm, Value::number(count), 1.0, 100.0, "toPrecision()")?;
    Ok(vm.text(&number::to_precision(value, count as usize)))
}

/// Returns the radix for `toString`.
fn radix(vm: &Vm, value: Value) -> Result<u32> {
    if value.is_undefined() {
        return Ok(10);
    }
    let radix = vm.to_integer(value)?;
    if !(2.0..=36.0).contains(&radix) {
        let message = "toString() radix must be between 2 and 36";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    Ok(radix as u32)
}

/// `Number.prototype.toString`
fn number_to_string(vm: &Vm, args: &Args) -> Result {
    let value = this_number(vm, args, "toString")?;
    let radix = radix(vm, args.get(0))?;
    if radix == 10 {
        return vm.to_str(Value::number(value)).map(Value::from);
    }
    Ok(vm.text(&number::to_radix(value, radix)))
}

/// `Number.prototype.valueOf`
fn number_value_of(vm: &Vm, args: &Args) -> Result {
    vm.this_value(args, Value::is_number, "valueOf", "Number")
}

/// Adds `Number` and the global functions about numbers.
pub(super) fn install_number(vm: &Vm) {
    let proto = vm.proto(Proto::Number);
    let class = vm.add_constructor("Number", 1, number, proto);
    let constants = [
        ("EPSILON", f64::EPSILON),
        ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
        ("MIN_VALUE", f64::from_bits(1)),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("NaN", f64::NAN),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ];
    for (name, value) in constants {
        vm.put(class, vm.key(name), value.into(), Attributes::NONE);
    }
    vm.add_methods(
        class,
        &[
            ("isFinite", 1, is_finite),
            ("isInteger", 1, is_integer),
            ("isNaN", 1, is_nan),
            ("isSafeInteger", 1, is_safe_integer),
        ],
    );
    let global = vm.realm().global;
    let shared: [(&str, u32, NativeFn); 2] =
        [("parseFloat", 1, parse_float), ("parseInt", 2, parse_int)];
    for (name, length, function) in shared {
        let method = vm.add_method(global, vm.key(name), name, length, function);
        vm.put(class, vm.key(name), method.into(), Attributes::HIDDEN);
    }
    vm.add_methods(
        global,
        &[
            ("isFinite", 1, global_is_finite),
            ("isNaN", 1, global_is_nan),
        ],
    );
    vm.add_methods(
        proto,
        &[
            ("toExponential", 1, to_exponential),
            ("toFixed", 1, to_fixed),
            ("toLocaleString", 0, |vm, args| {
                let value = this_number(vm, args, "toLocaleString")?;
                vm.number_to_locale(Value::number(value), args)
            }),
            ("toPrecision", 1, to_precision),
            ("toString", 1, number_to_string),
            ("valueOf", 0, number_value_of),
        ],
    );
}

/// `BigInt()`
fn bigint(vm: &Vm, args: &Args) -> Result {
    if !args.new_target.is_undefined() {
        return Err(vm.fail(ErrorKind::Type, "BigInt is not a constructor"));
    }
    let value = vm.to_primitive(args.get(0), Hint::Number)?;
    if let Some(number) = value.as_number() {
        if number.fract() != 0.0 || !number.is_finite() {
            let text = number::to_string(number);
            let message = format!(
                "The number {text} cannot be converted to a BigInt because it is not an integer"
            );
            return Err(vm.fail(ErrorKind::Range, &message));
        }
        return Ok(BigInt::alloc(&vm.heap, Number::from_f64(number)));
    }
    Ok(BigInt::alloc(&vm.heap, vm.to_bigint(value)?))
}

/// Returns the big integer a method was called on.
fn this_bigint(vm: &Vm, args: &Args, method: &str) -> Result {
    vm.this_value(args, Value::is_bigint, method, "BigInt")
}

/// `BigInt.prototype.toString`
fn bigint_to_string(vm: &Vm, args: &Args) -> Result {
    let value = this_bigint(vm, args, "toString")?;
    let radix = radix(vm, args.get(0))?;
    let text = BigInt::of(value).map_or_else(String::new, |big| big.number.to_text(radix));
    Ok(vm.text(&text))
}

/// `BigInt.prototype.valueOf`
fn bigint_value_of(vm: &Vm, args: &Args) -> Result {
    this_bigint(vm, args, "valueOf")
}

/// Keeps the low bits of a big integer.
fn wrap_bits(vm: &Vm, args: &Args, is_signed: bool) -> Result {
    let bits = vm.to_index(args.get(0))?;
    let number = vm.to_bigint(args.get(1))?;
    match number.wrap(bits as u64, is_signed) {
        Ok(number) => Ok(BigInt::alloc(&vm.heap, number)),
        Err(_) => Err(vm.fail(ErrorKind::Range, "Maximum BigInt size exceeded")),
    }
}

/// `BigInt.asIntN`
fn as_int_n(vm: &Vm, args: &Args) -> Result {
    wrap_bits(vm, args, true)
}

/// `BigInt.asUintN`
fn as_uint_n(vm: &Vm, args: &Args) -> Result {
    wrap_bits(vm, args, false)
}

impl Vm {
    /// Returns a value as a big integer. Numbers are refused.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be converted.
    pub fn to_bigint(&self, value: Value) -> Result<Number> {
        let value = self.to_primitive(value, Hint::Number)?;
        if let Some(big) = BigInt::of(value) {
            return Ok(big.number.clone());
        }
        if let Some(flag) = value.as_bool() {
            return Ok(Number::from_i64(flag.into()));
        }
        if let Some(text) = value.as_string() {
            let text = text.to_string();
            return crate::vm::parse_big(&text).ok_or_else(|| {
                let message = format!("Cannot convert {text} to a BigInt");
                self.fail(ErrorKind::Syntax, &message)
            });
        }
        let message = format!("Cannot convert {} to a BigInt", self.show(value));
        Err(self.fail(ErrorKind::Type, &message))
    }

    /// Returns a value as an index: a whole number from 0 to 2^53 - 1.
    ///
    /// # Errors
    ///
    /// Fails for other numbers.
    pub fn to_index(&self, value: Value) -> Result<usize> {
        let number = self.to_integer(value)?;
        if !(0.0..=9_007_199_254_740_991.0).contains(&number) {
            return Err(self.fail(ErrorKind::Range, "Invalid index"));
        }
        Ok(number as usize)
    }
}

/// Which characters a function that escapes text keeps besides letters, digits
/// and `-_.!~*'()`.
const URI_KEPT: &[u8] = b";/?:@&=+$,#";

/// Escapes text for an address.
fn encode(vm: &Vm, args: &Args, kept: &[u8]) -> Result {
    let text = vm.to_str(args.get(0))?;
    let mut result = Vec::with_capacity(text.len());
    for c in text.chars().code_points() {
        let Some(c) = char::from_u32(c) else {
            return Err(vm.fail(ErrorKind::Uri, "URI malformed"));
        };
        let is_plain = c.is_ascii_alphanumeric()
            || (c.is_ascii() && (b"-_.!~*'()".contains(&(c as u8)) || kept.contains(&(c as u8))));
        if is_plain {
            result.push(c as u8);
            continue;
        }
        let mut bytes = [0; 4];
        for byte in c.encode_utf8(&mut bytes).bytes() {
            result.extend_from_slice(format!("%{byte:02X}").as_bytes());
        }
    }
    Ok(crate::string::Str::latin1(&vm.heap, &result).into())
}

/// Returns the byte an escape at a position stands for.
fn escaped(chars: Chars, at: usize) -> Option<u8> {
    if chars.get(at)? != u16::from(b'%') {
        return None;
    }
    let digit = |unit: Option<u16>| char::from_u32(u32::from(unit?))?.to_digit(16);
    Some((digit(chars.get(at + 1))? * 16 + digit(chars.get(at + 2))?) as u8)
}

/// Replaces the escapes of an address except those for some characters.
fn decode(vm: &Vm, args: &Args, kept: &[u8]) -> Result {
    let text = vm.to_str(args.get(0))?;
    let chars = text.chars();
    let mut result = crate::string::Builder::with_capacity(chars.len());
    let fail = || vm.fail(ErrorKind::Uri, "URI malformed");
    let mut at = 0;
    while at < chars.len() {
        if chars.at(at) != u16::from(b'%') {
            result.push(chars.at(at));
            at += 1;
            continue;
        }
        let first = escaped(chars, at).ok_or_else(fail)?;
        let count = match first {
            0..=0x7f => 1,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return Err(fail()),
        };
        let mut bytes = [first, 0, 0, 0];
        for (number, byte) in bytes[..count].iter_mut().enumerate().skip(1) {
            *byte = escaped(chars, at + number * 3).ok_or_else(fail)?;
        }
        let text = std::str::from_utf8(&bytes[..count]).map_err(|_| fail())?;
        if count == 1 && kept.contains(&first) {
            result.push_chars(chars.slice(at, at + 3));
        } else {
            result.push_text(text);
        }
        at += count * 3;
    }
    Ok(result.build(&vm.heap).into())
}

/// `encodeURI`
fn encode_uri(vm: &Vm, args: &Args) -> Result {
    encode(vm, args, URI_KEPT)
}

/// `encodeURIComponent`
fn encode_uri_component(vm: &Vm, args: &Args) -> Result {
    encode(vm, args, b"")
}

/// `decodeURI`
fn decode_uri(vm: &Vm, args: &Args) -> Result {
    decode(vm, args, URI_KEPT)
}

/// `decodeURIComponent`
fn decode_uri_component(vm: &Vm, args: &Args) -> Result {
    decode(vm, args, b"")
}

/// `escape`
fn escape(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?;
    let mut result = String::with_capacity(text.len());
    for unit in text.chars().units() {
        match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() || b"@*_+-./".contains(&byte) => {
                result.push(char::from(byte));
            }
            Ok(byte) => result.push_str(&format!("%{byte:02X}")),
            Err(_) => result.push_str(&format!("%u{unit:04X}")),
        }
    }
    Ok(vm.text(&result))
}

/// `unescape`
fn unescape(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?;
    let chars = text.chars();
    let mut result = crate::string::Builder::with_capacity(chars.len());
    let mut at = 0;
    let hex = |from: usize, count: usize| -> Option<u16> {
        let mut value = 0;
        for at in from..from + count {
            let digit = char::from_u32(u32::from(chars.get(at)?))?.to_digit(16)?;
            value = value * 16 + digit as u16;
        }
        Some(value)
    };
    while at < chars.len() {
        if chars.at(at) == u16::from(b'%') {
            if chars.get(at + 1) == Some(u16::from(b'u'))
                && let Some(unit) = hex(at + 2, 4)
            {
                result.push(unit);
                at += 6;
                continue;
            }
            if let Some(unit) = hex(at + 1, 2) {
                result.push(unit);
                at += 3;
                continue;
            }
        }
        result.push(chars.at(at));
        at += 1;
    }
    Ok(result.build(&vm.heap).into())
}

/// Makes `Boolean`.
pub(super) fn install_boolean(vm: &Vm) {
    let proto = vm.proto(Proto::Boolean);
    vm.add_constructor("Boolean", 1, boolean, proto);
    vm.add_methods(
        proto,
        &[
            ("toString", 0, boolean_to_string),
            ("valueOf", 0, boolean_value_of),
        ],
    );
}

/// Makes `BigInt`.
pub(super) fn install_bigint(vm: &Vm) {
    let proto = vm.proto(Proto::BigInt);
    let class = vm.add_constructor("BigInt", 1, bigint, proto);
    vm.add_methods(class, &[("asIntN", 2, as_int_n), ("asUintN", 2, as_uint_n)]);
    vm.add_methods(
        proto,
        &[
            ("toLocaleString", 0, |vm, args| {
                let value = this_bigint(vm, args, "toLocaleString")?;
                vm.number_to_locale(value, args)
            }),
            ("toString", 0, bigint_to_string),
            ("valueOf", 0, bigint_value_of),
        ],
    );
    vm.add_tag(proto, "BigInt");
}

/// Makes the functions for parts of addresses.
pub(super) fn install_uri(vm: &Vm) {
    vm.add_methods(
        vm.realm().global,
        &[
            ("decodeURI", 1, decode_uri),
            ("decodeURIComponent", 1, decode_uri_component),
            ("encodeURI", 1, encode_uri),
            ("encodeURIComponent", 1, encode_uri_component),
            ("escape", 1, escape),
            ("unescape", 1, unescape),
        ],
    );
}
