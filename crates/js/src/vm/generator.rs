//! Functions that pause: generators, async functions and async generators.

use super::stack::{FRAMES, Frame, REGISTERS};
use super::{ErrorKind, Proto, Vm};
use crate::builtins::promise::Reaction;
use crate::code::{Code, Env};
use crate::object::{Obj, Object};
use crate::value::{Kind, Result, Thrown, Value};
use gc::{Gc, Marker, Trace};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// How a generator goes on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum Resume {
    /// `next`
    Next = 0,
    /// `throw`
    Throw = 1,
    /// `return`
    Return = 2,
}

/// What a function that pauses is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    /// It was only called.
    Fresh,
    /// It waits at a `yield`.
    Paused,
    /// It waits for a promise.
    Waiting,
    /// It runs.
    Running,
    /// It is finished.
    Done,
    /// It is finished and waits for the value given to `return`.
    Returning,
}

/// A call of `next` and the like of an async generator.
#[derive(Clone, Copy)]
struct Request {
    /// The method.
    how: Resume,
    /// Its argument.
    value: Value,
    /// The promise it returned.
    promise: Obj,
}

unsafe impl Trace for Request {
    fn trace(&self, marker: &mut Marker) {
        self.value.trace(marker);
        self.promise.trace(marker);
    }
}

/// Who gets what the function returns.
enum Receiver {
    /// The caller of `next`.
    Caller,
    /// The promise of an async function.
    Promise(Obj),
    /// The calls of the methods of an async generator, the oldest first.
    Requests(RefCell<VecDeque<Request>>),
}

/// The data of a function that pauses.
pub struct GeneratorData {
    /// What it is doing.
    phase: Cell<Phase>,
    /// Whether the last yielded value is a finished result object.
    is_raw: Cell<bool>,
    /// The function and its registers while it does not run.
    saved: RefCell<Option<(Frame, Vec<Value>)>>,
    /// Who gets the results.
    receiver: Receiver,
}

unsafe impl Trace for GeneratorData {
    fn trace(&self, marker: &mut Marker) {
        if let Some((frame, registers)) = &*self.saved.borrow() {
            frame.trace(marker);
            registers.trace(marker);
        }
        match &self.receiver {
            Receiver::Caller => {}
            Receiver::Promise(promise) => promise.trace(marker),
            Receiver::Requests(requests) => {
                requests.borrow().iter().for_each(|one| one.trace(marker));
            }
        }
    }
}

/// Returns the data of an object known to be a function that pauses.
fn data(object: &Obj) -> &GeneratorData {
    unsafe { object.data_unchecked::<GeneratorData>() }
}

impl Vm {
    /// Makes an object for a function that pauses.
    fn new_paused(&self, proto: Option<Obj>, receiver: Receiver) -> Obj {
        let data = GeneratorData {
            phase: Cell::new(Phase::Fresh),
            is_raw: Cell::new(false),
            saved: RefCell::new(None),
            receiver,
        };
        Object::with(self, Kind::Object, self.root_shape(proto), data)
    }

    /// Makes the object a call of a generator returns.
    pub(super) fn new_generator(&self, proto: Obj, is_async: bool) -> Obj {
        let receiver = if is_async {
            Receiver::Requests(RefCell::default())
        } else {
            Receiver::Caller
        };
        self.new_paused(Some(proto), receiver)
    }

    /// Makes the object for a module that starts.
    pub(super) fn new_module_body(&self, is_async: bool) -> Obj {
        let receiver = if is_async {
            Receiver::Promise(self.new_promise())
        } else {
            Receiver::Caller
        };
        self.new_paused(None, receiver)
    }

    /// Returns the environment of a module that did not start yet.
    pub(super) fn module_env(body: Obj) -> Option<Gc<Env>> {
        let saved = body.data::<GeneratorData>()?.saved.borrow();
        let (frame, registers) = saved.as_ref()?;
        let op = frame.code.ops[frame.next.checked_sub(1)?];
        (op.code == Code::Start).then(|| unsafe { registers[usize::from(op.a)].cast::<Env>() })
    }

    /// Returns the promise of a paused async function.
    pub(super) fn promise_of_paused(body: Obj) -> Option<Obj> {
        match &body.data::<GeneratorData>()?.receiver {
            Receiver::Promise(promise) => Some(*promise),
            _ => None,
        }
    }

    /// Returns the promise of the async function that runs. Before its first
    /// `await` it has none, and one is made that nobody knows yet.
    pub(super) fn async_promise(&self, frame: &Frame) -> Obj {
        match frame
            .generator
            .as_ref()
            .map(|object| &data(object).receiver)
        {
            Some(Receiver::Promise(promise)) => *promise,
            _ => self.new_promise(),
        }
    }

