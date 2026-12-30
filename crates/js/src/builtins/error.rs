//! Errors.

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, Descriptor, ErrorKind, NativeFn, Place, Proto, Vm};
use std::cell::{Cell, RefCell};

/// The data of an error.
#[derive(Default)]
pub struct ErrorData {
    /// The first line of its stack.
    title: RefCell<String>,
    /// The functions that ran when it was made.
    frames: RefCell<Vec<Place>>,
    /// Whether a program deleted the stack.
    is_bare: Cell<bool>,
}

impl ErrorData {
    /// Returns the functions that ran when it was made, the innermost first.
    pub fn places(&self) -> Vec<Place> {
        self.frames.borrow().clone()
    }
}

unsafe impl gc::Trace for ErrorData {
    fn trace(&self, marker: &mut gc::Marker) {
        self.frames
            .borrow()
            .iter()
            .for_each(|place| place.trace(marker));
    }
}

/// Returns the stack of an error as text.
fn read_stack(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.this.as_object() else {
        let message = "Error.prototype.stack was read from something that is no object";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let is_read = vm.asked_key() == Some(vm.state.keys.stack);
    let stack = vm
        .stack_of(object)
        .or_else(|| vm.text_of_stack(object).filter(|_| !is_read));
    Ok(stack.map_or(Value::UNDEFINED, |stack| vm.text(&stack)))
}

/// Gives an object a stack of its own.
fn write_stack(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.this.as_object() else {
        let message = "Error.prototype.stack was set on something that is no object";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    if !args.get(0).is_string() {
        return Err(vm.fail(ErrorKind::Type, "The stack must be a string"));
    }
    if let Some(data) = object.data::<ErrorData>() {
        data.is_bare.set(false);
    }
    vm.set_beside_proto(object, Proto::Error, vm.state.keys.stack, args.get(0))
}

impl Vm {
    /// Sets a property as if the object did not inherit it from a prototype,
    /// which itself cannot be changed.
    pub(super) fn set_beside_proto(
        &self,
        object: Obj,
        proto: Proto,
        key: Key,
        value: Value,
    ) -> Result {
        if object == self.proto(proto) {
            let message = format!("Cannot assign to '{}' of this prototype", key.display());
            return Err(self.fail(ErrorKind::Type, &message));
        }
        if self.own_property(object, key)?.is_none() {
            let wanted = Descriptor::data(value, Attributes::ALL);
            self.define_or_fail(object, key, wanted)?;
        } else {
            self.set_value(object.into(), key, value, true)?;
        }
        Ok(Value::UNDEFINED)
    }

    /// Makes an error object without properties.
    pub fn new_error_object(&self, proto: Obj) -> Obj {
        let shape = self.root_shape(Some(proto));
        Object::with(self, Kind::Object, shape, ErrorData::default())
    }

    /// Notes the running functions and the first line of the stack.
    pub fn add_stack(&self, error: Obj, title: &str) {
        if let Some(data) = error.data::<ErrorData>() {
            title.clone_into(&mut data.title.borrow_mut());
            *data.frames.borrow_mut() = self.places();
        }
    }

    /// Returns the stack of an error as text, if the object is one.
    pub fn stack_of(&self, error: Obj) -> Option<String> {
        let is_bare = |data: &ErrorData| data.is_bare.get();
        if error.data::<ErrorData>().is_none_or(is_bare) {
            return None;
        }
        self.text_of_stack(error)
    }

    /// Returns the stack of an error as text, also if a program deleted it.
    fn text_of_stack(&self, error: Obj) -> Option<String> {
        let data = error.data::<ErrorData>()?;
        let trace = Place::list(self, &data.frames.borrow());
        Some(format!("{}{trace}", data.title.borrow()))
    }

    /// Forgets the stack of an error, as deleting it does.
    pub fn drop_stack(error: Obj) {
        if let Some(data) = error.data::<ErrorData>() {
            data.is_bare.set(true);
        }
    }

    /// Gives an error the stack of another one.
    pub fn set_stack(error: Obj, stack: &str) {
        if let Some(data) = error.data::<ErrorData>() {
            stack.clone_into(&mut data.title.borrow_mut());
            data.frames.borrow_mut().clear();
        }
    }

    /// Returns the name and message of an error for the first line of its stack.
    fn error_title(&self, error: Obj) -> String {
        let read = |key| {
            let pending = self.state.exception.get();
            let value = self.get(error, key);
            self.state.exception.set(pending);
            let value = value.ok().filter(|value| value.is_string());
            value.map_or_else(String::new, |value| self.show(value))
        };
        let (name, message) = (read(self.state.keys.name), read(self.state.keys.message));
        if message.is_empty() {
            return name;
        }
        format!("{name}: {message}")
    }

    /// Adds `cause` if the options have one.
    fn add_cause(&self, error: Obj, options: Value) -> Result<()> {
        let key = self.state.keys.cause;
        if let Some(options) = options.as_object()
            && self.has_property(options, key)?
        {
            let cause = self.get(options, key)?;
            self.put(error, key, cause, Attributes::HIDDEN);
        }
        Ok(())
    }
}

/// Makes an error for a constructor whose message is argument `at`.
fn new_error(vm: &Vm, args: &Args, proto: Proto, at: usize) -> Result<Obj> {
    let target = if args.new_target.is_undefined() {
        args.callee.into()
    } else {
        args.new_target
    };
    let error = vm.new_error_object(vm.proto_for(target, proto)?);
    let message = args.get(at);
    if !message.is_undefined() {
        let message = vm.to_str(message)?;
        let key = vm.state.keys.message;
        vm.put(error, key, message.into(), Attributes::HIDDEN);
    }
    vm.add_cause(error, args.get(at + 1))?;
    Ok(error)
}

/// Finishes an error.
fn finish(vm: &Vm, error: Obj) -> Result {
    let title = vm.error_title(error);
    vm.add_stack(error, &title);
    Ok(error.into())
}

/// `new Error()`
fn plain(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::Error, 0)?)
}

