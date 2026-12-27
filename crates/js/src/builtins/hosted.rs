//! Functions of the standard library that are written in the language itself.
//! They are compiled when they are called for the first time.

use crate::object::Obj;
use crate::shape::Attributes;
use crate::value::{Result, Value};
use crate::vm::{Args, Descriptor, ErrorKind, Proto, Vm};

/// Their source: a function that takes helpers and returns an object with all
/// of them.
const SOURCE: &[u8] = include_bytes!("hosted.js");

/// Calls a function: `apply(function, receiver, ...arguments)`.
fn apply(vm: &Vm, args: &Args) -> Result {
    let list = args.list.get(2..).unwrap_or_default();
    vm.call(args.get(0), args.get(1), list)
}

/// Reports whether a value can be used with `new`.
fn is_constructor(_: &Vm, args: &Args) -> Result {
    let object = args.get(0).as_object();
    Ok(object.is_some_and(|object| object.is_constructor()).into())
}

/// Defines a property: `define(object, key, value)`.
fn define(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let key = vm.to_key(args.get(1))?;
    let wanted = Descriptor::data(args.get(2), Attributes::ALL);
    vm.define_or_fail(object, key, wanted)?;
    Ok(Value::UNDEFINED)
}

/// Returns an array-like value as an object with its length.
fn sized(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let length = vm.length_of(object)?;
    Ok(vm.new_array(&[object.into(), length.into()]).into())
}

/// Returns an array without elements that has a length.
fn array_of(vm: &Vm, args: &Args) -> Result {
    let length = vm.to_number(args.get(0))?;
    vm.new_array_of(length).map(Value::from)
}

/// Throws a `TypeError` with a message.
fn fail(vm: &Vm, args: &Args) -> Result {
    let message = vm.to_str(args.get(0))?.to_string();
    Err(vm.fail(ErrorKind::Type, &message))
}

impl Vm {
    /// Returns a function of the library by its name.
    fn hosted(&self, name: &str) -> Result {
        let realm = self.realm();
        let key = self.key(name);
        if let Some(library) = realm.hosted.get() {
            return self.get(library, key);
        }
        let make = self.run_script(SOURCE, "native")?;
        let keys = &self.state.keys;
        let helper = |length: u32, function| -> Value {
            self.new_native(self.key(""), length, function, Vec::new())
                .into()
        };
        let helpers = [
            keys.async_iterator.to_value(&self.heap),
            keys.iterator.to_value(&self.heap),
            helper(2, apply),
            helper(1, is_constructor),
            helper(3, define),
            helper(1, sized),
            helper(1, array_of),
            helper(1, fail),
        ];
        let library = self.call(make, Value::UNDEFINED, &helpers)?;
        realm.hosted.set(library.as_object());
        let library: Obj = self.to_object(library)?;
        self.get(library, key)
    }
}

/// `Array.fromAsync`
fn from_async(vm: &Vm, args: &Args) -> Result {
    let function = vm.hosted("fromAsync")?;
    vm.call(function, args.this, args.list)
}

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    let array = vm.own_ordinary(vm.proto(Proto::Array), vm.state.keys.constructor);
    if let Some(array) = array.and_then(|own| own.value.as_object()) {
        vm.add_methods(array, &[("fromAsync", 1, from_async)]);
    }
}
