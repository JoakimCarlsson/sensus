//! Promises and the jobs that run after them.

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, Proto, Realm, Resume, Vm};
use gc::{Gc, Marker, Trace};
use std::cell::{Cell, RefCell};

/// How a promise stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PromiseState {
    /// It has no result yet.
    Pending,
    /// It has a value.
    Fulfilled,
    /// It has an error.
    Rejected,
}

/// A promise with the functions that settle it.
#[derive(Clone, Copy)]
pub struct Capability {
    /// The promise.
    pub promise: Value,
    /// Resolves it. This is `undefined` if the engine settles it directly.
    pub resolve: Value,
    /// Rejects it. This is `undefined` if the engine settles it directly.
    pub reject: Value,
}

impl Capability {
    /// Returns a promise of the engine's own kind that needs no functions, as
    /// no script gets to see them.
    fn direct(promise: Obj) -> Capability {
        Capability {
            promise: promise.into(),
            resolve: Value::UNDEFINED,
            reject: Value::UNDEFINED,
        }
    }

    /// Returns the promise if the engine settles it directly.
    fn as_direct(&self) -> Option<Obj> {
        self.promise
            .as_object()
            .filter(|_| self.resolve.is_undefined())
    }
}

unsafe impl Trace for Capability {
    fn trace(&self, marker: &mut Marker) {
        self.promise.trace(marker);
        self.resolve.trace(marker);
        self.reject.trace(marker);
    }
}

/// What happens once a promise is settled.
#[derive(Clone, Copy)]
pub(crate) enum Reaction {
    /// Calls a function for a value or an error, either of which may be
    /// `undefined`, and settles another promise with the result.
    Call {
        /// The function for a value.
        fulfilled: Value,
        /// The function for an error.
        rejected: Value,
        /// The other promise.
        next: Option<Capability>,
    },
    /// Lets a function that waits go on.
    Resume(Obj),
    /// Calls a function of the host.
    Host(Reactor, Held),
}

/// What a function of the host gets back that waited for a promise.
pub type Held = [Value; 4];
/// A function of the host that gets what a promise was settled with, which is an
/// error if it was rejected, and what it asked to be kept.
pub type Reactor = fn(&Vm, std::result::Result<Value, Value>, &Held);

unsafe impl Trace for Reaction {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Reaction::Call {
                fulfilled,
                rejected,
                next,
            } => {
                fulfilled.trace(marker);
                rejected.trace(marker);
                next.trace(marker);
            }
            Reaction::Resume(waiting) => waiting.trace(marker),
            Reaction::Host(_, held) => held.iter().for_each(|value| value.trace(marker)),
        }
    }
}

/// The data of a promise.
pub struct PromiseData {
    /// How it stands.
    state: Cell<PromiseState>,
    /// The value or error.
    result: Cell<Value>,
    /// What happens once it is settled.
    reactions: RefCell<Vec<Reaction>>,
    /// Whether somebody looks at an error.
    is_handled: Cell<bool>,
    /// Whether the host was told that nobody looked at it.
    is_reported: Cell<bool>,
}

unsafe impl Trace for PromiseData {
    fn trace(&self, marker: &mut Marker) {
        self.result.trace(marker);
        self.reactions.borrow().trace(marker);
    }
}

impl PromiseData {
    /// Returns how the promise stands.
    pub fn state(&self) -> PromiseState {
        self.state.get()
    }

    /// Returns the value or error, or `undefined` for a pending promise.
    pub fn result(&self) -> Value {
        self.result.get()
    }

    /// Notes that somebody looked at the error.
    pub fn set_handled(&self) {
        self.is_handled.set(true);
    }

    /// Reports whether somebody looks at an error.
    pub fn is_handled(&self) -> bool {
        self.is_handled.get()
    }

    /// Notes that the host was told that nobody looked at the error, so that
    /// it is told if somebody does after all.
    pub fn set_reported(&self) {
        self.is_reported.set(true);
    }

    /// Reports whether the host was told that nobody looked at the error.
    pub fn is_reported(&self) -> bool {
        self.is_reported.get()
    }
}

