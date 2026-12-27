//! Values of the language in 64 bits.

use crate::object::{Obj, Object};
use crate::string::{JsStr, Str};
use crate::symbol::{Sym, Symbol};
use gc::{AnyGc, Gc, Marker, Trace};
use std::num::NonZeroU64;

/// Set in all numbers; an integer has all of these bits.
const NUMBER: u64 = 0xfffe << 48;
/// Added to the bits of a double, so that they do not look like a pointer.
const DOUBLE: u64 = 1 << 49;
/// Set in everything that is neither a number nor a pointer.
const OTHER: u64 = 2;

/// The first byte of each heap cell a value can point to.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[repr(u8)]
pub enum Kind {
    /// A string.
    String,
    /// A symbol or private name.
    Symbol,
    /// A big integer.
    BigInt,
    /// A getter with its setter, which programs never see.
    Accessor,
    /// An object without special behaviour. All kinds after it are objects too.
    Object,
    /// An array.
    Array,
    /// A function compiled from a script.
    Function,
    /// A function of the engine or its host.
    Native,
    /// A function made by `bind`.
    Bound,
    /// An object of the host that behaves like others.
    Platform,
    /// The `arguments` object that shares variables with its function.
    Arguments,
    /// An object around a string.
    StringObject,
    /// A typed array.
    TypedArray,
    /// A proxy.
    Proxy,
    /// The namespace of a module.
    Namespace,
    /// An object that stands for a global object.
    Outer,
    /// An object of the host with behaviour of its own.
    Host,
    /// A function that pretends to be `undefined`, like `document.all`.
    Masked,
}

/// A value. Pointers are stored as they are, so that the collector finds them
/// on the native stack.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Value(NonZeroU64);

/// The reason why there is no value: something was thrown and is kept in the
/// engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thrown;

/// The result of running a part of a program.
pub type Result<T = Value> = std::result::Result<T, Thrown>;

/// The type of a value as the language has it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Type {
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    Symbol,
    BigInt,
    Object,
}

impl Value {
    /// `undefined`
    pub const UNDEFINED: Value = Value::from_bits(0x0a);
    /// `null`
    pub const NULL: Value = Value::from_bits(0x02);
    /// `false`
    pub const FALSE: Value = Value::from_bits(0x06);
    /// `true`
    pub const TRUE: Value = Value::from_bits(0x07);
    /// No value: a hole in an array or a variable before its declaration.
    pub const EMPTY: Value = Value::from_bits(0x0e);
    /// The number 0.
    pub const ZERO: Value = Value::int(0);
    /// Not a number.
    pub const NAN: Value = Value::double(f64::NAN);

    /// Makes a value from bits, which must not be 0.
    const fn from_bits(bits: u64) -> Value {
        match NonZeroU64::new(bits) {
            Some(bits) => Value(bits),
            None => panic!("no value has these bits"),
        }
    }

    /// Makes a value from one of the constants whose bits fit into a byte.
    #[inline(always)]
    pub(crate) const fn small(bits: u8) -> Value {
        Value::from_bits(bits as u64)
    }

    /// Returns the bits.
    #[inline(always)]
    pub const fn bits(self) -> u64 {
        self.0.get()
    }

    /// Makes a value that stands for something not made yet by a number.
    #[inline(always)]
    pub const fn lazy(number: u32) -> Value {
        Value::from_bits((number as u64) << 8 | 0x12)
    }

    /// Returns the number given to [`Value::lazy`].
    #[inline(always)]
    pub fn as_lazy(self) -> Option<u32> {
        (self.bits() & 0xffff_0000_0000_00ff == 0x12).then_some((self.bits() >> 8) as u32)
    }

    /// Makes an integer.
    #[inline(always)]
    pub const fn int(value: i32) -> Value {
        unsafe { Value(NonZeroU64::new_unchecked(NUMBER | value as u32 as u64)) }
    }

    /// Makes a double, also if it is an integer.
    #[inline(always)]
    pub const fn double(value: f64) -> Value {
        let bits = if value.is_nan() {
            0x7ff8 << 48
        } else {
            value.to_bits()
        };
        unsafe { Value(NonZeroU64::new_unchecked(bits + DOUBLE)) }
    }

    /// Makes a number, as an integer if possible.
    #[inline(always)]
    pub fn number(value: f64) -> Value {
        let int = value as i32;
        if f64::from(int).to_bits() == value.to_bits() {
            Value::int(int)
        } else {
            Value::double(value)
        }
    }

