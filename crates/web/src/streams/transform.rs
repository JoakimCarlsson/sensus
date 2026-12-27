//! `TransformStream` and those the platform has itself.

use super::readable::{self, Source};
use super::writable::{self, Sink};
use super::{Held, held, object};
use crate::bind::{Class, NEW, call};
use crate::coding::DecoderData;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::Cell;

/// What changes the chunks.
#[derive(Clone, Copy)]
enum Transformer {
    /// Nothing anymore.
    Gone,
    /// An object of a program with its methods.
    Program {
        /// The object.
        object: Value,
        /// Changes a chunk.
        transform: Value,
        /// Is called at the end.
        flush: Value,
        /// Is told that nobody wants more.
        cancel: Value,
    },
    /// Functions of the engine, which get the controller and the object they
    /// belong to.
    Native {
        /// Changes a chunk.
        transform: Step,
        /// Is called at the end.
        flush: Step,
        /// The object.
        owner: Obj,
    },
}

/// Changes a chunk: gets the controller, the owner and the chunk.
pub type Step = fn(&Web, Obj, Obj, Value) -> Result<()>;

unsafe impl Trace for Transformer {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Transformer::Gone => {}
            Transformer::Program {
                object,
                transform,
                flush,
                cancel,
            } => [object, transform, flush, cancel]
                .into_iter()
                .for_each(|value| value.trace(marker)),
            Transformer::Native { owner, .. } => owner.trace(marker),
        }
    }
}

/// The data of a controller, which has all the state of its stream.
pub struct Controller {
    /// The end to read from.
    readable: Cell<Option<Obj>>,
    /// The end to write to.
    writable: Cell<Option<Obj>>,
    /// Whether nobody wants more.
    is_full: Cell<bool>,
    /// The promise for a change of that.
    change: Cell<Option<Obj>>,
    /// The promise for the end once it has begun.
    finish: Cell<Option<Obj>>,
    /// What changes the chunks.
    transformer: Cell<Transformer>,
}

unsafe impl Trace for Controller {
    fn trace(&self, marker: &mut Marker) {
        self.readable.trace(marker);
        self.writable.trace(marker);
        self.change.trace(marker);
        self.finish.trace(marker);
        self.transformer.get().trace(marker);
    }
}

/// The data of a stream: its two ends.
pub struct Transform {
    /// The end to read from.
    pub readable: Obj,
    /// The end to write to.
    pub writable: Obj,
}

unsafe impl Trace for Transform {
    fn trace(&self, marker: &mut Marker) {
        self.readable.trace(marker);
        self.writable.trace(marker);
    }
}

/// Returns the data of a controller.
fn controller(object: &Obj) -> &Controller {
    data::<Controller>(object).expect("the object is a controller")
}

impl Controller {
    /// Returns the end to read from.
    pub fn readable(&self) -> Obj {
        self.readable.get().expect("the stream was started")
    }

    /// Returns the end to write to.
    pub fn writable(&self) -> Obj {
        self.writable.get().expect("the stream was started")
    }

    /// Returns the controller of the end to read from.
    fn source(&self) -> Obj {
        readable::stream(&self.readable()).controller()
    }

    /// Notes whether nobody wants more.
    fn set_full(&self, web: &Web, is_full: bool) {
        if let Some(change) = self.change.get() {
            web.resolve_promise(change, Value::UNDEFINED);
        }
        self.change.set(Some(web.new_promise()));
        self.is_full.set(is_full);
    }

    /// Lets the end to write to fail.
    fn fail_writable(&self, web: &Web, error: Value) {
        self.transformer.set(Transformer::Gone);
        let target = writable::stream(&self.writable()).controller();
        writable::fail_if_writable(web, target, error);
        self.unblock(web);
    }

    /// Lets who writes go on.
    fn unblock(&self, web: &Web) {
        if self.is_full.get() {
            self.set_full(web, false);
        }
    }

    /// Lets both ends fail.
    fn fail(&self, web: &Web, error: Value) {
        readable::fail_from_source(web, self.source(), error);
        self.fail_writable(web, error);
    }
}

