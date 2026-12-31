//! `WebSocket`: messages in both directions over one connection.

use crate::bind::{Class, NEW, both, call};
use crate::event;
use crate::files::{Blob, blob_of};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use url::Url;

mod stream;

/// The states of a socket, with the numbers programs see.
mod state {
    /// The server did not answer yet.
    pub const CONNECTING: u32 = 0;
    /// Messages can be sent.
    pub const OPEN: u32 = 1;
    /// One side wants to end it.
    pub const CLOSING: u32 = 2;
    /// It is over.
    pub const CLOSED: u32 = 3;
}

/// What a page asks a server for a socket with.
#[derive(Clone, Debug)]
pub struct Opening {
    /// The address, with a scheme of HTTP.
    pub url: Url,
    /// The protocols the page can speak.
    pub protocols: Vec<String>,
    /// The origin that asks.
    pub origin: String,
    /// The number of the place whose document asks, or 0.
    pub place: u32,
}

/// A message.
#[derive(Clone, Debug)]
pub enum Message {
    /// Text.
    Text(String),
    /// Bytes.
    Binary(Vec<u8>),
}

/// What happens to a socket.
#[derive(Clone, Debug)]
pub enum SocketEvent {
    /// The server agreed, to a protocol if there are any.
    Open(String),
    /// A message came.
    Message(Message),
    /// The server wants to end it.
    Closing,
    /// It is over, with the code and reason of the server.
    Closed(u16, String),
    /// It broke, or never opened. The console is told why.
    Failed(String),
}

/// The data of a `WebSocket`.
struct SocketData {
    /// The address.
    url: String,
    /// The origin of the address.
    origin: String,
    /// How far it is.
    state: Cell<u32>,
    /// The protocol the server chose.
    protocol: RefCell<String>,
    /// Whether bytes come as an `ArrayBuffer` instead of a `Blob`.
    as_buffer: Cell<bool>,
    /// How many bytes were not handed over yet.
    waiting: Cell<usize>,
    /// How many of them the connection has, which count until the next task.
    sent: Cell<usize>,
    /// Its number.
    ticket: u32,
    /// The global object it belongs to.
    global: Obj,
    /// What a `WebSocketStream` has besides, and a `WebSocket` lacks.
    duplex: Option<stream::Duplex>,
}

impl SocketData {
    /// Stops counting the bytes that the connection has.
    fn settle(&self) {
        self.waiting.set(self.waiting.get() - self.sent.take());
    }
}

unsafe impl Trace for SocketData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        if let Some(duplex) = &self.duplex {
            duplex.trace(marker);
        }
    }
}

/// Returns the data of a socket.
fn socket(object: &Obj) -> &SocketData {
    data::<SocketData>(object).expect("the object is a socket")
}

/// Reports whether a text can name a protocol.
fn is_protocol(text: &str) -> bool {
    let is_fine = |c: char| c.is_ascii_graphic() && !"()<>@,;:\\\"/[]?={}".contains(c);
    !text.is_empty() && text.chars().all(is_fine)
}

/// Makes a `WebSocket` and connects it.
fn new_socket(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let protocols: Vec<String> = match args[1].as_object() {
        Some(list) => list.dense().iter().map(|name| web.string(*name)).collect(),
        None if args[1].is_undefined() => Vec::new(),
        None => vec![web.string(args[1])],
    };
    let asked = read_address(web, args[0], &protocols)?;
    let object = create(web, proto, "WebSocket", &asked, None);
    connect(web, object, asked.sent, protocols);
    Ok(object.into())
}

/// Where a socket is to connect to.
struct Address {
    /// The address programs see.
    shown: String,
    /// The origin of that address.
    origin: String,
    /// The address with a scheme of HTTP, as it is asked for.
    sent: Url,
}

/// Reads the address of a new socket and checks its protocols.
///
/// # Errors
///
/// Fails with a `SyntaxError` for an address no socket can connect to and for
/// a protocol that is no name or given twice.
fn read_address(web: &Web, address: Value, protocols: &[String]) -> Result<Address> {
    let text = web.string(address);
    let url = Url::parse(&text, Some(&web.base_url(web.document())));
    let broken = |message: &str| Err(web.fail_dom("SyntaxError", message));
    let Some(url) = url else {
        return broken(&format!("The URL '{text}' is invalid."));
    };
    let shown = match url.scheme() {
        "ws" | "wss" => url.to_string(),
        "http" | "https" => format!("ws{}", &url.to_string()["http".len()..]),
        other => {
            return broken(&format!(
                "The URL's scheme must be either 'ws' or 'wss'. '{other}' is not allowed."
            ));
        }
    };
    if url.fragment().is_some() {
        return broken("The URL contains a fragment identifier.");
    }

    for (at, name) in protocols.iter().enumerate() {
        if !is_protocol(name) {
            return broken(&format!("The subprotocol '{name}' is invalid."));
        }
        if protocols[..at]
            .iter()
            .any(|known| known.eq_ignore_ascii_case(name))
        {
            return broken(&format!("The subprotocol '{name}' is duplicated."));
        }
    }
    let sent = format!("http{}", &shown["ws".len()..]);
    let sent = Url::parse(&sent, None).expect("only the scheme differs");
    let own = Url::parse(&shown, None).expect("only the scheme differs");
    Ok(Address {
        origin: own.origin(),
        shown,
        sent,
    })
}