    /// Makes `true` or `false`.
    #[inline(always)]
    pub const fn bool(value: bool) -> Value {
        unsafe { Value(NonZeroU64::new_unchecked(6 | value as u64)) }
    }

    /// Makes a value from a pointer to a string, symbol, big integer or object.
    #[inline(always)]
    pub fn cell<T>(cell: Gc<T>) -> Value {
        unsafe { Value(NonZeroU64::new_unchecked(cell.as_ptr() as u64)) }
    }

    /// Reports whether the value is an integer.
    #[inline(always)]
    pub fn is_int(self) -> bool {
        self.bits() >= NUMBER
    }

    /// Reports whether the value is a number.
    #[inline(always)]
    pub fn is_number(self) -> bool {
        self.bits() & NUMBER != 0
    }

    /// Reports whether the value is a double.
    #[inline(always)]
    pub fn is_double(self) -> bool {
        self.is_number() && !self.is_int()
    }

    /// Returns an integer.
    #[inline(always)]
    pub fn as_int(self) -> Option<i32> {
        self.is_int().then_some(self.bits() as i32)
    }

    /// Returns the low bits of a value known to be an integer.
    #[inline(always)]
    pub fn int_bits(self) -> i32 {
        self.bits() as i32
    }

    /// Returns a number.
    #[inline(always)]
    pub fn as_number(self) -> Option<f64> {
        if self.is_int() {
            Some(f64::from(self.int_bits()))
        } else if self.is_number() {
            Some(f64::from_bits(self.bits() - DOUBLE))
        } else {
            None
        }
    }

    /// Reports whether the value is `undefined`.
    #[inline(always)]
    pub fn is_undefined(self) -> bool {
        self == Value::UNDEFINED
    }

    /// Reports whether the value is `null`.
    #[inline(always)]
    pub fn is_null(self) -> bool {
        self == Value::NULL
    }

    /// Reports whether the value is `undefined` or `null`.
    #[inline(always)]
    pub fn is_nullish(self) -> bool {
        self.bits() & !8 == 2
    }

    /// Reports whether there is no value.
    #[inline(always)]
    pub fn is_empty(self) -> bool {
        self == Value::EMPTY
    }

    /// Returns the value, or `undefined` if there is none.
    #[inline(always)]
    pub fn or_undefined(self) -> Value {
        if self.is_empty() {
            Value::UNDEFINED
        } else {
            self
        }
    }

    /// Reports whether the value is `true` or `false`.
    #[inline(always)]
    pub fn is_bool(self) -> bool {
        self.bits() & !1 == 6
    }

    /// Returns `true` or `false`.
    #[inline(always)]
    pub fn as_bool(self) -> Option<bool> {
        self.is_bool().then_some(self == Value::TRUE)
    }

    /// Reports whether the value is a pointer.
    #[inline(always)]
    pub fn is_cell(self) -> bool {
        self.bits() & (NUMBER | OTHER) == 0
    }

    /// Returns the kind of cell the value points to.
    #[inline(always)]
    pub fn kind(self) -> Option<Kind> {
        self.is_cell()
            .then(|| unsafe { *(self.bits() as *const Kind) })
    }

    /// Returns the pointer as one to a `T`.
    ///
    /// # Safety
    ///
    /// The value must point to a `T`.
    #[inline(always)]
    pub unsafe fn cast<T>(self) -> Gc<T> {
        unsafe { Gc::from_ptr(self.bits() as *mut T) }
    }

    /// Returns the pointer without its type.
    #[inline(always)]
    pub fn as_cell(self) -> Option<AnyGc> {
        self.is_cell()
            .then(|| unsafe { AnyGc::from_ptr(self.bits() as *mut u8) })
    }

    /// Reports whether the value is a string.
    #[inline(always)]
    pub fn is_string(self) -> bool {
        self.kind() == Some(Kind::String)
    }

    /// Returns a string.
    #[inline(always)]
    pub fn as_string(self) -> Option<JsStr> {
        self.is_string().then(|| unsafe { self.cast::<Str>() })
    }

    /// Reports whether the value is a symbol.
    #[inline(always)]
    pub fn is_symbol(self) -> bool {
        self.kind() == Some(Kind::Symbol)
    }

    /// Returns a symbol.
    #[inline(always)]
    pub fn as_symbol(self) -> Option<Sym> {
        self.is_symbol().then(|| unsafe { self.cast::<Symbol>() })
    }

