//! Streams given to other windows and threads. Their chunks go through a port.

use super::readable::{self, Source};
use super::transform::Transform;
use super::writable::{self, Sink};
use super::{Held, held, mark_handled, object, pipe};
use crate::object::data;
use crate::port::{self, End};
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::{Obj, Object};
use js::value::{Kind, Result, Value};
use std::cell::Cell;

/// What is sent: more is wanted.
const PULL: i32 = 0;
/// What is sent: a chunk.
const CHUNK: i32 = 1;
/// What is sent: the end.
const CLOSE: i32 = 2;
/// What is sent: an error.
const ERROR: i32 = 3;

/// Reports whether an object is a stream that can be given away.
pub fn is_stream(object: &Obj) -> bool {
    readable::is_stream(*object)
        || data::<writable::Stream>(object).is_some()
        || data::<Transform>(object).is_some()
}

/// Sends something with a value.
fn send(web: &Web, port: Obj, kind: i32, value: Value) -> Result<()> {
    let packed = web.new_array(&[Value::int(kind), value]);
    port::send(web, port, packed.into())
}

/// Sends something with a value, or the error if it cannot be copied.
fn send_or_error(web: &Web, port: Obj, kind: i32, value: Value) -> Result<()> {
    send(web, port, kind, value).map_err(|_| {
        let error = web.take_exception();
        if send(web, port, ERROR, error).is_err() {
            web.take_exception();
        }
        web.throw(error)
    })
}

/// Returns what was sent.
fn parts(message: Option<Value>) -> Option<(i32, Value)> {
    let packed = message?.as_object()?;
    let parts = packed.dense();
    Some((parts.first()?.as_number()? as i32, *parts.get(1)?))
}

/// Returns the error for a chunk that could not be read.
fn unreadable(web: &Web) -> Value {
    let message = "Chunk could not be cloned.";
    crate::error::new_exception(web, "DataCloneError", message).into()
}

/// What the end to write to knows.
struct Gate {
    /// The controller, once it is made.
    controller: Cell<Option<Obj>>,
    /// The promise for space, or nothing while there is some.
    space: Cell<Option<Obj>>,
}

unsafe impl Trace for Gate {
    fn trace(&self, marker: &mut Marker) {
        self.controller.trace(marker);
        self.space.trace(marker);
    }
}

impl Gate {
    /// Lets who writes go on.
    fn open(&self, web: &Web) {
        if let Some(space) = self.space.take() {
            web.resolve_promise(space, Value::UNDEFINED);
        }
    }
}

/// Returns the data of a gate.
fn gate(object: &Obj) -> &Gate {
    object.data::<Gate>().expect("the object is a gate")
}

/// Takes what arrives for the end to read from, whose controller is given.
fn on_chunk(web: &Web, controller: Obj, message: Option<Value>) {
    match parts(message) {
        Some((CHUNK, chunk)) => {
            if readable::enqueue(web, controller, chunk).is_err() {
                web.take_exception();
            }
        }
        Some((CLOSE, _)) => readable::close_from_source(web, controller),
        Some((_, error)) => readable::fail_from_source(web, controller, error),
        None => readable::fail_from_source(web, controller, unreadable(web)),
    }
}

/// Makes a stream to read from whose chunks come from a port.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn readable(web: &Web, end: End) -> Result<Obj> {
    let port = port::attach(web, end);
    let source = Source::Native {
        pull: |web, held, _| {
            let result = send_or_error(web, object(held[0]), PULL, Value::UNDEFINED);
            web.settled(result.map(|()| Value::UNDEFINED))
        },
        cancel: |web, held, reason| {
            let port = object(held[0]);
            let result = send_or_error(web, port, ERROR, reason);
            port::close(web, port);
            web.settled(result.map(|()| Value::UNDEFINED))
        },
        held: held([port.into()]),
    };
    let (stream, controller) = readable::new_native(web, source, 0.0);
    port::listen(web, port, on_chunk, controller);
    Ok(stream)
}

/// Takes what arrives for the end to write to, whose gate is given.
fn on_wish(web: &Web, owner: Obj, message: Option<Value>) {
    let own = gate(&owner);
    let error = match parts(message) {
        Some((PULL, _)) => return own.open(web),
        Some((_, error)) => error,
        None => unreadable(web),
    };
    if let Some(controller) = own.controller.get() {
        writable::fail_if_writable(web, controller, error);
    }
    own.open(web);
}