/// `new EvalError()`
fn eval(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::EvalError, 0)?)
}

/// `new RangeError()`
fn range(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::RangeError, 0)?)
}

/// `new ReferenceError()`
fn reference(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::ReferenceError, 0)?)
}

/// `new SyntaxError()`
fn syntax(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::SyntaxError, 0)?)
}

/// `new TypeError()`
fn type_error(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::TypeError, 0)?)
}

/// `new URIError()`
fn uri(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::UriError, 0)?)
}

/// `new WebAssembly.CompileError()`
fn compile(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::CompileError, 0)?)
}

/// `new WebAssembly.LinkError()`
fn link(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::LinkError, 0)?)
}

/// `new WebAssembly.RuntimeError()`
fn runtime(vm: &Vm, args: &Args) -> Result {
    finish(vm, new_error(vm, args, Proto::RuntimeError, 0)?)
}

/// `new AggregateError()`
fn aggregate(vm: &Vm, args: &Args) -> Result {
    let error = new_error(vm, args, Proto::AggregateError, 1)?;
    let list = vm.new_array(&[]);
    let (iterator, next) = vm.get_iterator(args.get(0))?;
    while let Some(value) = vm.next_value(iterator, next)? {
        vm.push(list, value);
    }
    vm.put(error, vm.key("errors"), list.into(), Attributes::HIDDEN);
    finish(vm, error)
}

/// `new SuppressedError()`
fn suppressed(vm: &Vm, args: &Args) -> Result {
    let only_message = Args {
        this: args.this,
        new_target: args.new_target,
        callee: args.callee,
        list: args.list.get(..3).unwrap_or(args.list),
    };
    let error = new_error(vm, &only_message, Proto::SuppressedError, 2)?;
    vm.put(error, vm.key("error"), args.get(0), Attributes::HIDDEN);
    vm.put(error, vm.key("suppressed"), args.get(1), Attributes::HIDDEN);
    finish(vm, error)
}

/// `Error.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let Some(error) = args.this.as_object() else {
        let message = "Error.prototype.toString requires that 'this' be an Object";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let read = |key, other: &str| {
        let value = vm.get(error, key)?;
        if value.is_undefined() {
            return vm.to_str(vm.text(other));
        }
        vm.to_str(value)
    };
    let name = read(vm.state.keys.name, "Error")?;
    let message = read(vm.state.keys.message, "")?;
    if name.is_empty() {
        return Ok(message.into());
    }
    if message.is_empty() {
        return Ok(name.into());
    }
    let start = vm.concat(name, vm.to_str(vm.text(": "))?)?;
    vm.concat(start, message).map(Value::from)
}

/// `Error.captureStackTrace`
fn capture(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.get(0).as_object() else {
        return Err(vm.fail(
            ErrorKind::Type,
            "Invalid object passed to captureStackTrace",
        ));
    };
    let title = vm.error_title(object);
    let text = vm.text(&format!("{title}{}", Place::list(vm, &vm.places())));
    vm.put(object, vm.state.keys.stack, text, Attributes::HIDDEN);
    Ok(Value::UNDEFINED)
}

/// `Error.isError`
fn is_error(_: &Vm, args: &Args) -> Result {
    let object = args.get(0).as_object();
    Ok(object
        .is_some_and(|object| object.data::<ErrorData>().is_some())
        .into())
}

/// Adds the constructors and methods.
pub(super) fn install(vm: &Vm) {
    let kinds: [(&str, Proto, NativeFn, u32); 12] = [
        ("Error", Proto::Error, plain, 1),
        ("EvalError", Proto::EvalError, eval, 1),
        ("RangeError", Proto::RangeError, range, 1),
        ("ReferenceError", Proto::ReferenceError, reference, 1),
        ("SyntaxError", Proto::SyntaxError, syntax, 1),
        ("TypeError", Proto::TypeError, type_error, 1),
        ("URIError", Proto::UriError, uri, 1),
        ("AggregateError", Proto::AggregateError, aggregate, 2),
        ("SuppressedError", Proto::SuppressedError, suppressed, 3),
        ("CompileError", Proto::CompileError, compile, 1),
        ("LinkError", Proto::LinkError, link, 1),
        ("RuntimeError", Proto::RuntimeError, runtime, 1),
    ];
    let mut base = None;
    for (name, proto, function, length) in kinds {
        let proto = vm.proto(proto);
        let constructor = vm.new_constructor(name, length, function, proto);
        if !matches!(name, "CompileError" | "LinkError" | "RuntimeError") {
            let global = vm.realm().global;
            vm.put(global, vm.key(name), constructor.into(), Attributes::HIDDEN);
        }
        let keys = &vm.state.keys;
        vm.put(proto, keys.name, vm.text(name), Attributes::HIDDEN);
        vm.put(proto, keys.message, vm.text(""), Attributes::HIDDEN);
        match base {
            Some(base) => constructor.set_proto(vm, Some(base)),
            None => base = Some(constructor),
        }
    }
    if let Some(error) = base {
        let methods: [(&str, u32, NativeFn); 2] =
            [("captureStackTrace", 2, capture), ("isError", 1, is_error)];
        vm.add_methods(error, &methods);
        let key = vm.key("stackTraceLimit");
        vm.put(error, key, Value::int(10), Attributes::ALL);
    }
    let proto = vm.proto(Proto::Error);
    vm.add_methods(proto, &[("toString", 0, to_string)]);
    let key = vm.state.keys.stack;
    vm.add_accessor_at(proto, key, "stack", read_stack, write_stack);
}
