//! `WritableStream`, its writer and its controller.

use super::{Held, Queue, held, is_pending, mark_handled, object};
use crate::abort;
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// The interface of the streams.
const STREAM: Interface = Interface::named("WritableStream");
/// The interface of writers.
const WRITER: Interface = Interface::named("WritableStreamDefaultWriter");

/// How a stream stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Chunks can be written.
    Writable,
    /// It is over.
    Closed,
    /// It will fail once the sink has finished what it does.
    Erroring,
    /// It failed.
    Errored,
}

/// A wish to abort a stream.
#[derive(Clone, Copy)]
struct Abort {
    /// The promise for the end.
    promise: Obj,
    /// Why.
    reason: Value,
    /// Whether the stream was failing already.
    was_erroring: bool,
}

unsafe impl Trace for Abort {
    fn trace(&self, marker: &mut Marker) {
        self.promise.trace(marker);
        self.reason.trace(marker);
    }
}

/// The data of a stream.
pub struct Stream {
    /// How it stands.
    pub state: Cell<State>,
    /// Why it failed.
    pub error: Cell<Value>,
    /// The writer it is locked to.
    pub writer: Cell<Option<Obj>>,
    /// The controller.
    controller: Cell<Option<Obj>>,
    /// Whether enough waits.
    is_full: Cell<bool>,
    /// The promise of who wants to end it.
    close: Cell<Option<Obj>>,
    /// That promise once the sink ends.
    closing: Cell<Option<Obj>>,
    /// The promise of the chunk the sink writes.
    writing: Cell<Option<Obj>>,
    /// The promises of the chunks that wait.
    writes: RefCell<VecDeque<Obj>>,
    /// The wish to abort it.
    abort: Cell<Option<Abort>>,
}

unsafe impl Trace for Stream {
    fn trace(&self, marker: &mut Marker) {
        self.error.trace(marker);
        for one in [
            &self.writer,
            &self.controller,
            &self.close,
            &self.closing,
            &self.writing,
        ] {
            one.trace(marker);
        }
        for promise in &*self.writes.borrow() {
            promise.trace(marker);
        }
        self.abort.trace(marker);
    }
}

/// The data of a writer.
pub struct Writer {
    /// The stream, until the writer lets go of it.
    pub stream: Cell<Option<Obj>>,
    /// The promise for the end.
    pub closed: Cell<Obj>,
    /// The promise for space.
    pub ready: Cell<Obj>,
}

unsafe impl Trace for Writer {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
        self.closed.trace(marker);
        self.ready.trace(marker);
    }
}

/// Where the chunks go.
#[derive(Clone, Copy)]
pub enum Sink {
    /// Nowhere anymore.
    Gone,
    /// An object of a program with its methods.
    Program {
        /// The object.
        object: Value,
        /// Writes a chunk.
        write: Value,
        /// Ends.
        close: Value,
        /// Gives up.
        abort: Value,
    },
    /// Functions of the engine.
    Native {
        /// Writes a chunk.
        write: fn(&Web, &Held, Value) -> Obj,
        /// Ends.
        close: fn(&Web, &Held) -> Obj,
        /// Gives up for a reason.
        abort: fn(&Web, &Held, Value) -> Obj,
        /// What all get.
        held: Held,
    },
}

unsafe impl Trace for Sink {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Sink::Gone => {}
            Sink::Program {
                object,
                write,
                close,
                abort,
            } => [object, write, close, abort]
                .into_iter()
                .for_each(|value| value.trace(marker)),
            Sink::Native { held, .. } => held.iter().for_each(|value| value.trace(marker)),
        }
    }
}

/// The data of a controller.
pub struct Controller {
    /// The stream.
    stream: Obj,
    /// What stops the sink.
    signal: Obj,
    /// What waits to be written.
    queue: Queue,
    /// Whether the sink is ready.
    is_started: Cell<bool>,
    /// How much may wait.
    high: f64,
    /// Returns the size of a chunk.
    size: Cell<Value>,
    /// The sink.
    sink: Cell<Sink>,
}

unsafe impl Trace for Controller {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
        self.signal.trace(marker);
        self.queue.trace(marker);
        self.size.trace(marker);
        self.sink.get().trace(marker);
    }
}

/// Returns the data of a stream.
pub fn stream(object: &Obj) -> &Stream {
    data::<Stream>(object).expect("the object is a writable stream")
}

/// Returns the data of a writer.
pub fn writer(object: &Obj) -> &Writer {
    data::<Writer>(object).expect("the object is a writer")
}

