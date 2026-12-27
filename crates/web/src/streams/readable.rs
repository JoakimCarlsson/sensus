//! `ReadableStream`, its readers and the controller for chunks of any kind.

use super::bytes::{self, ByteController};
use super::{Held, Queue, held, mark_handled, object, pipe, tee};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{List, Marker, Trace};
use js::object::{Obj, Object};
use js::shape::Attributes;
use js::value::{Kind, Result, Value};
use js::vm::{Args, ErrorKind, Proto, Vm};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// The interface of the streams.
const STREAM: Interface = Interface::named("ReadableStream");
/// The interface of readers for chunks of any kind.
const READER: Interface = Interface::named("ReadableStreamDefaultReader");
/// The interface of readers for bytes.
const BYTE_READER: Interface = Interface::named("ReadableStreamBYOBReader");
/// The interface of controllers for chunks of any kind.
const CONTROLLER: Interface = Interface::named("ReadableStreamDefaultController");

/// How a stream stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// More may come.
    Readable,
    /// It is over.
    Closed,
    /// It failed.
    Errored,
}

/// The data of a stream.
pub struct Stream {
    /// How it stands.
    pub state: Cell<State>,
    /// Why it failed.
    pub error: Cell<Value>,
    /// The reader it is locked to.
    pub reader: Cell<Option<Obj>>,
    /// The controller.
    controller: Cell<Option<Obj>>,
    /// Whether somebody read from it.
    pub is_disturbed: Cell<bool>,
}

unsafe impl Trace for Stream {
    fn trace(&self, marker: &mut Marker) {
        self.error.trace(marker);
        self.reader.trace(marker);
        self.controller.trace(marker);
    }
}

/// What a reader gets.
#[derive(Clone, Copy)]
pub enum Outcome {
    /// A chunk.
    Chunk(Value),
    /// The end, perhaps with what was given to be filled.
    Close(Value),
    /// An error.
    Error(Value),
}

/// Somebody who waits for a chunk.
#[derive(Clone, Copy)]
pub enum Request {
    /// A promise of a program.
    Promise(Obj),
    /// A function of the engine.
    Native(fn(&Web, Outcome, &Held), Held),
}

unsafe impl Trace for Request {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Request::Promise(promise) => promise.trace(marker),
            Request::Native(_, held) => held.iter().for_each(|value| value.trace(marker)),
        }
    }
}

impl Request {
    /// Hands over what was waited for.
    pub fn settle(self, web: &Web, outcome: Outcome) {
        match (self, outcome) {
            (Request::Native(run, held), outcome) => run(web, outcome, &held),
            (Request::Promise(promise), Outcome::Chunk(chunk)) => {
                let result = web.new_iterator_result(chunk, false);
                web.resolve_promise(promise, result.into());
            }
            (Request::Promise(promise), Outcome::Close(chunk)) => {
                let result = web.new_iterator_result(chunk, true);
                web.resolve_promise(promise, result.into());
            }
            (Request::Promise(promise), Outcome::Error(error)) => {
                web.reject_promise(promise, error);
            }
        }
    }
}

/// The data of a reader.
pub struct Reader {
    /// The stream, until the reader lets go of it.
    pub stream: Cell<Option<Obj>>,
    /// The promise for the end.
    pub closed: Cell<Obj>,
    /// Who waits.
    pub requests: RefCell<VecDeque<Request>>,
    /// Whether it gives the memory for the bytes.
    pub fills: bool,
}

unsafe impl Trace for Reader {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
        self.closed.trace(marker);
        for request in &*self.requests.borrow() {
            request.trace(marker);
        }
    }
}

