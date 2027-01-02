//! Conversions between types, comparisons and operators on any values.

use super::{ErrorKind, Vm};
use crate::bigint::{BigInt, Number, TooLarge};
use crate::code::Code;
use crate::number;
use crate::string::{JsStr, MAX_LENGTH, Str};
use crate::value::{Kind, Result, Type, Value};
use std::cmp::Ordering;

/// A concatenation of several strings that is not longer is made at once.
const SHORT_TEXT: usize = 256;

/// What kind of primitive value is preferred.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hint {
    /// Any.
    Default,
    /// A number.
    Number,
    /// A string.
    String,
}

/// A number of either kind.
enum Numeric {
    /// A double.
    Double(f64),
    /// A big integer.
    Big(Value),
}

/// Returns the number of a value known to be a big integer.
fn big(value: &Value) -> &Number {
    unsafe { &(*(value.bits() as *const BigInt)).number }
}

impl Vm {
    /// Returns a value that is no object.
    ///
    /// # Errors
    ///
    /// Fails when a method of the object does or returns another object.
    pub fn to_primitive(&self, value: Value, hint: Hint) -> Result {
        let Some(object) = value.as_object() else {
            return Ok(value);
        };
        let keys = &self.state.keys;
        if let Some(method) = self.get_method(value, keys.to_primitive)? {
            let hint = match hint {
                Hint::Default => "default",
                Hint::Number => "number",
                Hint::String => "string",
            };
            let result = self.call(method, value, &[self.text(hint)])?;
            if !result.is_object() {
                return Ok(result);
            }
        } else {
            let order = if hint == Hint::String {
                [keys.to_string, keys.value_of]
            } else {
                [keys.value_of, keys.to_string]
            };
            for key in order {
                let method = self.get(object, key)?;
                if method
                    .as_object()
                    .is_some_and(|method| method.is_callable())
                {
                    let result = self.call(method, value, &[])?;
                    if !result.is_object() {
                        return Ok(result);
                    }
                }
            }
        }
        Err(self.fail(ErrorKind::Type, "Cannot convert object to primitive value"))
    }

    /// Makes a string value of text.
    pub fn text(&self, text: &str) -> Value {
        Str::from_text(&self.heap, text).into()
    }

    /// Reports whether a value counts as true.
    #[inline]
    pub fn to_bool(value: Value) -> bool {
        if let Some(value) = value.as_bool() {
            return value;
        }
        if let Some(int) = value.as_int() {
            return int != 0;
        }
        match value.type_of() {
            Type::Undefined | Type::Null => false,
            Type::Number => value
                .as_number()
                .is_some_and(|number| number != 0.0 && !number.is_nan()),
            Type::String => value.as_string().is_some_and(|string| !string.is_empty()),
            Type::BigInt => !big(&value).is_zero(),
            Type::Boolean | Type::Symbol => true,
            Type::Object => value.kind() != Some(Kind::Masked),
        }
    }

    /// Returns a value as a number.
    ///
    /// # Errors
    ///
    /// Fails for symbols, big integers and objects that cannot be converted.
    #[inline]
    pub fn to_number(&self, value: Value) -> Result<f64> {
        match value.as_number() {
            Some(number) => Ok(number),
            None => self.other_to_number(value),
        }
    }

    /// Returns a value that is no number as one.
    #[cold]
    fn other_to_number(&self, value: Value) -> Result<f64> {
        let value = self.to_primitive(value, Hint::Number)?;
        Ok(match value.type_of() {
            Type::Undefined => f64::NAN,
            Type::Null => 0.0,
            Type::Boolean => f64::from(u8::from(value == Value::TRUE)),
            Type::Number => value.as_number().unwrap_or(f64::NAN),
            Type::String => value
                .as_string()
                .map_or(f64::NAN, |string| number::parse(string.chars())),
            Type::Symbol => {
                let message = "Cannot convert a Symbol value to a number";
                return Err(self.fail(ErrorKind::Type, message));
            }
            Type::BigInt | Type::Object => {
                let message = "Cannot convert a BigInt value to a number";
                return Err(self.fail(ErrorKind::Type, message));
            }
        })
    }

