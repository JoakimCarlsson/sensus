//! What all programs of an engine share: common keys, symbols and the value
//! that was thrown last.

use super::finds::Finds;
use super::quick::Quick;
use super::stack::Stack;
use super::{ErrorKind, Load, Place, Realm};
use crate::builtins::promise::Job;
use crate::builtins::regexp::LastMatch;
use crate::object::Obj;
use crate::string::{Chars, Str};
use crate::symbol::{Atoms, Key, Sym, Symbol, SymbolUse};
use crate::value::Value;
use crate::wait::AsyncWait;
use dom::FastMap;
use gc::{Gc, Heap, Marker, Trace};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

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
    then = "then",
    to_json = "toJSON",
    exec = "exec",
    last_index = "lastIndex",
    groups = "groups",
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

/// An error that the engine or the platform made itself.
#[derive(Clone, Copy)]
pub struct Failure {
    /// The error.
    pub error: Obj,
    /// Its kind, unless it is one of the platform.
    pub kind: Option<ErrorKind>,
    /// How many functions ran.
    pub(super) depth: usize,
}

/// Values the engine holds on to while programs run.
pub struct State {
    /// Keys the engine uses itself.
    pub keys: Keys,
    /// What was thrown and not handled yet.
    pub exception: Cell<Value>,
    /// The last thing that is no error a function threw and did not handle, with
    /// the place.
    pub(crate) origin: Cell<Option<(Value, Place)>>,
    /// The last error that no program made.
    pub(super) failure: Cell<Option<Failure>>,
    /// The realm of the running function.
    pub realm: Cell<Option<Gc<Realm>>>,
    /// The registers of running functions.
    pub stack: Stack,
    /// What is to be done after the running program.
    pub jobs: RefCell<VecDeque<Job>>,
    /// Promises rejected before anybody looked at their error. The host decides
    /// what to do with those still not handled after the jobs ran.
    pub rejections: RefCell<Vec<(Obj, Gc<Realm>)>>,
    /// Errors of jobs that nothing else reports.
    pub errors: RefCell<Vec<Value>>,
    /// The symbols made by `Symbol.for`.
    pub symbols: RefCell<FastMap<Key, Sym>>,
    /// What stands for big integers as keys of maps, by their text.
    pub big_keys: RefCell<FastMap<String, Value>>,
    /// Arrays that are being joined.
    pub joining: RefCell<Vec<Obj>>,
    /// Values that must not vanish before the running task ends.
    pub kept: RefCell<Vec<Value>>,
    /// Registries that wait for objects to vanish.
    pub registries: RefCell<Vec<Obj>>,
    /// The last match of a regular expression.
    pub last_match: RefCell<Option<LastMatch>>,
    /// What a program set `RegExp.input` to.
    pub last_input: Cell<Value>,
    /// Promises of `Atomics.waitAsync`.
    pub waits: RefCell<Vec<AsyncWait>>,
    /// What the host loads modules for, by ticket.
    pub loads: RefCell<FastMap<u32, Load>>,
    /// What property accesses found lately.
    pub(super) finds: Finds,
    /// What short ways need.
    pub(super) quick: Quick,
}

unsafe impl Trace for State {
    fn trace(&self, marker: &mut Marker) {
        self.finds.clear();
        self.quick.trace(marker);
        self.keys.trace(marker);
        self.exception.trace(marker);
        if let Some((value, place)) = self.origin.get() {
            value.trace(marker);
            place.trace(marker);
        }
        self.failure.get().map(|own| own.error).trace(marker);
        self.realm.trace(marker);
        self.stack.trace(marker);
        self.jobs.borrow().iter().for_each(|job| job.trace(marker));
        for (promise, realm) in self.rejections.borrow().iter() {
            promise.trace(marker);
            realm.trace(marker);
        }
        self.errors.borrow().trace(marker);
        for (key, symbol) in &*self.symbols.borrow() {
            key.trace(marker);
            symbol.trace(marker);
        }
        self.big_keys
            .borrow()
            .values()
            .for_each(|key| key.trace(marker));
        self.joining.borrow().trace(marker);
        self.kept.borrow().trace(marker);
        self.registries.borrow().trace(marker);
        self.last_match.borrow().trace(marker);
        self.last_input.trace(marker);
        self.loads
            .borrow()
            .values()
            .for_each(|load| load.trace(marker));
        for wait in &*self.waits.borrow() {
            wait.promise.trace(marker);
        }
    }
}
