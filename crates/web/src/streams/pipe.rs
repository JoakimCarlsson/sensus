//! Moving all chunks of one stream to another.

use super::readable::{self, Outcome, Request};
use super::writable;
use super::{held, mark_handled, object};
use crate::abort;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::{Obj, Object};
use js::value::{Kind, Result, Value};
use js::vm::{Args, ErrorKind, Vm};
use std::cell::Cell;

/// What is done before a pipe ends.
#[derive(Clone, Copy)]
enum Action {
    /// Nothing.
    Nothing,
    /// The end to write to is given up.
    Abort(Value),
    /// The end to read from is given up.
    Cancel(Value),
    /// The end to write to is closed.
    Close,
    /// Both are given up because of a signal.
    Both(Value),
}

unsafe impl Trace for Action {
    fn trace(&self, marker: &mut Marker) {
        if let Action::Abort(value) | Action::Cancel(value) | Action::Both(value) = self {
            value.trace(marker);
        }
    }
}

/// The data of a pipe.
struct Pipe {
    /// Where chunks come from.
    from: Obj,
    /// Where they go.
    to: Obj,
    /// The reader.
    reader: Obj,
    /// The writer.
    writer: Obj,
    /// The promise for the end.
    promise: Obj,
    /// What stops it, with the function it calls.
    signal: Cell<Option<(Obj, Obj)>>,
    /// Whether it is ending.
    is_ending: Cell<bool>,
    /// The promise of the last chunk.
    last: Cell<Obj>,
    /// What to do before the end.
    action: Cell<Action>,
    /// The error it ends with.
    error: Cell<Option<Value>>,
    /// Whether the end to write to stays open at the end.
    keeps_open: bool,
    /// Whether an error is not passed on to the end to write to.
    keeps_errors: bool,
    /// Whether an error is not passed back to the end to read from.
    keeps_source: bool,
}

unsafe impl Trace for Pipe {
    fn trace(&self, marker: &mut Marker) {
        for one in [self.from, self.to, self.reader, self.writer, self.promise] {
            one.trace(marker);
        }
        self.signal.trace(marker);
        self.last.trace(marker);
        self.action.trace(marker);
        self.error.trace(marker);
    }
}

/// Returns the data of a pipe.
fn pipe(object: &Obj) -> &Pipe {
    object.data::<Pipe>().expect("the object is a pipe")
}

/// Starts to move chunks.
///
/// # Errors
///
/// Fails if one of the streams is locked.
pub fn start(web: &Web, from: Obj, to: Obj, options: Value) -> Result<Obj> {
    if readable::stream(&from).reader.get().is_some()
        || writable::stream(&to).writer.get().is_some()
    {
        return Err(web.fail(ErrorKind::Type, "The stream is locked"));
    }
    let signal = web.field(options, "signal").as_object();
    let made = Pipe {
        from,
        to,
        reader: readable::acquire(web, None, from, false)?,
        writer: writable::acquire(web, None, to)?,
        promise: web.new_promise(),
        signal: Cell::new(None),
        is_ending: Cell::new(false),
        last: Cell::new(web.resolved(Value::UNDEFINED)),
        action: Cell::new(Action::Nothing),
        error: Cell::new(None),
        keeps_open: web.flag(options, "preventClose"),
        keeps_errors: web.flag(options, "preventAbort"),
        keeps_source: web.flag(options, "preventCancel"),
    };
    readable::stream(&from).is_disturbed.set(true);
    let shape = web.bare_shape;
    let this = Object::with(web, Kind::Object, shape, made);
    let own = pipe(&this);
    if let Some(signal) = signal {
        let captures = vec![this.into(), signal.into()];
        let function = web.new_native(web.key(""), 0, on_abort, captures);
        if abort::is_aborted(signal) {
            web.call(function.into(), Value::UNDEFINED, &[])?;
            return Ok(own.promise);
        }
        abort::add_algorithm(signal, function.into());
        own.signal.set(Some((signal, function)));
    }
    if !check(web, this) {
        let watch = |promise: Obj| {
            web.when_settled(promise, held([this.into()]), |vm, _, held| {
                check(Web::of(vm), object(held[0]));
            });
        };
        watch(readable::reader(&own.reader).closed.get());
        watch(writable::writer(&own.writer).closed.get());
        step(web, this);
    }
    Ok(own.promise)
}

/// Ends a pipe because its signal was aborted.
fn on_abort(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (this, signal) = (object(args.capture(0)), object(args.capture(1)));
    let reason = abort::reason(signal).unwrap_or(Value::UNDEFINED);
    end(web, this, Action::Both(reason), Some(reason));
    Ok(Value::UNDEFINED)
}

/// Ends a pipe if one of its streams is over. Returns whether that is so.
fn check(web: &Web, this: Obj) -> bool {
    let own = pipe(&this);
    let (from, to) = (readable::stream(&own.from), writable::stream(&own.to));
    if from.state.get() == readable::State::Errored {
        let error = from.error.get();
        let action = if own.keeps_errors {
            Action::Nothing
        } else {
            Action::Abort(error)
        };
        end(web, this, action, Some(error));
    } else if to.state.get() == writable::State::Errored {
        let error = to.error.get();
        let action = if own.keeps_source {
            Action::Nothing
        } else {
            Action::Cancel(error)
        };
        end(web, this, action, Some(error));
    } else if from.state.get() == readable::State::Closed {
        let action = if own.keeps_open {
            Action::Nothing
        } else {
            Action::Close
        };
        end(web, this, action, None);
    } else if to.is_closing() || to.state.get() == writable::State::Closed {
        let error = web.type_error("The stream to write to is closed");
        let action = if own.keeps_source {
            Action::Nothing
        } else {
            Action::Cancel(error)
        };
        end(web, this, action, Some(error));
    } else {
        return false;
    }
    true
}

