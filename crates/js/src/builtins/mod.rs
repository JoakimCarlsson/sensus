//! The standard library.

mod array;
pub(crate) mod bytes;
mod collection;
mod date;
mod dispose;
mod error;
mod function;
mod helper;
mod hosted;
pub(crate) mod inspect;
mod intl;
mod iterator;
mod json;
mod math;
mod object;
mod primitive;
pub(crate) mod promise;
pub(crate) mod regexp;
mod string;
pub(crate) mod temporal;
pub(crate) mod typed;

use crate::object::Accessor;
use crate::object::Obj;
use crate::shape::Attributes;
use crate::string::Chars;
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, NativeFn, Proto, Realm, Vm};
use gc::{Gc, Marker, Trace};
use std::cell::Cell;

/// A part of the library that is made once something of it is used.
struct Part {
    /// Makes it.
    install: fn(&Vm),
    /// The global variables it has.
    names: &'static [&'static str],
    /// The prototypes it fills.
    protos: &'static [Proto],
}

/// The parts of the library that wait.
const PARTS: [Part; 19] = [
    Part {
        install: object::install_reflect,
        names: &["Reflect"],
        protos: &[],
    },
    Part {
        install: error::install,
        names: &[
            "Error",
            "EvalError",
            "RangeError",
            "ReferenceError",
            "SyntaxError",
            "TypeError",
            "URIError",
            "AggregateError",
            "SuppressedError",
        ],
        protos: &[
            Proto::Error,
            Proto::EvalError,
            Proto::RangeError,
            Proto::ReferenceError,
            Proto::SyntaxError,
            Proto::TypeError,
            Proto::UriError,
            Proto::AggregateError,
            Proto::SuppressedError,
            Proto::CompileError,
            Proto::LinkError,
            Proto::RuntimeError,
        ],
    },
    Part {
        install: primitive::install_symbol,
        names: &["Symbol"],
        protos: &[Proto::Symbol],
    },
    Part {
        install: primitive::install_boolean,
        names: &["Boolean"],
        protos: &[Proto::Boolean],
    },
    Part {
        install: primitive::install_number,
        names: &["Number", "parseFloat", "parseInt", "isFinite", "isNaN"],
        protos: &[Proto::Number],
    },
    Part {
        install: primitive::install_bigint,
        names: &["BigInt"],
        protos: &[Proto::BigInt],
    },
    Part {
        install: primitive::install_uri,
        names: &[
            "decodeURI",
            "decodeURIComponent",
            "encodeURI",
            "encodeURIComponent",
            "escape",
            "unescape",
        ],
        protos: &[],
    },
    Part {
        install: string::install,
        names: &["String"],
        protos: &[Proto::String, Proto::StringIterator],
    },
    Part {
        install: promise::install,
        names: &["Promise"],
        protos: &[Proto::Promise],
    },
    Part {
        install: json::install,
        names: &["JSON"],
        protos: &[],
    },
    Part {
        install: helper::install,
        names: &["Iterator", "Proxy"],
        protos: &[
            Proto::Iterator,
            Proto::AsyncIterator,
            Proto::IteratorHelper,
            Proto::WrapForValidIterator,
        ],
    },
    Part {
        install: math::install,
        names: &["Math"],
        protos: &[],
    },
    Part {
        install: collection::install,
        names: &[
            "Map",
            "Set",
            "WeakMap",
            "WeakSet",
            "WeakRef",
            "FinalizationRegistry",
        ],
        protos: &[
            Proto::Map,
            Proto::Set,
            Proto::MapIterator,
            Proto::SetIterator,
            Proto::WeakMap,
            Proto::WeakSet,
            Proto::WeakRef,
            Proto::FinalizationRegistry,
        ],
    },
    Part {
        install: regexp::install,
        names: &["RegExp"],
        protos: &[Proto::RegExp, Proto::RegExpStringIterator],
    },
    Part {
        install: |vm| {
            typed::install(vm);
            bytes::install(vm);
        },
        names: &[
            "ArrayBuffer",
            "SharedArrayBuffer",
            "DataView",
            "Atomics",
            "Int8Array",
            "Uint8Array",
            "Uint8ClampedArray",
            "Int16Array",
            "Uint16Array",
            "Int32Array",
            "Uint32Array",
            "Float16Array",
            "Float32Array",
            "Float64Array",
            "BigInt64Array",
            "BigUint64Array",
        ],
        protos: &[
            Proto::ArrayBuffer,
            Proto::SharedArrayBuffer,
            Proto::DataView,
            Proto::TypedArray,
            Proto::Int8Array,
            Proto::Uint8Array,
            Proto::Uint8ClampedArray,
            Proto::Int16Array,
            Proto::Uint16Array,
            Proto::Int32Array,
            Proto::Uint32Array,
            Proto::Float16Array,
            Proto::Float32Array,
            Proto::Float64Array,
            Proto::BigInt64Array,
            Proto::BigUint64Array,
        ],
    },
    Part {
        install: date::install,
        names: &["Date"],
        protos: &[Proto::Date],
    },
    Part {
        install: dispose::install,
        names: &["DisposableStack", "AsyncDisposableStack"],
        protos: &[Proto::DisposableStack, Proto::AsyncDisposableStack],
    },
    Part {
        install: temporal::install,
        names: &["Temporal"],
        protos: &[
            Proto::Duration,
            Proto::Instant,
            Proto::PlainDate,
            Proto::PlainTime,
            Proto::PlainDateTime,
            Proto::PlainYearMonth,
            Proto::PlainMonthDay,
            Proto::ZonedDateTime,
        ],
    },
    Part {
        install: intl::install,
        names: &["Intl"],
        protos: &[
            Proto::Locale,
            Proto::NumberFormat,
            Proto::DateTimeFormat,
            Proto::DurationFormat,
            Proto::PluralRules,
            Proto::Collator,
            Proto::ListFormat,
            Proto::RelativeTimeFormat,
            Proto::DisplayNames,
            Proto::Segmenter,
            Proto::Segments,
            Proto::SegmentIterator,
        ],
    },
];
/// One bit for each of [`PARTS`].
pub(crate) const ALL_PARTS: u32 = u32::MAX >> (32 - PARTS.len());

