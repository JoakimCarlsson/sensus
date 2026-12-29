//! `WebSocketStream`: a socket whose messages are read and written as streams.

use std::cell::Cell;

use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, Vm};

use super::{Message, SocketData, SocketEvent, connect, create, read_address, socket, state};
use crate::abort;
use crate::bind::{Class, NEW, call};
use crate::error::{new_exception, new_socket_error, socket_error_parts};
use crate::idl::Interface;
use crate::streams::readable::{self, Source};
use crate::streams::writable::{self, Sink};
use crate::streams::{held, mark_handled, object};
use crate::web::Web;

/// The streams and promises of a `WebSocketStream`.
pub(super) struct Duplex {
    /// Settles when the connection is there, or cannot be.
    opened: Obj,
    /// Settles when the connection is over.
    closed: Obj,
    /// The controller of the readable stream of an open connection.
    readable: Cell<Option<Obj>>,
    /// The writable stream of an open connection and its controller.
    writable: Cell<Option<(Obj, Obj)>>,
    /// The promise of a writable stream that waits to be closed.
    closing: Cell<Option<Obj>>,
}

impl Duplex {
    /// Keeps the streams and promises alive.
    pub(super) fn trace(&self, marker: &mut Marker) {
        self.opened.trace(marker);
        self.closed.trace(marker);
        self.readable.trace(marker);
        if let Some((stream, controller)) = self.writable.get() {
            stream.trace(marker);
            controller.trace(marker);
        }
        self.closing.trace(marker);
    }
}

/// Returns the streams and promises of a socket stream.
fn duplex(socket_stream: &Obj) -> &Duplex {
    let own = socket(socket_stream);
    own.duplex.as_ref().expect("the socket is a stream")
}

/// Makes a `WebSocketStream` and connects it, unless its signal stopped it
/// before that.
fn new_stream(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let protocols: Vec<String> = web
        .field(args[1], "protocols")
        .as_object()
        .map(|list| list.dense().iter().map(|name| web.string(*name)).collect())
        .unwrap_or_default();
    let signal = web.field(args[1], "signal").as_object();
    let address = read_address(web, args[0], &protocols)?;
    let made = Duplex {
        opened: web.new_promise(),
        closed: web.new_promise(),
        readable: Cell::new(None),
        writable: Cell::new(None),
        closing: Cell::new(None),
    };
    mark_handled(made.opened);
    mark_handled(made.closed);
    let this = create(web, proto, "WebSocketStream", &address, Some(made));
    if let Some(signal) = signal {
        let captures = vec![this.into(), signal.into()];
        let function = web.new_native(web.key(""), 0, on_abort, captures);
        if abort::is_aborted(signal) {
            web.call(function.into(), Value::UNDEFINED, &[])?;
            return Ok(this.into());
        }
        abort::add_algorithm(signal, function.into());
    }
    connect(web, this, address.sent, protocols);
    Ok(this.into())
}

/// Gives up a connection that is not there yet because its signal was aborted.
fn on_abort(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (this, signal) = (object(args.capture(0)), object(args.capture(1)));
    let own = socket(&this);
    if own.state.get() == state::CONNECTING {
        own.state.set(state::CLOSED);
        web.roots.sockets.borrow_mut().remove(&own.ticket);
        web.client.drop_socket(own.ticket);
        let reason = abort::reason(signal).unwrap_or(Value::UNDEFINED);
        web.reject_promise(duplex(&this).opened, reason);
        web.reject_promise(duplex(&this).closed, reason);
    }
    Ok(Value::UNDEFINED)
}

/// Makes an error of the current realm for a connection that broke.
fn broken(web: &Web) -> Value {
    let proto = web.proto_of_interface(Interface::named("WebSocketError"));
    let message = web.text("The connection was not closed properly.");
    let made = new_socket_error(web, proto, message, Some(1006), "");
    made.expect("the message is a string").into()
}