/// Where the chunks come from.
#[derive(Clone, Copy)]
pub enum Source {
    /// Nowhere anymore.
    Gone,
    /// An object of a program with its methods.
    Program {
        /// The object.
        object: Value,
        /// Asks for more.
        pull: Value,
        /// Is told that nobody wants more.
        cancel: Value,
    },
    /// Functions of the engine.
    Native {
        /// Asks for more; gets the controller.
        pull: fn(&Web, &Held, Obj) -> Obj,
        /// Is told that nobody wants more, and why.
        cancel: fn(&Web, &Held, Value) -> Obj,
        /// What both get.
        held: Held,
    },
}

unsafe impl Trace for Source {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Source::Gone => {}
            Source::Program {
                object,
                pull,
                cancel,
            } => {
                object.trace(marker);
                pull.trace(marker);
                cancel.trace(marker);
            }
            Source::Native { held, .. } => held.iter().for_each(|value| value.trace(marker)),
        }
    }
}

impl Source {
    /// Asks for more.
    pub fn pull(self, web: &Web, controller: Obj) -> Obj {
        match self {
            Source::Gone => web.resolved(Value::UNDEFINED),
            Source::Program { object, pull, .. } => {
                web.run_algorithm(pull, object, &[controller.into()])
            }
            Source::Native { pull, held, .. } => pull(web, &held, controller),
        }
    }

    /// Tells it that nobody wants more.
    pub fn cancel(self, web: &Web, reason: Value) -> Obj {
        match self {
            Source::Gone => web.resolved(Value::UNDEFINED),
            Source::Program { object, cancel, .. } => web.run_algorithm(cancel, object, &[reason]),
            Source::Native { cancel, held, .. } => cancel(web, &held, reason),
        }
    }
}

/// The data of a controller for chunks of any kind.
pub struct Controller {
    /// The stream.
    pub stream: Obj,
    /// What waits to be read.
    queue: Queue,
    /// Whether the source is ready.
    is_started: Cell<bool>,
    /// Whether the stream ends after what waits.
    is_closing: Cell<bool>,
    /// Whether the source must be asked again.
    pulls_again: Cell<bool>,
    /// Whether the source was asked and did not answer.
    is_pulling: Cell<bool>,
    /// How much may wait.
    high: f64,
    /// Returns the size of a chunk.
    size: Cell<Value>,
    /// The source.
    source: Cell<Source>,
}

unsafe impl Trace for Controller {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
        self.queue.trace(marker);
        self.size.trace(marker);
        self.source.get().trace(marker);
    }
}

/// Returns the data of a stream.
pub fn stream(object: &Obj) -> &Stream {
    data::<Stream>(object).expect("the object is a readable stream")
}

/// Returns the data of a reader.
pub fn reader(object: &Obj) -> &Reader {
    data::<Reader>(object).expect("the object is a reader")
}

/// Returns the data of a controller.
pub fn controller(object: &Obj) -> &Controller {
    data::<Controller>(object).expect("the object is a controller")
}

/// Reports whether an object is a stream.
pub fn is_stream(object: Obj) -> bool {
    data::<Stream>(&object).is_some()
}

impl Stream {
    /// Makes the data of a stream without a controller.
    pub fn new() -> Stream {
        Stream {
            state: Cell::new(State::Readable),
            error: Cell::new(Value::UNDEFINED),
            reader: Cell::new(None),
            controller: Cell::new(None),
            is_disturbed: Cell::new(false),
        }
    }

    /// Returns the controller.
    pub fn controller(&self) -> Obj {
        self.controller.get().expect("the stream has a controller")
    }

    /// Sets the controller.
    pub fn set_controller(&self, controller: Obj) {
        self.controller.set(Some(controller));
    }

    /// Returns how many wait for a chunk with a kind of reader.
    pub fn waiting(&self, fills: bool) -> usize {
        self.reader.get().map_or(0, |object| {
            let reader = reader(&object);
            if reader.fills == fills {
                reader.requests.borrow().len()
            } else {
                0
            }
        })
    }

    /// Reports whether there is a reader of a kind.
    pub fn has_reader(&self, fills: bool) -> bool {
        self.reader
            .get()
            .is_some_and(|object| reader(&object).fills == fills)
    }

