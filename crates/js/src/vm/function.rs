//! Functions as objects, calling them, and errors.

use super::state::Failure;
use super::{ErrorKind, Proto, Realm, Vm};
use crate::code::{Code, Env, Template};
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::syntax::ast::FunctionKind;
use crate::value::{Kind, Result, Thrown, Value};
use gc::{Gc, Marker, Trace};
use std::cell::Cell;

/// What a native function is called with.
pub struct Args<'c> {
    /// The value of `this`.
    pub this: Value,
    /// `new.target`, or `undefined` for a call without `new`.
    pub new_target: Value,
    /// The function itself.
    pub callee: Obj,
    /// The arguments.
    pub list: &'c [Value],
}

impl Args<'_> {
    /// Returns an argument, or `undefined` if there are fewer.
    #[inline]
    pub fn get(&self, index: usize) -> Value {
        self.list.get(index).copied().unwrap_or(Value::UNDEFINED)
    }

    /// Returns the numbers the host gave the function.
    pub fn host(&self) -> (usize, usize) {
        self.callee
            .data::<NativeData>()
            .map_or((0, 0), |data| data.host)
    }

    /// Returns a value the function holds on to.
    pub fn capture(&self, index: usize) -> Value {
        let data = self.callee.data::<NativeData>();
        let value = data.and_then(|data| data.captures.get(index).copied());
        value.unwrap_or(Value::UNDEFINED)
    }
}

/// A function written in Rust.
pub type NativeFn = fn(&Vm, &Args) -> Result;

/// What the method `next` of an iterator of the library does, without an object
/// for the result: it returns the next value, or nothing at the end.
pub type StepFn = fn(&Vm, Value) -> Result<Option<Value>>;

/// The data of a native function.
pub struct NativeData {
    /// What it does.
    pub function: NativeFn,
    /// What it does in short, if it is the method `next` of an iterator.
    pub step: Cell<Option<StepFn>>,
    /// Values it holds on to.
    pub captures: Vec<Value>,
    /// The realm it belongs to.
    pub realm: Cell<Option<Gc<Realm>>>,
    /// Two numbers that mean something to the host.
    pub host: (usize, usize),
}

unsafe impl Trace for NativeData {
    fn trace(&self, marker: &mut Marker) {
        self.captures.trace(marker);
        self.realm.trace(marker);
    }
}

/// The data of a function made by `bind`.
pub struct BoundData {
    /// The function it calls.
    pub target: Obj,
    /// The value of `this`.
    pub this: Value,
    /// The first arguments.
    pub list: Vec<Value>,
}

unsafe impl Trace for BoundData {
    fn trace(&self, marker: &mut Marker) {
        self.target.trace(marker);
        self.this.trace(marker);
        self.list.trace(marker);
    }
}

/// The data of a function compiled from a script.
pub struct FunctionData {
    /// What it was made of.
    pub template: Gc<Template>,
    /// The variables around it.
    pub env: Option<Gc<Env>>,
    /// Where methods look for `super`.
    pub home: Cell<Option<Obj>>,
    /// The function that initializes the fields of a class.
    pub fields: Cell<Option<Obj>>,
    /// Private methods instances of a class get.
    pub methods: super::PrivateMethods,
}

unsafe impl Trace for FunctionData {
    fn trace(&self, marker: &mut Marker) {
        self.template.trace(marker);
        self.env.trace(marker);
        self.home.trace(marker);
        self.fields.trace(marker);
        self.methods.borrow().trace(marker);
    }
}

impl Vm {
    /// Makes a function of a template. Its common properties are added when
    /// they are needed.
    pub fn new_function(&self, template: Gc<Template>, env: Option<Gc<Env>>) -> Obj {
        let proto = match (template.is_async, template.is_generator) {
            (false, false) => Proto::Function,
            (true, false) => Proto::AsyncFunction,
            (false, true) => Proto::GeneratorFunction,
            (true, true) => Proto::AsyncGeneratorFunction,
        };
        let shape = template.realm.lazy_shape(proto);
        let data = FunctionData {
            template,
            env,
            home: Cell::new(None),
            fields: Cell::new(None),
            methods: super::PrivateMethods::default(),
        };
        let function = Object::with(self, Kind::Function, shape, data);
        let is_constructor = !template.is_async
            && !template.is_generator
            && matches!(
                template.kind,
                FunctionKind::Normal | FunctionKind::Constructor | FunctionKind::DerivedConstructor
            );
        function.set_callable(is_constructor);
        function.set_lazy(true);
        function
    }