/// The data of prototypes and plain global objects, whose properties may still
/// have to be made.
#[derive(Default)]
pub(crate) struct Waiting {
    /// The realm they belong to.
    pub realm: Cell<Option<Gc<Realm>>>,
}

unsafe impl Trace for Waiting {
    fn trace(&self, marker: &mut Marker) {
        self.realm.trace(marker);
    }
}

impl Vm {
    /// Makes a part of the library of a realm unless that was done.
    fn install_part(&self, realm: Gc<Realm>, at: usize) {
        let left = realm.waiting.get();
        if left & 1 << at == 0 {
            return;
        }
        realm.waiting.set(left & !(1 << at));
        let part = &PARTS[at];
        for proto in part.protos {
            realm.proto(*proto).set_lazy(false);
        }
        let before = self.state.realm.replace(Some(realm));
        self.heap.pause(|| (part.install)(self));
        realm.note_classes(self, part.protos);
        self.state.realm.set(before);
    }

    /// Makes the part of the library of a realm that has a global variable.
    /// Returns whether there was one that waited.
    pub fn install_named(&self, realm: Gc<Realm>, key: Key) -> bool {
        let Some(atom) = key.as_atom() else {
            return false;
        };
        let Chars::Latin1(name) = atom.chars() else {
            return false;
        };
        let mut parts = PARTS.iter();
        let at = parts.position(|part| part.names.iter().any(|known| known.as_bytes() == name));
        let at = at.filter(|at| realm.waiting.get() & 1 << at != 0);
        if let Some(at) = at {
            self.install_part(realm, at);
        }
        at.is_some()
    }

    /// Makes all of the library of a realm.
    pub fn install_all(&self, realm: Gc<Realm>) {
        for at in 0..PARTS.len() {
            self.install_part(realm, at);
        }
    }

    /// Makes what a prototype or plain global object has, of which a property
    /// is wanted, or everything.
    pub(crate) fn install_for(&self, object: Obj, realm: Gc<Realm>, key: Option<Key>) {
        if object == realm.global {
            match key {
                Some(key) => drop(self.install_named(realm, key)),
                None => self.install_all(realm),
            }
            return;
        }
        let is_there = |proto: &Proto| realm.proto(*proto) == object;
        if let Some(at) = PARTS
            .iter()
            .position(|part| part.protos.iter().any(is_there))
        {
            self.install_part(realm, at);
        }
    }

    /// Returns the key ASCII text stands for.
    pub fn key(&self, text: &str) -> Key {
        self.atoms
            .key_from_chars(&self.heap, Chars::Latin1(text.as_bytes()))
    }

    /// Adds native methods to an object: their name, number of parameters and
    /// what they do.
    pub fn add_methods(&self, object: Obj, methods: &[(&str, u32, NativeFn)]) {
        for (name, length, function) in methods {
            self.add_method(object, self.key(name), name, *length, *function);
        }
    }

    /// Adds a native method to an object under any key and returns it.
    pub fn add_method(
        &self,
        object: Obj,
        key: Key,
        name: &str,
        length: u32,
        function: NativeFn,
    ) -> Obj {
        let method = self.new_native(self.key(name), length, function, Vec::new());
        self.put(object, key, method.into(), Attributes::HIDDEN);
        method
    }