    /// Adds somebody who waits.
    pub fn wait(&self, request: Request) {
        if let Some(object) = self.reader.get() {
            reader(&object).requests.borrow_mut().push_back(request);
        }
    }

    /// Hands something to the one who waits longest.
    pub fn serve(&self, web: &Web, outcome: Outcome) {
        let Some(object) = self.reader.get() else {
            return;
        };
        let request = reader(&object).requests.borrow_mut().pop_front();
        if let Some(request) = request {
            request.settle(web, outcome);
        }
    }
}

/// Hands something to all who wait at a reader.
fn serve_all(web: &Web, reader: &Reader, outcome: Outcome) {
    let requests = Vec::from(reader.requests.take());
    let requests = List::from_vec(&web.heap, requests);
    for request in requests.iter() {
        request.settle(web, outcome);
    }
}

/// Ends a stream.
pub fn close(web: &Web, object: Obj) {
    let stream = stream(&object);
    stream.state.set(State::Closed);
    let Some(object) = stream.reader.get() else {
        return;
    };
    let reader = reader(&object);
    web.resolve_promise(reader.closed.get(), Value::UNDEFINED);
    if !reader.fills {
        serve_all(web, reader, Outcome::Close(Value::UNDEFINED));
    }
}

/// Lets a stream fail.
pub fn fail(web: &Web, object: Obj, error: Value) {
    let stream = stream(&object);
    stream.state.set(State::Errored);
    stream.error.set(error);
    let Some(object) = stream.reader.get() else {
        return;
    };
    let reader = reader(&object);
    web.reject_promise(reader.closed.get(), error);
    mark_handled(reader.closed.get());
    serve_all(web, reader, Outcome::Error(error));
}

/// Tells the source of a stream that nobody wants more.
pub fn cancel(web: &Web, object: Obj, reason: Value) -> Obj {
    let stream = stream(&object);
    stream.is_disturbed.set(true);
    match stream.state.get() {
        State::Closed => return web.resolved(Value::UNDEFINED),
        State::Errored => return web.rejected(stream.error.get()),
        State::Readable => {}
    }
    close(web, object);
    if let Some(object) = stream.reader.get()
        && reader(&object).fills
    {
        serve_all(web, reader(&object), Outcome::Close(Value::UNDEFINED));
    }
    let own = stream.controller();
    let result = if data::<ByteController>(&own).is_some() {
        bytes::cancel(web, own, reason)
    } else {
        let controller = controller(&own);
        controller.queue.clear();
        let result = controller.source.get().cancel(web, reason);
        controller.forget();
        result
    };
    let promise = web.new_promise();
    web.forward_end(result, promise);
    promise
}

impl Controller {
    /// Lets go of the source.
    fn forget(&self) {
        self.source.set(Source::Gone);
        self.size.set(Value::UNDEFINED);
    }

    /// Reports whether more can come.
    pub fn is_open(&self) -> bool {
        !self.is_closing.get() && stream(&self.stream).state.get() == State::Readable
    }

    /// Returns how much may still come before too much waits, or nothing if the
    /// stream failed.
    pub fn space(&self) -> Option<f64> {
        match stream(&self.stream).state.get() {
            State::Errored => None,
            State::Closed => Some(0.0),
            State::Readable => Some(self.high - self.queue.total.get()),
        }
    }

    /// Reports whether the source should be asked for more.
    pub fn wants_more(&self) -> bool {
        self.is_open()
            && self.is_started.get()
            && (stream(&self.stream).waiting(false) > 0
                || self.space().is_some_and(|space| space > 0.0))
    }
}

