//! `DisposableStack` and `AsyncDisposableStack`.

use super::promise::Reaction;
use crate::object::{Obj, Object};
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};
use gc::{Marker, Trace};
use std::cell::Cell;

/// The data of a stack.
struct StackData {
    /// Its resources, or empty once it was disposed of.
    list: Cell<Value>,
    /// Whether disposing of it takes time.
    is_async: bool,
}

unsafe impl Trace for StackData {
    fn trace(&self, marker: &mut Marker) {
        self.list.trace(marker);
    }
}

/// The state of disposing of an asynchronous stack.
struct Disposal {
    /// The resources left.
    list: Value,
    /// The error so far, or empty.
    error: Cell<Value>,
    /// The promise for the end.
    promise: Obj,
}

unsafe impl Trace for Disposal {
    fn trace(&self, marker: &mut Marker) {
        self.list.trace(marker);
        self.error.trace(marker);
        self.promise.trace(marker);
    }
}

/// Returns the name of a class of stacks.
const fn class(is_async: bool) -> &'static str {
    if is_async {
        "AsyncDisposableStack"
    } else {
        "DisposableStack"
    }
}

/// Returns the stack a method was called on.
fn this_stack(vm: &Vm, args: &Args, is_async: bool, method: &str) -> Result<Obj> {
    args.this
        .as_object()
        .filter(|object| {
            object
                .data::<StackData>()
                .is_some_and(|stack| stack.is_async == is_async)
        })
        .ok_or_else(|| vm.fail_receiver(class(is_async), method))
}

/// Returns the stack a method was called on if it was not disposed of yet.
fn open_stack(vm: &Vm, args: &Args, is_async: bool, method: &str) -> Result<Obj> {
    let object = this_stack(vm, args, is_async, method)?;
    let stack = unsafe { object.data_unchecked::<StackData>() };
    if stack.list.get().is_empty() {
        let message = format!("{} was already disposed", class(is_async));
        return Err(vm.fail(ErrorKind::Reference, &message));
    }
    Ok(object)
}

/// Makes a stack.
fn new_stack(vm: &Vm, proto: Obj, list: Value, is_async: bool) -> Obj {
    let data = StackData {
        list: Cell::new(list),
        is_async,
    };
    Object::with(vm, Kind::Object, vm.root_shape(Some(proto)), data)
}

/// Returns the prototype of stacks.
const fn proto_of(is_async: bool) -> Proto {
    if is_async {
        Proto::AsyncDisposableStack
    } else {
        Proto::DisposableStack
    }
}

/// `new DisposableStack()`
fn construct<const ASYNC: bool>(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new(class(ASYNC)));
    }
    let proto = vm.proto_for(args.new_target, proto_of(ASYNC))?;
    let list = vm.new_resources();
    Ok(new_stack(vm, proto, list, ASYNC).into())
}

/// `disposed`
fn disposed<const ASYNC: bool>(vm: &Vm, args: &Args) -> Result {
    let object = this_stack(vm, args, ASYNC, "disposed")?;
    let stack = unsafe { object.data_unchecked::<StackData>() };
    Ok(stack.list.get().is_empty().into())
}

/// `use`
fn use_<const ASYNC: bool>(vm: &Vm, args: &Args) -> Result {
    let object = open_stack(vm, args, ASYNC, "use")?;
    let stack = unsafe { object.data_unchecked::<StackData>() };
    vm.add_resource(stack.list.get(), args.get(0), ASYNC)?;
    Ok(args.get(0))
}

/// Calls the function given to `adopt` with its value.
fn call_adopted(vm: &Vm, args: &Args) -> Result {
    vm.call(args.capture(0), Value::UNDEFINED, &[args.capture(1)])
}

/// `adopt`
fn adopt<const ASYNC: bool>(vm: &Vm, args: &Args) -> Result {
    let object = open_stack(vm, args, ASYNC, "adopt")?;
    let stack = unsafe { object.data_unchecked::<StackData>() };
    let function = vm.to_function(args.get(1))?;
    let captures = vec![function, args.get(0)];
    let method = vm.new_native(vm.key(""), 0, call_adopted, captures);
    vm.add_disposer(stack.list.get(), method.into(), ASYNC);
    Ok(args.get(0))
}

/// `defer`
fn defer<const ASYNC: bool>(vm: &Vm, args: &Args) -> Result {
    let object = open_stack(vm, args, ASYNC, "defer")?;
    let stack = unsafe { object.data_unchecked::<StackData>() };
    let function = vm.to_function(args.get(0))?;
    vm.add_disposer(stack.list.get(), function, ASYNC);
    Ok(Value::UNDEFINED)
}

