//! `MessageChannel`, `MessagePort`, `BroadcastChannel` and messages between
//! windows.

use crate::bind::{Class, NEW, both, call};
use crate::clone::{Message, Reach, given_in};
use crate::event::{self, Listener as EventListener};
use crate::idl::Interface;
use crate::object::data;
use crate::shared::{Listener, Mailbox, Note, lock};
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use url::Url;

/// The interface of ports.
const PORT: Interface = Interface::named("MessagePort");

/// One of two connected ports.
#[derive(Default)]
struct Side {
    /// What arrived.
    queue: VecDeque<Message>,
    /// The engine the port is in and its number there.
    owner: Option<(Arc<Mailbox>, u32)>,
    /// Whether it was closed.
    is_closed: bool,
}

/// A port without the object programs see. It can go to other threads.
#[derive(Clone)]
pub struct End {
    /// Both ports.
    link: Arc<Mutex<[Side; 2]>>,
    /// Which of them this is.
    side: usize,
}

impl End {
    /// Makes two connected ports.
    pub fn pair() -> (End, End) {
        let link = Arc::new(Mutex::default());
        let first = End {
            link: Arc::clone(&link),
            side: 0,
        };
        (first, End { link, side: 1 })
    }

    /// Sends a message to the other port.
    pub fn post(&self, web: &Web, message: Message) {
        let owner = {
            let mut sides = lock(&self.link);
            if sides[self.side].is_closed || sides[1 - self.side].is_closed {
                return;
            }
            let other = &mut sides[1 - self.side];
            other.queue.push_back(message);
            other.owner.clone()
        };
        tell(web, owner);
    }

    /// Closes the port.
    fn close(&self, web: &Web) {
        let owner = {
            let mut sides = lock(&self.link);
            let own = &mut sides[self.side];
            if std::mem::replace(&mut own.is_closed, true) {
                return;
            }
            own.owner = None;
            own.queue.clear();
            sides[1 - self.side].owner.clone()
        };
        tell(web, owner);
    }

    /// Returns the next message, or nothing with whether the other port was
    /// closed.
    fn next(&self) -> std::result::Result<Message, bool> {
        let mut sides = lock(&self.link);
        let next = sides[self.side].queue.pop_front();
        next.ok_or(sides[1 - self.side].is_closed)
    }

    /// Returns how many messages wait.
    fn waiting(&self) -> usize {
        lock(&self.link)[self.side].queue.len()
    }
}

/// Tells the engine of a port that there is something for it.
fn tell(web: &Web, owner: Option<(Arc<Mailbox>, u32)>) {
    let Some((mailbox, number)) = owner else {
        return;
    };
    if Arc::ptr_eq(&mailbox, &web.mailbox) {
        notify(web, number);
    } else {
        mailbox.put(Note::Port(number));
    }
}

/// A function of the engine that gets the messages of a port, or nothing for
/// one that could not be read, with an object it belongs to.
type Native = (fn(&Web, Obj, Option<Value>), Obj);

/// The data of a port.
struct PortData {
    /// The port, unless it was given away or closed.
    end: RefCell<Option<End>>,
    /// Its number.
    number: u32,
    /// Whether messages are handed over.
    is_started: Cell<bool>,
    /// The global object it belongs to.
    global: Obj,
    /// The function of the engine that gets the messages.
    native: Cell<Option<Native>>,
    /// The object that is told about them instead of the port.
    target: Cell<Option<Obj>>,
}

unsafe impl Trace for PortData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.target.trace(marker);
        if let Some((_, owner)) = self.native.get() {
            owner.trace(marker);
        }
    }
}

/// Returns the data of a port.
fn port(object: &Obj) -> &PortData {
    data::<PortData>(object).expect("the object is a port")
}

/// Reports whether an object is a port.
pub fn is_port(object: &Obj) -> bool {
    data::<PortData>(object).is_some()
}