/// Asks the source for more if more is wanted.
fn pull(web: &Web, object: Obj) {
    let own = controller(&object);
    if !own.wants_more() {
        return;
    }
    if own.is_pulling.replace(true) {
        own.pulls_again.set(true);
        return;
    }
    let result = own.source.get().pull(web, object);
    web.when_settled(result, held([object.into()]), |vm, result, held| {
        let (web, object) = (Web::of(vm), super::object(held[0]));
        match result {
            Ok(_) => {
                controller(&object).is_pulling.set(false);
                if controller(&object).pulls_again.replace(false) {
                    pull(web, object);
                }
            }
            Err(error) => fail_from_source(web, object, error),
        }
    });
}

/// Lets a stream fail because its source did.
pub fn fail_from_source(web: &Web, object: Obj, error: Value) {
    let own = controller(&object);
    if stream(&own.stream).state.get() != State::Readable {
        return;
    }
    own.queue.clear();
    own.forget();
    fail(web, own.stream, error);
}

/// Adds a chunk. Does nothing once the stream is over.
///
/// # Errors
///
/// Fails when the size of the chunk cannot be told.
pub fn enqueue(web: &Web, object: Obj, chunk: Value) -> Result<()> {
    let own = controller(&object);
    if !own.is_open() {
        return Ok(());
    }
    let stream = stream(&own.stream);
    if stream.waiting(false) > 0 {
        stream.serve(web, Outcome::Chunk(chunk));
    } else {
        let size = own.size.get();
        let size = if size.is_undefined() {
            Ok(1.0)
        } else {
            let size = web.call(size, Value::UNDEFINED, &[chunk]);
            size.and_then(|size| web.to_number(size))
        };
        let added = size.and_then(|size| own.queue.push(web, Some(chunk), size));
        if added.is_err() {
            let error = web.take_exception();
            fail_from_source(web, object, error);
            return Err(web.throw(error));
        }
    }
    pull(web, object);
    Ok(())
}

/// Ends the stream once everything was read. Does nothing if it is over.
pub fn close_from_source(web: &Web, object: Obj) {
    let own = controller(&object);
    if !own.is_open() {
        return;
    }
    own.is_closing.set(true);
    if own.queue.is_empty() {
        own.forget();
        close(web, own.stream);
    }
}

/// Lets somebody who has a reader wait for the next chunk.
pub fn read(web: &Web, object: Obj, request: Request) {
    let stream = stream(&object);
    stream.is_disturbed.set(true);
    match stream.state.get() {
        State::Closed => return request.settle(web, Outcome::Close(Value::UNDEFINED)),
        State::Errored => return request.settle(web, Outcome::Error(stream.error.get())),
        State::Readable => {}
    }
    let object = stream.controller();
    if data::<ByteController>(&object).is_some() {
        return bytes::read(web, object, request);
    }
    let own = controller(&object);
    let Some(chunk) = own.queue.pop() else {
        stream.wait(request);
        return pull(web, object);
    };
    if own.is_closing.get() && own.queue.is_empty() {
        own.forget();
        close(web, own.stream);
    } else {
        pull(web, object);
    }
    request.settle(web, Outcome::Chunk(chunk));
}

/// Gives a stream a controller for chunks of any kind and starts the source.
///
/// # Errors
///
/// Fails when the source does.
pub fn start(
    web: &Web,
    target: Obj,
    source: Source,
    high: f64,
    size: Value,
    begin: impl FnOnce(Obj) -> Result,
) -> Result<Obj> {
    let made = Controller {
        stream: target,
        queue: Queue::default(),
        is_started: Cell::new(false),
        is_closing: Cell::new(false),
        pulls_again: Cell::new(false),
        is_pulling: Cell::new(false),
        high,
        size: Cell::new(size),
        source: Cell::new(source),
    };
    let object = web.new_platform(CONTROLLER, made);
    stream(&target).set_controller(object);
    let started = begin(object)?;
    let started = web.resolved(started);
    web.when_settled(started, held([object.into()]), |vm, result, held| {
        let (web, object) = (Web::of(vm), super::object(held[0]));
        match result {
            Ok(_) => {
                controller(&object).is_started.set(true);
                pull(web, object);
            }
            Err(error) => fail_from_source(web, object, error),
        }
    });
    Ok(object)
}