/// Sends a chunk once there is space.
fn write(web: &Web, given: &Held, chunk: Value) -> Obj {
    let own = object(given[1]);
    let space = gate(&own).space.get();
    let space = space.unwrap_or_else(|| web.resolved(Value::UNDEFINED));
    let done = web.new_promise();
    let kept = held([given[0], given[1], chunk, done.into()]);
    web.when_settled(space, kept, |vm, _, held| {
        let web = Web::of(vm);
        let (port, done) = (object(held[0]), object(held[3]));
        gate(&object(held[1])).space.set(Some(web.new_promise()));
        match send_or_error(web, port, CHUNK, held[2]) {
            Ok(()) => web.resolve_promise(done, Value::UNDEFINED),
            Err(_) => {
                let error = web.take_exception();
                port::close(web, port);
                web.reject_promise(done, error);
            }
        }
    });
    done
}

/// Makes a stream to write to whose chunks go to a port.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn writable(web: &Web, end: End) -> Result<Obj> {
    let port = port::attach(web, end);
    let made = Gate {
        controller: Cell::new(None),
        space: Cell::new(Some(web.new_promise())),
    };
    let owner = Object::with(web, Kind::Object, web.bare_shape, made);
    let sink = Sink::Native {
        write,
        close: |web, held| {
            let port = object(held[0]);
            let result = send_or_error(web, port, CLOSE, Value::UNDEFINED);
            port::close(web, port);
            web.settled(result.map(|()| Value::UNDEFINED))
        },
        abort: |web, held, reason| {
            let port = object(held[0]);
            let result = send_or_error(web, port, ERROR, reason);
            port::close(web, port);
            web.settled(result.map(|()| Value::UNDEFINED))
        },
        held: held([port.into(), owner.into()]),
    };
    let (stream, controller) = writable::new_native(web, sink, 1.0)?;
    gate(&owner).controller.set(Some(controller));
    port::listen(web, port, on_wish, owner);
    Ok(stream)
}

/// Makes a transformation of two streams given away together.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn transform(web: &Web, input: End, output: End) -> Result<Obj> {
    let made = Transform {
        readable: readable(web, input)?,
        writable: writable(web, output)?,
    };
    let interface = crate::idl::Interface::named("TransformStream");
    Ok(web.new_platform(interface, made))
}

/// Connects a stream to read from with a port and returns the other one.
fn give_readable(web: &Web, stream: Obj) -> Result<End> {
    let (near, far) = End::pair();
    let target = writable(web, near)?;
    mark_handled(pipe::start(web, stream, target, Value::UNDEFINED)?);
    Ok(far)
}

/// Connects a stream to write to with a port and returns the other one.
fn give_writable(web: &Web, stream: Obj) -> Result<End> {
    let (near, far) = End::pair();
    let source = readable(web, near)?;
    mark_handled(pipe::start(web, source, stream, Value::UNDEFINED)?);
    Ok(far)
}

/// Gives a stream away. Returns the port for its chunks, or two for a
/// transformation: that of the end to read from and that of the end to write
/// to.
///
/// # Errors
///
/// Fails if it is locked.
pub fn give(web: &Web, stream: Obj) -> Result<Vec<End>> {
    let is_free = |stream: Obj| match data::<writable::Stream>(&stream) {
        Some(stream) => stream.writer.get().is_none(),
        None => readable::stream(&stream).reader.get().is_none(),
    };
    let pair = data::<Transform>(&stream).map(|pair| (pair.readable, pair.writable));
    let is_free = match pair {
        Some((input, output)) => is_free(input) && is_free(output),
        None => is_free(stream),
    };
    if !is_free {
        let message = "Cannot transfer a locked stream";
        return Err(web.fail_dom("DataCloneError", message));
    }
    match pair {
        Some((input, output)) => Ok(vec![
            give_readable(web, input)?,
            give_writable(web, output)?,
        ]),
        None if readable::is_stream(stream) => Ok(vec![give_readable(web, stream)?]),
        None => Ok(vec![give_writable(web, stream)?]),
    }
}