/// Makes the object of a port in the current realm.
pub fn attach(web: &Web, end: End) -> Obj {
    let number = web.next_port.get() + 1;
    web.next_port.set(number);
    lock(&end.link)[end.side].owner = Some((Arc::clone(&web.mailbox), number));
    let made = PortData {
        end: RefCell::new(Some(end)),
        number,
        is_started: Cell::new(false),
        global: web.realm().global,
        native: Cell::new(None),
        target: Cell::new(None),
    };
    let object = web.new_platform(PORT, made);
    web.roots.ports.borrow_mut().insert(number, object);
    object
}

/// Takes a port from its object, or nothing if it is not there anymore.
pub fn detach(web: &Web, object: Obj) -> Option<End> {
    let own = port(&object);
    let end = own.end.take()?;
    lock(&end.link)[end.side].owner = None;
    web.roots.ports.borrow_mut().remove(&own.number);
    Some(end)
}

/// Lets a port hand over its messages.
pub fn start(web: &Web, object: Obj) {
    let own = port(&object);
    if own.is_started.replace(true) {
        return;
    }
    let waiting = own.end.borrow().as_ref().map_or(0, End::waiting);
    for _ in 0..waiting {
        notify(web, own.number);
    }
}

/// Hands the messages of a port to a function of the engine.
pub fn listen(web: &Web, object: Obj, function: fn(&Web, Obj, Option<Value>), owner: Obj) {
    port(&object).native.set(Some((function, owner)));
    start(web, object);
}

/// Sends a value over a port.
///
/// # Errors
///
/// Fails if it cannot be copied.
pub fn send(web: &Web, object: Obj, value: Value) -> Result<()> {
    let message = Message::pack(web, value, &[])?;
    post(web, object, message);
    Ok(())
}

/// Sends a message over a port.
pub fn post(web: &Web, object: Obj, message: Message) {
    if let Some(end) = &*port(&object).end.borrow() {
        end.post(web, message);
    }
}

/// Lets another object be told about the messages of a port.
pub fn redirect(object: Obj, target: Obj) {
    port(&object).target.set(Some(target));
}

/// Closes a port.
pub fn close(web: &Web, object: Obj) {
    if let Some(end) = detach(web, object) {
        end.close(web);
    }
}

/// Looks at a port in a task.
pub fn notify(web: &Web, number: u32) {
    let object = web.roots.ports.borrow().get(&number).copied();
    let Some(object) = object else { return };
    let held = vec![port(&object).global.erase(), object.erase()];
    web.queue_task(held, |web, held| {
        let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        deliver(web, object);
    });
}

/// Hands over the next message of a port.
fn deliver(web: &Web, object: Obj) {
    let own = port(&object);
    if web.is_gone(own.global) {
        return;
    }
    let next = {
        let end = own.end.borrow();
        let Some(end) = &*end else { return };
        if !own.is_started.get() && end.waiting() > 0 {
            return;
        }
        end.next()
    };
    let realm = web.realm_of_window(own.global);
    match next {
        Ok(message) => web.in_realm(realm, || match own.native.get() {
            Some((function, owner)) => {
                let value = message.unpack(web);
                if value.is_err() {
                    web.take_exception();
                }
                function(web, owner, value.ok().map(|(value, _)| value));
            }
            None => {
                let target = own.target.get().unwrap_or(object);
                hand_over(web, target, &message, "", Value::NULL);
            }
        }),
        Err(true) => {
            web.roots.ports.borrow_mut().remove(&own.number);
        }
        Err(false) => {}
    }
}

/// Tells an object about a message in the current realm.
pub fn hand_over(web: &Web, target: Obj, message: &Message, origin: &str, source: Value) {
    let interface = Interface::named("MessageEvent");
    let made = message_event(web, interface, message, origin, source);
    event::dispatch(web, target, made);
}

/// Makes the event for a message, or for one that cannot be read.
pub fn message_event(
    web: &Web,
    interface: Interface,
    message: &Message,
    origin: &str,
    source: Value,
) -> Obj {
    let origin = ("origin", web.text(origin));
    match message.unpack(web) {
        Ok((value, ports)) => {
            let fields = [origin, ("source", source), ("ports", ports.into())];
            let made = event::new_event(web, interface, "message", 0, &fields);
            if let Some(fields) = event::event(&made).fields.get().as_object() {
                web.put(fields, web.key("data"), value, js::shape::Attributes::ALL);
            }
            made
        }
        Err(_) => {
            web.take_exception();
            let fields = [origin, ("source", source)];
            event::new_event(web, interface, "messageerror", 0, &fields)
        }
    }
}