    /// Adds the properties every function has.
    pub(super) fn complete_function(&self, function: Obj) {
        if !function.is_lazy() {
            return;
        }
        function.set_lazy(false);
        let Some(data) = function.data::<FunctionData>() else {
            return;
        };
        let template = data.template;
        let keys = &self.state.keys;
        let fixed = Attributes::CONFIGURABLE;
        function.add(self, keys.length, template.length.into(), fixed);
        let name = template.name.to_value(&self.heap);
        function.add(self, keys.name, name, fixed);
        if template.is_generator {
            let proto = if template.is_async {
                Proto::AsyncGenerator
            } else {
                Proto::Generator
            };
            let shape = self.root_shape(Some(template.realm.proto(proto)));
            let proto = Object::plain(self, shape, 0);
            function.add(self, keys.prototype, proto.into(), Attributes::WRITABLE);
        } else if template.kind == FunctionKind::Normal && function.is_constructor() {
            let shape = self.root_shape(Some(template.realm.proto(Proto::Object)));
            let proto = Object::plain(self, shape, 1);
            proto.add(self, keys.constructor, function.into(), Attributes::HIDDEN);
            function.add(self, keys.prototype, proto.into(), Attributes::WRITABLE);
        }
    }

    /// Makes a native function.
    pub fn new_native(
        &self,
        name: Key,
        length: u32,
        function: NativeFn,
        captures: Vec<Value>,
    ) -> Obj {
        self.new_host_native(name, length, function, captures, (0, 0))
    }

    /// Makes a native function with two numbers for the host.
    pub fn new_host_native(
        &self,
        name: Key,
        length: u32,
        function: NativeFn,
        captures: Vec<Value>,
        host: (usize, usize),
    ) -> Obj {
        let realm = self.realm();
        let shape = self.root_shape(Some(realm.proto(Proto::Function)));
        let data = NativeData {
            function,
            step: Cell::new(None),
            captures,
            realm: Cell::new(Some(realm)),
            host,
        };
        let object = Object::with(self, Kind::Native, shape, data);
        object.set_callable(false);
        let keys = &self.state.keys;
        object.add(self, keys.length, length.into(), Attributes::CONFIGURABLE);
        let name = name.to_value(&self.heap);
        object.add(self, keys.name, name, Attributes::CONFIGURABLE);
        object
    }

    /// Fails unless there is enough native stack left for another call.
    ///
    /// # Errors
    ///
    /// Fails when programs nest too many calls.
    #[inline]
    pub fn check_stack(&self) -> Result<()> {
        let here = 0u8;
        if (std::ptr::from_ref(&here) as usize) < self.stack_limit {
            return Err(self.fail(ErrorKind::Range, "Maximum call stack size exceeded"));
        }
        Ok(())
    }

    /// Calls a function.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be called or the function throws.
    pub fn call(&self, callee: Value, this: Value, list: &[Value]) -> Result {
        let callee = callee.as_object().filter(|object| object.is_callable());
        let Some(callee) = callee else {
            return Err(self.fail(ErrorKind::Type, "The value is not a function"));
        };
        self.invoke(callee, this, list, Value::UNDEFINED)
    }

    /// Calls a function with `new`.
    ///
    /// # Errors
    ///
    /// Fails when the value is no constructor or the function throws.
    pub fn construct(&self, callee: Value, list: &[Value], new_target: Value) -> Result {
        let callee = callee.as_object().filter(|object| object.is_constructor());
        let Some(callee) = callee else {
            return Err(self.fail(ErrorKind::Type, "The value is not a constructor"));
        };
        if callee.kind() == Kind::Function
            && let Some(data) = callee.data::<FunctionData>()
        {
            let is_derived = data.template.kind == FunctionKind::DerivedConstructor;
            let this = if is_derived {
                Value::EMPTY
            } else {
                self.new_instance(new_target, Proto::Object)?.into()
            };
            let result = self.interpret(callee, this, list, new_target)?;
            return Ok(if result.is_object() { result } else { this });
        }
        self.invoke(callee, Value::EMPTY, list, new_target)
    }