/// Adds a chunk to the end to read from.
///
/// # Errors
///
/// Fails once that is over.
pub fn enqueue(web: &Web, object: Obj, chunk: Value) -> Result<()> {
    let own = controller(&object);
    let source = own.source();
    if !readable::controller(&source).is_open() {
        let message = "The stream is not in a state that permits enqueue";
        return Err(web.fail(ErrorKind::Type, message));
    }
    if readable::enqueue(web, source, chunk).is_err() {
        let error = web.take_exception();
        own.fail_writable(web, error);
        return Err(web.throw(readable::stream(&own.readable()).error.get()));
    }
    let is_full = !readable::controller(&source).wants_more();
    if is_full != own.is_full.get() {
        own.set_full(web, true);
    }
    Ok(())
}

/// Changes a chunk.
fn transform(web: &Web, object: Obj, chunk: Value) -> Obj {
    let own = controller(&object);
    let result = match own.transformer.get() {
        Transformer::Gone => web.resolved(Value::UNDEFINED),
        Transformer::Program {
            object: owner,
            transform,
            ..
        } if !transform.is_undefined() => {
            web.run_algorithm(transform, owner, &[chunk, object.into()])
        }
        Transformer::Program { .. } => {
            let result = enqueue(web, object, chunk);
            web.settled(result.map(|()| Value::UNDEFINED))
        }
        Transformer::Native {
            transform, owner, ..
        } => {
            let result = transform(web, object, owner, chunk);
            web.settled(result.map(|()| Value::UNDEFINED))
        }
    };
    let promise = web.new_promise();
    let kept = held([object.into(), promise.into()]);
    web.when_settled(result, kept, |vm, result, held| {
        let (web, promise) = (Web::of(vm), super::object(held[1]));
        match result {
            Ok(_) => web.resolve_promise(promise, Value::UNDEFINED),
            Err(error) => {
                controller(&super::object(held[0])).fail(web, error);
                web.reject_promise(promise, error);
            }
        }
    });
    promise
}

/// Takes a chunk that was written.
fn write(web: &Web, kept: &Held, chunk: Value) -> Obj {
    let target = object(kept[0]);
    let own = controller(&target);
    let Some(change) = own.change.get().filter(|_| own.is_full.get()) else {
        return transform(web, target, chunk);
    };
    let promise = web.new_promise();
    let kept = held([target.into(), chunk, promise.into()]);
    web.when_settled(change, kept, |vm, _, held| {
        let (web, target) = (Web::of(vm), object(held[0]));
        let promise = object(held[2]);
        let writable = controller(&target).writable();
        let stream = writable::stream(&writable);
        if stream.state.get() == writable::State::Erroring {
            return web.reject_promise(promise, stream.error.get());
        }
        web.resolve_promise(promise, transform(web, target, held[1]).into());
    });
    promise
}

/// Tells the transformer that nobody wants more or that the writer gave up.
fn cancel_transformer(web: &Web, own: &Controller, reason: Value) -> Obj {
    let result = match own.transformer.get() {
        Transformer::Program { object, cancel, .. } => web.run_algorithm(cancel, object, &[reason]),
        _ => web.resolved(Value::UNDEFINED),
    };
    own.transformer.set(Transformer::Gone);
    result
}

/// Settles the promise for the end after the end to read from was the one that
/// had to be told.
fn finish_readable(
    web: &Web,
    own: &Controller,
    result: std::result::Result<Value, Value>,
    last: impl FnOnce(Obj),
) {
    let finish = own.finish.get().expect("the end has begun");
    let readable = own.readable();
    let stream = readable::stream(&readable);
    match result {
        Ok(_) if stream.state.get() == readable::State::Errored => {
            web.reject_promise(finish, stream.error.get());
        }
        Ok(_) => {
            last(own.source());
            web.resolve_promise(finish, Value::UNDEFINED);
        }
        Err(error) => {
            readable::fail_from_source(web, own.source(), error);
            web.reject_promise(finish, error);
        }
    }
}

/// Gives up because the writer did.
fn abort(web: &Web, kept: &Held, reason: Value) -> Obj {
    let target = object(kept[0]);
    let own = controller(&target);
    if let Some(finish) = own.finish.get() {
        return finish;
    }
    let finish = web.new_promise();
    own.finish.set(Some(finish));
    let result = cancel_transformer(web, own, reason);
    let kept = held([target.into(), reason]);
    web.when_settled(result, kept, |vm, result, held| {
        let (web, target) = (Web::of(vm), object(held[0]));
        finish_readable(web, controller(&target), result, |source| {
            readable::fail_from_source(web, source, held[1]);
        });
    });
    finish
}