    /// Returns a value as a number or big integer.
    fn numeric(&self, value: Value) -> Result<Numeric> {
        if let Some(number) = value.as_number() {
            return Ok(Numeric::Double(number));
        }
        let value = self.to_primitive(value, Hint::Number)?;
        if value.is_bigint() {
            return Ok(Numeric::Big(value));
        }
        self.to_number(value).map(Numeric::Double)
    }

    /// Returns a value as a number or big integer.
    ///
    /// # Errors
    ///
    /// Fails for symbols and objects that cannot be converted.
    pub fn to_numeric(&self, value: Value) -> Result {
        Ok(match self.numeric(value)? {
            Numeric::Double(number) => Value::number(number),
            Numeric::Big(value) => value,
        })
    }

    /// Returns a value as an integer, which may be infinite.
    ///
    /// # Errors
    ///
    /// Fails like [`Vm::to_number`].
    pub fn to_integer(&self, value: Value) -> Result<f64> {
        if value.is_undefined() {
            return Ok(0.0);
        }
        if let Some(int) = value.as_int() {
            return Ok(int.into());
        }
        let number = self.to_number(value)?;
        Ok(if number.is_nan() {
            0.0
        } else {
            number.trunc() + 0.0
        })
    }

    /// Returns a value as a string.
    ///
    /// # Errors
    ///
    /// Fails for symbols and objects that cannot be converted.
    pub fn to_str(&self, value: Value) -> Result<JsStr> {
        if let Some(string) = value.as_string() {
            return Ok(string);
        }
        if let Some(int) = value.as_int() {
            return Ok(match int {
                0..=9 => self.letter(u16::from(b'0') + int as u16),
                _ => Str::latin1(&self.heap, number::digits(int, &mut [0; 11])),
            });
        }
        let value = self.to_primitive(value, Hint::String)?;
        let text = match value.type_of() {
            Type::Undefined => "undefined".to_owned(),
            Type::Null => "null".to_owned(),
            Type::Boolean => (value == Value::TRUE).to_string(),
            Type::Number => number::to_string(value.as_number().unwrap_or(f64::NAN)),
            Type::BigInt => big(&value).to_text(10),
            Type::String | Type::Object => {
                return value
                    .as_string()
                    .ok_or_else(|| self.fail(ErrorKind::Type, "Cannot convert to a string"));
            }
            Type::Symbol => {
                let message = "Cannot convert a Symbol value to a string";
                return Err(self.fail(ErrorKind::Type, message));
            }
        };
        Ok(Str::latin1(&self.heap, text.as_bytes()))
    }

    /// Joins two strings.
    ///
    /// # Errors
    ///
    /// Fails when the result is too long.
    pub fn concat(&self, left: JsStr, right: JsStr) -> Result<JsStr> {
        if left.len() + right.len() > MAX_LENGTH {
            return Err(self.fail(ErrorKind::Range, "Invalid string length"));
        }
        Ok(Str::concat(&self.heap, left, right))
    }

    /// Joins the strings in some registers. A short result is made at once.
    ///
    /// # Errors
    ///
    /// Fails when the result is too long.
    pub(super) fn concat_all(&self, parts: &[Value]) -> Result<JsStr> {
        let strings = || parts.iter().filter_map(|part| part.as_string());
        let length = strings().map(|part| part.len()).sum();
        if length <= SHORT_TEXT {
            return Ok(Str::flat(&self.heap, length, strings));
        }
        let mut text = self.letter(0);
        for (at, part) in strings().enumerate() {
            text = if at == 0 {
                part
            } else {
                self.concat(text, part)?
            };
        }
        Ok(text)
    }

    /// Applies `+`.
    ///
    /// # Errors
    ///
    /// Fails when a value cannot be converted.
    pub fn add(&self, left: Value, right: Value) -> Result {
        if let (Some(left), Some(right)) = (left.as_string(), right.as_string()) {
            return self.concat(left, right).map(Value::from);
        }
        let left = self.to_primitive(left, Hint::Default)?;
        let right = self.to_primitive(right, Hint::Default)?;
        if left.is_string() || right.is_string() {
            let left = self.to_str(left)?;
            let right = self.to_str(right)?;
            return self.concat(left, right).map(Value::from);
        }
        self.arithmetic(Code::Add, left, right)
    }