/// Something to be done after the running program.
pub enum Job {
    /// Reacts to a settled promise.
    React(Box<ReactJob>),
    /// Follows an object with a method `then`: the promise, the object and the
    /// method.
    Follow(Obj, Value, Value, Gc<Realm>),
    /// Calls a function of the host's choice.
    Call(Value),
}

/// The parts of [`Job::React`].
pub struct ReactJob {
    /// What to do.
    reaction: Reaction,
    /// Whether the promise has a value.
    is_fulfilled: bool,
    /// The value or error.
    result: Value,
    /// The realm to do it in.
    realm: Gc<Realm>,
}

unsafe impl Trace for Job {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Job::React(job) => {
                job.reaction.trace(marker);
                job.result.trace(marker);
                job.realm.trace(marker);
            }
            Job::Follow(promise, object, then, realm) => {
                promise.trace(marker);
                object.trace(marker);
                then.trace(marker);
                realm.trace(marker);
            }
            Job::Call(function) => function.trace(marker),
        }
    }
}

/// Returns the data of an object known to be a promise.
fn data(promise: &Obj) -> &PromiseData {
    unsafe { promise.data_unchecked::<PromiseData>() }
}

/// Returns the promise a value is, if it is one.
fn as_promise(value: Value) -> Option<Obj> {
    value
        .as_object()
        .filter(|object| object.data::<PromiseData>().is_some())
}

impl Vm {
    /// Makes a pending promise.
    pub fn new_promise(&self) -> Obj {
        self.new_promise_with(self.proto(Proto::Promise))
    }

    /// Makes a pending promise with a prototype.
    fn new_promise_with(&self, proto: Obj) -> Obj {
        let data = PromiseData {
            state: Cell::new(PromiseState::Pending),
            result: Cell::new(Value::UNDEFINED),
            reactions: RefCell::default(),
            is_handled: Cell::new(false),
            is_reported: Cell::new(false),
        };
        Object::with(self, Kind::Object, self.root_shape(Some(proto)), data)
    }

    /// Settles a pending promise. Does nothing for others.
    fn settle(&self, promise: Obj, state: PromiseState, result: Value) {
        let data = data(&promise);
        if data.state.get() != PromiseState::Pending {
            return;
        }
        data.state.set(state);
        data.result.set(result);
        if state == PromiseState::Rejected && !data.is_handled.get() {
            let rejected = (promise, self.realm());
            self.state.rejections.borrow_mut().push(rejected);
        }
        for reaction in data.reactions.take() {
            self.queue_reaction(reaction, state, result);
        }
    }

    /// Rejects a promise the engine made.
    pub fn reject_promise(&self, promise: Obj, error: Value) {
        self.settle(promise, PromiseState::Rejected, error);
    }

    /// Resolves a promise the engine made. It follows other promises.
    pub fn resolve_promise(&self, promise: Obj, value: Value) {
        if value == promise.into() {
            let error = self.new_error(ErrorKind::Type, "Chaining cycle detected for promise");
            return self.reject_promise(promise, error.into());
        }
        let Some(object) = value.as_object() else {
            return self.settle(promise, PromiseState::Fulfilled, value);
        };
        match self.get(object, self.state.keys.then) {
            Err(_) => {
                let error = self.take_exception();
                self.reject_promise(promise, error);
            }
            Ok(then) if then.as_object().is_some_and(|then| then.is_callable()) => {
                let job = Job::Follow(promise, value, then, self.realm());
                self.queue_job(job);
            }
            Ok(_) => self.settle(promise, PromiseState::Fulfilled, value),
        }
    }

    /// Notes where something that is no error, and so has no stack, leaves the
    /// first function that does not handle it.
    pub(crate) fn note_origin(&self) {
        let value = self.state.exception.get();
        let has_stack = value
            .as_object()
            .is_some_and(|own| self.stack_of(own).is_some());
        let is_known = self.state.origin.get().is_some_and(|own| own.0 == value);
        if !has_stack && !is_known {
            let place = self.places().first().copied();
            self.state.origin.set(place.map(|place| (value, place)));
        }
    }