/// Returns the data of a controller.
fn controller(object: &Obj) -> &Controller {
    data::<Controller>(object).expect("the object is a controller")
}

impl Default for Stream {
    fn default() -> Stream {
        Stream {
            state: Cell::new(State::Writable),
            error: Cell::new(Value::UNDEFINED),
            writer: Cell::new(None),
            controller: Cell::new(None),
            is_full: Cell::new(false),
            close: Cell::new(None),
            closing: Cell::new(None),
            writing: Cell::new(None),
            writes: RefCell::default(),
            abort: Cell::new(None),
        }
    }
}

impl Stream {
    /// Returns the controller.
    pub fn controller(&self) -> Obj {
        self.controller.get().expect("the stream has a controller")
    }

    /// Reports whether somebody wants to end it.
    pub fn is_closing(&self) -> bool {
        self.close.get().is_some() || self.closing.get().is_some()
    }

    /// Reports whether the sink does something.
    fn is_busy(&self) -> bool {
        self.writing.get().is_some() || self.closing.get().is_some()
    }

    /// Rejects the promises for the end.
    fn reject_end(&self, web: &Web) {
        if let Some(promise) = self.close.take() {
            web.reject_promise(promise, self.error.get());
        }
        if let Some(object) = self.writer.get() {
            let closed = writer(&object).closed.get();
            web.reject_promise(closed, self.error.get());
            mark_handled(closed);
        }
    }

    /// Notes whether enough waits.
    fn set_full(&self, web: &Web, is_full: bool) {
        if let Some(object) = self.writer.get()
            && is_full != self.is_full.get()
        {
            let ready = &writer(&object).ready;
            if is_full {
                ready.set(web.new_promise());
            } else {
                web.resolve_promise(ready.get(), Value::UNDEFINED);
            }
        }
        self.is_full.set(is_full);
    }
}

/// Replaces a promise by one that is rejected, or rejects it if it waits.
fn ensure_rejected(web: &Web, place: &Cell<Obj>, error: Value) {
    if is_pending(place.get()) {
        web.reject_promise(place.get(), error);
        mark_handled(place.get());
    } else {
        place.set(web.rejected_quietly(error));
    }
}

/// Lets a stream fail as soon as the sink has finished what it does.
fn start_erroring(web: &Web, object: Obj, reason: Value) {
    let own = stream(&object);
    own.state.set(State::Erroring);
    own.error.set(reason);
    if let Some(object) = own.writer.get() {
        ensure_rejected(web, &writer(&object).ready, reason);
    }
    let is_started = controller(&own.controller()).is_started.get();
    if !own.is_busy() && is_started {
        finish_erroring(web, object);
    }
}

/// Lets a stream fail now.
fn finish_erroring(web: &Web, object: Obj) {
    let own = stream(&object);
    own.state.set(State::Errored);
    let controller_object = own.controller();
    let controller = controller(&controller_object);
    controller.queue.clear();
    let error = own.error.get();
    loop {
        let write = own.writes.borrow_mut().pop_front();
        let Some(write) = write else { break };
        web.reject_promise(write, error);
    }
    let Some(abort) = own.abort.take() else {
        return own.reject_end(web);
    };
    if abort.was_erroring {
        web.reject_promise(abort.promise, error);
        return own.reject_end(web);
    }
    let result = match controller.sink.get() {
        Sink::Gone => web.resolved(Value::UNDEFINED),
        Sink::Program {
            object,
            abort: function,
            ..
        } => web.run_algorithm(function, object, &[abort.reason]),
        Sink::Native {
            abort: function,
            held,
            ..
        } => function(web, &held, abort.reason),
    };
    controller.forget();
    let kept = held([object.into(), abort.promise.into()]);
    web.when_settled(result, kept, |vm, result, held| {
        let (web, promise) = (Web::of(vm), super::object(held[1]));
        match result {
            Ok(_) => web.resolve_promise(promise, Value::UNDEFINED),
            Err(error) => web.reject_promise(promise, error),
        }
        stream(&super::object(held[0])).reject_end(web);
    });
}

/// Lets a stream fail because its sink did.
fn deal_with_rejection(web: &Web, object: Obj, error: Value) {
    if stream(&object).state.get() == State::Writable {
        start_erroring(web, object, error);
    } else {
        finish_erroring(web, object);
    }
}