    /// Applies an operator on numbers.
    ///
    /// # Errors
    ///
    /// Fails when a value cannot be converted, for a mix of numbers and big
    /// integers, and when a big integer cannot be computed.
    pub fn arithmetic(&self, code: Code, left: Value, right: Value) -> Result {
        let left = self.numeric(left)?;
        let right = self.numeric(right)?;
        match (left, right) {
            (Numeric::Double(left), Numeric::Double(right)) => Ok(double(code, left, right)),
            (Numeric::Big(left), Numeric::Big(right)) => self.big_arithmetic(code, left, right),
            _ => {
                let message = "Cannot mix BigInt and other types, use explicit conversions";
                Err(self.fail(ErrorKind::Type, message))
            }
        }
    }

    /// Applies an operator on big integers.
    fn big_arithmetic(&self, code: Code, left: Value, right: Value) -> Result {
        let (a, b) = (big(&left), big(&right));
        let too_large = |_: TooLarge| self.fail(ErrorKind::Range, "Maximum BigInt size exceeded");
        if matches!(code, Code::Div | Code::Mod) && b.is_zero() {
            return Err(self.fail(ErrorKind::Range, "Division by zero"));
        }
        if code == Code::Exp && b.negative {
            return Err(self.fail(ErrorKind::Range, "Exponent must be non-negative"));
        }
        let result = match code {
            Code::Add => a.add(b),
            Code::Sub => a.sub(b),
            Code::Mul => a.mul(b).map_err(too_large)?,
            Code::Div => a.div_rem(b).0,
            Code::Mod => a.div_rem(b).1,
            Code::Exp => a.pow(b).map_err(too_large)?,
            Code::BitAnd => a.and(b),
            Code::BitOr => a.or(b),
            Code::BitXor => a.xor(b),
            Code::ShiftLeft => a.shift(b).map_err(too_large)?,
            Code::ShiftRight => a.shift(&b.negate()).map_err(too_large)?,
            _ => {
                let message = "BigInts have no unsigned right shift, use >> instead";
                return Err(self.fail(ErrorKind::Type, message));
            }
        };
        Ok(BigInt::alloc(&self.heap, result))
    }

    /// Applies `-`, `~`, `++` or `--` to one value.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be converted.
    pub fn unary(&self, code: Code, value: Value) -> Result {
        let value = match self.numeric(value)? {
            Numeric::Double(number) => {
                return Ok(match code {
                    Code::Negate => Value::number(-number),
                    Code::BitNot => Value::int(!number::to_int32(number)),
                    Code::Increment => Value::number(number + 1.0),
                    _ => Value::number(number - 1.0),
                });
            }
            Numeric::Big(value) => value,
        };
        let number = big(&value);
        let one = Number::from_u64(1);
        let result = match code {
            Code::Negate => number.negate(),
            Code::BitNot => number.not(),
            Code::Increment => number.add(&one),
            _ => number.sub(&one),
        };
        Ok(BigInt::alloc(&self.heap, result))
    }

    /// Applies `===`.
    #[inline]
    pub fn strict_equals(a: Value, b: Value) -> bool {
        if a == b {
            return !a.is_double() || a != Value::NAN;
        }
        if !a.is_cell() || !b.is_cell() {
            let numbers = a.as_number().zip(b.as_number());
            return numbers.is_some_and(|(a, b)| a == b);
        }
        match (a.kind(), b.kind()) {
            (Some(Kind::String), Some(Kind::String)) => a
                .as_string()
                .zip(b.as_string())
                .is_some_and(|(a, b)| a.equals(&b)),
            (Some(Kind::BigInt), Some(Kind::BigInt)) => big(&a) == big(&b),
            _ => false,
        }
    }

    /// Applies `==`.
    ///
    /// # Errors
    ///
    /// Fails when an object cannot be converted.
    pub fn equals(&self, a: Value, b: Value) -> Result<bool> {
        let (first, second) = (a.type_of(), b.type_of());
        if first == second {
            return Ok(Self::strict_equals(a, b));
        }
        if a.is_nullish() || b.is_nullish() {
            let is_nothing =
                |value: Value| value.is_nullish() || value.kind() == Some(Kind::Masked);
            return Ok(is_nothing(a) && is_nothing(b));
        }
        match (first, second) {
            (Type::Object, _) => {
                let a = self.to_primitive(a, Hint::Default)?;
                self.equals(a, b)
            }
            (_, Type::Object) => {
                let b = self.to_primitive(b, Hint::Default)?;
                self.equals(a, b)
            }
            (Type::Symbol, _) | (_, Type::Symbol) => Ok(false),
            _ => Ok(self.compare_primitives(a, b)? == Some(Ordering::Equal)),
        }
    }

