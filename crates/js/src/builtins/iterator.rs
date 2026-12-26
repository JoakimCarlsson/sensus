//! Generators and the iterators of arrays.

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Resume, Vm};
use gc::{Marker, Trace};
use std::cell::Cell;

/// What an iterator of an array returns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// The indexes.
    Keys,
    /// The elements.
    Values,
    /// Pairs of both.
    Entries,
}

/// The data of an iterator of an array.
pub struct ArrayIterator {
    /// The array, or nothing once the iterator is finished.
    array: Cell<Option<Obj>>,
    /// The next index.
    next: Cell<u32>,
    /// What it returns.
    part: Part,
}

unsafe impl Trace for ArrayIterator {
    fn trace(&self, marker: &mut Marker) {
        self.array.trace(marker);
    }
}

/// Makes an iterator of the array-like object `this`.
fn new_array_iterator(vm: &Vm, this: Value, part: Part) -> Result {
    let array = vm.to_object(this)?;
    let data = ArrayIterator {
        array: Cell::new(Some(array)),
        next: Cell::new(0),
        part,
    };
    let shape = vm.root_shape(Some(vm.proto(Proto::ArrayIterator)));
    Ok(Object::with(vm, Kind::Object, shape, data).into())
}

/// `Array.prototype.keys`
fn keys(vm: &Vm, args: &Args) -> Result {
    new_array_iterator(vm, args.this, Part::Keys)
}

/// `Array.prototype.values`
fn values(vm: &Vm, args: &Args) -> Result {
    new_array_iterator(vm, args.this, Part::Values)
}

/// `Array.prototype.entries`
fn entries(vm: &Vm, args: &Args) -> Result {
    new_array_iterator(vm, args.this, Part::Entries)
}

/// `next` of the iterators of arrays.
fn array_next(vm: &Vm, args: &Args) -> Result {
    let this = args.this.as_object();
    let Some(data) = this.as_ref().and_then(|this| this.data::<ArrayIterator>()) else {
        let message = "next was called on something that is no Array Iterator";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let Some(array) = data.array.get() else {
        return Ok(vm.new_iterator_result(Value::UNDEFINED, true).into());
    };
    let index = data.next.get();
    let length = vm.to_integer(vm.get(array, vm.state.keys.length)?)?;
    if f64::from(index) >= length {
        data.array.set(None);
        return Ok(vm.new_iterator_result(Value::UNDEFINED, true).into());
    }
    data.next.set(index + 1);
    let value = match data.part {
        Part::Keys => index.into(),
        Part::Values => vm.get(array, Key::index(index))?,
        Part::Entries => {
            let value = vm.get(array, Key::index(index))?;
            vm.new_array(&[index.into(), value]).into()
        }
    };
    Ok(vm.new_iterator_result(value, false).into())
}

/// `[Symbol.iterator]` of iterators, which are their own.
fn itself(_: &Vm, args: &Args) -> Result {
    Ok(args.this)
}

/// `next` of generators.
fn generator_next(vm: &Vm, args: &Args) -> Result {
    vm.resume(args.this, Resume::Next, args.get(0))
}

/// `return` of generators.
fn generator_return(vm: &Vm, args: &Args) -> Result {
    vm.resume(args.this, Resume::Return, args.get(0))
}

/// `throw` of generators.
fn generator_throw(vm: &Vm, args: &Args) -> Result {
    vm.resume(args.this, Resume::Throw, args.get(0))
}

/// Adds the methods.
pub(super) fn install(vm: &Vm) {
    let keys_of = &vm.state.keys;
    let iterator = vm.proto(Proto::Iterator);
    vm.add_method(iterator, keys_of.iterator, "[Symbol.iterator]", 0, itself);

    let array = vm.proto(Proto::Array);
    vm.add_methods(array, &[("entries", 0, entries), ("keys", 0, keys)]);
    let method = vm.add_method(array, vm.key("values"), "values", 0, values);
    vm.put(array, keys_of.iterator, method.into(), Attributes::HIDDEN);

    let tag = |object: Obj, name: &str| {
        let name = vm.text(name);
        vm.put(
            object,
            keys_of.to_string_tag,
            name,
            Attributes::CONFIGURABLE,
        );
    };
    let array_iterator = vm.proto(Proto::ArrayIterator);
    vm.add_methods(array_iterator, &[("next", 0, array_next)]);
    tag(array_iterator, "Array Iterator");

    let generator = vm.proto(Proto::Generator);
    vm.add_methods(
        generator,
        &[
            ("next", 1, generator_next),
            ("return", 1, generator_return),
            ("throw", 1, generator_throw),
        ],
    );
    tag(generator, "Generator");
}
