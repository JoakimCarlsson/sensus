//! What the engine provides for modules that ask for it: functions for strings
//! of the language and constant strings.

use crate::module::{External, Options};
use crate::run::{Failure, Trap};
use crate::store::{Composite, value_of};
use crate::types::{Definition, Field, Heap, Ref, Shape, Storage, TypeRef, Val, define};
use js::string::{Builder, JsStr, Str};
use js::value::Value;
use js::vm::Vm;

/// Something the engine provides.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Builtin {
    /// A variable whose value is its name.
    Constant,
    Cast,
    Test,
    FromCharCodeArray,
    IntoCharCodeArray,
    FromCharCode,
    FromCodePoint,
    CharCodeAt,
    CodePointAt,
    Length,
    Concat,
    Substring,
    Equals,
    Compare,
}

/// The functions by name.
const FUNCTIONS: [(&str, Builtin); 13] = [
    ("cast", Builtin::Cast),
    ("test", Builtin::Test),
    ("fromCharCodeArray", Builtin::FromCharCodeArray),
    ("intoCharCodeArray", Builtin::IntoCharCodeArray),
    ("fromCharCode", Builtin::FromCharCode),
    ("fromCodePoint", Builtin::FromCodePoint),
    ("charCodeAt", Builtin::CharCodeAt),
    ("codePointAt", Builtin::CodePointAt),
    ("length", Builtin::Length),
    ("concat", Builtin::Concat),
    ("substring", Builtin::Substring),
    ("equals", Builtin::Equals),
    ("compare", Builtin::Compare),
];

/// A reference to a string that may be missing.
const STRING: Val = Val::Ref(Ref::EXTERN);
/// A reference to a string that is there.
const FULL: Val = Val::Ref(Ref::full(Heap::Extern));

/// Finds what the engine provides for an import.
///
/// # Errors
///
/// Fails when it does not fit what the module wants.
pub fn find(
    options: &Options,
    module: &str,
    name: &str,
    kind: &External,
) -> Result<Option<Builtin>, &'static str> {
    if options.constants.as_deref() == Some(module) {
        return match kind {
            External::Global(own) if !own.mutable && FULL.is(own.val) => {
                Ok(Some(Builtin::Constant))
            }
            _ => Err("must be an immutable global of a string"),
        };
    }
    if !options.strings || module != "wasm:js-string" {
        return Ok(None);
    }
    let Some((_, own)) = FUNCTIONS.iter().find(|(known, _)| *known == name) else {
        return Ok(None);
    };
    match kind {
        External::Func(wanted) if own.ty().is(*wanted) => Ok(Some(*own)),
        _ => Err("does not have the type of the builtin function"),
    }
}

/// Returns the type of arrays of characters.
fn characters() -> Val {
    let own = Definition {
        is_final: true,
        parent: None,
        shape: Shape::Array(Field {
            storage: Storage::I16,
            mutable: true,
        }),
    };
    let types = define(vec![own]).expect("a type without parent fits");
    Val::Ref(Ref::null(Heap::Type(types[0])))
}

/// Returns a string, or fails like a cast that is not possible.
fn string(bits: u64) -> Result<JsStr, Failure> {
    let string = (bits != 0).then(|| value_of(bits).as_string()).flatten();
    string.ok_or(Failure::Trap(Trap::Cast))
}

/// Returns an array and its characters.
fn array<'g>(bits: u64) -> Result<(&'g Composite, *mut u16), Failure> {
    if bits == 0 {
        return Err(Failure::Trap(Trap::Null));
    }
    let array = unsafe { &*(bits as *const Composite) };
    Ok((array, array.fields().cast()))
}