/// Ends because the writer did.
fn close(web: &Web, kept: &Held) -> Obj {
    let target = object(kept[0]);
    let own = controller(&target);
    if let Some(finish) = own.finish.get() {
        return finish;
    }
    let finish = web.new_promise();
    own.finish.set(Some(finish));
    let result = match own.transformer.get() {
        Transformer::Gone => web.resolved(Value::UNDEFINED),
        Transformer::Program { object, flush, .. } => {
            web.run_algorithm(flush, object, &[target.into()])
        }
        Transformer::Native { flush, owner, .. } => {
            let result = flush(web, target, owner, Value::UNDEFINED);
            web.settled(result.map(|()| Value::UNDEFINED))
        }
    };
    own.transformer.set(Transformer::Gone);
    web.when_settled(result, held([target.into()]), |vm, result, held| {
        let (web, target) = (Web::of(vm), object(held[0]));
        finish_readable(web, controller(&target), result, |source| {
            readable::close_from_source(web, source);
        });
    });
    finish
}

/// Gives up because the reader did.
fn cancel(web: &Web, kept: &Held, reason: Value) -> Obj {
    let target = object(kept[0]);
    let own = controller(&target);
    if let Some(finish) = own.finish.get() {
        return finish;
    }
    let finish = web.new_promise();
    own.finish.set(Some(finish));
    let result = cancel_transformer(web, own, reason);
    let kept = held([target.into(), reason, finish.into()]);
    web.when_settled(result, kept, |vm, result, held| {
        let (web, target) = (Web::of(vm), object(held[0]));
        let (own, finish) = (controller(&target), object(held[2]));
        let writable = own.writable();
        let stream = writable::stream(&writable);
        let error = match result {
            Ok(_) if stream.state.get() == writable::State::Errored => {
                return web.reject_promise(finish, stream.error.get());
            }
            Ok(_) => held[1],
            Err(error) => error,
        };
        writable::fail_if_writable(web, stream.controller(), error);
        own.unblock(web);
        match result {
            Ok(_) => web.resolve_promise(finish, Value::UNDEFINED),
            Err(error) => web.reject_promise(finish, error),
        }
    });
    finish
}

/// How much may wait at both ends, with what tells the size of a chunk.
struct Limits {
    /// How much may be written.
    writable: (f64, Value),
    /// How much may wait to be read.
    readable: (f64, Value),
}

/// Makes a controller with both ends. Returns it with the promise that starts
/// them once it is resolved.
fn start(web: &Web, transformer: Transformer, limits: &Limits) -> Result<(Obj, Obj)> {
    let made = Controller {
        readable: Cell::new(None),
        writable: Cell::new(None),
        is_full: Cell::new(false),
        change: Cell::new(None),
        finish: Cell::new(None),
        transformer: Cell::new(transformer),
    };
    let interface = Interface::named("TransformStreamDefaultController");
    let target = web.new_platform(interface, made);
    let own = controller(&target);
    let begin = web.new_promise();
    let sink = Sink::Native {
        write,
        close,
        abort,
        held: held([target.into()]),
    };
    let interface = Interface::named("WritableStream");
    let writable = web.new_platform(interface, writable::Stream::default());
    let (high, size) = limits.writable;
    writable::start(web, writable, sink, high, size, |_| Ok(begin.into()))?;
    own.writable.set(Some(writable));
    let source = Source::Native {
        pull: |web, held, _| {
            let target = object(held[0]);
            let own = controller(&target);
            own.set_full(web, false);
            own.change.get().expect("it was just made")
        },
        cancel,
        held: held([target.into()]),
    };
    let interface = Interface::named("ReadableStream");
    let readable = web.new_platform(interface, readable::Stream::default());
    let (high, size) = limits.readable;
    own.readable.set(Some(readable));
    readable::start(web, readable, source, high, size, |_| Ok(begin.into()))?;
    own.set_full(web, true);
    Ok((target, begin))
}