/// Makes a stream whose chunks come from the engine. Returns it with its
/// controller.
///
/// # Panics
///
/// Never, as nothing the engine does here fails.
pub fn new_native(web: &Web, source: Source, high: f64) -> (Obj, Obj) {
    let made = web.new_platform(STREAM, Stream::new());
    let controller = start(web, made, source, high, Value::UNDEFINED, |_| {
        Ok(Value::UNDEFINED)
    });
    (made, controller.expect("the source does not fail"))
}

/// Makes a `ReadableStream`.
fn new_stream(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let (source, strategy) = (args[0], args[1]);
    let auto = match source.as_object() {
        Some(object) => web.get(object, web.key("autoAllocateChunkSize"))?,
        None => Value::UNDEFINED,
    };
    let auto = if auto.is_undefined() {
        None
    } else {
        let number = web.to_number(auto)?.trunc();
        if !(0.0..=9_007_199_254_740_991.0).contains(&number) {
            let message = "autoAllocateChunkSize is out of range";
            return Err(web.fail(ErrorKind::Type, message));
        }
        Some(number as usize)
    };
    let cancel = web.algorithm(source, "cancel")?;
    let pull = web.algorithm(source, "pull")?;
    let begin = web.algorithm(source, "start")?;
    let kind = match source.as_object() {
        Some(object) => web.get(object, web.key("type"))?,
        None => Value::UNDEFINED,
    };
    let is_bytes = !kind.is_undefined();
    if is_bytes && !web.to_str(kind)?.is("bytes") {
        return Err(web.fail(ErrorKind::Type, "Invalid type is specified"));
    }
    let made = web.new_platform_with(proto, STREAM, Stream::new());
    let given = Source::Program {
        object: source,
        pull,
        cancel,
    };
    let begin = |controller: Obj| {
        if begin.is_undefined() {
            return Ok(Value::UNDEFINED);
        }
        web.call(begin, source, &[controller.into()])
    };
    let size = web.field(strategy, "size");
    if is_bytes {
        if !size.is_undefined() {
            let message = "A stream of bytes cannot have a size function";
            return Err(web.fail(ErrorKind::Range, message));
        }
        let high = web.high_water_mark(strategy, 0.0)?;
        if auto == Some(0) {
            let message = "autoAllocateChunkSize must be greater than 0";
            return Err(web.fail(ErrorKind::Type, message));
        }
        bytes::start(web, made, given, high, auto, begin)?;
    } else {
        let high = web.high_water_mark(strategy, 1.0)?;
        start(web, made, given, high, size, begin)?;
    }
    Ok(made.into())
}