impl Builtin {
    /// Returns the type of a function.
    pub(crate) fn ty(self) -> TypeRef {
        const I32: Val = Val::I32;
        let own = |params: &[Val], result| crate::types::define_func(params, &[result]);
        match self {
            Builtin::Cast => own(&[STRING], FULL),
            Builtin::Test | Builtin::Length | Builtin::Constant => own(&[STRING], I32),
            Builtin::FromCharCodeArray => own(&[characters(), I32, I32], FULL),
            Builtin::IntoCharCodeArray => own(&[STRING, characters(), I32], I32),
            Builtin::FromCharCode | Builtin::FromCodePoint => own(&[I32], FULL),
            Builtin::CharCodeAt | Builtin::CodePointAt => own(&[STRING, I32], I32),
            Builtin::Concat => own(&[STRING, STRING], FULL),
            Builtin::Substring => own(&[STRING, I32, I32], FULL),
            Builtin::Equals | Builtin::Compare => own(&[STRING, STRING], I32),
        }
    }

    /// Calls a function.
    ///
    /// # Errors
    ///
    /// Fails when an argument is not what the function needs.
    ///
    /// # Safety
    ///
    /// The arguments must be in the slots, where the result goes too.
    pub(crate) unsafe fn call(self, vm: &Vm, slots: *mut u64) -> Result<(), Failure> {
        let [a, b, c] = [0, 1, 2].map(|at| unsafe { slots.add(at).read() });
        let text = |string: JsStr| Value::from(string).bits();
        let outside = Err(Failure::Trap(Trap::ArrayBounds));
        let result = match self {
            Builtin::Constant => a,
            Builtin::Cast => string(a).map(|_| a)?,
            Builtin::Test => string(a).is_ok().into(),
            Builtin::FromCharCodeArray => {
                let (array, units) = array(a)?;
                if b > c || c > array.length.into() {
                    return outside;
                }
                let units = unsafe { units.add(b as usize) };
                let units = unsafe { std::slice::from_raw_parts(units, (c - b) as usize) };
                text(Str::wide(&vm.heap, units))
            }
            Builtin::IntoCharCodeArray => {
                let string = string(a)?;
                let (array, units) = array(b)?;
                if c + string.len() as u64 > array.length.into() {
                    return outside;
                }
                for (at, unit) in string.chars().units().enumerate() {
                    unsafe { units.add(c as usize + at).write(unit) };
                }
                string.len() as u64
            }
            Builtin::FromCharCode => text(Str::wide(&vm.heap, &[a as u16])),
            Builtin::FromCodePoint => {
                if a > 0x10_ffff {
                    return Err(Failure::Trap(Trap::CodePoint));
                }
                let mut builder = Builder::with_capacity(2);
                builder.push_code_point(a as u32);
                text(builder.build(&vm.heap))
            }
            Builtin::CharCodeAt | Builtin::CodePointAt => {
                let string = string(a)?;
                if b >= string.len() as u64 {
                    return Err(Failure::Trap(Trap::StringBounds));
                }
                let chars = string.chars();
                if self == Builtin::CharCodeAt {
                    chars.at(b as usize).into()
                } else {
                    chars.code_point(b as usize).0.into()
                }
            }
            Builtin::Length => string(a)?.len() as u64,
            Builtin::Concat => {
                let joined = vm.concat(string(a)?, string(b)?);
                text(joined.map_err(|_| Failure::Thrown)?)
            }
            Builtin::Substring => {
                let string = string(a)?;
                let end = c.min(string.len() as u64);
                let start = b.min(end);
                text(Str::substring(
                    &vm.heap,
                    string,
                    start as usize,
                    end as usize,
                ))
            }
            Builtin::Equals => {
                let read = |bits| (bits != 0).then(|| string(bits)).transpose();
                match (read(a)?, read(b)?) {
                    (Some(left), Some(right)) => left.equals(&right).into(),
                    (left, right) => (left.is_none() && right.is_none()).into(),
                }
            }
            Builtin::Compare => {
                let order = string(a)?.chars().compare(string(b)?.chars());
                (order as i32 as u32).into()
            }
        };
        unsafe { slots.write(result) };
        Ok(())
    }
}