/// Makes a `TransformStream`.
fn new_stream(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let given = args[0];
    let cancel = web.algorithm(given, "cancel")?;
    let flush = web.algorithm(given, "flush")?;
    let has = |name: &str| match given.as_object() {
        Some(object) => Ok(!web.get(object, web.key(name))?.is_undefined()),
        None => Ok(false),
    };
    let has_readable = has("readableType")?;
    let begin = web.algorithm(given, "start")?;
    let transform = web.algorithm(given, "transform")?;
    if has_readable || has("writableType")? {
        return Err(web.fail(ErrorKind::Range, "Invalid type is specified"));
    }
    let limits = Limits {
        readable: (
            web.high_water_mark(args[2], 0.0)?,
            web.field(args[2], "size"),
        ),
        writable: (
            web.high_water_mark(args[1], 1.0)?,
            web.field(args[1], "size"),
        ),
    };
    let transformer = Transformer::Program {
        object: given,
        transform,
        flush,
        cancel,
    };
    let (target, ready) = start(web, transformer, &limits)?;
    let interface = Interface::named("TransformStream");
    let pair = Transform {
        readable: controller(&target).readable(),
        writable: controller(&target).writable(),
    };
    let made = web.new_platform_with(proto, interface, pair);
    let started = if begin.is_undefined() {
        Value::UNDEFINED
    } else {
        web.call(begin, given, &[target.into()])?
    };
    web.resolve_promise(ready, started);
    Ok(made.into())
}

/// Returns a stream of the text that a stream of bytes spells in UTF-8.
///
/// # Errors
///
/// Fails if the stream of bytes is locked.
pub fn decoded(web: &Web, bytes: Obj) -> Result {
    let interface = Interface::named("TextDecoderStream");
    let none = [web.text("utf-8"), Value::UNDEFINED];
    let state = DecoderData::new(web, &none)?;
    let proto = web.proto_of_interface(interface);
    let decoder = new_platform_stream(web, proto, interface, state, decode, flush_decoder)?;
    let decoder = decoder.as_object().expect("a stream is an object");
    let pair = [
        ("readable", end_of::<DecoderData>(decoder, true)?),
        ("writable", end_of::<DecoderData>(decoder, false)?),
    ];
    let pair = web.object_with(&pair).into();
    super::pipe::pipe_through(web, bytes, &[pair, Value::UNDEFINED])
}

/// Makes the controller of a stream the platform has itself, which belongs to
/// an object.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn new_native(web: &Web, owner: Obj, transform: Step, flush: Step) -> Result<Obj> {
    let transformer = Transformer::Native {
        transform,
        flush,
        owner,
    };
    let limits = Limits {
        readable: (0.0, Value::UNDEFINED),
        writable: (1.0, Value::UNDEFINED),
    };
    let (target, ready) = start(web, transformer, &limits)?;
    web.resolve_promise(ready, Value::UNDEFINED);
    Ok(target)
}

/// The data of a stream the platform has itself.
pub struct Native<T> {
    /// The controller, once it is made.
    controller: Cell<Option<Obj>>,
    /// What it needs.
    pub state: T,
}

unsafe impl<T: Trace> Trace for Native<T> {
    fn trace(&self, marker: &mut Marker) {
        self.controller.trace(marker);
        self.state.trace(marker);
    }
}

/// Makes a stream the platform has itself.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn new_platform_stream<T: Trace>(
    web: &Web,
    proto: Obj,
    interface: Interface,
    state: T,
    transform: Step,
    flush: Step,
) -> Result {
    let made = Native {
        controller: Cell::new(None),
        state,
    };
    let made = web.new_platform_with(proto, interface, made);
    let controller = new_native(web, made, transform, flush)?;
    if let Some(data) = data::<Native<T>>(&made) {
        data.controller.set(Some(controller));
    }
    Ok(made.into())
}

/// Returns an end of a stream the platform has itself.
pub fn end_of<T: Trace>(this: Obj, is_readable: bool) -> Result {
    let own = data::<Native<T>>(&this).and_then(|data| data.controller.get());
    let own = own.expect("the interface was checked");
    let own = controller(&own);
    Ok(if is_readable {
        own.readable().into()
    } else {
        own.writable().into()
    })
}

/// Returns the state of a stream the platform has itself.
pub fn state<T: Trace>(object: &Obj) -> &T {
    let data = data::<Native<T>>(object).expect("the interface was checked");
    &data.state
}

/// The state of a `TextEncoderStream`: the first half of a pair whose second
/// half may follow.
#[derive(Default)]
struct EncoderState(Cell<Option<u16>>);

unsafe impl Trace for EncoderState {
    fn trace(&self, _: &mut Marker) {}
}