/// Gives up a stream.
pub fn abort(web: &Web, object: Obj, reason: Value) -> Obj {
    let own = stream(&object);
    let is_over = || matches!(own.state.get(), State::Closed | State::Errored);
    if is_over() {
        return web.resolved(Value::UNDEFINED);
    }
    abort::abort(web, controller(&own.controller()).signal, reason);
    if is_over() {
        return web.resolved(Value::UNDEFINED);
    }
    if let Some(abort) = own.abort.get() {
        return abort.promise;
    }
    let was_erroring = own.state.get() == State::Erroring;
    let promise = web.new_promise();
    own.abort.set(Some(Abort {
        promise,
        reason: if was_erroring {
            Value::UNDEFINED
        } else {
            reason
        },
        was_erroring,
    }));
    if !was_erroring {
        start_erroring(web, object, reason);
    }
    promise
}

/// Ends a stream once everything was written.
pub fn close(web: &Web, object: Obj) -> Obj {
    let own = stream(&object);
    if matches!(own.state.get(), State::Closed | State::Errored) {
        return web.rejected(web.type_error("The stream is over"));
    }
    let promise = web.new_promise();
    own.close.set(Some(promise));
    if let Some(object) = own.writer.get()
        && own.is_full.get()
        && own.state.get() == State::Writable
    {
        web.resolve_promise(writer(&object).ready.get(), Value::UNDEFINED);
    }
    let target = own.controller();
    let added = controller(&target).queue.push(web, None, 0.0);
    debug_assert!(added.is_ok());
    advance(web, target);
    promise
}

/// Ends a stream unless it is ending, and fails if it failed.
pub fn close_or_error(web: &Web, object: Obj) -> Obj {
    let own = stream(&object);
    if own.is_closing() || own.state.get() == State::Closed {
        return web.resolved(Value::UNDEFINED);
    }
    if own.state.get() == State::Errored {
        return web.rejected(own.error.get());
    }
    close(web, object)
}

/// Writes a chunk for a writer.
pub fn write(web: &Web, object: Obj, chunk: Value) -> Obj {
    let own = writer(&object);
    let fail = |message: &str| web.rejected(web.type_error(message));
    let Some(target) = own.stream.get() else {
        return fail("The writer was released");
    };
    let stream = stream(&target);
    let target = stream.controller();
    let controller = controller(&target);
    let size = controller.size.get();
    let size = if size.is_undefined() {
        1.0
    } else {
        let size = web.call(size, Value::UNDEFINED, &[chunk]);
        match size.and_then(|size| web.to_number(size)) {
            Ok(size) => size,
            Err(_) => {
                let error = web.take_exception();
                fail_if_writable(web, target, error);
                1.0
            }
        }
    };
    if own.stream.get().is_none() {
        return fail("The writer was released");
    }
    let state = stream.state.get();
    if state == State::Errored {
        return web.rejected(stream.error.get());
    }
    if stream.is_closing() || state == State::Closed {
        return fail("The stream is closing or closed");
    }
    if state == State::Erroring {
        return web.rejected(stream.error.get());
    }
    let promise = web.new_promise();
    stream.writes.borrow_mut().push_back(promise);
    if controller.queue.push(web, Some(chunk), size).is_err() {
        let error = web.take_exception();
        fail_if_writable(web, target, error);
        return promise;
    }
    if !stream.is_closing() && stream.state.get() == State::Writable {
        stream.set_full(web, controller.is_full());
    }
    advance(web, target);
    promise
}

impl Controller {
    /// Lets go of the sink.
    fn forget(&self) {
        self.sink.set(Sink::Gone);
        self.size.set(Value::UNDEFINED);
    }

    /// Reports whether enough waits.
    fn is_full(&self) -> bool {
        self.high - self.queue.total.get() <= 0.0
    }
}

/// Lets a stream fail if chunks can be written to it.
pub fn fail_if_writable(web: &Web, object: Obj, error: Value) {
    let own = controller(&object);
    if stream(&own.stream).state.get() == State::Writable {
        own.forget();
        start_erroring(web, own.stream, error);
    }
}

/// Gives the sink the next chunk or ends it.
fn advance(web: &Web, object: Obj) {
    let own = controller(&object);
    let stream = stream(&own.stream);
    if !own.is_started.get() || stream.writing.get().is_some() {
        return;
    }
    if stream.state.get() == State::Erroring {
        return finish_erroring(web, own.stream);
    }
    match own.queue.first() {
        None => {}
        Some(None) => end(web, object),
        Some(Some(chunk)) => write_next(web, object, chunk),
    }
}

