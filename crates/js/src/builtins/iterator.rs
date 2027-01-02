//! Generators and the iterators of arrays.

use super::itself;
use crate::buffer::ViewData;
use crate::builtins::promise::{Capability, Reaction};
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Resume, Vm, add_step};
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
pub(super) fn new_array_iterator(vm: &Vm, this: Value, part: Part) -> Result {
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

/// Returns the next value of an iterator of an array, or nothing at the end.
fn array_step(vm: &Vm, this: Value) -> Result<Option<Value>> {
    let this = this.as_object();
    let Some(data) = this.as_ref().and_then(|this| this.data::<ArrayIterator>()) else {
        let message = "next was called on something that is no Array Iterator";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let Some(array) = data.array.get() else {
        return Ok(None);
    };
    let index = data.next.get();
    let length = if array.kind() == Kind::TypedArray {
        let view = unsafe { array.data_unchecked::<ViewData>() };
        let Some(length) = view.count() else {
            let message = "Cannot iterate over a typed array whose buffer is detached";
            return Err(vm.fail(ErrorKind::Type, message));
        };
        length as f64
    } else {
        vm.length_of(array)?
    };
    if f64::from(index) >= length {
        data.array.set(None);
        return Ok(None);
    }
    data.next.set(index + 1);
    let value = match data.part {
        Part::Keys => index.into(),
        Part::Values => match array.dense().get(index as usize) {
            Some(value) if array.kind() == Kind::Array && !value.is_empty() => *value,
            _ => vm.get(array, Key::index(index))?,
        },
        Part::Entries => {
            let value = vm.get(array, Key::index(index))?;
            vm.new_array(&[index.into(), value]).into()
        }
    };
    Ok(Some(value))
}

/// Makes the result of a method `next` of what the iterator returned.
pub(super) fn show_step(vm: &Vm, stepped: Option<Value>) -> Value {
    let value = stepped.unwrap_or(Value::UNDEFINED);
    vm.new_iterator_result(value, stepped.is_none()).into()
}

/// `next` of the iterators of arrays.
fn array_next(vm: &Vm, args: &Args) -> Result {
    array_step(vm, args.this).map(|stepped| show_step(vm, stepped))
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

/// `next` of async generators.
fn async_next(vm: &Vm, args: &Args) -> Result {
    Ok(vm.request(args.this, Resume::Next, args.get(0)).into())
}

/// `return` of async generators.
fn async_return(vm: &Vm, args: &Args) -> Result {
    Ok(vm.request(args.this, Resume::Return, args.get(0)).into())
}

/// `throw` of async generators.
fn async_throw(vm: &Vm, args: &Args) -> Result {
    Ok(vm.request(args.this, Resume::Throw, args.get(0)).into())
}

/// Makes the result of a wrapped iterator once its value is there. The capture
/// is whether the iterator is finished.
fn wrapped_result(vm: &Vm, args: &Args) -> Result {
    let is_done = args.capture(0) == Value::TRUE;
    Ok(vm.new_iterator_result(args.get(0), is_done).into())
}

/// Closes a wrapped iterator, which is the capture, because its value was a
/// rejected promise.
fn wrapped_failure(vm: &Vm, args: &Args) -> Result {
    let thrown = vm.throw(args.get(0));
    vm.close_iterator(args.capture(0), true)?;
    Err(thrown)
}

/// Waits for the value in the result of a wrapped iterator.
fn unwrap_result(
    vm: &Vm,
    iterator: Value,
    result: Value,
    closes: bool,
    next: Capability,
) -> Result<()> {
    let result = vm.iterator_result(result)?;
    let is_done = Vm::to_bool(vm.get(result, vm.state.keys.done)?);
    let value = vm.get(result, vm.state.keys.value)?;
    let closes = closes && !is_done;
    let promise = vm.promise_of(value);
    if promise.is_err() && closes {
        vm.close_iterator(iterator, true)?;
    }
    let promise = promise?;
    let name = vm.key("");
    let fulfilled = vm.new_native(name, 1, wrapped_result, vec![is_done.into()]);
    let mut rejected = Value::UNDEFINED;
    if closes {
        let failure = vm.new_native(name, 1, wrapped_failure, vec![iterator]);
        rejected = failure.into();
    }
    let reaction = Reaction::Call {
        fulfilled: fulfilled.into(),
        rejected,
        next: Some(next),
    };
    vm.add_reaction(promise, reaction);
    Ok(())
}

/// Calls a method of a wrapped iterator.
fn call_wrapped(vm: &Vm, args: &Args, how: Resume, next: Capability) -> Result<()> {
    let this = args.this.as_object();
    let inner = this.as_ref().and_then(|this| this.data::<(Value, Value)>());
    let Some((iterator, method)) = inner.copied() else {
        return Err(vm.fail(ErrorKind::Type, "The value is not a wrapped iterator"));
    };
    let list = &args.list[..args.list.len().min(1)];
    let keys = &vm.state.keys;
    let method = match how {
        Resume::Next => Some(method),
        Resume::Return => vm.get_method(iterator, keys.return_)?,
        Resume::Throw => vm.get_method(iterator, keys.throw)?,
    };
    if let Some(method) = method {
        let result = vm.call(method, iterator, list)?;
        return unwrap_result(vm, iterator, result, how != Resume::Return, next);
    }
    if how == Resume::Throw {
        vm.close_iterator(iterator, false)?;
        let message = "The iterator does not provide a 'throw' method";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let result = vm.new_iterator_result(args.get(0), true);
    vm.call(next.resolve, Value::UNDEFINED, &[result.into()])
        .map(drop)
}

/// Calls a method of a wrapped iterator and returns a promise for its result.
fn wrapped(vm: &Vm, args: &Args, how: Resume) -> Result {
    let next = vm.own_capability();
    if call_wrapped(vm, args, how, next).is_err() {
        let error = vm.take_exception();
        vm.call(next.reject, Value::UNDEFINED, &[error])?;
    }
    Ok(next.promise)
}

/// `next` of wrapped iterators.
fn wrapped_next(vm: &Vm, args: &Args) -> Result {
    wrapped(vm, args, Resume::Next)
}

/// `return` of wrapped iterators.
fn wrapped_return(vm: &Vm, args: &Args) -> Result {
    wrapped(vm, args, Resume::Return)
}

/// `throw` of wrapped iterators.
fn wrapped_throw(vm: &Vm, args: &Args) -> Result {
    wrapped(vm, args, Resume::Throw)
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

    let array_iterator = vm.proto(Proto::ArrayIterator);
    let next = vm.add_method(array_iterator, keys_of.next, "next", 0, array_next);
    add_step(next, array_step);
    vm.realm().array_steps.set((method.into(), next.into()));
    vm.add_tag(array_iterator, "Array Iterator");

    let generator = vm.proto(Proto::Generator);
    vm.add_methods(
        generator,
        &[
            ("next", 1, generator_next),
            ("return", 1, generator_return),
            ("throw", 1, generator_throw),
        ],
    );
    vm.add_tag(generator, "Generator");

    let async_iterator = vm.proto(Proto::AsyncIterator);
    let name = "[Symbol.asyncIterator]";
    vm.add_method(async_iterator, keys_of.async_iterator, name, 0, itself);
    let generator = vm.proto(Proto::AsyncGenerator);
    vm.add_methods(
        generator,
        &[
            ("next", 1, async_next),
            ("return", 1, async_return),
            ("throw", 1, async_throw),
        ],
    );
    vm.add_tag(generator, "AsyncGenerator");
    vm.add_methods(
        vm.proto(Proto::AsyncFromSyncIterator),
        &[
            ("next", 1, wrapped_next),
            ("return", 1, wrapped_return),
            ("throw", 1, wrapped_throw),
        ],
    );
}
