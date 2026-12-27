//! The standard library.

mod array;
pub(crate) mod bytes;
mod collate;
mod collection;
mod date;
mod dispose;
mod error;
mod function;
mod helper;
mod hosted;
pub(crate) mod inspect;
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
use crate::vm::{Args, NativeFn, Vm};

impl Vm {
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
    let install: [fn(&Vm); 19] = [
        object::install,
        function::install,
        error::install,
        primitive::install,
        math::install,
        array::install,
        iterator::install,
        collection::install,
        promise::install,
        regexp::install,
        string::install,
        json::install,
        typed::install,
        helper::install,
        date::install,
        dispose::install,
        bytes::install,
        hosted::install,
        temporal::install,
    ];
    install.iter().for_each(|install| install(vm));
    vm.add_methods(global, &[("eval", 1, crate::vm::global_eval)]);
    vm.realm().eval.set(
        vm.own_ordinary(global, vm.key("eval"))
            .map_or(Value::EMPTY, |own| own.value),
    );
}