    /// Takes the running function off the stack to go on later.
    pub(super) fn suspend(&self, object: Obj, phase: Phase, is_raw: bool) {
        let stack = &self.state.stack;
        let (base, count) = unsafe {
            let frame = &*stack.frame();
            (frame.base, frame.code.registers as usize)
        };
        let registers = unsafe { std::slice::from_raw_parts(stack.register(base), count) };
        let registers = registers.to_vec();
        let frame = stack.pop();
        self.heap.add_external(count * 8 + size_of::<Frame>());
        let data = data(&object);
        *data.saved.borrow_mut() = Some((frame, registers));
        data.phase.set(phase);
        data.is_raw.set(is_raw);
    }

    /// Lets the running function wait for a promise. Returns the promise its
    /// caller gets if this is the first time an async function waits.
    pub(super) fn suspend_for(&self, promise: Obj) -> Option<Obj> {
        let frame = self.state.stack.frame();
        let (object, result) = match unsafe { (*frame).generator } {
            Some(object) => (object, None),
            None => {
                let result = self.new_promise();
                let object = self.new_paused(None, Receiver::Promise(result));
                unsafe { (*frame).generator = Some(object) };
                (object, Some(result))
            }
        };
        self.suspend(object, Phase::Waiting, false);
        self.add_reaction(promise, Reaction::Resume(object));
        result
    }

    /// Puts a paused function back on the stack and runs it until it pauses
    /// again or ends. Its phase tells which of them happened.
    pub(super) fn go_on(&self, object: Obj, how: Resume, value: Value) -> Result {
        self.check_stack()?;
        let data = data(&object);
        let phase = data.phase.get();
        let stack = &self.state.stack;
        let base = stack.top();
        let too_deep = data.saved.borrow().as_ref().is_none_or(|(_, registers)| {
            base + registers.len() > REGISTERS || stack.depth() + 1 > FRAMES - 8
        });
        if too_deep {
            return Err(self.fail(ErrorKind::Range, "Maximum call stack size exceeded"));
        }
        let Some((mut frame, registers)) = data.saved.borrow_mut().take() else {
            return Err(Thrown);
        };
        unsafe {
            stack
                .register(base)
                .copy_from(registers.as_ptr(), registers.len());
        }
        frame.base = base;
        frame.old_top = base;
        frame.is_entry = true;
        let mut fails = false;
        if phase != Phase::Fresh {
            let op = frame.code.ops[frame.next - 1];
            let to = base + usize::from(op.a);
            if op.code == Code::YieldRaw {
                unsafe {
                    stack.register(to).write(value);
                    stack.register(to + 1).write(Value::int(how as i32));
                }
            } else if how == Resume::Throw {
                self.state.exception.set(value);
                fails = true;
            } else {
                unsafe { stack.register(to).write(value) };
                frame.next += usize::from(how == Resume::Return);
            }
        }
        stack.set_top(base + registers.len());
        stack.push(frame);
        data.phase.set(Phase::Running);
        let before = self.state.realm.get();
        let result = self.run(fails);
        self.state.realm.set(before);
        if data.phase.get() == Phase::Running {
            data.phase.set(Phase::Done);
        }
        result
    }

    /// Lets a generator go on. Returns the result object of `next` and the
    /// like.
    ///
    /// # Errors
    ///
    /// Fails when the generator throws or is running already.
    pub fn resume(&self, generator: Value, how: Resume, value: Value) -> Result {
        let object = generator.as_object().filter(|object| {
            object
                .data::<GeneratorData>()
                .is_some_and(|data| matches!(data.receiver, Receiver::Caller))
        });
        let Some(object) = object else {
            return Err(self.fail(ErrorKind::Type, "The value is not a generator"));
        };
        let data = data(&object);
        let phase = data.phase.get();
        if phase == Phase::Running {
            return Err(self.fail(ErrorKind::Type, "Generator is already running"));
        }
        if phase == Phase::Fresh && how != Resume::Next {
            data.phase.set(Phase::Done);
            *data.saved.borrow_mut() = None;
        }
        if data.phase.get() == Phase::Done {
            return match how {
                Resume::Next => Ok(self.new_iterator_result(Value::UNDEFINED, true).into()),
                Resume::Throw => Err(self.throw(value)),
                Resume::Return => Ok(self.new_iterator_result(value, true).into()),
            };
        }
        let value = self.go_on(object, how, value)?;
        let is_done = data.phase.get() == Phase::Done;
        if !is_done && data.is_raw.get() {
            return Ok(value);
        }
        Ok(self.new_iterator_result(value, is_done).into())
    }

