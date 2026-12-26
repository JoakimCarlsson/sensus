//! The standard library.

mod iterator;

use crate::object::Obj;
use crate::shape::Attributes;
use crate::string::Chars;
use crate::symbol::Key;
use crate::value::Value;
use crate::vm::{NativeFn, Vm};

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
    iterator::install(vm);
}