/// Encodes a chunk.
fn encode(web: &Web, target: Obj, owner: Obj, chunk: Value) -> Result<()> {
    let text = web.to_str(chunk)?;
    let half = &state::<EncoderState>(&owner).0;
    let units = half.take().into_iter().chain(text.chars().units());
    let mut out = String::new();
    for unit in char::decode_utf16(units.collect::<Vec<_>>()).map(Some) {
        match unit {
            Some(Ok(c)) => {
                if half.take().is_some() {
                    out.push(char::REPLACEMENT_CHARACTER);
                }
                out.push(c);
            }
            Some(Err(error)) => {
                if half.take().is_some() {
                    out.push(char::REPLACEMENT_CHARACTER);
                }
                let unit = error.unpaired_surrogate();
                if unit < 0xDC00 {
                    half.set(Some(unit));
                } else {
                    out.push(char::REPLACEMENT_CHARACTER);
                }
            }
            None => {}
        }
    }
    if out.is_empty() {
        return Ok(());
    }
    enqueue(web, target, web.new_byte_array(out.as_bytes())?)
}

/// Encodes what is left at the end.
fn flush_encoder(web: &Web, target: Obj, owner: Obj, _: Value) -> Result<()> {
    if state::<EncoderState>(&owner).0.take().is_none() {
        return Ok(());
    }
    enqueue(web, target, web.new_byte_array("\u{fffd}".as_bytes())?)
}

/// Decodes a chunk.
fn decode(web: &Web, target: Obj, owner: Obj, chunk: Value) -> Result<()> {
    let Some(bytes) = web.copy_bytes(chunk) else {
        return Err(web.fail(ErrorKind::Type, "The chunk is not a buffer or view"));
    };
    let text = state::<DecoderData>(&owner).decode(web, &bytes, false)?;
    if text.is_empty() {
        return Ok(());
    }
    enqueue(web, target, web.text(&text))
}

/// Decodes what is left at the end.
fn flush_decoder(web: &Web, target: Obj, owner: Obj, _: Value) -> Result<()> {
    let text = state::<DecoderData>(&owner).decode(web, &[], true)?;
    if text.is_empty() {
        return Ok(());
    }
    enqueue(web, target, web.text(&text))
}

/// Returns the ends of a `TransformStream`.
fn ends(object: &Obj) -> &Transform {
    data::<Transform>(object).expect("the interface was checked")
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "TransformStream",
        &[
            call(NEW, new_stream),
            call("readable", |_, this, _| Ok(ends(&this).readable.into())),
            call("writable", |_, this, _| Ok(ends(&this).writable.into())),
        ],
    ),
    (
        "TransformStreamDefaultController",
        &[
            call("desiredSize", |_, this, _| {
                let source = controller(&this).source();
                let space = readable::controller(&source).space();
                Ok(space.map_or(Value::NULL, Value::number))
            }),
            call("enqueue", |web, this, args| {
                enqueue(web, this, args[0])?;
                Ok(Value::UNDEFINED)
            }),
            call("error", |web, this, args| {
                controller(&this).fail(web, args[0]);
                Ok(Value::UNDEFINED)
            }),
            call("terminate", |web, this, _| {
                let own = controller(&this);
                readable::close_from_source(web, own.source());
                own.fail_writable(web, web.type_error("The stream was terminated"));
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "TextEncoderStream",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("TextEncoderStream");
                let state = EncoderState::default();
                new_platform_stream(web, proto, interface, state, encode, flush_encoder)
            }),
            call("encoding", |web, _, _| Ok(web.text("utf-8"))),
            call("readable", |_, this, _| end_of::<EncoderState>(this, true)),
            call("writable", |_, this, _| end_of::<EncoderState>(this, false)),
        ],
    ),
    (
        "TextDecoderStream",
        &[
            call(NEW, |web, proto, args| {
                let interface = Interface::named("TextDecoderStream");
                let state = DecoderData::new(web, args)?;
                new_platform_stream(web, proto, interface, state, decode, flush_decoder)
            }),
            call("encoding", |web, this, _| {
                Ok(web.text(&state::<DecoderData>(&this).name()))
            }),
            call("fatal", |_, this, _| {
                Ok(state::<DecoderData>(&this).is_fatal.into())
            }),
            call("ignoreBOM", |_, this, _| {
                Ok(state::<DecoderData>(&this).keeps_mark.into())
            }),
            call("readable", |_, this, _| end_of::<DecoderData>(this, true)),
            call("writable", |_, this, _| end_of::<DecoderData>(this, false)),
        ],
    ),
];