    /// Returns the script, line and column where a value was thrown last, if it
    /// is no error, and forgets them.
    pub fn take_origin(&self, value: Value) -> Option<(String, u32, u32)> {
        let (own, place) = self.state.origin.take()?;
        let (_, script, line, column) = place.describe();
        (own == value).then(|| (script.shown_name().to_string(), line, column))
    }

    /// Returns what was thrown last and forgets it.
    pub fn take_exception(&self) -> Value {
        self.state.exception.replace(Value::UNDEFINED)
    }

    /// Adds a job after all others.
    pub fn queue_job(&self, job: Job) {
        self.state.jobs.borrow_mut().push_back(job);
    }

    /// Adds the job for a reaction.
    fn queue_reaction(&self, reaction: Reaction, state: PromiseState, result: Value) {
        self.queue_job(Job::React(Box::new(ReactJob {
            reaction,
            is_fulfilled: state == PromiseState::Fulfilled,
            result,
            realm: self.realm(),
        })));
    }

    /// Lets a reaction happen once a promise is settled.
    pub(crate) fn add_reaction(&self, promise: Obj, reaction: Reaction) {
        let data = data(&promise);
        match data.state.get() {
            PromiseState::Pending => data.reactions.borrow_mut().push(reaction),
            state => self.queue_reaction(reaction, state, data.result.get()),
        }
        if !data.is_handled.replace(true) && data.is_reported.get() {
            let late = (promise, self.realm());
            self.state.rejections.borrow_mut().push(late);
        }
    }

    /// Calls a function of the host once a promise is settled.
    pub fn when_settled(&self, promise: Obj, held: Held, run: Reactor) {
        self.add_reaction(promise, Reaction::Host(run, held));
    }

    /// Calls one of two functions once a promise is settled.
    pub fn watch_promise(&self, promise: Obj, fulfilled: Value, rejected: Value) {
        let reaction = Reaction::Call {
            fulfilled,
            rejected,
            next: None,
        };
        self.add_reaction(promise, reaction);
    }

    /// Returns a value as a promise of the engine's own kind.
    ///
    /// # Errors
    ///
    /// Fails when reading the constructor of another promise does.
    pub fn promise_of(&self, value: Value) -> Result<Obj> {
        let constructor = self.state.keys.constructor;
        if let Some(promise) = as_promise(value) {
            let own = self.class_of(Proto::Promise);
            if self.get(promise, constructor)? == own {
                return Ok(promise);
            }
        }
        let promise = self.new_promise();
        self.resolve_promise(promise, value);
        Ok(promise)
    }

    /// Runs jobs until none is left. Errors of jobs end only the job.
    pub fn run_jobs(&self) {
        loop {
            let job = self.state.jobs.borrow_mut().pop_front();
            let Some(job) = job else { return };
            self.run_job(job);
        }
    }

    /// Runs a job.
    fn run_job(&self, job: Job) {
        match job {
            Job::React(job) => {
                self.state.realm.set(Some(job.realm));
                self.react(job.reaction, job.is_fulfilled, job.result);
            }
            Job::Follow(promise, object, then, realm) => {
                self.state.realm.set(Some(realm));
                let (resolve, reject) = self.settlers(promise);
                if self.call(then, object, &[resolve, reject]).is_err() {
                    let error = self.take_exception();
                    let _ = self.call(reject, Value::UNDEFINED, &[error]);
                }
            }
            Job::Call(function) => {
                if self.call(function, Value::UNDEFINED, &[]).is_err() {
                    let error = self.take_exception();
                    self.state.errors.borrow_mut().push(error);
                }
            }
        }
    }