/// Gives a socket stream that was just connected its streams and tells the
/// program about them.
fn open(web: &Web, this: Obj, protocol: String) {
    let own = socket(&this);
    let shared = duplex(&this);
    let source = Source::Native {
        pull: |web, _, _| web.resolved(Value::UNDEFINED),
        cancel: |web, held, reason| give_up(web, object(held[0]), reason),
        held: held([this.into()]),
    };
    let (readable, controller) = readable::new_native(web, source, 1.0);
    shared.readable.set(Some(controller));
    let sink = Sink::Native {
        write: |web, held, chunk| write(web, object(held[0]), chunk),
        close: |web, held| end(web, object(held[0])),
        abort: |web, held, reason| give_up(web, object(held[0]), reason),
        held: held([this.into()]),
    };
    let Ok((writable, controller)) = writable::new_native(web, sink, 1.0) else {
        web.take_exception();
        return;
    };
    shared.writable.set(Some((writable, controller)));
    let fields = [
        ("extensions", web.text("")),
        ("protocol", web.text(&protocol)),
        ("readable", readable.into()),
        ("writable", writable.into()),
    ];
    *own.protocol.borrow_mut() = protocol;
    web.resolve_promise(shared.opened, web.object_with(&fields).into());
}

/// Writes a chunk, which is sent as bytes if it is a buffer and as text
/// otherwise.
fn write(web: &Web, this: Obj, chunk: Value) -> Obj {
    let own = socket(&this);
    let message = match web.copy_bytes(chunk) {
        Some(bytes) => Message::Binary(bytes),
        None => match web.to_str(chunk) {
            Ok(text) => Message::Text(text.to_string()),
            Err(_) => return web.rejected(web.take_exception()),
        },
    };
    if own.state.get() == state::OPEN {
        web.client.send(own.ticket, message);
    }
    let promise = web.new_promise();
    web.queue_task(vec![promise.erase()], |web, held| {
        let promise: Obj = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
        web.resolve_promise(promise, Value::UNDEFINED);
    });
    promise
}

/// Asks the server to end the connection, with a code and reason if given.
fn shut(web: &Web, this: Obj, end: Option<(u16, String)>) {
    let own = socket(&this);
    if own.state.get() == state::OPEN {
        own.state.set(state::CLOSING);
        web.client.close_socket(own.ticket, end);
    }
}

/// Closes the connection because the writable stream is closed. Returns a
/// promise for the end of the connection.
fn end(web: &Web, this: Obj) -> Obj {
    let promise = web.new_promise();
    duplex(&this).closing.set(Some(promise));
    shut(web, this, None);
    promise
}

/// Closes the connection because one of the streams is given up. Only an error
/// of a socket stream says which code and reason to send.
fn give_up(web: &Web, this: Obj, reason: Value) -> Obj {
    let end = socket_error_parts(web, reason).and_then(|(code, reason)| Some((code?, reason)));
    shut(web, this, end);
    web.resolved(Value::UNDEFINED)
}

/// Follows what happens to the socket of a socket stream.
pub(super) fn follow(web: &Web, this: Obj, what: SocketEvent) {
    let own = socket(&this);
    let shared = duplex(&this);
    match what {
        SocketEvent::Open(protocol) => {
            if own.state.get() == state::CONNECTING {
                own.state.set(state::OPEN);
                open(web, this, protocol);
            }
        }
        SocketEvent::Message(message) => {
            let Some(controller) = shared.readable.get() else {
                return;
            };
            let value = match message {
                Message::Text(text) => Ok(web.text(&text)),
                Message::Binary(bytes) => web.new_byte_array(&bytes),
            };
            if value
                .and_then(|value| readable::enqueue(web, controller, value))
                .is_err()
            {
                web.take_exception();
            }
        }
        SocketEvent::Closing => own.state.set(own.state.get().max(state::CLOSING)),
        SocketEvent::Closed(code, reason) => {
            own.state.set(state::CLOSED);
            let fields = [
                ("closeCode", u32::from(code).into()),
                ("reason", web.text(&reason)),
            ];
            web.resolve_promise(shared.closed, web.object_with(&fields).into());
            if let Some(controller) = shared.readable.get() {
                readable::close_from_source(web, controller);
            }
            if let Some(closing) = shared.closing.take() {
                web.resolve_promise(closing, Value::UNDEFINED);
            } else if let Some((_, controller)) = shared.writable.get() {
                let message = "The connection is closed.";
                let error = new_exception(web, "InvalidStateError", message);
                writable::fail_if_writable(web, controller, error.into());
            }
        }
        SocketEvent::Failed(why) => {
            if own.state.get() == state::CONNECTING {
                let text = format!("WebSocket connection to '{}' failed: {why}", own.url);
                web.client.console("error", &text);
            }
            own.state.set(state::CLOSED);
            let error = broken(web);
            web.reject_promise(shared.opened, error);
            web.reject_promise(shared.closed, error);
            if let Some(controller) = shared.readable.get() {
                readable::fail_from_source(web, controller, error);
            }
            if let Some(closing) = shared.closing.take() {
                web.reject_promise(closing, error);
            } else if let Some((_, controller)) = shared.writable.get() {
                writable::fail_if_writable(web, controller, error);
            }
        }
    }
}