/// Makes the object of a socket that is not connected yet and notes it.
fn create(
    web: &Web,
    proto: Obj,
    interface: &'static str,
    address: &Address,
    duplex: Option<stream::Duplex>,
) -> Obj {
    let ticket = web.next_ticket.get();
    web.next_ticket.set(ticket + 1);
    let made = SocketData {
        url: address.shown.clone(),
        origin: address.origin.clone(),
        state: Cell::new(state::CONNECTING),
        protocol: RefCell::default(),
        as_buffer: Cell::new(false),
        waiting: Cell::new(0),
        sent: Cell::new(0),
        ticket,
        global: web.realm().global,
        duplex,
    };
    let object = web.new_platform_with(proto, Interface::named(interface), made);
    web.roots.sockets.borrow_mut().insert(ticket, object);
    object
}

/// Asks the server for the connection of a socket.
fn connect(web: &Web, object: Obj, sent: Url, protocols: Vec<String>) {
    let SocketData { ticket, global, .. } = *socket(&object);
    let own = Url::parse(&socket(&object).url, None).expect("it was made from one");
    let wanted = crate::csp::Use::Load {
        destination: "",
        url: &own,
        nonce: "",
        is_parsed: false,
    };
    let is_allowed =
        !web.is_mixed(web.document(), "", &sent) && web.allows(web.document(), None, wanted);
    if !is_allowed || crate::fetching::is_blocked_port(&sent) {
        web.queue_task(vec![global.erase()], move |web, _| {
            let why = "the connection is not allowed".to_owned();
            web.socket_event(ticket, SocketEvent::Failed(why));
        });
        return;
    }
    let origin = web.origin_of(global);
    let scope = web.scope_of(global);
    let window = scope.and_then(|scope| scope.window.as_ref().map(|own| own.place.id));
    let opening = Opening {
        url: sent,
        protocols,
        origin,
        place: window.unwrap_or(0),
    };
    web.client.open_socket(ticket, opening);
}

/// Tells programs that a socket is over.
fn tell_closed(web: &Web, object: Obj, code: u16, reason: &str, is_clean: bool) {
    let own = socket(&object);
    own.state.set(state::CLOSED);
    if !is_clean {
        event::fire(web, object, "error", 0);
    }
    let fields = [
        ("wasClean", is_clean.into()),
        ("code", u32::from(code).into()),
        ("reason", web.text(reason)),
    ];
    let made = event::new_event(web, Interface::named("CloseEvent"), "close", 0, &fields);
    event::dispatch(web, object, made);
}

impl Web {
    /// Follows what happens to a socket.
    pub fn socket_event(&self, ticket: u32, what: SocketEvent) {
        let is_over = matches!(what, SocketEvent::Closed(..) | SocketEvent::Failed(_));
        let object = if is_over {
            self.roots.sockets.borrow_mut().remove(&ticket)
        } else {
            self.roots.sockets.borrow().get(&ticket).copied()
        };
        let Some(object) = object else { return };
        let global = socket(&object).global;
        if self.is_gone(global) {
            return;
        }
        let realm = self.realm_of_window(global);
        self.in_realm(realm, || self.tell_socket(object, what));
        self.checkpoint();
    }

    /// Tells a socket about something in its realm.
    fn tell_socket(&self, object: Obj, what: SocketEvent) {
        let own = socket(&object);
        own.settle();
        if own.duplex.is_some() {
            return stream::follow(self, object, what);
        }
        match what {
            SocketEvent::Open(protocol) => {
                if own.state.get() != state::CONNECTING {
                    return;
                }
                own.state.set(state::OPEN);
                *own.protocol.borrow_mut() = protocol;
                event::fire(self, object, "open", 0);
            }
            SocketEvent::Message(message) => {
                if own.state.get() != state::OPEN {
                    return;
                }
                let value = match message {
                    Message::Text(text) => self.text(&text),
                    Message::Binary(bytes) if own.as_buffer.get() => match self.new_bytes(&bytes) {
                        Ok(buffer) => buffer,
                        Err(_) => {
                            self.take_exception();
                            return;
                        }
                    },
                    Message::Binary(bytes) => self.new_blob(Blob::new(bytes, "")).into(),
                };
                let fields = [("data", value), ("origin", self.text(&own.origin))];
                let interface = Interface::named("MessageEvent");
                let made = event::new_event(self, interface, "message", 0, &fields);
                event::dispatch(self, object, made);
            }
            SocketEvent::Closing => {
                own.state.set(own.state.get().max(state::CLOSING));
            }
            SocketEvent::Closed(code, reason) => tell_closed(self, object, code, &reason, true),
            SocketEvent::Failed(why) => {
                if own.state.get() == state::CONNECTING {
                    let text = format!("WebSocket connection to '{}' failed: {why}", own.url);
                    self.client.console("error", &text);
                }
                tell_closed(self, object, 1006, "", false);
            }
        }
    }