/// Ends the sink.
fn end(web: &Web, object: Obj) {
    let own = controller(&object);
    let target = stream(&own.stream);
    target.closing.set(target.close.take());
    own.queue.pop();
    let result = match own.sink.get() {
        Sink::Gone => web.resolved(Value::UNDEFINED),
        Sink::Program { object, close, .. } => web.run_algorithm(close, object, &[]),
        Sink::Native { close, held, .. } => close(web, &held),
    };
    own.forget();
    web.when_settled(result, held([own.stream.into()]), |vm, result, held| {
        let (web, object) = (Web::of(vm), super::object(held[0]));
        let own = stream(&object);
        let closing = own.closing.take().expect("the sink was ending");
        match result {
            Ok(_) => {
                web.resolve_promise(closing, Value::UNDEFINED);
                if own.state.get() == State::Erroring {
                    own.error.set(Value::UNDEFINED);
                    if let Some(abort) = own.abort.take() {
                        web.resolve_promise(abort.promise, Value::UNDEFINED);
                    }
                }
                own.state.set(State::Closed);
                if let Some(object) = own.writer.get() {
                    web.resolve_promise(writer(&object).closed.get(), Value::UNDEFINED);
                }
            }
            Err(error) => {
                web.reject_promise(closing, error);
                if let Some(abort) = own.abort.take() {
                    web.reject_promise(abort.promise, error);
                }
                deal_with_rejection(web, object, error);
            }
        }
    });
}

/// Gives the sink a chunk.
fn write_next(web: &Web, object: Obj, chunk: Value) {
    let own = controller(&object);
    let target = stream(&own.stream);
    target.writing.set(target.writes.borrow_mut().pop_front());
    let result = match own.sink.get() {
        Sink::Gone => web.resolved(Value::UNDEFINED),
        Sink::Program {
            object: sink,
            write,
            ..
        } => web.run_algorithm(write, sink, &[chunk, object.into()]),
        Sink::Native { write, held, .. } => write(web, &held, chunk),
    };
    web.when_settled(result, held([object.into()]), |vm, result, held| {
        let (web, object) = (Web::of(vm), super::object(held[0]));
        let own = controller(&object);
        let target = stream(&own.stream);
        if result.is_err() && target.state.get() == State::Writable {
            own.forget();
        }
        let writing = target.writing.take().expect("the sink was writing");
        match result {
            Ok(_) => {
                web.resolve_promise(writing, Value::UNDEFINED);
                own.queue.pop();
                if !target.is_closing() && target.state.get() == State::Writable {
                    target.set_full(web, own.is_full());
                }
                advance(web, object);
            }
            Err(error) => {
                web.reject_promise(writing, error);
                deal_with_rejection(web, own.stream, error);
            }
        }
    });
}

/// Gives a stream a controller and starts the sink.
///
/// # Errors
///
/// Fails when the sink does.
pub fn start(
    web: &Web,
    target: Obj,
    sink: Sink,
    high: f64,
    size: Value,
    begin: impl FnOnce(Obj) -> Result,
) -> Result<Obj> {
    let made = Controller {
        stream: target,
        signal: abort::new_signal(web),
        queue: Queue::default(),
        is_started: Cell::new(false),
        high,
        size: Cell::new(size),
        sink: Cell::new(sink),
    };
    let interface = Interface::named("WritableStreamDefaultController");
    let object = web.new_platform(interface, made);
    let own = stream(&target);
    own.controller.set(Some(object));
    own.set_full(web, controller(&object).is_full());
    let started = begin(object)?;
    let started = web.resolved(started);
    web.when_settled(started, held([object.into()]), |vm, result, held| {
        let (web, object) = (Web::of(vm), super::object(held[0]));
        controller(&object).is_started.set(true);
        match result {
            Ok(_) => advance(web, object),
            Err(error) => deal_with_rejection(web, controller(&object).stream, error),
        }
    });
    Ok(object)
}

/// Makes a stream whose chunks go to the engine. Returns it with its
/// controller.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn new_native(web: &Web, sink: Sink, high: f64) -> Result<(Obj, Obj)> {
    let made = web.new_platform(STREAM, Stream::default());
    let begin = |_| Ok(Value::UNDEFINED);
    let controller = start(web, made, sink, high, Value::UNDEFINED, begin)?;
    Ok((made, controller))
}

/// Makes a `WritableStream`.
fn new_stream(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let (sink, strategy) = (args[0], args[1]);
    let abort = web.algorithm(sink, "abort")?;
    let close = web.algorithm(sink, "close")?;
    let begin = web.algorithm(sink, "start")?;
    let kind = match sink.as_object() {
        Some(object) => web.get(object, web.key("type"))?,
        None => Value::UNDEFINED,
    };
    let write = web.algorithm(sink, "write")?;
    if !kind.is_undefined() {
        return Err(web.fail(ErrorKind::Range, "Invalid type is specified"));
    }
    let made = web.new_platform_with(proto, STREAM, Stream::default());
    let given = Sink::Program {
        object: sink,
        write,
        close,
        abort,
    };
    let size = web.field(strategy, "size");
    let high = web.high_water_mark(strategy, 1.0)?;
    start(web, made, given, high, size, |controller| {
        if begin.is_undefined() {
            return Ok(Value::UNDEFINED);
        }
        web.call(begin, sink, &[controller.into()])
    })?;
    Ok(made.into())
}