    /// Compares two values. Returns nothing if one is not a number. The left
    /// one is converted first.
    ///
    /// # Errors
    ///
    /// Fails when a value cannot be converted.
    pub fn compare(&self, a: Value, b: Value) -> Result<Option<Ordering>> {
        if let (Some(a), Some(b)) = (a.as_number(), b.as_number()) {
            return Ok(a.partial_cmp(&b));
        }
        let a = self.to_primitive(a, Hint::Number)?;
        let b = self.to_primitive(b, Hint::Number)?;
        if let (Some(a), Some(b)) = (a.as_string(), b.as_string()) {
            return Ok(Some(a.chars().compare(b.chars())));
        }
        self.compare_primitives(a, b)
    }

    /// Compares two values that are not both strings as numbers.
    fn compare_primitives(&self, a: Value, b: Value) -> Result<Option<Ordering>> {
        let parse = |value: Value| {
            let string = value.as_string()?;
            let (start, end) = number::trim(string.chars());
            let text = string.chars().slice(start, end).to_text();
            Some(parse_big(&text))
        };
        if a.is_bigint()
            && let Some(b) = parse(b)
        {
            return Ok(b.map(|b| big(&a).cmp(&b)));
        }
        if b.is_bigint()
            && let Some(a) = parse(a)
        {
            return Ok(a.map(|a| a.cmp(big(&b))));
        }
        Ok(match (self.numeric(a)?, self.numeric(b)?) {
            (Numeric::Double(a), Numeric::Double(b)) => a.partial_cmp(&b),
            (Numeric::Big(a), Numeric::Big(b)) => Some(big(&a).cmp(big(&b))),
            (Numeric::Big(a), Numeric::Double(b)) => big(&a).compare_f64(b),
            (Numeric::Double(a), Numeric::Big(b)) => big(&b).compare_f64(a).map(Ordering::reverse),
        })
    }

    /// Reports whether two values are the same, where `NaN` is itself and both
    /// zeros are one.
    pub fn same_value_zero(a: Value, b: Value) -> bool {
        let is_nan = |value: Value| value.as_number().is_some_and(f64::is_nan);
        Self::strict_equals(a, b) || is_nan(a) && is_nan(b)
    }
}

/// Reads a big integer from text.
pub fn parse_big(text: &str) -> Option<Number> {
    let text = text.trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace() && c != '\u{85}');
    if text.is_empty() {
        return Some(Number::default());
    }
    if let Some(digits) = text.strip_prefix('-') {
        let digits = digits.as_bytes();
        let is_valid = !digits.is_empty();
        return Number::parse(digits, 10)
            .filter(|_| is_valid)
            .map(|number| number.negate());
    }
    let digits = text.strip_prefix('+');
    match digits {
        Some("") => None,
        Some(digits) => Number::parse(digits.as_bytes(), 10),
        None => Number::parse_literal(text),
    }
}

/// Applies an operator to two doubles.
fn double(code: Code, a: f64, b: f64) -> Value {
    let ints = || (number::to_int32(a), number::to_int32(b));
    match code {
        Code::Add => Value::number(a + b),
        Code::Sub => Value::number(a - b),
        Code::Mul => Value::number(a * b),
        Code::Div => Value::number(a / b),
        Code::Mod => Value::number(number::remainder(a, b)),
        Code::Exp => Value::number(number::power(a, b)),
        Code::BitAnd => Value::int(ints().0 & ints().1),
        Code::BitOr => Value::int(ints().0 | ints().1),
        Code::BitXor => Value::int(ints().0 ^ ints().1),
        Code::ShiftLeft => Value::int(ints().0.wrapping_shl(ints().1 as u32)),
        Code::ShiftRight => Value::int(ints().0.wrapping_shr(ints().1 as u32)),
        _ => Value::from((ints().0 as u32).wrapping_shr(ints().1 as u32)),
    }
}