/// Reads what a program says about how a connection is to end. A reason without
/// a code takes the code of a normal end.
///
/// # Errors
///
/// Fails with an `InvalidAccessError` for a code programs may not send and with
/// a `SyntaxError` for a reason that is too long.
fn read_close_info(web: &Web, info: Value) -> Result<(Option<u16>, String)> {
    let code = web
        .field(info, "closeCode")
        .as_number()
        .map(|code| code as u16);
    if let Some(code) = code.filter(|code| *code != 1000 && !(3000..=4999).contains(code)) {
        let message = format!(
            "The close code must be either 1000, or between 3000 and 4999. {code} is neither."
        );
        return Err(web.fail_dom("InvalidAccessError", &message));
    }
    let reason = web.field(info, "reason");
    let reason = if reason.is_undefined() {
        String::new()
    } else {
        web.string(reason)
    };
    if reason.len() > 123 {
        let message = "The close reason must not be greater than 123 UTF-8 bytes.";
        return Err(web.fail_dom("SyntaxError", message));
    }
    Ok((code.or((!reason.is_empty()).then_some(1000)), reason))
}

/// `WebSocketStream.prototype.close`
fn close(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (code, reason) = read_close_info(web, args[0])?;
    let own: &SocketData = socket(&this);
    match own.state.get() {
        state::CONNECTING => {
            own.state.set(state::CLOSING);
            web.client.drop_socket(own.ticket);
            let ticket = own.ticket;
            web.queue_task(vec![own.global.erase()], move |web, _| {
                let why = "WebSocket is closed before the connection is established.";
                web.socket_event(ticket, SocketEvent::Failed(why.to_owned()));
            });
        }
        state::OPEN => shut(web, this, code.map(|code| (code, reason))),
        _ => {}
    }
    Ok(Value::UNDEFINED)
}

/// The members of `WebSocketStream`.
pub(super) const STREAM: Class = (
    "WebSocketStream",
    &[
        call(NEW, new_stream),
        call("url", |web, this, _| Ok(web.text(&socket(&this).url))),
        call("opened", |_, this, _| Ok(duplex(&this).opened.into())),
        call("closed", |_, this, _| Ok(duplex(&this).closed.into())),
        call("close", close),
    ],
);

/// The members of `WebSocketError`.
pub(super) const ERROR: Class = (
    "WebSocketError",
    &[
        call(NEW, |web, proto, args| {
            let (code, reason) = read_close_info(web, args[1])?;
            new_socket_error(web, proto, args[0], code, &reason).map(Value::from)
        }),
        call("closeCode", |_, this, _| {
            let kept = crate::object::head(&this).and_then(|head| head.kept("closeCode"));
            Ok(kept.unwrap_or(Value::NULL))
        }),
        call("reason", |web, this, _| {
            let kept = crate::object::head(&this).and_then(|head| head.kept("reason"));
            Ok(kept.unwrap_or_else(|| web.text("")))
        }),
    ],
);