    /// Drops the sockets of a global object that ends.
    pub fn drop_sockets(&self, global: Obj) {
        let all: Vec<Obj> = self.roots.sockets.borrow().values().copied().collect();
        for object in List::from_vec(&self.heap, all).iter() {
            let own = socket(object);
            if own.global == global {
                self.roots.sockets.borrow_mut().remove(&own.ticket);
                self.client.drop_socket(own.ticket);
            }
        }
    }
}

/// Sends a message.
fn send(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = socket(&this);
    if own.state.get() == state::CONNECTING {
        let message = "Still in CONNECTING state.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let blob = args[0].as_object();
    let bytes = match blob.as_ref().and_then(blob_of) {
        Some(blob) => Some(blob.blob.bytes().to_vec()),
        None => web.copy_bytes(args[0]),
    };
    let message = match bytes {
        Some(bytes) => Message::Binary(bytes),
        None => Message::Text(web.string(args[0])),
    };
    let size = match &message {
        Message::Text(text) => text.len(),
        Message::Binary(bytes) => bytes.len(),
    };
    own.waiting.set(own.waiting.get() + size);
    if own.state.get() == state::OPEN {
        own.sent.set(own.sent.get() + size);
        web.client.send(own.ticket, message);
        web.queue_task(vec![own.global.erase(), this.erase()], |_, held| {
            let this: Obj = unsafe { gc::Gc::from_ptr(held[1].as_ptr().cast()) };
            socket(&this).settle();
        });
    }
    Ok(Value::UNDEFINED)
}

/// Ends a socket.
fn close(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = socket(&this);
    let code = (!args[0].is_undefined())
        .then(|| args[0].as_number())
        .flatten();
    let code = code.map(|code| code as u16);
    if let Some(code) = code.filter(|code| *code != 1000 && !(3000..=4999).contains(code)) {
        let message = format!(
            "The close code must be either 1000, or between 3000 and 4999. {code} is neither."
        );
        return Err(web.fail_dom("InvalidAccessError", &message));
    }
    let reason = if args[1].is_undefined() {
        String::new()
    } else {
        web.string(args[1])
    };
    if reason.len() > 123 {
        let message = "The close reason must not be greater than 123 UTF-8 bytes.";
        return Err(web.fail_dom("SyntaxError", message));
    }
    match own.state.replace(own.state.get().max(state::CLOSING)) {
        state::CONNECTING => {
            web.client.drop_socket(own.ticket);
            let ticket = own.ticket;
            web.queue_task(vec![own.global.erase()], move |web, _| {
                let why = "WebSocket is closed before the connection is established.";
                web.socket_event(ticket, SocketEvent::Failed(why.to_owned()));
            });
        }
        state::OPEN => {
            let code = code.or_else(|| (!reason.is_empty()).then_some(1000));
            let end = code.map(|code| (code, reason));
            web.client.close_socket(own.ticket, end);
        }
        _ => {}
    }
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    stream::STREAM,
    stream::ERROR,
    (
        "WebSocket",
        &[
            call(NEW, new_socket),
            call("url", |web, this, _| Ok(web.text(&socket(&this).url))),
            call("readyState", |_, this, _| {
                Ok(socket(&this).state.get().into())
            }),
            call("bufferedAmount", |_, this, _| {
                Ok(Value::number(socket(&this).waiting.get() as f64))
            }),
            call("extensions", |web, _, _| Ok(web.text(""))),
            call("protocol", |web, this, _| {
                Ok(web.text(&socket(&this).protocol.borrow()))
            }),
            both(
                "binaryType",
                |web, this, _| {
                    let as_buffer = socket(&this).as_buffer.get();
                    Ok(web.text(if as_buffer { "arraybuffer" } else { "blob" }))
                },
                |web, this, args| {
                    let is_buffer = web.string(args[0]) == "arraybuffer";
                    socket(&this).as_buffer.set(is_buffer);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("send", send),
            call("close", close),
        ],
    ),
];