    /// Makes a constructor for objects with a prototype and adds it to the
    /// global object.
    pub fn add_constructor(&self, name: &str, length: u32, function: NativeFn, proto: Obj) -> Obj {
        let class = self.new_constructor(name, length, function, proto);
        let global = self.realm().global;
        self.put(global, self.key(name), class.into(), Attributes::HIDDEN);
        class
    }

    /// Makes a constructor for objects with a prototype.
    fn new_constructor(&self, name: &str, length: u32, function: NativeFn, proto: Obj) -> Obj {
        let constructor = self.new_native(self.key(name), length, function, Vec::new());
        constructor.set_callable(true);
        let keys = &self.state.keys;
        self.put(constructor, keys.prototype, proto.into(), Attributes::NONE);
        self.put(
            proto,
            keys.constructor,
            constructor.into(),
            Attributes::HIDDEN,
        );
        constructor
    }

    /// Adds a property whose value a native function returns.
    pub fn add_getter(&self, object: Obj, key: Key, name: &str, function: NativeFn) {
        let name = self.key(&format!("get {name}"));
        let getter = self.new_native(name, 0, function, Vec::new());
        let accessor = Accessor::new(self, getter.into(), Value::UNDEFINED);
        let attributes = Attributes::CONFIGURABLE.with(Attributes::ACCESSOR);
        object.add(self, key, Value::cell(accessor), attributes);
    }

    /// Adds a getter and a setter.
    pub fn add_accessor(&self, object: Obj, name: &str, getter: NativeFn, setter: NativeFn) {
        self.add_accessor_at(object, self.key(name), name, getter, setter);
    }

    /// Adds a getter and a setter under any key.
    pub fn add_accessor_at(
        &self,
        object: Obj,
        key: Key,
        name: &str,
        getter: NativeFn,
        setter: NativeFn,
    ) {
        let make = |prefix: &str, length: u32, function: NativeFn| -> Value {
            let name = self.key(&format!("{prefix} {name}"));
            self.new_native(name, length, function, Vec::new()).into()
        };
        let pair = Accessor::new(self, make("get", 0, getter), make("set", 1, setter));
        let attributes = Attributes::CONFIGURABLE.with(Attributes::ACCESSOR);
        object.add(self, key, Value::cell(pair), attributes);
    }

    /// Adds a global object that holds functions.
    pub fn add_namespace(&self, name: &str) -> Obj {
        let object = self.new_object();
        self.add_tag(object, name);
        let global = self.realm().global;
        self.put(global, self.key(name), object.into(), Attributes::HIDDEN);
        object
    }

    /// Sets `[Symbol.toStringTag]` of an object.
    pub fn add_tag(&self, object: Obj, name: &str) {
        let key = self.state.keys.to_string_tag;
        self.put(object, key, self.text(name), Attributes::CONFIGURABLE);
    }
}

/// A getter or method that returns the object it is called on.
fn itself(_: &Vm, args: &Args) -> Result {
    Ok(args.this)
}

/// Returns the name `Object.prototype.toString` shows for an object that says
/// nothing else.
fn class_name(object: Obj) -> &'static str {
    if object.kind() == Kind::StringObject {
        return "String";
    }
    if object.data::<date::DateData>().is_some() {
        return "Date";
    }
    if object.data::<regexp::RegExpData>().is_some() {
        return "RegExp";
    }
    if object.data::<error::ErrorData>().is_some() {
        return "Error";
    }
    if object.data::<crate::vm::IsArguments>().is_some() || object.kind() == Kind::Arguments {
        return "Arguments";
    }
    match object.data::<Value>() {
        Some(value) if value.is_bool() => "Boolean",
        Some(value) if value.is_number() => "Number",
        _ => "Object",
    }
}

/// Fills the current realm.
pub(crate) fn install(vm: &Vm) {
    let global = vm.realm().global;
    let constants = [
        ("NaN", Value::NAN),
        ("Infinity", Value::double(f64::INFINITY)),
        ("undefined", Value::UNDEFINED),
    ];
    for (name, value) in constants {
        vm.put(global, vm.key(name), value, Attributes::NONE);
    }
    let key = vm.key("globalThis");
    vm.put(global, key, global.into(), Attributes::HIDDEN);
    let install: [fn(&Vm); 5] = [
        object::install,
        function::install,
        array::install,
        iterator::install,
        hosted::install,
    ];
    install.iter().for_each(|install| install(vm));
    let part = vm.own_ordinary(vm.proto(Proto::Array), vm.state.keys.to_string);
    let text = part.map_or(Value::UNDEFINED, |own| own.value);
    vm.realm().array_text.set(text);
    for part in &PARTS {
        for proto in part.protos {
            vm.proto(*proto).set_lazy(true);
        }
    }
    vm.add_methods(global, &[("eval", 1, crate::vm::global_eval)]);
    vm.realm().eval.set(
        vm.own_ordinary(global, vm.key("eval"))
            .map_or(Value::EMPTY, |own| own.value),
    );
}