/// Copies a value and tells a window about it later.
pub fn post_to_window(web: &Web, this: Obj, args: &[Value]) -> Result {
    let from = web.running_realm().unwrap_or_else(|| web.realm()).global;
    let is_named = args[1].is_string();
    let wanted = if is_named {
        web.string(args[1])
    } else {
        web.string_field(args[1], "targetOrigin")
            .unwrap_or_else(|| "/".to_owned())
    };
    let given = given_in(web, args[if is_named { 2 } else { 1 }]);
    let origin = web.origin_of(from);
    let wanted = match wanted.as_str() {
        "*" => None,
        "/" => Some(origin.clone()),
        text => match Url::parse(text, None) {
            Some(url) => Some(url.origin()),
            None => {
                let message = format!("Invalid target origin '{text}'");
                return Err(web.fail_dom("SyntaxError", &message));
            }
        },
    };
    let message = Message::pack(web, args[0], &given)?;
    let held = vec![this.erase(), from.erase()];
    web.queue_task(held, move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let from: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        if web.is_gone(global) || wanted.is_some_and(|wanted| wanted != web.origin_of(global)) {
            return;
        }
        web.in_realm(web.realm_of_window(global), || {
            hand_over(web, global, &message, &origin, web.outer_of(from));
        });
    });
    Ok(Value::UNDEFINED)
}

/// The data of a `BroadcastChannel`.
struct ChannelData {
    /// Its number.
    number: u32,
    /// The name.
    name: String,
    /// Whether it was closed.
    is_closed: Cell<bool>,
    /// The global object it belongs to.
    global: Obj,
}

unsafe impl Trace for ChannelData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// Returns the data of a channel.
fn channel(object: &Obj) -> &ChannelData {
    data::<ChannelData>(object).expect("the object is a channel")
}

/// Makes a `BroadcastChannel`.
fn new_channel(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let number = web.next_port.get() + 1;
    web.next_port.set(number);
    let made = ChannelData {
        number,
        name: web.string(args[0]),
        is_closed: Cell::new(false),
        global: web.realm().global,
    };
    let key = (web.channel_key(made.global), made.name.clone());
    let object = web.new_platform_with(proto, Interface::named("BroadcastChannel"), made);
    web.roots.ports.borrow_mut().insert(number, object);
    lock(&web.shared.channels).push(Listener {
        key,
        mailbox: Arc::clone(&web.mailbox),
        number,
    });
    Ok(object.into())
}

/// Sends a value to all channels with the same name.
fn post_to_channel(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = channel(&this);
    if own.is_closed.get() {
        return Err(web.fail_dom("InvalidStateError", "Channel is closed"));
    }
    let message = Arc::new(Message::pack(web, args[0], &[])?);
    if web.is_gone(own.global) {
        return Ok(Value::UNDEFINED);
    }
    let origin: Arc<str> = web.origin_of(own.global).into();
    let key = web.channel_key(own.global);
    let mut near = Vec::new();
    for other in lock(&web.shared.channels).iter() {
        if other.key.0 != key || other.key.1 != own.name {
            continue;
        }
        let (message, origin) = (Arc::clone(&message), Arc::clone(&origin));
        if !Arc::ptr_eq(&other.mailbox, &web.mailbox) {
            let note = Note::Channel(other.number, message, origin);
            other.mailbox.put(note);
        } else if other.number != own.number {
            near.push(other.number);
        }
    }
    web.shared.cast(&key, &own.name, &message, &origin);
    for number in near {
        notify_channel(web, number, Arc::clone(&message), Arc::clone(&origin));
    }
    Ok(Value::UNDEFINED)
}