    /// Returns the prototype for objects a constructor makes. If it has none that
    /// is one of its realm.
    ///
    /// # Errors
    ///
    /// Fails when reading the prototype does.
    pub fn proto_for(&self, new_target: Value, other: Proto) -> Result<Obj> {
        let Some(target) = new_target.as_object() else {
            return Ok(self.proto(other));
        };
        let proto = self.get(target, self.state.keys.prototype)?;
        let proto = proto.as_object();
        match proto {
            Some(proto) => Ok(proto),
            None => Ok(self.realm_of(target)?.proto(other)),
        }
    }

    /// Returns the realm of a function.
    ///
    /// # Errors
    ///
    /// Fails for a proxy that was revoked.
    pub fn realm_of(&self, mut function: Obj) -> Result<Gc<Realm>> {
        while let Some(bound) = function.data::<BoundData>() {
            function = bound.target;
        }
        if let Some(data) = function.data::<FunctionData>() {
            return Ok(data.template.realm);
        }
        if let Some(data) = function.data::<super::ProxyData>() {
            let Some((target, _)) = data.parts.get() else {
                let message = "Cannot use a proxy that has been revoked";
                return Err(self.fail(ErrorKind::Type, message));
            };
            return self.realm_of(target);
        }
        let native = function.data::<NativeData>();
        Ok(native
            .and_then(|data| data.realm.get())
            .unwrap_or_else(|| self.realm()))
    }

    /// Returns the realm of the innermost running part of a program, if any
    /// runs. That of a function of the engine does not count.
    pub fn running_realm(&self) -> Option<Gc<Realm>> {
        let frame = self.state.stack.frames().last()?;
        Some(frame.code.template.realm)
    }

    /// Returns the realm of the script or callback that started the running
    /// code, which the specification calls the entry realm.
    pub fn entry_realm(&self) -> Option<Gc<Realm>> {
        let frames = self.state.stack.frames();
        let is_script = |frame: &&super::stack::Frame| frame.code.template.read_from == 0;
        let frame = frames.iter().rev().find(is_script).or(frames.first())?;
        Some(frame.code.template.realm)
    }

    /// Returns the function that called another one which runs, or `null`.
    pub(crate) fn caller_of(&self, function: Obj) -> Value {
        let frames = self.state.stack.frames();
        let Some(at) = frames.iter().rposition(|frame| frame.function == function) else {
            return Value::NULL;
        };
        let is_function = |frame: &&super::stack::Frame| frame.code.template.read_from != 0;
        let caller = frames[..at].iter().rev().find(is_function);
        let hides = |own: Gc<Template>| own.strict || own.is_async || own.is_generator;
        match caller {
            Some(frame) if !hides(frame.code.template) => frame.function.into(),
            _ => Value::NULL,
        }
    }

    /// Returns what a running function was called with, or `null`.
    pub(crate) fn arguments_of(&self, function: Obj) -> Value {
        let mut frames = self.state.stack.frames().iter().rev();
        let frame = frames.find(|frame| frame.function == function);
        frame.map_or(Value::NULL, |frame| {
            self.new_arguments(&frame.args, Some(function), None).into()
        })
    }

    /// Returns the key of the property the running instruction reads, if it is
    /// one that does so.
    pub(crate) fn asked_key(&self) -> Option<Key> {
        let frame = self.state.stack.frames().last()?;
        let op = frame.code.ops.get(frame.next.checked_sub(1)?)?;
        match op.code {
            Code::GetProp => Some(frame.code.caches[usize::from(op.c)].key),
            Code::GetIndex => {
                let register = self.state.stack.register(frame.base + usize::from(op.c));
                self.to_key(unsafe { register.read() }).ok()
            }
            _ => None,
        }
    }

    /// Makes a plain object with a prototype of the current realm.
    pub fn new_plain(&self, proto: Proto) -> Obj {
        Object::plain(self, self.root_shape(Some(self.proto(proto))), 4)
    }