/// `move`
fn move_<const ASYNC: bool>(vm: &Vm, args: &Args) -> Result {
    let object = open_stack(vm, args, ASYNC, "move")?;
    let stack = unsafe { object.data_unchecked::<StackData>() };
    let list = stack.list.replace(Value::EMPTY);
    Ok(new_stack(vm, vm.proto(proto_of(ASYNC)), list, ASYNC).into())
}

/// `DisposableStack.prototype.dispose`
fn dispose(vm: &Vm, args: &Args) -> Result {
    let object = this_stack(vm, args, false, "dispose")?;
    let stack = unsafe { object.data_unchecked::<StackData>() };
    let list = stack.list.replace(Value::EMPTY);
    let mut error = Value::EMPTY;
    if !list.is_empty() {
        vm.dispose_next(list, &mut error);
    }
    if error.is_empty() {
        return Ok(Value::UNDEFINED);
    }
    Err(vm.throw(error))
}

/// `AsyncDisposableStack.prototype.disposeAsync`
fn dispose_async(vm: &Vm, args: &Args) -> Result {
    let promise = vm.new_promise();
    let object = match this_stack(vm, args, true, "disposeAsync") {
        Ok(object) => object,
        Err(_) => {
            let error = vm.take_exception();
            vm.reject_promise(promise, error);
            return Ok(promise.into());
        }
    };
    let stack = unsafe { object.data_unchecked::<StackData>() };
    let list = stack.list.replace(Value::EMPTY);
    if list.is_empty() {
        vm.resolve_promise(promise, Value::UNDEFINED);
        return Ok(promise.into());
    }
    let disposal = Disposal {
        list,
        error: Cell::new(Value::EMPTY),
        promise,
    };
    let disposal = Object::with(vm, Kind::Object, vm.bare_shape, disposal);
    go_on(vm, disposal);
    Ok(promise.into())
}

/// Disposes of resources until there is something to wait for.
fn go_on(vm: &Vm, object: Obj) {
    let disposal = unsafe { object.data_unchecked::<Disposal>() };
    let mut error = disposal.error.get();
    while let Some(value) = vm.dispose_next(disposal.list, &mut error) {
        disposal.error.set(error);
        match vm.promise_of(value) {
            Ok(waiting) => {
                let captures = vec![object.into()];
                let name = vm.key("");
                let next = vm.new_native(name, 1, after_success, captures.clone());
                let failed = vm.new_native(name, 1, after_failure, captures);
                let reaction = Reaction::Call {
                    fulfilled: next.into(),
                    rejected: failed.into(),
                    next: None,
                };
                return vm.add_reaction(waiting, reaction);
            }
            Err(_) => {
                let thrown = vm.take_exception();
                vm.suppress(&mut error, thrown);
            }
        }
    }
    if error.is_empty() {
        vm.resolve_promise(disposal.promise, Value::UNDEFINED);
    } else {
        vm.reject_promise(disposal.promise, error);
    }
}

/// Goes on after a resource was disposed of.
fn after_success(vm: &Vm, args: &Args) -> Result {
    if let Some(object) = args.capture(0).as_object() {
        go_on(vm, object);
    }
    Ok(Value::UNDEFINED)
}

/// Goes on after disposing of a resource failed.
fn after_failure(vm: &Vm, args: &Args) -> Result {
    if let Some(object) = args.capture(0).as_object() {
        let disposal = unsafe { object.data_unchecked::<Disposal>() };
        let mut error = disposal.error.get();
        vm.suppress(&mut error, args.get(0));
        disposal.error.set(error);
        go_on(vm, object);
    }
    Ok(Value::UNDEFINED)
}

/// Adds one of the classes.
fn install_class<const ASYNC: bool>(vm: &Vm) {
    let proto = vm.proto(proto_of(ASYNC));
    vm.add_constructor(class(ASYNC), 0, construct::<ASYNC>, proto);
    vm.add_methods(
        proto,
        &[
            ("adopt", 2, adopt::<ASYNC>),
            ("defer", 1, defer::<ASYNC>),
            ("move", 0, move_::<ASYNC>),
            ("use", 1, use_::<ASYNC>),
        ],
    );
    let key = vm.key("disposed");
    vm.add_getter(proto, key, "disposed", disposed::<ASYNC>);
    let keys = &vm.state.keys;
    let (name, symbol, function) = if ASYNC {
        ("disposeAsync", keys.async_dispose, dispose_async as _)
    } else {
        ("dispose", keys.dispose, dispose as crate::vm::NativeFn)
    };
    let method = vm.add_method(proto, vm.key(name), name, 0, function);
    let hidden = crate::shape::Attributes::HIDDEN;
    vm.put(proto, symbol, method.into(), hidden);
    vm.add_tag(proto, class(ASYNC));
}

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    install_class::<false>(vm);
    install_class::<true>(vm);
}