/// Locks a stream to a new reader.
///
/// # Errors
///
/// Fails if it is locked already or cannot have such a reader.
pub fn acquire(web: &Web, proto: Option<Obj>, target: Obj, fills: bool) -> Result<Obj> {
    let stream = stream(&target);
    if stream.reader.get().is_some() {
        return Err(web.fail(ErrorKind::Type, "The stream is locked to a reader"));
    }
    if fills && data::<ByteController>(&stream.controller()).is_none() {
        let message = "The stream is not one of bytes";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let closed = match stream.state.get() {
        State::Readable => web.new_promise(),
        State::Closed => web.resolved(Value::UNDEFINED),
        State::Errored => web.rejected_quietly(stream.error.get()),
    };
    let made = Reader {
        stream: Cell::new(Some(target)),
        closed: Cell::new(closed),
        requests: RefCell::default(),
        fills,
    };
    let interface = if fills { BYTE_READER } else { READER };
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    let object = web.new_platform_with(proto, interface, made);
    stream.reader.set(Some(object));
    Ok(object)
}

/// Lets a reader go.
pub fn release(web: &Web, object: Obj) {
    let own = reader(&object);
    let Some(target) = own.stream.get() else {
        return;
    };
    let stream = stream(&target);
    let error = web.type_error("The reader was released");
    if stream.state.get() == State::Readable {
        web.reject_promise(own.closed.get(), error);
        mark_handled(own.closed.get());
    } else {
        own.closed.set(web.rejected_quietly(error));
    }
    if data::<ByteController>(&stream.controller()).is_some() {
        bytes::release(stream.controller());
    }
    stream.reader.set(None);
    own.stream.set(None);
    let error = web.type_error("The reader was released");
    serve_all(web, own, Outcome::Error(error));
}

/// Returns the stream of a reader.
fn stream_of(web: &Web, this: Obj) -> Result<Obj> {
    let found = reader(&this).stream.get();
    found.ok_or_else(|| web.fail(ErrorKind::Type, "The reader was released"))
}

/// Makes a stream of what a program goes over.
fn from(web: &Web, _: Obj, args: &[Value]) -> Result {
    let (iterator, next) = web.get_async_iterator(args[0])?;
    let source = Source::Native {
        pull: |web, held, controller| {
            let result = web.call(held[1], held[0], &[]);
            let result = web.settled(result);
            let promise = web.new_promise();
            let kept = super::held([controller.into(), promise.into()]);
            web.when_settled(result, kept, |vm, result, held| {
                let (web, promise) = (Web::of(vm), object(held[1]));
                let result = match result {
                    Ok(value) => take_step(web, object(held[0]), value),
                    Err(error) => Err(web.throw(error)),
                };
                match result {
                    Ok(()) => web.resolve_promise(promise, Value::UNDEFINED),
                    Err(_) => web.reject_promise(promise, web.take_exception()),
                }
            });
            promise
        },
        cancel: |web, held, reason| {
            let iterator = held[0];
            let method = web.get_method(iterator, web.key("return"));
            let method = match method {
                Ok(Some(method)) => method,
                Ok(None) => return web.resolved(Value::UNDEFINED),
                Err(thrown) => return web.settled(Err(thrown)),
            };
            let result = web.call(method, iterator, &[reason]);
            if result.is_err() {
                return web.settled(result);
            }
            let promise = web.new_promise();
            let kept = super::held([promise.into()]);
            web.when_settled(web.settled(result), kept, |vm, result, held| {
                let promise = object(held[0]);
                match result {
                    Ok(value) if value.is_object() => {
                        vm.resolve_promise(promise, Value::UNDEFINED);
                    }
                    Ok(_) => {
                        let error = Web::of(vm).type_error("The result is not an object");
                        vm.reject_promise(promise, error);
                    }
                    Err(error) => vm.reject_promise(promise, error),
                }
            });
            promise
        },
        held: held([iterator, next]),
    };
    Ok(new_native(web, source, 0.0).0.into())
}

/// Adds what an iterator returned to a stream.
fn take_step(web: &Web, controller: Obj, result: Value) -> Result<()> {
    let Some(result) = result.as_object() else {
        return Err(web.fail(ErrorKind::Type, "The result is not an object"));
    };
    let keys = &web.state.keys;
    if Vm::to_bool(web.get(result, keys.done)?) {
        close_from_source(web, controller);
        return Ok(());
    }
    let value = web.get(result, keys.value)?;
    enqueue(web, controller, value)
}

/// The data of an iterator over a stream.
struct Iteration {
    /// The reader.
    reader: Obj,
    /// Whether the stream goes on when the loop ends early.
    keeps: bool,
    /// The promise of the last step.
    last: Cell<Option<Obj>>,
    /// Whether it is over.
    is_done: Cell<bool>,
}

unsafe impl Trace for Iteration {
    fn trace(&self, marker: &mut Marker) {
        self.reader.trace(marker);
        self.last.trace(marker);
    }
}

/// Makes an iterator over a stream.
pub fn values(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let this = args.this.as_object().filter(|this| is_stream(*this));
    let Some(this) = this else {
        return Err(web.fail(ErrorKind::Type, "Illegal invocation"));
    };
    let options = args.get(0);
    let keeps = match options.as_object() {
        Some(options) => Vm::to_bool(web.get(options, web.key("preventCancel"))?),
        None if options.is_nullish() => false,
        None => return Err(web.fail(ErrorKind::Type, "The options are not an object")),
    };
    let made = Iteration {
        reader: acquire(web, None, this, false)?,
        keeps,
        last: Cell::new(None),
        is_done: Cell::new(false),
    };
    let proto = web.kept(web.realm().global, "streamIterator", || {
        let parent = web.proto(Proto::AsyncIterator);
        let proto = Object::plain(web, web.root_shape(Some(parent)), 2);
        for (name, length, function) in [
            ("next", 0, next_step as js::vm::NativeFn),
            ("return", 1, end_early),
        ] {
            let method = web.new_native(web.key(name), length, function, Vec::new());
            web.put(proto, web.key(name), method.into(), Attributes::ALL);
        }
        web.add_tag(proto, "ReadableStream AsyncIterator");
        Ok(proto)
    })?;
    let shape = web.root_shape(proto.as_object());
    Ok(Object::with(web, Kind::Object, shape, made).into())
}

/// Returns the next promise of an iterator, which starts once the last one is
/// settled.
fn step(vm: &Vm, args: &Args, value: Value, run: fn(&Web, Obj, Value) -> Obj) -> Result {
    let web = Web::of(vm);
    let this = args.this.as_object();
    let this = this.filter(|this| this.data::<Iteration>().is_some());
    let Some(this) = this else {
        let error = web.type_error("Illegal invocation");
        return Ok(web.rejected(error).into());
    };
    let iteration = this.data::<Iteration>().expect("it was checked");
    let promise = match iteration.last.get() {
        Some(last) if super::is_pending(last) => {
            let promise = web.new_promise();
            let kept = held([this.into(), args.get(0), promise.into(), value]);
            web.when_settled(last, kept, |vm, _, held| {
                let web = Web::of(vm);
                let run = if held[3] == Value::TRUE {
                    finish
                } else {
                    advance
                };
                let result = run(web, object(held[0]), held[1]);
                web.resolve_promise(object(held[2]), result.into());
            });
            promise
        }
        _ => run(web, this, args.get(0)),
    };
    iteration.last.set(Some(promise));
    Ok(promise.into())
}

/// Reads the next chunk for an iterator.
fn advance(web: &Web, this: Obj, _: Value) -> Obj {
    let iteration = this.data::<Iteration>().expect("it was checked");
    if iteration.is_done.get() {
        let result = web.new_iterator_result(Value::UNDEFINED, true);
        return web.resolved(result.into());
    }
    let promise = web.new_promise();
    let target = reader(&iteration.reader).stream.get();
    let target = target.expect("the iterator has its reader");
    let kept = held([this.into(), promise.into()]);
    let request = Request::Native(
        |web, outcome, held| {
            let (this, promise) = (object(held[0]), object(held[1]));
            let iteration = this.data::<Iteration>().expect("it was checked");
            if !matches!(outcome, Outcome::Chunk(_)) {
                iteration.is_done.set(true);
                release(web, iteration.reader);
            }
            match outcome {
                Outcome::Chunk(chunk) => {
                    let kept = super::held([promise.into(), chunk]);
                    web.when_settled(web.resolved(Value::UNDEFINED), kept, |vm, _, held| {
                        let result = vm.new_iterator_result(held[1], false);
                        vm.resolve_promise(object(held[0]), result.into());
                    });
                }
                _ => Request::Promise(promise).settle(web, outcome),
            }
        },
        kept,
    );
    read(web, target, request);
    promise
}

/// Ends an iterator early.
fn finish(web: &Web, this: Obj, value: Value) -> Obj {
    let iteration = this.data::<Iteration>().expect("it was checked");
    let promise = web.new_promise();
    let result = if iteration.is_done.replace(true) {
        web.resolved(Value::UNDEFINED)
    } else {
        let target = reader(&iteration.reader).stream.get();
        let target = target.expect("the iterator has its reader");
        let result = if iteration.keeps {
            web.resolved(Value::UNDEFINED)
        } else {
            cancel(web, target, value)
        };
        release(web, iteration.reader);
        result
    };
    let kept = held([promise.into(), value]);
    web.when_settled(result, kept, |vm, result, held| {
        let promise = object(held[0]);
        match result {
            Ok(_) => {
                let result = vm.new_iterator_result(held[1], true);
                vm.resolve_promise(promise, result.into());
            }
            Err(error) => vm.reject_promise(promise, error),
        }
    });
    promise
}

/// `next` of an iterator over a stream.
fn next_step(vm: &Vm, args: &Args) -> Result {
    step(vm, args, Value::FALSE, advance)
}

/// `return` of an iterator over a stream.
fn end_early(vm: &Vm, args: &Args) -> Result {
    step(vm, args, Value::TRUE, finish)
}

/// Returns a promise of a program for the next chunk.
fn read_for_program(web: &Web, this: Obj, _: &[Value]) -> Result {
    let target = stream_of(web, this)?;
    let promise = web.new_promise();
    read(web, target, Request::Promise(promise));
    Ok(promise.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "ReadableStream",
        &[
            call(NEW, new_stream),
            call("from", from),
            call("locked", |_, this, _| {
                Ok(stream(&this).reader.get().is_some().into())
            }),
            call("cancel", |web, this, args| {
                if stream(&this).reader.get().is_some() {
                    return Err(web.fail(ErrorKind::Type, "The stream is locked"));
                }
                Ok(cancel(web, this, args[0]).into())
            }),
            call("getReader", |web, this, args| {
                let fills = web.string_field(args[0], "mode").is_some();
                acquire(web, None, this, fills).map(Value::from)
            }),
            call("pipeThrough", pipe::pipe_through),
            call("pipeTo", pipe::pipe_to),
            call("tee", |web, this, _| {
                let [first, second] = tee::tee(web, this)?;
                Ok(web.new_array(&[first.into(), second.into()]).into())
            }),
        ],
    ),
    (
        "ReadableStreamDefaultReader ReadableStreamBYOBReader",
        &[
            call("closed", |_, this, _| Ok(reader(&this).closed.get().into())),
            call("cancel", |web, this, args| {
                let target = stream_of(web, this)?;
                Ok(cancel(web, target, args[0]).into())
            }),
            call("releaseLock", |web, this, _| {
                release(web, this);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "ReadableStreamDefaultReader",
        &[
            call(NEW, |web, proto, args| {
                acquire(web, Some(proto), object(args[0]), false).map(Value::from)
            }),
            call("read", read_for_program),
        ],
    ),
    (
        "ReadableStreamBYOBReader",
        &[
            call(NEW, |web, proto, args| {
                acquire(web, Some(proto), object(args[0]), true).map(Value::from)
            }),
            call("read", |web, this, args| {
                bytes::read_into_for_program(web, this, args)
            }),
        ],
    ),
    (
        "ReadableStreamDefaultController",
        &[
            call("desiredSize", |_, this, _| {
                Ok(controller(&this).space().map_or(Value::NULL, Value::number))
            }),
            call("close", |web, this, _| {
                if !controller(&this).is_open() {
                    let message = "The stream is not in a state that permits close";
                    return Err(web.fail(ErrorKind::Type, message));
                }
                close_from_source(web, this);
                Ok(Value::UNDEFINED)
            }),
            call("enqueue", |web, this, args| {
                if !controller(&this).is_open() {
                    let message = "The stream is not in a state that permits enqueue";
                    return Err(web.fail(ErrorKind::Type, message));
                }
                enqueue(web, this, args[0])?;
                Ok(Value::UNDEFINED)
            }),
            call("error", |web, this, args| {
                fail_from_source(web, this, args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