    /// Reacts to a settled promise.
    fn react(&self, reaction: Reaction, is_fulfilled: bool, result: Value) {
        let (fulfilled, rejected, next) = match reaction {
            Reaction::Resume(waiting) => {
                let how = if is_fulfilled {
                    Resume::Next
                } else {
                    Resume::Throw
                };
                return self.resume_async(waiting, how, result);
            }
            Reaction::Host(run, held) => {
                let result = if is_fulfilled {
                    Ok(result)
                } else {
                    Err(result)
                };
                return run(self, result, &held);
            }
            Reaction::Call {
                fulfilled,
                rejected,
                next,
            } => (fulfilled, rejected, next),
        };
        let handler = if is_fulfilled { fulfilled } else { rejected };
        let result = if !handler.is_undefined() {
            self.call(handler, Value::UNDEFINED, &[result])
        } else if is_fulfilled {
            Ok(result)
        } else {
            Err(self.throw(result))
        };
        if let Some(next) = next
            && let Some(promise) = next.as_direct()
        {
            return match result {
                Ok(value) => self.resolve_promise(promise, value),
                Err(_) => self.reject_promise(promise, self.take_exception()),
            };
        }
        let (settle, value) = match (result, next) {
            (Ok(value), Some(next)) => (next.resolve, value),
            (Err(_), Some(next)) => (next.reject, self.take_exception()),
            (Ok(_), None) => return,
            (Err(_), None) => {
                self.take_exception();
                return;
            }
        };
        if self.call(settle, Value::UNDEFINED, &[value]).is_err() {
            self.take_exception();
        }
    }

    /// Makes the functions that resolve and reject a promise. Only the first
    /// call of either does something.
    fn settlers(&self, promise: Obj) -> (Value, Value) {
        let shape = self.bare_shape;
        let is_done = Object::with(self, Kind::Object, shape, Cell::new(Value::FALSE));
        let captures = vec![promise.into(), is_done.into()];
        let name = self.key("");
        let resolve = self.new_native(name, 1, resolve_first, captures.clone());
        let reject = self.new_native(name, 1, reject_first, captures);
        (resolve.into(), reject.into())
    }

    /// Makes a promise of the engine's own kind with the functions that settle
    /// it.
    pub fn own_capability(&self) -> Capability {
        let promise = self.new_promise();
        let (resolve, reject) = self.settlers(promise);
        Capability {
            promise: promise.into(),
            resolve,
            reject,
        }
    }

    /// Makes a promise with a constructor and the functions that settle it.
    ///
    /// # Errors
    ///
    /// Fails when the constructor does.
    pub fn new_capability(&self, constructor: Value) -> Result<Capability> {
        let own = self.class_of(Proto::Promise);
        if constructor == own {
            return Ok(self.own_capability());
        }
        let is_constructor = constructor
            .as_object()
            .is_some_and(|object| object.is_constructor());
        if !is_constructor {
            return Err(self.fail(ErrorKind::Type, "The value is not a constructor"));
        }
        let store = self.new_array(&[Value::UNDEFINED, Value::UNDEFINED]);
        let executor = self.new_native(self.key(""), 2, take_settlers, vec![store.into()]);
        let promise = self.construct(constructor, &[executor.into()], constructor)?;
        let (resolve, reject) = (store.dense()[0], store.dense()[1]);
        for function in [resolve, reject] {
            if !function
                .as_object()
                .is_some_and(|object| object.is_callable())
            {
                let message = "Promise resolve or reject function is not callable";
                return Err(self.fail(ErrorKind::Type, message));
            }
        }
        Ok(Capability {
            promise,
            resolve,
            reject,
        })
    }

    /// Returns the constructor to make derived objects with.
    ///
    /// # Errors
    ///
    /// Fails when the object names something that is none.
    pub fn species(&self, object: Obj, other: Value) -> Result {
        let keys = &self.state.keys;
        let constructor = self.get(object, keys.constructor)?;
        if constructor.is_undefined() {
            return Ok(other);
        }
        let Some(constructor) = constructor.as_object() else {
            return Err(self.fail(ErrorKind::Type, "The constructor is not an object"));
        };
        let species = self.get(constructor, keys.species)?;
        if species.is_nullish() {
            return Ok(other);
        }
        if species
            .as_object()
            .is_some_and(|species| species.is_constructor())
        {
            return Ok(species);
        }
        Err(self.fail(ErrorKind::Type, "The species is not a constructor"))
    }
}

