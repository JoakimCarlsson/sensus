//! What all programs of an engine share: common keys, symbols and the value
//! that was thrown last.

use super::Realm;
use super::stack::Stack;
use crate::string::{Chars, Str};
use crate::symbol::{Atoms, Key, Symbol, SymbolUse};
use crate::value::Value;
use gc::{Gc, Heap, Marker, Trace};
use std::cell::Cell;

/// Declares the keys the engine uses itself.
macro_rules! keys {
    ($($name:ident = $text:literal),*; $($symbol:ident = $description:literal),* $(,)?) => {
        /// Keys the engine uses itself.
        pub struct Keys {
            $(#[doc = concat!("`", $text, "`")] pub $name: Key,)*
            $(#[doc = concat!("`", $description, "`")] pub $symbol: Key,)*
        }

        impl Keys {
            /// Makes the keys.
            pub fn new(heap: &Heap, atoms: Gc<Atoms>) -> Keys {
                let symbol = |text: &str| {
                    let text = Str::from_text(heap, text);
                    Key::symbol(Symbol::new(heap, Some(text), SymbolUse::Plain))
                };
                Keys {
                    $($name: atoms.key_from_chars(heap, Chars::Latin1($text.as_bytes())),)*
                    $($symbol: symbol($description),)*
                }
            }
        }

        unsafe impl Trace for Keys {
            fn trace(&self, marker: &mut Marker) {
                $(self.$name.trace(marker);)*
                $(self.$symbol.trace(marker);)*
            }
        }
    };
}

keys! {
    length = "length",
    name = "name",
    prototype = "prototype",
    constructor = "constructor",
    message = "message",
    stack = "stack",
    cause = "cause",
    to_string = "toString",
    value_of = "valueOf",
    next = "next",
    done = "done",
    value = "value",
    return_ = "return",
    throw = "throw",
    callee = "callee",
    raw = "raw",
    index = "index",
    input = "input",
    get = "get",
    set = "set",
    writable = "writable",
    enumerable = "enumerable",
    configurable = "configurable",
    default = "default";
    iterator = "Symbol.iterator",
    async_iterator = "Symbol.asyncIterator",
    has_instance = "Symbol.hasInstance",
    to_primitive = "Symbol.toPrimitive",
    to_string_tag = "Symbol.toStringTag",
    species = "Symbol.species",
    unscopables = "Symbol.unscopables",
    is_concat_spreadable = "Symbol.isConcatSpreadable",
    match_ = "Symbol.match",
    match_all = "Symbol.matchAll",
    replace = "Symbol.replace",
    search = "Symbol.search",
    split = "Symbol.split",
    dispose = "Symbol.dispose",
    async_dispose = "Symbol.asyncDispose",
}

/// Values the engine holds on to while programs run.
pub struct State {
    /// Keys the engine uses itself.
    pub keys: Keys,
    /// What was thrown and not handled yet.
    pub exception: Cell<Value>,
    /// The realm of the running function.
    pub realm: Cell<Option<Gc<Realm>>>,
    /// The registers of running functions.
    pub stack: Stack,
}

unsafe impl Trace for State {
    fn trace(&self, marker: &mut Marker) {
        self.keys.trace(marker);
        self.exception.trace(marker);
        self.realm.trace(marker);
        self.stack.trace(marker);
    }
}