/// Moves the next chunk once there is space for it.
fn step(web: &Web, this: Obj) {
    let own = pipe(&this);
    if own.is_ending.get() {
        return;
    }
    let ready = writable::writer(&own.writer).ready.get();
    web.when_settled(ready, held([this.into()]), |vm, result, held| {
        let (web, this) = (Web::of(vm), object(held[0]));
        let own = pipe(&this);
        if own.is_ending.get() || result.is_err() {
            return;
        }
        let request = Request::Native(
            |web, outcome, held| {
                let this = object(held[0]);
                if let Outcome::Chunk(chunk) = outcome {
                    let own = pipe(&this);
                    let last = web.new_promise();
                    own.last.set(last);
                    let kept = super::held([this.into(), chunk, last.into()]);
                    web.when_settled(web.resolved(Value::UNDEFINED), kept, |vm, _, held| {
                        let (web, this) = (Web::of(vm), object(held[0]));
                        let write = writable::write(web, pipe(&this).writer, held[1]);
                        web.when_settled(write, super::held([held[2]]), |vm, _, held| {
                            vm.resolve_promise(object(held[0]), Value::UNDEFINED);
                        });
                        step(web, this);
                    });
                }
            },
            *held,
        );
        readable::read(web, own.from, request);
    });
}

/// Starts to end a pipe.
fn end(web: &Web, this: Obj, action: Action, error: Option<Value>) {
    let own = pipe(&this);
    if own.is_ending.replace(true) {
        return;
    }
    own.action.set(action);
    own.error.set(error);
    let to = writable::stream(&own.to);
    if to.state.get() == writable::State::Writable && !to.is_closing() {
        wait_for_last(web, this);
    } else {
        act(web, this);
    }
}

/// Waits until the last chunk is written.
fn wait_for_last(web: &Web, this: Obj) {
    let last = pipe(&this).last.get();
    let kept = held([this.into(), last.into()]);
    web.when_settled(last, kept, |vm, _, held| {
        let (web, this) = (Web::of(vm), object(held[0]));
        if pipe(&this).last.get() == object(held[1]) {
            act(web, this);
        } else {
            wait_for_last(web, this);
        }
    });
}

/// Does what is to be done before the end.
fn act(web: &Web, this: Obj) {
    let own = pipe(&this);
    let result = match own.action.get() {
        Action::Nothing => return finish(web, this),
        Action::Abort(error) => writable::abort(web, own.to, error),
        Action::Cancel(error) => readable::cancel(web, own.from, error),
        Action::Close => writable::close_or_error(web, own.to),
        Action::Both(error) => {
            let is_writable = writable::stream(&own.to).state.get() == writable::State::Writable;
            let first = if is_writable && !own.keeps_errors {
                writable::abort(web, own.to, error)
            } else {
                web.resolved(Value::UNDEFINED)
            };
            let is_readable = readable::stream(&own.from).state.get() == readable::State::Readable;
            let second = if is_readable && !own.keeps_source {
                readable::cancel(web, own.from, error)
            } else {
                web.resolved(Value::UNDEFINED)
            };
            both(web, first, second)
        }
    };
    web.when_settled(result, held([this.into()]), |vm, result, held| {
        let (web, this) = (Web::of(vm), object(held[0]));
        if let Err(error) = result {
            pipe(&this).error.set(Some(error));
        }
        finish(web, this);
    });
}

/// Returns a promise that is resolved once two others are, or rejected once one
/// is.
pub fn both(web: &Web, first: Obj, second: Obj) -> Obj {
    let promise = web.new_promise();
    let kept = held([promise.into(), second.into()]);
    web.when_settled(first, kept, |vm, result, held| match result {
        Ok(_) => Web::of(vm).forward_end(object(held[1]), object(held[0])),
        Err(error) => vm.reject_promise(object(held[0]), error),
    });
    web.when_settled(second, held([promise.into()]), |vm, result, held| {
        if let Err(error) = result {
            vm.reject_promise(object(held[0]), error);
        }
    });
    promise
}

/// Ends a pipe.
fn finish(web: &Web, this: Obj) {
    let own = pipe(&this);
    writable::release(web, own.writer);
    readable::release(web, own.reader);
    if let Some((signal, function)) = own.signal.take() {
        abort::remove_algorithm(signal, function.into());
    }
    match own.error.get() {
        Some(error) => web.reject_promise(own.promise, error),
        None => web.resolve_promise(own.promise, Value::UNDEFINED),
    }
}

/// `ReadableStream.prototype.pipeTo`
pub fn pipe_to(web: &Web, this: Obj, args: &[Value]) -> Result {
    start(web, this, object(args[0]), args[1]).map(Value::from)
}

/// `ReadableStream.prototype.pipeThrough`
pub fn pipe_through(web: &Web, this: Obj, args: &[Value]) -> Result {
    let readable = web.field(args[0], "readable");
    let to = object(web.field(args[0], "writable"));
    debug_assert!(data::<writable::Stream>(&to).is_some());
    mark_handled(start(web, this, to, args[1])?);
    Ok(readable)
}