/// Reports whether a function of [`Vm::settlers`] is the first to be called,
/// and returns its promise.
fn first_call(args: &Args) -> Option<Obj> {
    let promise = args.capture(0).as_object()?;
    let is_done = args.capture(1).as_object()?;
    let is_done = is_done.data::<Cell<Value>>()?;
    (is_done.replace(Value::TRUE) == Value::FALSE).then_some(promise)
}

/// Resolves a promise.
fn resolve_first(vm: &Vm, args: &Args) -> Result {
    if let Some(promise) = first_call(args) {
        vm.resolve_promise(promise, args.get(0));
    }
    Ok(Value::UNDEFINED)
}

/// Rejects a promise.
fn reject_first(vm: &Vm, args: &Args) -> Result {
    if let Some(promise) = first_call(args) {
        vm.reject_promise(promise, args.get(0));
    }
    Ok(Value::UNDEFINED)
}

/// Keeps the functions a constructor hands out.
fn take_settlers(vm: &Vm, args: &Args) -> Result {
    if let Some(store) = args.capture(0).as_object() {
        if store.dense().iter().any(|value| !value.is_undefined()) {
            let message = "Promise executor has already been invoked with non-undefined arguments";
            return Err(vm.fail(ErrorKind::Type, message));
        }
        store.replace_dense(0, args.get(0));
        store.replace_dense(1, args.get(1));
    }
    Ok(Value::UNDEFINED)
}

/// `new Promise()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        let message = "Promise constructor cannot be invoked without 'new'";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let executor = args.get(0);
    if !executor
        .as_object()
        .is_some_and(|object| object.is_callable())
    {
        return Err(vm.fail(ErrorKind::Type, "Promise resolver is not a function"));
    }
    let proto = vm.proto_for(args.new_target, Proto::Promise)?;
    let promise = vm.new_promise_with(proto);
    let (resolve, reject) = vm.settlers(promise);
    if vm
        .call(executor, Value::UNDEFINED, &[resolve, reject])
        .is_err()
    {
        let error = vm.take_exception();
        vm.call(reject, Value::UNDEFINED, &[error])?;
    }
    Ok(promise.into())
}

/// Returns a function argument, or `undefined` for anything else.
fn callable(value: Value) -> Value {
    let is_callable = value.as_object().is_some_and(|object| object.is_callable());
    if is_callable { value } else { Value::UNDEFINED }
}