    /// Lets a function go on that waited for a promise.
    pub(crate) fn resume_async(&self, object: Obj, how: Resume, value: Value) {
        let data = data(&object);
        if data.phase.get() == Phase::Returning {
            data.phase.set(Phase::Done);
            let result = match how {
                Resume::Throw => Err(self.throw(value)),
                _ => Ok(value),
            };
            self.answer(object, result);
            return self.serve(object);
        }
        let result = self.go_on(object, how, value);
        match &data.receiver {
            Receiver::Promise(promise) => {
                if result.is_err() {
                    data.phase.set(Phase::Done);
                    let error = self.take_exception();
                    self.reject_promise(*promise, error);
                }
            }
            _ => {
                if data.phase.get() != Phase::Waiting {
                    self.answer(object, result);
                    self.serve(object);
                }
            }
        }
    }

    /// Calls a method of an async generator. Returns the promise for its
    /// result.
    pub fn request(&self, generator: Value, how: Resume, value: Value) -> Obj {
        let promise = self.new_promise();
        let object = generator
            .as_object()
            .filter(|object| object.data::<GeneratorData>().is_some());
        if let Some(object) = object
            && let Receiver::Requests(requests) = &data(&object).receiver
        {
            requests.borrow_mut().push_back(Request {
                how,
                value,
                promise,
            });
            self.serve(object);
            return promise;
        }
        let error = self.new_error(ErrorKind::Type, "The value is not an async generator");
        self.reject_promise(promise, error.into());
        promise
    }

    /// Returns the oldest call an async generator has not answered.
    fn oldest_request(object: Obj) -> Option<Request> {
        match &data(&object).receiver {
            Receiver::Requests(requests) => requests.borrow().front().copied(),
            _ => None,
        }
    }

    /// Settles the promise of the oldest call of an async generator.
    fn answer(&self, object: Obj, result: Result) {
        let Some(request) = Self::oldest_request(object) else {
            return;
        };
        if let Receiver::Requests(requests) = &data(&object).receiver {
            requests.borrow_mut().pop_front();
        }
        match result {
            Ok(value) => {
                let is_done = data(&object).phase.get() == Phase::Done;
                let result = self.new_iterator_result(value, is_done);
                self.resolve_promise(request.promise, result.into());
            }
            Err(Thrown) => {
                let error = self.take_exception();
                self.reject_promise(request.promise, error);
            }
        }
    }

    /// Answers the calls of an async generator until it waits or none is left.
    fn serve(&self, object: Obj) {
        let data = data(&object);
        while let Some(request) = Self::oldest_request(object) {
            if data.phase.get() == Phase::Fresh && request.how != Resume::Next {
                data.phase.set(Phase::Done);
                *data.saved.borrow_mut() = None;
            }
            let result = match (data.phase.get(), request.how) {
                (Phase::Running | Phase::Waiting | Phase::Returning, _) => return,
                (Phase::Done, Resume::Next) => Ok(Value::UNDEFINED),
                (Phase::Done, Resume::Throw) => Err(self.throw(request.value)),
                (Phase::Done, Resume::Return) => match self.promise_of(request.value) {
                    Ok(promise) => {
                        data.phase.set(Phase::Returning);
                        return self.add_reaction(promise, Reaction::Resume(object));
                    }
                    Err(thrown) => Err(thrown),
                },
                (Phase::Fresh | Phase::Paused, how) => {
                    let result = self.go_on(object, how, request.value);
                    if data.phase.get() == Phase::Waiting {
                        return;
                    }
                    result
                }
            };
            self.answer(object, result);
        }
    }

    /// Returns the async iterator of a value and its method `next`. Other
    /// iterators are wrapped.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be iterated over.
    pub fn get_async_iterator(&self, value: Value) -> Result<(Value, Value)> {
        let next = self.state.keys.next;
        let Some(method) = self.get_method(value, self.state.keys.async_iterator)? else {
            let inner = self.get_iterator(value)?;
            let shape = self.root_shape(Some(self.proto(Proto::AsyncFromSyncIterator)));
            let wrapper = Object::with(self, Kind::Object, shape, inner);
            return Ok((wrapper.into(), self.get(wrapper, next)?));
        };
        let iterator = self.call(method, value, &[])?;
        let Some(object) = iterator.as_object() else {
            let message = "Result of the Symbol.asyncIterator method is not an object";
            return Err(self.fail(ErrorKind::Type, message));
        };
        Ok((iterator, self.get(object, next)?))
    }
}