    /// Reports whether the value is a big integer.
    #[inline(always)]
    pub fn is_bigint(self) -> bool {
        self.kind() == Some(Kind::BigInt)
    }

    /// Reports whether the value is an object.
    #[inline(always)]
    pub fn is_object(self) -> bool {
        self.kind() >= Some(Kind::Object)
    }

    /// Returns an object.
    #[inline(always)]
    pub fn as_object(self) -> Option<Obj> {
        self.is_object().then(|| unsafe { self.cast::<Object>() })
    }

    /// Returns the type of the value.
    pub fn type_of(self) -> Type {
        match self.kind() {
            Some(Kind::String) => Type::String,
            Some(Kind::Symbol) => Type::Symbol,
            Some(Kind::BigInt) => Type::BigInt,
            Some(_) => Type::Object,
            None if self.is_number() => Type::Number,
            None if self.is_bool() => Type::Boolean,
            None if self.is_null() => Type::Null,
            None => Type::Undefined,
        }
    }
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.type_of() {
            Type::Undefined if self.is_empty() => f.write_str("empty"),
            Type::Undefined => f.write_str("undefined"),
            Type::Null => f.write_str("null"),
            Type::Boolean => write!(f, "{}", *self == Value::TRUE),
            Type::Number => write!(f, "{}", self.as_number().unwrap_or_default()),
            Type::String => write!(f, "{:?}", self.as_string().map(|text| text.to_string())),
            Type::Symbol => f.write_str("symbol"),
            Type::BigInt => f.write_str("bigint"),
            Type::Object => write!(f, "object {:#x}", self.bits()),
        }
    }
}

impl From<Obj> for Value {
    #[inline(always)]
    fn from(object: Obj) -> Value {
        Value::cell(object)
    }
}

impl From<JsStr> for Value {
    #[inline(always)]
    fn from(string: JsStr) -> Value {
        Value::cell(string)
    }
}

impl From<Sym> for Value {
    #[inline(always)]
    fn from(symbol: Sym) -> Value {
        Value::cell(symbol)
    }
}

impl From<bool> for Value {
    #[inline(always)]
    fn from(value: bool) -> Value {
        Value::bool(value)
    }
}

impl From<f64> for Value {
    #[inline(always)]
    fn from(value: f64) -> Value {
        Value::number(value)
    }
}

impl From<i32> for Value {
    #[inline(always)]
    fn from(value: i32) -> Value {
        Value::int(value)
    }
}

impl From<u32> for Value {
    #[inline(always)]
    fn from(value: u32) -> Value {
        Value::number(value.into())
    }
}

impl From<usize> for Value {
    #[inline(always)]
    fn from(value: usize) -> Value {
        Value::number(value as f64)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    /// Turns nothing into `undefined`.
    #[inline(always)]
    fn from(value: Option<T>) -> Value {
        value.map_or(Value::UNDEFINED, Into::into)
    }
}

unsafe impl Trace for Value {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        if let Some(cell) = self.as_cell() {
            marker.mark_any(cell);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Result, Type, Value};

    #[test]
    fn numbers_survive() {
        for number in [
            0.0,
            -0.0,
            1.5,
            -1.0,
            2_147_483_647.0,
            2_147_483_648.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
            f64::MAX,
        ] {
            let value = Value::number(number);
            assert_eq!(value.as_number().map(f64::to_bits), Some(number.to_bits()));
            assert_eq!(value.type_of(), Type::Number);
            assert!(!value.is_cell());
        }
        assert!(
            Value::number(f64::from_bits(u64::MAX))
                .as_number()
                .unwrap()
                .is_nan()
        );
        assert!(Value::number(-0.0).is_double());
        assert_eq!(Value::number(7.0).as_int(), Some(7));
    }

    #[test]
    fn other_values_are_told_apart() {
        assert!(Value::NULL.is_nullish() && Value::UNDEFINED.is_nullish());
        for value in [Value::TRUE, Value::FALSE, Value::EMPTY, Value::ZERO] {
            assert!(!value.is_nullish() && !value.is_cell());
        }
        assert_eq!(Value::lazy(77).as_lazy(), Some(77));
        assert_eq!(Value::UNDEFINED.as_lazy(), None);
        assert!(!Value::lazy(77).is_cell() && !Value::lazy(77).is_number());
        assert_eq!(size_of::<Result>(), 8);
    }
}