/// `Promise.prototype.then`
fn then(vm: &Vm, args: &Args) -> Result {
    let Some(promise) = as_promise(args.this) else {
        let message = "Promise.prototype.then was called on something that is no promise";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let own = vm.class_of(Proto::Promise);
    let constructor = vm.species(promise, own)?;
    let next = if constructor == own {
        Capability::direct(vm.new_promise())
    } else {
        vm.new_capability(constructor)?
    };
    let reaction = Reaction::Call {
        fulfilled: callable(args.get(0)),
        rejected: callable(args.get(1)),
        next: Some(next),
    };
    vm.add_reaction(promise, reaction);
    Ok(next.promise)
}

/// Calls the method `then` of a value.
fn call_then(vm: &Vm, promise: Value, list: &[Value]) -> Result {
    let then = vm.get_value(promise, vm.state.keys.then)?;
    vm.call(then, promise, list)
}

/// `Promise.prototype.catch`
fn catch(vm: &Vm, args: &Args) -> Result {
    call_then(vm, args.this, &[Value::UNDEFINED, args.get(0)])
}

/// `Promise.prototype.finally`
fn finally(vm: &Vm, args: &Args) -> Result {
    let Some(promise) = args.this.as_object() else {
        let message = "Promise.prototype.finally was called on something that is no object";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let own = vm.class_of(Proto::Promise);
    let constructor = vm.species(promise, own)?;
    let handler = args.get(0);
    if callable(handler).is_undefined() {
        return call_then(vm, args.this, &[handler, handler]);
    }
    let captures = vec![handler, constructor];
    let name = vm.key("");
    let pass = vm.new_native(name, 1, finally_pass, captures.clone());
    let fail = vm.new_native(name, 1, finally_fail, captures);
    call_then(vm, args.this, &[pass.into(), fail.into()])
}

/// Calls the handler of `finally` and waits for its result before `after` runs
/// with the original result.
fn run_finally(vm: &Vm, args: &Args, after: crate::vm::NativeFn) -> Result {
    let result = vm.call(args.capture(0), Value::UNDEFINED, &[])?;
    let promise = resolve_with(vm, args.capture(1), result)?;
    let after = vm.new_native(vm.key(""), 0, after, vec![args.get(0)]);
    call_then(vm, promise, &[after.into()])
}

/// Runs the handler of `finally` after a value.
fn finally_pass(vm: &Vm, args: &Args) -> Result {
    run_finally(vm, args, |_, args| Ok(args.capture(0)))
}

/// Runs the handler of `finally` after an error.
fn finally_fail(vm: &Vm, args: &Args) -> Result {
    run_finally(vm, args, |vm, args| Err(vm.throw(args.capture(0))))
}

/// Returns a value as a promise of a constructor.
fn resolve_with(vm: &Vm, constructor: Value, value: Value) -> Result {
    if let Some(promise) = as_promise(value)
        && vm.get(promise, vm.state.keys.constructor)? == constructor
    {
        return Ok(value);
    }
    let capability = vm.new_capability(constructor)?;
    vm.call(capability.resolve, Value::UNDEFINED, &[value])?;
    Ok(capability.promise)
}

/// `Promise.resolve`
fn resolve(vm: &Vm, args: &Args) -> Result {
    if !args.this.is_object() {
        return Err(vm.fail(
            ErrorKind::Type,
            "Promise.resolve was called on a non-object",
        ));
    }
    resolve_with(vm, args.this, args.get(0))
}

/// `Promise.reject`
fn reject(vm: &Vm, args: &Args) -> Result {
    let capability = vm.new_capability(args.this)?;
    vm.call(capability.reject, Value::UNDEFINED, &[args.get(0)])?;
    Ok(capability.promise)
}

/// `Promise.withResolvers`
fn with_resolvers(vm: &Vm, args: &Args) -> Result {
    let capability = vm.new_capability(args.this)?;
    let object = vm.new_object();
    for (name, value) in [
        ("promise", capability.promise),
        ("resolve", capability.resolve),
        ("reject", capability.reject),
    ] {
        vm.put(object, vm.key(name), value, Attributes::ALL);
    }
    Ok(object.into())
}

/// `Promise.try`
fn try_(vm: &Vm, args: &Args) -> Result {
    if !args.this.is_object() {
        return Err(vm.fail(ErrorKind::Type, "Promise.try was called on a non-object"));
    }
    let list = args.list.get(1..).unwrap_or_default();
    let result = vm.call(args.get(0), Value::UNDEFINED, list);
    if let Ok(value) = result {
        return resolve_with(vm, args.this, value);
    }
    let error = vm.take_exception();
    let capability = vm.new_capability(args.this)?;
    vm.call(capability.reject, Value::UNDEFINED, &[error])?;
    Ok(capability.promise)
}

/// How several promises become one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Join {
    /// All values, or the first error.
    All,
    /// How each of them was settled.
    Settled,
    /// The first value, or all errors.
    Any,
    /// The first result of any kind.
    Race,
}

/// What the functions that collect results share.
struct Collected {
    /// The results so far.
    results: Obj,
    /// Number of results still missing, plus one while promises are added.
    missing: Cell<u32>,
    /// How they are joined.
    join: Join,
    /// The promise for all of them.
    capability: Capability,
    /// The names of the results, or nothing for a list.
    keys: Option<RefCell<Vec<Key>>>,
}

unsafe impl Trace for Collected {
    fn trace(&self, marker: &mut Marker) {
        self.results.trace(marker);
        self.capability.trace(marker);
        if let Some(keys) = &self.keys {
            keys.borrow().trace(marker);
        }
    }
}

/// Settles the promise for all of them once no result is missing.
fn finish_collecting(vm: &Vm, collected: &Collected) -> Result<()> {
    collected.missing.set(collected.missing.get() - 1);
    if collected.missing.get() > 0 {
        return Ok(());
    }
    let results = if let Some(keys) = &collected.keys {
        let object = Object::plain(vm, vm.bare_shape, 4);
        for (key, value) in keys.borrow().iter().zip(collected.results.dense()) {
            vm.put(object, *key, *value, Attributes::ALL);
        }
        object
    } else {
        vm.new_array(collected.results.dense())
    };
    if collected.join != Join::Any {
        let resolve = collected.capability.resolve;
        return vm
            .call(resolve, Value::UNDEFINED, &[results.into()])
            .map(drop);
    }
    let error = vm.new_plain(Proto::AggregateError);
    let message = vm.text("All promises were rejected");
    vm.put(error, vm.state.keys.message, message, Attributes::HIDDEN);
    vm.put(error, vm.key("errors"), results.into(), Attributes::HIDDEN);
    let reject = collected.capability.reject;
    vm.call(reject, Value::UNDEFINED, &[error.into()]).map(drop)
}

/// Takes one result. The captures are the shared data, the index, whether the
/// result was taken already and whether it is an error.
fn collect(vm: &Vm, args: &Args) -> Result {
    let shared = args.capture(0).as_object();
    let taken = args.capture(2).as_object();
    let (Some(shared), Some(taken)) = (shared, taken) else {
        return Ok(Value::UNDEFINED);
    };
    let (Some(collected), Some(taken)) = (shared.data::<Collected>(), taken.data::<Cell<Value>>())
    else {
        return Ok(Value::UNDEFINED);
    };
    if taken.replace(Value::TRUE) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    let mut result = args.get(0);
    if collected.join == Join::Settled {
        let is_error = args.capture(3) == Value::TRUE;
        let (status, name) = if is_error {
            ("rejected", "reason")
        } else {
            ("fulfilled", "value")
        };
        let object = vm.new_object();
        vm.put(object, vm.key("status"), vm.text(status), Attributes::ALL);
        vm.put(object, vm.key(name), result, Attributes::ALL);
        result = object.into();
    }
    let index = args.capture(1).as_int().unwrap_or(0) as u32;
    collected.results.replace_dense(index, result);
    finish_collecting(vm, collected)?;
    Ok(Value::UNDEFINED)
}

/// Where the promises to join come from.
enum Source {
    /// An iterator with its method `next`.
    Iterator(Value, Value),
    /// The properties of an object.
    Object(Obj),
}

/// Joins promises.
fn join_all(
    vm: &Vm,
    constructor: Value,
    resolve: Value,
    source: Source,
    join: Join,
    capability: Capability,
) -> Result {
    let is_keyed = matches!(source, Source::Object(_));
    let collected = Collected {
        results: vm.new_array(&[]),
        missing: Cell::new(1),
        join,
        capability,
        keys: is_keyed.then(RefCell::default),
    };
    let shared = Object::with(vm, Kind::Object, vm.bare_shape, collected);
    let collected = unsafe { shared.data_unchecked::<Collected>() };
    let mut index = 0;
    let mut add = |value: Value| -> Result<()> {
        let promise = vm.call(resolve, constructor, &[value])?;
        if join == Join::Race {
            let list = [capability.resolve, capability.reject];
            return call_then(vm, promise, &list).map(drop);
        }
        collected.results.push_dense(vm, Value::UNDEFINED);
        let taken = Object::with(vm, Kind::Object, vm.bare_shape, Cell::new(Value::FALSE));
        let collector = |is_error: bool| -> Value {
            let captures = vec![
                shared.into(),
                Value::int(index),
                taken.into(),
                is_error.into(),
            ];
            vm.new_native(vm.key(""), 1, collect, captures).into()
        };
        let list = match join {
            Join::All => [collector(false), capability.reject],
            Join::Any => [capability.resolve, collector(true)],
            _ => [collector(false), collector(true)],
        };
        index += 1;
        collected.missing.set(collected.missing.get() + 1);
        call_then(vm, promise, &list).map(drop)
    };
    match source {
        Source::Iterator(iterator, next) => {
            while let Some(value) = vm.next_value(iterator, next)? {
                if let Err(thrown) = add(value) {
                    vm.close_iterator(iterator, true)?;
                    return Err(thrown);
                }
            }
        }
        Source::Object(object) => {
            for key in vm.own_keys(object)?.iter() {
                let own = vm.own_property(object, *key)?;
                if !own.is_some_and(|own| own.attributes.is_enumerable()) {
                    continue;
                }
                let value = vm.get(object, *key)?;
                if let Some(keys) = &collected.keys {
                    keys.borrow_mut().push(*key);
                }
                add(value)?;
            }
        }
    }
    if join != Join::Race {
        finish_collecting(vm, collected)?;
    }
    Ok(capability.promise)
}

/// Runs one of the functions that join promises.
fn joined(vm: &Vm, args: &Args, join: Join, is_keyed: bool) -> Result {
    let capability = vm.new_capability(args.this)?;
    let run = || {
        let resolve = vm.get_value(args.this, vm.key("resolve"))?;
        if callable(resolve).is_undefined() {
            return Err(vm.fail(ErrorKind::Type, "Promise resolve is not a function"));
        }
        let source = if is_keyed {
            let Some(object) = args.get(0).as_object() else {
                let message = format!("{} is not an object", vm.show(args.get(0)));
                return Err(vm.fail(ErrorKind::Type, &message));
            };
            Source::Object(object)
        } else {
            let (iterator, next) = vm.get_iterator(args.get(0))?;
            Source::Iterator(iterator, next)
        };
        join_all(vm, args.this, resolve, source, join, capability)
    };
    if run().is_err() {
        let error = vm.take_exception();
        vm.call(capability.reject, Value::UNDEFINED, &[error])?;
    }
    Ok(capability.promise)
}

/// `Promise.allKeyed`
fn all_keyed(vm: &Vm, args: &Args) -> Result {
    joined(vm, args, Join::All, true)
}

/// `Promise.allSettledKeyed`
fn all_settled_keyed(vm: &Vm, args: &Args) -> Result {
    joined(vm, args, Join::Settled, true)
}

/// `Promise.all`
fn all(vm: &Vm, args: &Args) -> Result {
    joined(vm, args, Join::All, false)
}

/// `Promise.allSettled`
fn all_settled(vm: &Vm, args: &Args) -> Result {
    joined(vm, args, Join::Settled, false)
}

/// `Promise.any`
fn any(vm: &Vm, args: &Args) -> Result {
    joined(vm, args, Join::Any, false)
}

/// `Promise.race`
fn race(vm: &Vm, args: &Args) -> Result {
    joined(vm, args, Join::Race, false)
}

/// Adds the constructor and its methods.
pub(super) fn install(vm: &Vm) {
    let proto = vm.proto(Proto::Promise);
    let promise = vm.add_constructor("Promise", 1, construct, proto);
    vm.add_methods(
        promise,
        &[
            ("all", 1, all),
            ("allKeyed", 1, all_keyed),
            ("allSettled", 1, all_settled),
            ("allSettledKeyed", 1, all_settled_keyed),
            ("any", 1, any),
            ("race", 1, race),
            ("reject", 1, reject),
            ("resolve", 1, resolve),
            ("try", 1, try_),
            ("withResolvers", 0, with_resolvers),
        ],
    );
    vm.add_getter(
        promise,
        vm.state.keys.species,
        "[Symbol.species]",
        super::itself,
    );
    vm.add_methods(
        proto,
        &[
            ("then", 2, then),
            ("catch", 1, catch),
            ("finally", 1, finally),
        ],
    );
    vm.add_tag(proto, "Promise");
}