/// Tells a channel about a message in a task.
pub fn notify_channel(web: &Web, number: u32, message: Arc<Message>, origin: Arc<str>) {
    let object = web.roots.ports.borrow().get(&number).copied();
    let Some(object) = object else { return };
    let held = vec![channel(&object).global.erase(), object.erase()];
    web.queue_task(held, move |web, held| {
        let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let own = channel(&object);
        if own.is_closed.get() || web.is_gone(own.global) {
            return;
        }
        web.in_realm(web.realm_of_window(own.global), || {
            hand_over(web, object, &message, &origin, Value::NULL);
        });
    });
}

/// Closes a channel.
fn close_channel(web: &Web, object: Obj) {
    let own = channel(&object);
    own.is_closed.set(true);
    web.roots.ports.borrow_mut().remove(&own.number);
    let is_other =
        |known: &Listener| known.number != own.number || !Arc::ptr_eq(&known.mailbox, &web.mailbox);
    lock(&web.shared.channels).retain(is_other);
}

impl Web {
    /// Reports whether a window does nothing anymore.
    pub fn is_gone(&self, global: Obj) -> bool {
        let window = self
            .scope_of(global)
            .and_then(|scope| scope.window.as_ref());
        window.is_some_and(|window| window.is_closed.get())
    }

    /// Returns what channels of windows that see each other have in common.
    fn channel_key(&self, global: Obj) -> Arc<str> {
        let scope = self.scope_of(global).expect("channels belong to globals");
        scope.origin.borrow().key()
    }

    /// Closes the ports and channels of a window.
    pub fn drop_ports(&self, global: Obj) {
        let all: Vec<Obj> = self.roots.ports.borrow().values().copied().collect();
        let all = gc::List::from_vec(&self.heap, all);
        for object in all.iter() {
            if let Some(own) = data::<ChannelData>(object) {
                if own.global == global {
                    close_channel(self, *object);
                }
            } else if port(object).global == global {
                close(self, *object);
            }
        }
    }
}

/// The two ports of a channel.
struct Pair(Obj, Obj);

unsafe impl Trace for Pair {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
        self.1.trace(marker);
    }
}

/// Reports whether a listener is the handler of messages.
fn is_handler(web: &Web, listener: &EventListener) -> bool {
    listener.is_handler && listener.kind == web.key("message")
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "MessageChannel",
        &[
            call(NEW, |web, proto, _| {
                let (first, second) = End::pair();
                let made = Pair(attach(web, first), attach(web, second));
                let interface = Interface::named("MessageChannel");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("port1", |_, this, _| {
                Ok(data::<Pair>(&this).map_or(Value::NULL, |pair| pair.0.into()))
            }),
            call("port2", |_, this, _| {
                Ok(data::<Pair>(&this).map_or(Value::NULL, |pair| pair.1.into()))
            }),
        ],
    ),
    (
        "MessagePort",
        &[
            both(
                "onmessage",
                |web, this, _| event::get_handler(web, this, "onmessage"),
                |web, this, args| {
                    event::set_handler(web, this, "onmessage", args[0])?;
                    let head = crate::object::head(&this).expect("the interface was checked");
                    let has = head
                        .listeners()
                        .is_some_and(|all| all.iter().any(|one| is_handler(web, one)));
                    if has {
                        start(web, this);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("postMessage", |web, this, args| {
                let given = given_in(web, args[1]);
                if given.contains(&this.into()) {
                    let message = "Port at index 0 contains the source port.";
                    return Err(web.fail_dom("DataCloneError", message));
                }
                let message = Message::pack(web, args[0], &given)?;
                if let Some(end) = &*port(&this).end.borrow() {
                    end.post(web, message);
                }
                Ok(Value::UNDEFINED)
            }),
            call("start", |web, this, _| {
                start(web, this);
                Ok(Value::UNDEFINED)
            }),
            call("close", |web, this, _| {
                close(web, this);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "BroadcastChannel",
        &[
            call(NEW, new_channel),
            call("name", |web, this, _| Ok(web.text(&channel(&this).name))),
            call("postMessage", post_to_channel),
            call("close", |web, this, _| {
                close_channel(web, this);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Window WorkerGlobalScope",
        &[call("structuredClone", |web, _, args| {
            let given = given_in(web, args[1]);
            let message = Message::pack_for(web, args[0], &given, Reach::Isolated)?;
            message.unpack(web).map(|(value, _)| value)
        })],
    ),
];