    /// Makes an empty object.
    pub fn new_object(&self) -> Obj {
        self.new_plain(Proto::Object)
    }

    /// Makes a plain object whose prototype is that of a constructor.
    ///
    /// # Errors
    ///
    /// Fails when reading the prototype does.
    pub fn new_instance(&self, new_target: Value, other: Proto) -> Result<Obj> {
        let proto = self.proto_for(new_target, other)?;
        Ok(Object::plain(self, self.root_shape(Some(proto)), 4))
    }

    /// Runs a function that can be called.
    fn invoke(&self, callee: Obj, this: Value, list: &[Value], new_target: Value) -> Result {
        self.check_stack()?;
        match callee.kind() {
            Kind::Function => self.interpret(callee, this, list, new_target),
            Kind::Native | Kind::Masked => {
                let data = unsafe { callee.data_unchecked::<NativeData>() };
                let before = self.state.realm.replace(data.realm.get());
                let args = Args {
                    this,
                    new_target,
                    callee,
                    list,
                };
                let result = (data.function)(self, &args);
                self.state.realm.set(before);
                result
            }
            Kind::Bound => {
                let data = unsafe { callee.data_unchecked::<BoundData>() };
                let mut all = gc::List::from_vec(&self.heap, data.list.clone());
                all.extend_from_slice(list);
                if new_target.is_undefined() {
                    return self.invoke(data.target, data.this, &all, new_target);
                }
                let new_target = if new_target == Value::from(callee) {
                    data.target.into()
                } else {
                    new_target
                };
                self.construct(data.target.into(), &all, new_target)
            }
            Kind::Proxy => self.proxy_call(callee, this, list, new_target),
            _ => Err(self.fail(ErrorKind::Type, "The value is not a function")),
        }
    }

    /// Makes a function that pretends to be `undefined`.
    pub fn new_masked(&self, function: NativeFn) -> Obj {
        let data = NativeData {
            function,
            step: Cell::new(None),
            captures: Vec::new(),
            realm: Cell::new(Some(self.realm())),
            host: (0, 0),
        };
        let shape = self.root_shape(Some(self.proto(Proto::Object)));
        let object = Object::with(self, Kind::Masked, shape, data);
        object.set_callable(false);
        object
    }

    /// Makes an error of the current realm.
    pub fn new_error(&self, kind: ErrorKind, message: &str) -> Obj {
        let proto = self.proto(Proto::of_error(kind));
        let error = self.new_error_object(proto);
        let title = format!("{}: {message}", kind.name());
        let message = self.text(message);
        error.add(self, self.state.keys.message, message, Attributes::HIDDEN);
        self.add_stack(error, &title);
        error
    }

    /// Throws a new error.
    #[cold]
    pub fn fail(&self, kind: ErrorKind, message: &str) -> Thrown {
        self.fail_with(self.new_error(kind, message), Some(kind))
    }

    /// Throws a new error in the name of whoever called the running function.
    #[cold]
    pub(super) fn fail_outside(&self, kind: ErrorKind, message: &str) -> Thrown {
        let caller = self.state.stack.frames().iter().rev().nth(1);
        let realm = caller.map(|frame| frame.code.template.realm);
        let before = self.state.realm.get();
        self.state.realm.set(realm.or(before));
        let thrown = self.fail(kind, message);
        self.state.realm.set(before);
        thrown
    }

    /// Throws an error the engine or the platform made, of a kind if it is none
    /// of the platform.
    pub fn fail_with(&self, error: Obj, kind: Option<ErrorKind>) -> Thrown {
        let depth = self.state.stack.frames().len();
        self.state.failure.set(Some(Failure { error, kind, depth }));
        self.throw(error.into())
    }

    /// Returns what was thrown last if no program made it and none was running
    /// since the current function called the platform.
    pub fn own_failure(&self) -> Option<Failure> {
        let failure = self.state.failure.get()?;
        let is_own = Value::from(failure.error) == self.state.exception.get()
            && failure.depth == self.state.stack.frames().len();
        is_own.then_some(failure)
    }
}