/// Locks a stream to a new writer.
///
/// # Errors
///
/// Fails if it is locked already.
pub fn acquire(web: &Web, proto: Option<Obj>, target: Obj) -> Result<Obj> {
    let own = stream(&target);
    if own.writer.get().is_some() {
        return Err(web.fail(ErrorKind::Type, "The stream is locked to a writer"));
    }
    let done = || web.resolved(Value::UNDEFINED);
    let failed = || web.rejected_quietly(own.error.get());
    let (ready, closed) = match own.state.get() {
        State::Writable if !own.is_closing() && own.is_full.get() => {
            (web.new_promise(), web.new_promise())
        }
        State::Writable => (done(), web.new_promise()),
        State::Erroring => (failed(), web.new_promise()),
        State::Closed => (done(), done()),
        State::Errored => (failed(), failed()),
    };
    let made = Writer {
        stream: Cell::new(Some(target)),
        closed: Cell::new(closed),
        ready: Cell::new(ready),
    };
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(WRITER));
    let object = web.new_platform_with(proto, WRITER, made);
    own.writer.set(Some(object));
    Ok(object)
}

/// Lets a writer go.
pub fn release(web: &Web, object: Obj) {
    let own = writer(&object);
    let Some(target) = own.stream.take() else {
        return;
    };
    let error = web.type_error("The writer was released");
    ensure_rejected(web, &own.ready, error);
    ensure_rejected(web, &own.closed, error);
    stream(&target).writer.set(None);
}

/// Returns the stream of a writer.
fn stream_of(web: &Web, this: Obj) -> Result<Obj> {
    let found = writer(&this).stream.get();
    found.ok_or_else(|| web.fail(ErrorKind::Type, "The writer was released"))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "WritableStream",
        &[
            call(NEW, new_stream),
            call("locked", |_, this, _| {
                Ok(stream(&this).writer.get().is_some().into())
            }),
            call("abort", |web, this, args| {
                if stream(&this).writer.get().is_some() {
                    return Err(web.fail(ErrorKind::Type, "The stream is locked"));
                }
                Ok(abort(web, this, args[0]).into())
            }),
            call("close", |web, this, _| {
                let own = stream(&this);
                if own.writer.get().is_some() || own.is_closing() {
                    return Err(web.fail(ErrorKind::Type, "The stream is locked or closing"));
                }
                Ok(close(web, this).into())
            }),
            call("getWriter", |web, this, _| {
                acquire(web, None, this).map(Value::from)
            }),
        ],
    ),
    (
        "WritableStreamDefaultWriter",
        &[
            call(NEW, |web, proto, args| {
                acquire(web, Some(proto), object(args[0])).map(Value::from)
            }),
            call("closed", |_, this, _| Ok(writer(&this).closed.get().into())),
            call("ready", |_, this, _| Ok(writer(&this).ready.get().into())),
            call("desiredSize", |web, this, _| {
                let target = stream_of(web, this)?;
                let own = stream(&target);
                Ok(match own.state.get() {
                    State::Errored | State::Erroring => Value::NULL,
                    State::Closed => Value::ZERO,
                    State::Writable => {
                        let object = own.controller();
                        let controller = controller(&object);
                        Value::number(controller.high - controller.queue.total.get())
                    }
                })
            }),
            call("abort", |web, this, args| {
                Ok(abort(web, stream_of(web, this)?, args[0]).into())
            }),
            call("close", |web, this, _| {
                let target = stream_of(web, this)?;
                if stream(&target).is_closing() {
                    return Err(web.fail(ErrorKind::Type, "The stream is closing"));
                }
                Ok(close(web, target).into())
            }),
            call("releaseLock", |web, this, _| {
                release(web, this);
                Ok(Value::UNDEFINED)
            }),
            call("write", |web, this, args| {
                Ok(write(web, this, args[0]).into())
            }),
        ],
    ),
    (
        "WritableStreamDefaultController",
        &[
            call("signal", |_, this, _| Ok(controller(&this).signal.into())),
            call("error", |web, this, args| {
                fail_if_writable(web, this, args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
