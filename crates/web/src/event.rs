//! Events: what listens to them and in which order it is told.

use crate::bind::{Class, NEW, both, call};
use crate::idl::{Interface, tag};
use crate::object::{data, head};
use crate::web::Web;
use crate::{abort, activation, node, script};
use dom::{Atom, NodeRef, name};
use gc::{Marker, Trace};
use js::object::Obj;
use js::shape::Attributes;
use js::symbol::Key;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};

/// The interface of events.
pub const EVENT: Interface = Interface::named("Event");
/// The interface of clicks and other events of the mouse.
const MOUSE_EVENT: Interface = Interface::named("MouseEvent");

/// Something that wants to know about events.
#[derive(Clone, Copy)]
pub struct Listener {
    /// The type of the events.
    pub kind: Key,
    /// The function or object, `null` for a handler that was removed, or empty
    /// for one that is still text in an attribute.
    pub callback: Value,
    /// Whether it is told before what is inside.
    pub capture: bool,
    /// Whether it is told only once.
    pub once: bool,
    /// Whether it promised not to stop anything.
    pub passive: Option<bool>,
    /// Whether it is a handler such as `onclick`.
    pub is_handler: bool,
    /// Tells it from others.
    pub number: u32,
}

unsafe impl Trace for Listener {
    fn trace(&self, marker: &mut Marker) {
        self.kind.trace(marker);
        self.callback.trace(marker);
    }
}

/// Something events go to.
#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    /// A node, whose object may not be made yet.
    Node(NodeRef),
    /// Anything else.
    Object(Obj),
}

unsafe impl Trace for Target {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Target::Node(node) => node.trace(marker),
            Target::Object(object) => object.trace(marker),
        }
    }
}

impl Target {
    /// Returns what an object stands for.
    pub fn of(web: &Web, object: Obj) -> Target {
        match web.as_node(object.into()) {
            Some(node) => Target::Node(node),
            None => Target::Object(object),
        }
    }

    /// Returns the node, if it is one.
    pub fn node(self) -> Option<NodeRef> {
        match self {
            Target::Node(node) => Some(node),
            Target::Object(_) => None,
        }
    }

    /// Returns the object programs see.
    pub fn value(self, web: &Web) -> Value {
        match self {
            Target::Node(node) => web.wrap(node),
            Target::Object(object) => match web.scope_of(object) {
                Some(scope) => scope.realm().this(),
                None => object.into(),
            },
        }
    }
}

/// A place an event comes by.
#[derive(Clone, Copy)]
struct Stop {
    /// What is there.
    place: Target,
    /// What the event says it happened to, if that changes here.
    target: Option<Target>,
    /// What else the event is about, as seen from here.
    related: Option<Target>,
    /// Whether it is the root of a closed shadow tree.
    is_closed: bool,
    /// Whether it is a slot in a closed shadow tree.
    is_closed_slot: bool,
}

unsafe impl Trace for Stop {
    fn trace(&self, marker: &mut Marker) {
        self.place.trace(marker);
        self.target.trace(marker);
        self.related.trace(marker);
    }
}

/// Switches of an event.
pub mod flag {
    #![allow(missing_docs)]
    pub const BUBBLES: u16 = 1;
    pub const CANCELABLE: u16 = 2;
    pub const COMPOSED: u16 = 4;
    pub const CANCELED: u16 = 8;
    pub const STOPPED: u16 = 16;
    pub const STOPPED_NOW: u16 = 32;
    pub const DISPATCHING: u16 = 64;
    pub const READY: u16 = 128;
    pub const TRUSTED: u16 = 256;
    pub const PASSIVE: u16 = 512;
}

/// The data of an event.
pub struct EventData {
    /// The type.
    pub kind: Cell<Key>,
    /// The switches.
    pub flags: Cell<u16>,
    /// 1 on the way in, 2 at the target, 3 on the way out, or 0.
    phase: Cell<u8>,
    /// What it happened to.
    pub target: Cell<Option<Target>>,
    /// Where it is.
    current: Cell<Option<Target>>,
    /// What else it is about.
    pub related: Cell<Option<Target>>,
    /// The places it comes by, the innermost first.
    path: RefCell<Vec<Stop>>,
    /// The members of the dictionary it was made with.
    pub fields: Cell<Value>,
    /// When it was made, in milliseconds.
    time: f64,
}

unsafe impl Trace for EventData {
    fn trace(&self, marker: &mut Marker) {
        self.kind.get().trace(marker);
        self.target.trace(marker);
        self.current.trace(marker);
        self.related.trace(marker);
        self.path.borrow().trace(marker);
        self.fields.trace(marker);
    }
}

impl EventData {
    /// Reports whether a switch is on.
    pub fn has(&self, flag: u16) -> bool {
        self.flags.get() & flag != 0
    }

    /// Turns a switch on or off.
    pub fn put(&self, flag: u16, on: bool) {
        let rest = self.flags.get() & !flag;
        self.flags.set(if on { rest | flag } else { rest });
    }

    /// Stops what would happen, if that is possible.
    fn cancel(&self) {
        if self.has(flag::CANCELABLE) && !self.has(flag::PASSIVE) {
            self.put(flag::CANCELED, true);
        }
    }
}

/// Returns the data of an event.
pub fn event(object: &Obj) -> &EventData {
    data::<EventData>(object).expect("the object is an event")
}

/// Returns the number of the dictionary the constructor of an interface takes.
fn dictionary_of(interface: Interface) -> Option<u16> {
    let mut reader = interface.constructor()?.reader();
    reader.skip(2 + 2);
    for _ in 0..2 {
        let start = reader.byte();
        debug_assert!(start < 4);
        if reader.peek() == tag::DICTIONARY {
            reader.byte();
            return Some(reader.number(2) as u16);
        }
        reader.skip_type();
        reader.default();
    }
    None
}

/// Makes an event object.
fn make(web: &Web, proto: Obj, interface: Interface, kind: Key, flags: u16, fields: Value) -> Obj {
    let made = EventData {
        kind: Cell::new(kind),
        flags: Cell::new(flags),
        phase: Cell::new(0),
        target: Cell::new(None),
        current: Cell::new(None),
        related: Cell::new(None),
        path: RefCell::default(),
        fields: Cell::new(fields),
        time: web.now(),
    };
    let object = web.new_platform_with(proto, interface, made);
    let related = web.field(fields, "relatedTarget").as_object();
    let related = related.map(|related| Target::of(web, related));
    event(&object).related.set(related);
    web.add_unforgeable(object, EVENT);
    object
}

/// Makes an event of the page itself. The flags are those of [`flag`]; the
/// fields are members of the dictionary of the interface.
pub fn new_event(
    web: &Web,
    interface: Interface,
    kind: &str,
    flags: u16,
    fields: &[(&str, Value)],
) -> Obj {
    let given = web.object_with(fields);
    let members = match dictionary_of(interface) {
        Some(number) if !fields.is_empty() || interface != EVENT => web
            .convert_dictionary(number, given.into())
            .unwrap_or_else(|_| {
                web.take_exception();
                given.into()
            }),
        _ => Value::UNDEFINED,
    };
    let proto = web.proto_of_interface(interface);
    let flags = flags | flag::READY | flag::TRUSTED;
    make(web, proto, interface, web.key_from(kind), flags, members)
}

/// Tells an object about a plain event. Returns whether nobody stopped what
/// would happen.
pub fn fire(web: &Web, target: Obj, kind: &str, flags: u16) -> bool {
    let made = new_event(web, EVENT, kind, flags, &[]);
    dispatch(web, target, made)
}

/// Tells a node about a plain event unless nobody could listen.
pub fn fire_at(web: &Web, node: NodeRef, kind: &str, flags: u16) -> bool {
    let realm = web.realm_for(node);
    web.in_realm(realm, || {
        let made = new_event(web, EVENT, kind, flags, &[]);
        dispatch_to(web, Target::Node(node), made, None)
    })
}

/// The constructor of all events.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let interface = match proto.data::<crate::bind::ProtoData>() {
        Some(data) => data.interface,
        None => interface_behind(web, proto),
    };
    let fields = args.get(1).copied().unwrap_or(Value::UNDEFINED);
    let mut flags = flag::READY;
    for (name, flag) in [
        ("bubbles", flag::BUBBLES),
        ("cancelable", flag::CANCELABLE),
        ("composed", flag::COMPOSED),
    ] {
        if web.flag(fields, name) {
            flags |= flag;
        }
    }
    if ["ToggleEvent", "CommandEvent"]
        .iter()
        .any(|name| interface == Interface::named(name))
    {
        let source = web.field(fields, "source");
        let is_element = web
            .as_node(source)
            .is_some_and(|node| node.as_element().is_some());
        if !source.is_nullish() && !is_element {
            let message = "The source is not an Element.";
            return Err(web.fail(js::vm::ErrorKind::Type, message));
        }
    }
    let kind = web.to_key(args[0])?;
    note_motion(web, kind);
    Ok(make(web, proto, interface, kind, flags, fields).into())
}

/// Returns the interface a prototype made by a program leads to.
pub fn interface_behind(web: &Web, proto: Obj) -> Interface {
    let mut next = Some(proto);
    while let Some(object) = next {
        if let Some(data) = object.data::<crate::bind::ProtoData>() {
            return data.interface;
        }
        next = web.proto_of(object).ok().flatten();
    }
    EVENT
}

/// Returns a member of the dictionary an event was made with. This is what all
/// attributes do that nothing else describes.
pub fn get_field(web: &Web, this: Obj, name: &str, kind: u8) -> Result {
    let data = event(&this);
    if name == "relatedTarget" {
        return Ok(data.related.get().map_or(Value::NULL, |to| to.value(web)));
    }
    let value = web.field(data.fields.get(), name);
    if !value.is_undefined() {
        return Ok(value);
    }
    Ok(match kind {
        tag::BOOLEAN => Value::FALSE,
        tag::BYTE..=tag::UNRESTRICTED_DOUBLE => Value::ZERO,
        tag::STRING | tag::USV_STRING => web.text(""),
        tag::ANY => Value::UNDEFINED,
        _ => Value::NULL,
    })
}

/// Reports whether something of the window would be told instead of the body.
fn is_for_window(name: &str) -> bool {
    matches!(
        name,
        "blur"
            | "error"
            | "focus"
            | "load"
            | "resize"
            | "scroll"
            | "afterprint"
            | "beforeprint"
            | "beforeunload"
            | "hashchange"
            | "languagechange"
            | "message"
            | "messageerror"
            | "offline"
            | "online"
            | "pagehide"
            | "pagereveal"
            | "pageshow"
            | "pageswap"
            | "popstate"
            | "rejectionhandled"
            | "storage"
            | "unhandledrejection"
            | "unload"
    )
}

/// Returns the object whose handler is meant, if there is one.
fn handler_owner(web: &Web, this: Obj, kind: &str) -> Option<Obj> {
    let Some(node) = web.as_node(this.into()) else {
        return Some(this);
    };
    let is_body = node.is_html(name::body) || node.is_html(name::frameset);
    if is_body && is_for_window(kind) {
        return web.global_for(node.owner());
    }
    Some(this)
}

/// Marks an attribute that holds a handler. Never called itself.
pub const GET_HANDLER: usize = 4;
/// Marks the setter of such an attribute. Never called itself.
pub const SET_HANDLER: usize = 5;
/// Marks an attribute that shows a member of the dictionary an event was made
/// with. Never called itself.
pub const GET_FIELD: usize = 6;

/// Returns the type of the events a handler attribute such as `onclick` is for.
fn handled_event(name: &str) -> &str {
    match &name[2..] {
        "webkitanimationend" => "webkitAnimationEnd",
        "webkitanimationiteration" => "webkitAnimationIteration",
        "webkitanimationstart" => "webkitAnimationStart",
        "webkittransitionend" => "webkitTransitionEnd",
        kind => kind,
    }
}

/// Returns a handler such as `onclick`.
///
/// # Errors
///
/// Never fails, but has the form of other getters.
pub fn get_handler(web: &Web, this: Obj, name: &str) -> Result {
    let kind = handled_event(name);
    let Some(owner) = handler_owner(web, this, kind) else {
        return Ok(Value::NULL);
    };
    note_handlers(web, owner);
    let key = web.key(kind);
    let found = head(&owner).and_then(|head| {
        let listeners = head.listeners()?;
        listeners
            .iter()
            .find(|listener| listener.is_handler && listener.kind == key)
            .copied()
    });
    Ok(match found {
        Some(listener) if listener.callback.is_empty() => compile_handler(web, owner, &listener),
        Some(listener) => listener.callback,
        None => Value::NULL,
    })
}

/// Changes a handler such as `onclick`.
///
/// # Errors
///
/// Never fails, but has the form of other setters.
pub fn set_handler(web: &Web, this: Obj, name: &str, value: Value) -> Result {
    let kind = handled_event(name);
    if let Some(owner) = handler_owner(web, this, kind) {
        note_handlers(web, owner);
        put_handler(web, owner, web.key(kind), value);
    }
    Ok(Value::UNDEFINED)
}

/// Notes whether somebody wants to be told about animations of style sheets.
fn note_motion(web: &Web, kind: Key) {
    const KINDS: [&str; 12] = [
        "animationstart",
        "animationend",
        "animationiteration",
        "animationcancel",
        "transitionrun",
        "transitionstart",
        "transitionend",
        "transitioncancel",
        "webkitAnimationStart",
        "webkitAnimationIteration",
        "webkitAnimationEnd",
        "webkitTransitionEnd",
    ];
    if web.is_unseen.get() && KINDS.iter().any(|known| web.key(known) == kind) {
        web.hears_motion.set(true);
    }
}

/// Stores a handler. It keeps the place of the one before.
fn put_handler(web: &Web, owner: Obj, kind: Key, callback: Value) {
    note_motion(web, kind);
    let Some(head) = head(&owner) else { return };
    if callback.is_null() {
        let mut extras = head.extras_mut();
        let listeners = &mut extras.listeners;
        listeners.retain(|listener| !listener.is_handler || listener.kind != kind);
        return;
    }
    let mut extras = head.extras_mut();
    let known = extras
        .listeners
        .iter_mut()
        .find(|listener| listener.is_handler && listener.kind == kind);
    if let Some(listener) = known {
        listener.callback = callback;
        return;
    }
    let listener = Listener {
        kind,
        callback,
        capture: false,
        once: false,
        passive: None,
        is_handler: true,
        number: web.next_number(),
    };
    extras.listeners.push(listener);
}

/// Takes all listeners from an object.
pub fn forget_listeners(object: Obj) {
    if let Some(head) = head(&object)
        && head.listeners().is_some()
    {
        head.extras_mut().listeners.clear();
    }
}

/// Hands all listeners of one object to another.
pub fn move_listeners(from: Obj, to: Obj) {
    let (Some(from), Some(to)) = (head(&from), head(&to)) else {
        return;
    };
    if from.listeners().is_some() {
        let moved = std::mem::take(&mut from.extras_mut().listeners);
        to.extras_mut().listeners.extend(moved);
    }
}

/// Hands the handlers in attributes of a `body` to its window.
pub fn note_body(web: &Web, node: NodeRef) {
    let has_any = node.as_element().is_some_and(|element| {
        let attributes = element.attributes();
        let mut names = attributes.iter().map(|attribute| attribute.local.as_str());
        names.any(|name| name.starts_with("on"))
    });
    if has_any {
        note_handlers(web, web.wrapper(node));
    }
}

/// Notes the handlers in attributes of an element, once.
fn note_handlers(web: &Web, object: Obj) {
    let Some(node) = web.as_node(object.into()) else {
        return;
    };
    let Some(element) = node.as_element() else {
        return;
    };
    let names: Vec<Atom> = element
        .attributes()
        .iter()
        .filter(|attribute| attribute.local.as_str().starts_with("on"))
        .map(|attribute| attribute.local)
        .collect();
    if names.is_empty() || head(&object).is_some_and(|head| head.kept("handlers").is_some()) {
        return;
    }
    if let Some(head) = head(&object) {
        head.keep("handlers", Value::TRUE);
    }
    for name in names {
        handler_changed(web, node, name, true);
    }
}

/// Follows a change of an attribute that holds a handler.
pub fn handler_changed(web: &Web, node: NodeRef, name: Atom, is_there: bool) {
    let name = name.as_str();
    let interface = node::interface_of(node);
    let is_known = {
        let mut next = Some(interface);
        let mut found = false;
        while let Some(interface) = next {
            found |= interface.members_named(name.as_bytes()).next().is_some();
            next = interface.parent();
        }
        found
    };
    if !is_known {
        return;
    }
    let object = web.wrapper(node);
    if let Some(head) = head(&object)
        && head.kept("handlers").is_none()
    {
        note_handlers(web, object);
    }
    let kind = handled_event(name);
    if let Some(owner) = handler_owner(web, object, kind) {
        let callback = if is_there { Value::EMPTY } else { Value::NULL };
        if owner != object {
            let source = node.as_element().and_then(|element| {
                let value = element.attribute(Atom::new(name))?;
                Some(value.to_string())
            });
            let function = match source {
                Some(source) if is_there => script::compile_handler(web, node, name, &source, true),
                _ => Value::NULL,
            };
            return put_handler(web, owner, web.key(kind), function);
        }
        put_handler(web, owner, web.key(kind), callback);
    }
}

/// Compiles the text of a handler and stores the function.
fn compile_handler(web: &Web, owner: Obj, listener: &Listener) -> Value {
    let Some(node) = web.as_node(owner.into()) else {
        return Value::NULL;
    };
    if !web.device.get().has_scripts {
        return Value::NULL;
    }
    let name = format!("on{}", listener.kind.display()).to_ascii_lowercase();
    let source = node.as_element().and_then(|element| {
        let value = element.attribute(Atom::new(&name))?;
        Some(value.to_string())
    });
    let function = match source {
        Some(source) => script::compile_handler(web, node, &name, &source, false),
        None => Value::NULL,
    };
    if function.is_null() {
        return function;
    }
    put_handler(web, owner, listener.kind, function);
    function
}

/// Adds a listener.
fn add_listener(web: &Web, this: Obj, args: &[Value]) -> Result {
    let options = args[2];
    let kind = web.to_key(args[0])?;
    let signal = web.field(options, "signal");
    let mut listener = Listener {
        kind,
        callback: args[1],
        capture: options == Value::TRUE || web.flag(options, "capture"),
        once: web.flag(options, "once"),
        passive: web.field(options, "passive").as_bool(),
        is_handler: false,
        number: 0,
    };
    if signal.as_object().is_some_and(abort::is_aborted) || args[1].is_null() {
        return Ok(Value::UNDEFINED);
    }
    if listener.passive.is_none() && is_passive_by_default(web, this, kind) {
        listener.passive = Some(true);
    }
    note_handlers(web, this);
    let Some(head) = head(&this) else {
        return Ok(Value::UNDEFINED);
    };
    let mut extras = head.extras_mut();
    let is_same = |known: &Listener| {
        !known.is_handler
            && known.kind == kind
            && known.callback == listener.callback
            && known.capture == listener.capture
    };
    if extras.listeners.iter().any(is_same) {
        return Ok(Value::UNDEFINED);
    }
    listener.number = web.next_number();
    extras.listeners.push(listener);
    drop(extras);
    if let Some(signal) = signal.as_object() {
        let captures = vec![this.into(), listener.number.into()];
        let remove = web.new_native(
            web.key(""),
            0,
            |_, args| {
                if let Some(target) = args.capture(0).as_object()
                    && let Some(found) = crate::object::head(&target)
                {
                    let number = args.capture(1);
                    let mut extras = found.extras_mut();
                    extras
                        .listeners
                        .retain(|known| Value::from(known.number) != number);
                }
                Ok(Value::UNDEFINED)
            },
            captures,
        );
        abort::add_algorithm(signal, remove.into());
    }
    Ok(Value::UNDEFINED)
}

/// Reports whether listeners for scrolling with fingers cannot stop it unless
/// they say so.
fn is_passive_by_default(web: &Web, target: Obj, kind: Key) -> bool {
    let is_kind = ["touchstart", "touchmove", "wheel", "mousewheel"]
        .iter()
        .any(|name| web.key(name) == kind);
    if !is_kind {
        return false;
    }
    let Some(node) = web.as_node(target.into()) else {
        return web.is_window(target);
    };
    let document = node.owner();
    node == document || node.is_html(name::body) || node.is_html(name::html)
}

/// Removes a listener.
fn remove_listener(web: &Web, this: Obj, args: &[Value]) -> Result {
    let kind = web.to_key(args[0])?;
    let capture = args[2] == Value::TRUE || web.flag(args[2], "capture");
    if let Some(head) = head(&this)
        && head.listeners().is_some()
    {
        head.extras_mut().listeners.retain(|known| {
            known.is_handler
                || known.kind != kind
                || known.callback != args[1]
                || known.capture != capture
        });
    }
    Ok(Value::UNDEFINED)
}

/// Dispatches an event of the page.
fn dispatch_event(web: &Web, this: Obj, args: &[Value]) -> Result {
    let object = web.to_object(args[0])?;
    let data = event(&object);
    if data.has(flag::DISPATCHING) || !data.has(flag::READY) {
        let message = "The event is already being dispatched or was not initialized";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    data.put(flag::TRUSTED, false);
    Ok(dispatch(web, this, object).into())
}

/// Tells an object and what is around it about an event. Returns whether nobody
/// stopped what would happen.
pub fn dispatch(web: &Web, target: Obj, event: Obj) -> bool {
    dispatch_to(web, Target::of(web, target), event, None)
}

/// Returns the next place an event goes to from a node.
fn next_place(web: &Web, node: NodeRef, event: &EventData, first: NodeRef) -> Option<Target> {
    if let Some(parent) = node.parent() {
        if web.has_shadows.get()
            && let Some(slot) = crate::shadow::assigned_slot(node)
        {
            return Some(Target::Node(slot));
        }
        return Some(Target::Node(parent));
    }
    if web.has_shadows.get()
        && let Some(slot) = crate::shadow::assigned_slot(node)
    {
        return Some(Target::Node(slot));
    }
    if let Some(shadow) = node.as_shadow() {
        let is_stopped = !event.has(flag::COMPOSED) && node::root(first) == node;
        return (!is_stopped).then_some(Target::Node(shadow.host));
    }
    if node.kind() == dom::Kind::Document && event.kind.get() != web.key("load") {
        return web.global_for(node).map(Target::Object);
    }
    None
}

/// Returns what a tree may know of something inside of a shadow tree.
pub fn retarget(web: &Web, what: Target, seen_from: Target) -> Target {
    if !web.has_shadows.get() {
        return what;
    }
    let mut what = what;
    while let Target::Node(node) = what {
        let root = node::root(node);
        let Some(shadow) = root.as_shadow() else {
            break;
        };
        if let Target::Node(from) = seen_from
            && node::contains_with_shadows(root, from)
        {
            break;
        }
        what = Target::Node(shadow.host);
    }
    what
}

/// Returns the places an event comes by.
fn find_path(web: &Web, target: Target, data: &EventData) -> Vec<Stop> {
    let mut path = Vec::with_capacity(16);
    let related = data.related.get();
    let mut seen = retarget_related(web, related, target);
    let is_closed = |place: Target| {
        let shadow = place
            .node()
            .and_then(|node| node.as_shadow().map(|shadow| !shadow.options.get().open));
        shadow == Some(true)
    };
    path.push(Stop {
        place: target,
        target: Some(target),
        related: seen,
        is_closed: is_closed(target),
        is_closed_slot: false,
    });
    let mut around = target;
    while let Target::Object(object) = around
        && let Some(parent) = crate::database::transaction::parent_of(object)
    {
        around = Target::Object(parent);
        path.push(Stop {
            place: around,
            target: None,
            related: None,
            is_closed: false,
            is_closed_slot: false,
        });
    }
    let Some(first) = target.node() else {
        return path;
    };
    let mut tree = node::root(first);
    let mut place = target;
    while let Target::Node(node) = place {
        let Some(next) = next_place(web, node, data, first) else {
            break;
        };
        let is_assigned = web.has_shadows.get()
            && next
                .node()
                .is_some_and(|slot| crate::shadow::assigned_slot(node) == Some(slot));
        let mut is_closed_slot = false;
        if is_assigned && let Some(slot) = next.node() {
            is_closed_slot = is_closed(Target::Node(node::root(slot)));
        }
        seen = retarget_related(web, related, next);
        let leaves_tree = node.as_shadow().is_some() && node == tree;
        let is_inside = !leaves_tree || next.node().is_none();
        let stop = |target| Stop {
            place: next,
            target,
            related: seen,
            is_closed: is_closed(next),
            is_closed_slot,
        };
        if is_inside {
            path.push(stop(None));
        } else if Some(next) == seen {
            break;
        } else {
            tree = next.node().map_or(tree, node::root);
            path.push(stop(Some(next)));
        }
        place = next;
    }
    path
}

/// Returns what else an event is about as seen from a place.
fn retarget_related(web: &Web, related: Option<Target>, place: Target) -> Option<Target> {
    related.map(|related| retarget(web, related, place))
}

/// Tells everything on the path of an event about it. The event names another
/// target if one is given.
pub fn dispatch_to(web: &Web, target: Target, object: Obj, named: Option<Target>) -> bool {
    let data = event(&object);
    data.put(flag::DISPATCHING, true);
    if let (Some(related), Target::Node(_)) = (data.related.get(), target)
        && retarget(web, related, target) == target
        && related != target
    {
        data.put(flag::DISPATCHING, false);
        return true;
    }
    let is_click = data.kind.get() == web.key("click")
        && head(&object).is_some_and(|head| head.interface.get().is(MOUSE_EVENT));
    *data.path.borrow_mut() = find_path(web, target, data);
    let count = data.path.borrow().len();
    if let Some(named) = named {
        data.path.borrow_mut()[0].target = Some(named);
    }
    let mut activated = None;
    if is_click {
        for at in 0..count {
            let place = data.path.borrow()[at].place;
            if let Target::Node(node) = place
                && (at == 0 || data.has(flag::BUBBLES))
                && activation::has_behavior(node)
            {
                activated = Some((node, activation::before(web, node)));
                break;
            }
        }
    }
    let clears = {
        let path = data.path.borrow();
        let last = path.iter().rev().find(|stop| stop.target.is_some());
        let is_inside = |target: Option<Target>| {
            target
                .and_then(Target::node)
                .is_some_and(|node| node::root(node).as_shadow().is_some())
        };
        last.is_some_and(|stop| is_inside(stop.target) || is_inside(stop.related))
    };
    for at in (0..count).rev() {
        let is_target = data.path.borrow()[at].target.is_some();
        data.phase.set(if is_target { 2 } else { 1 });
        invoke(web, object, at, true);
    }
    for at in 0..count {
        let is_target = data.path.borrow()[at].target.is_some();
        if is_target {
            data.phase.set(2);
        } else if data.has(flag::BUBBLES) {
            data.phase.set(3);
        } else {
            continue;
        }
        invoke(web, object, at, false);
    }
    data.phase.set(0);
    data.current.set(None);
    data.path.borrow_mut().clear();
    data.put(flag::DISPATCHING | flag::STOPPED | flag::STOPPED_NOW, false);
    if clears {
        data.target.set(None);
        data.related.set(None);
    }
    let is_canceled = data.has(flag::CANCELED);
    if let Some((node, state)) = activated {
        if is_canceled {
            activation::undo(web, node, state);
        } else {
            activation::run(web, node, object, state);
        }
    }
    !is_canceled
}

/// Tells the listeners at a place on the path.
fn invoke(web: &Web, object: Obj, at: usize, capture: bool) {
    let data = event(&object);
    if data.has(flag::STOPPED) {
        return;
    }
    let place = data.path.borrow()[at].place;
    let owner = match place {
        Target::Object(object) => object,
        Target::Node(node) => match node.wrapper.get() {
            Some(_) => web.wrapper(node),
            None if capture || !has_handler(node) => return,
            None => web.wrapper(node),
        },
    };
    if !capture {
        note_handlers(web, owner);
    }
    let kind = data.kind.get();
    let list: Vec<Listener> = match head(&owner).and_then(|head| head.listeners()) {
        Some(listeners) => {
            let fits = |listener: &&Listener| listener.capture == capture && listener.kind == kind;
            listeners.iter().filter(fits).copied().collect()
        }
        None => return,
    };
    if list.is_empty() {
        if data.has(flag::TRUSTED) {
            invoke_legacy(web, object, owner, capture);
        }
        return;
    }
    let (target, related) = {
        let path = data.path.borrow();
        let target = path[..=at].iter().rev().find_map(|stop| stop.target);
        (target, path[at].related)
    };
    data.target.set(target);
    data.related.set(related);
    data.current.set(Some(place));
    let list = gc::List::from_vec(&web.heap, list);
    for listener in list.iter() {
        call_listener(web, object, owner, listener, place);
        if data.has(flag::STOPPED_NOW) {
            return;
        }
    }
}

/// Tells listeners for the old name of an event if there are none for the new
/// one.
fn invoke_legacy(web: &Web, object: Obj, owner: Obj, capture: bool) {
    const NAMES: [(&str, &str); 4] = [
        ("animationend", "webkitAnimationEnd"),
        ("animationiteration", "webkitAnimationIteration"),
        ("animationstart", "webkitAnimationStart"),
        ("transitionend", "webkitTransitionEnd"),
    ];
    let data = event(&object);
    let kind = data.kind.get();
    let Some((_, old)) = NAMES.iter().find(|(name, _)| web.key(name) == kind) else {
        return;
    };
    let old = web.key(old);
    let has = head(&owner).and_then(|head| {
        let listeners = head.listeners()?;
        let mut fitting = listeners.iter();
        Some(fitting.any(|listener| listener.capture == capture && listener.kind == old))
    });
    if has == Some(true) {
        data.kind.set(old);
        let at = {
            let path = data.path.borrow();
            path.iter().position(|stop| match stop.place {
                Target::Object(place) => place == owner,
                Target::Node(node) => web.wrapper(node) == owner,
            })
        };
        if let Some(at) = at {
            invoke(web, object, at, capture);
        }
        data.kind.set(kind);
    }
}

/// Reports whether an element itself has handlers or listeners of any kind.
pub fn is_heard(node: NodeRef) -> bool {
    let listens = |wrapper: gc::AnyGc| {
        let wrapper: Obj = unsafe { gc::Gc::from_ptr(wrapper.as_ptr().cast()) };
        head(&wrapper)
            .and_then(|head| Some(!head.listeners()?.is_empty()))
            .unwrap_or(false)
    };
    has_handler(node) || node.wrapper.get().is_some_and(listens)
}

/// Reports whether an element has a handler in an attribute.
fn has_handler(node: NodeRef) -> bool {
    node.as_element().is_some_and(|element| {
        let attributes = element.attributes();
        attributes
            .iter()
            .any(|attribute| attribute.local.as_str().starts_with("on"))
    })
}

/// Reports whether the listeners at a place are passed over because what
/// they are on belongs to a document that is gone. A popover in such a
/// document still tells that it closes.
fn is_unheard(web: &Web, place: Target, kind: Key) -> bool {
    let global = match place {
        Target::Node(_) if kind == web.key("beforetoggle") => None,
        Target::Node(node) => {
            crate::document::info(node.owner()).and_then(|info| info.global.get())
        }
        Target::Object(object) => web.realm_of(object).ok().map(|realm| realm.global),
    };
    global.is_some_and(|global| web.is_gone(global))
}

/// Tells one listener.
fn call_listener(web: &Web, object: Obj, owner: Obj, listener: &Listener, place: Target) {
    let data = event(&object);
    let is_there = head(&owner)
        .and_then(|head| {
            let listeners = head.listeners()?;
            Some(
                listeners
                    .iter()
                    .any(|known| known.number == listener.number),
            )
        })
        .unwrap_or(false);
    if !is_there {
        return;
    }
    if is_unheard(web, place, data.kind.get()) {
        return;
    }
    if listener.once
        && let Some(head) = head(&owner)
    {
        let mut extras = head.extras_mut();
        extras
            .listeners
            .retain(|known| known.number != listener.number);
    }
    let callback = if listener.callback.is_empty() {
        compile_handler(web, owner, listener)
    } else {
        listener.callback
    };
    let Some(function) = callback.as_object() else {
        return;
    };
    let realm = web.realm_of(function).unwrap_or_else(|_| web.realm());
    let is_main = crate::watch::main_of(realm.global) == realm.global;
    if is_main && !web.device.get().has_scripts {
        return;
    }
    let scope = web.scope_of(realm.global);
    let in_shadow = place
        .node()
        .is_some_and(|node| node::root(node).as_shadow().is_some());
    let shown = if in_shadow {
        Value::UNDEFINED
    } else {
        object.into()
    };
    let before = scope
        .and_then(|scope| scope.window.as_ref())
        .map(|window| (window, window.event.replace(shown)));
    data.put(flag::PASSIVE, listener.passive == Some(true));
    let this = place.value(web);
    if listener.is_handler {
        call_handler(web, object, callback, this);
    } else {
        web.enter(realm, || {
            web.call_object(callback, "handleEvent", this, &[object.into()])
        });
    }
    data.put(flag::PASSIVE, false);
    if let Some((window, before)) = before {
        window.event.set(before);
    }
}

/// Calls a handler such as `onclick` and does what its result asks for.
fn call_handler(web: &Web, object: Obj, callback: Value, this: Value) {
    if !callback.as_object().is_some_and(|it| it.is_callable()) {
        return;
    }
    let data = event(&object);
    let interface = head(&object).map(|head| head.interface.get());
    let is_error = interface == Some(Interface::named("ErrorEvent"))
        && data.kind.get() == web.key("error")
        && data.current.get().is_some_and(|place| match place {
            Target::Object(object) => web.scope_of(object).is_some(),
            Target::Node(_) => false,
        });
    let result = if is_error {
        let fields = data.fields.get();
        let list = ["message", "filename", "lineno", "colno", "error"];
        let list = list.map(|name| web.field(fields, name));
        web.invoke(callback, this, &list)
    } else {
        web.invoke(callback, this, &[object.into()])
    };
    let Some(result) = result else { return };
    let is_unload = interface == Some(Interface::named("BeforeUnloadEvent"));
    if is_unload {
        if !result.is_nullish() {
            data.cancel();
            let text = web.to_str(result).map_or(Value::NULL, Value::from);
            if let Some(head) = head(&object)
                && head.kept("returnValue").is_none()
            {
                head.keep("returnValue", text);
            }
        }
    } else if result == Value::from(is_error) && data.kind.get() != web.key("beforeunload") {
        data.cancel();
    }
}

/// Returns the places an event comes by that the current one may know of.
fn composed_path(web: &Web, this: Obj, _: &[Value]) -> Result {
    let data = event(&this);
    let list = web.new_array(&[]);
    let path = data.path.borrow().clone();
    let path = gc::List::from_vec(&web.heap, path);
    let Some(current) = data.current.get() else {
        return Ok(list.into());
    };
    let Some(at) = path.iter().position(|stop| stop.place == current) else {
        return Ok(list.into());
    };
    let mut level = 0;
    for stop in path[..=at].iter().rev() {
        level += i32::from(stop.is_closed);
        level -= i32::from(stop.is_closed_slot);
    }
    let hidden = {
        let mut current_level = 0;
        let mut index = path.len();
        while index > 0 {
            index -= 1;
            current_level += i32::from(path[index].is_closed);
            if index == at {
                break;
            }
            current_level -= i32::from(path[index].is_closed_slot);
        }
        current_level
    };
    let _ = level;
    let mut kept: Vec<usize> = vec![at];
    let (mut now, mut most) = (hidden, hidden);
    for index in (0..at).rev() {
        now += i32::from(path[index].is_closed);
        if now <= most {
            kept.insert(0, index);
        }
        if path[index].is_closed_slot {
            now -= 1;
            most = most.min(now);
        }
    }
    let (mut now, mut most) = (hidden, hidden);
    for (index, stop) in path.iter().enumerate().skip(at + 1) {
        now += i32::from(stop.is_closed_slot);
        if now <= most {
            kept.push(index);
        }
        if stop.is_closed {
            now -= 1;
            most = most.min(now);
        }
    }
    for index in kept {
        web.push(list, path[index].place.value(web));
    }
    Ok(list.into())
}

/// Returns a switch of an event.
fn read_flag<const FLAG: u16>(_: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(event(&this).has(FLAG).into())
}

/// Gives an event another type before it is dispatched.
fn init(web: &Web, this: Obj, args: &[Value], names: &[&'static str]) -> Result {
    let data = event(&this);
    if data.has(flag::DISPATCHING) {
        return Ok(Value::UNDEFINED);
    }
    data.kind.set(web.to_key(args[0])?);
    data.flags.set(flag::READY);
    data.put(flag::BUBBLES, args[1] == Value::TRUE);
    data.put(flag::CANCELABLE, args[2] == Value::TRUE);
    data.target.set(None);
    let fields = match data.fields.get().as_object() {
        Some(fields) => fields,
        None => {
            let fields = web.object_with(&[]);
            data.fields.set(fields.into());
            fields
        }
    };
    for (name, value) in names.iter().zip(&args[3..]) {
        if *name == "relatedTarget" {
            let related = value.as_object().map(|object| Target::of(web, object));
            data.related.set(related);
        }
        web.put(fields, web.key(name), *value, Attributes::ALL);
    }
    Ok(Value::UNDEFINED)
}

/// Reads the switches of an event that say which keys were held.
fn modifier_state(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = match web.string(args[0]).as_str() {
        "Alt" => "altKey",
        "Control" => "ctrlKey",
        "Meta" => "metaKey",
        "Shift" => "shiftKey",
        other => {
            return Ok(web
                .flag(event(&this).fields.get(), &format!("modifier{other}"))
                .into());
        }
    };
    Ok(web.flag(event(&this).fields.get(), name).into())
}

/// Returns a coordinate relative to something else.
fn coordinate(web: &Web, this: Obj, name: &str) -> Result {
    let value = web.field(event(&this).fields.get(), name);
    Ok(if value.is_undefined() {
        Value::ZERO
    } else {
        value
    })
}

/// Returns where a mouse event is in the window.
fn client_point(web: &Web, this: Obj) -> (f64, f64) {
    let fields = event(&this).fields.get();
    let read = |name: &str| web.field(fields, name).as_number().unwrap_or(0.0);
    (read("clientX"), read("clientY"))
}

/// Returns where a mouse event is on the page.
fn page_point(web: &Web, this: Obj) -> (f64, f64) {
    let (x, y) = client_point(web, this);
    let window = web.field(event(&this).fields.get(), "view").as_object();
    let document = match event(&this).target.get() {
        Some(Target::Node(node)) => Some(node.owner()),
        _ => window
            .and_then(|window| web.scope_of(web.inner_of(window)))
            .map(|scope| scope.document()),
    };
    let info = document.and_then(crate::document::info);
    let scroll = info.map_or((0.0, 0.0), |info| info.scroll.get());
    (x + scroll.0, y + scroll.1)
}

/// Returns where a mouse event is in its target.
fn offset_point(web: &Web, this: Obj) -> (f64, f64) {
    let (x, y) = client_point(web, this);
    match event(&this).target.get() {
        Some(Target::Node(node)) => crate::boxes::offset_in(web, node, x, y),
        _ => page_point(web, this),
    }
}

/// Makes an event object as `document.createEvent` does.
///
/// # Errors
///
/// Fails when there is no such event.
pub fn create_event(web: &Web, name: &str) -> Result {
    const NAMES: [(&str, &str); 21] = [
        ("beforeunloadevent", "BeforeUnloadEvent"),
        ("compositionevent", "CompositionEvent"),
        ("customevent", "CustomEvent"),
        ("devicemotionevent", "DeviceMotionEvent"),
        ("deviceorientationevent", "DeviceOrientationEvent"),
        ("dragevent", "DragEvent"),
        ("event", "Event"),
        ("events", "Event"),
        ("focusevent", "FocusEvent"),
        ("hashchangeevent", "HashChangeEvent"),
        ("htmlevents", "Event"),
        ("keyboardevent", "KeyboardEvent"),
        ("messageevent", "MessageEvent"),
        ("mouseevent", "MouseEvent"),
        ("mouseevents", "MouseEvent"),
        ("storageevent", "StorageEvent"),
        ("svgevents", "Event"),
        ("textevent", "TextEvent"),
        ("uievent", "UIEvent"),
        ("uievents", "UIEvent"),
        ("touchevent", "TouchEvent"),
    ];
    let lower = name.to_ascii_lowercase();
    let found = NAMES.iter().find(|(known, _)| *known == lower);
    let found = found.and_then(|(_, name)| Interface::find(name.as_bytes()));
    let Some(interface) = found.filter(|interface| *interface != Interface::named("TouchEvent"))
    else {
        return Err(web.fail_dom("NotSupportedError", "There is no such event"));
    };
    let made = new_event(web, interface, "", 0, &[]);
    event(&made).flags.set(0);
    Ok(made.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "EventTarget",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("EventTarget");
                Ok(web.new_platform_with(proto, interface, ()).into())
            }),
            call("addEventListener", add_listener),
            call("removeEventListener", remove_listener),
            call("dispatchEvent", dispatch_event),
        ],
    ),
    (
        "Event UIEvent MouseEvent KeyboardEvent FocusEvent InputEvent CompositionEvent WheelEvent \
         PointerEvent CustomEvent MessageEvent ErrorEvent PromiseRejectionEvent HashChangeEvent \
         PopStateEvent PageTransitionEvent ProgressEvent StorageEvent CloseEvent SubmitEvent \
         FormDataEvent AnimationEvent TransitionEvent DragEvent ClipboardEvent ToggleEvent \
         CommandEvent MediaQueryListEvent SecurityPolicyViolationEvent TouchEvent TrackEvent \
         BeforeUnloadEvent BlobEvent GamepadEvent FontFaceSetLoadEvent AnimationPlaybackEvent \
         IDBVersionChangeEvent CookieChangeEvent PageRevealEvent PageSwapEvent DeviceMotionEvent \
         DeviceOrientationEvent TextEvent NavigateEvent NavigationCurrentEntryChangeEvent \
         ContentVisibilityAutoStateChangeEvent PictureInPictureEvent MediaStreamTrackEvent \
         WebGLContextEvent SnapEvent ExtendableEvent InstallEvent FetchEvent \
         ExtendableMessageEvent AudioProcessingEvent OfflineAudioCompletionEvent",
        &[call(NEW, construct)],
    ),
    (
        "ToggleEvent CommandEvent",
        &[call("source", |web, this, _| {
            let data = event(&this);
            let source = web.as_node(web.field(data.fields.get(), "source"));
            let Some(source) = source else {
                return Ok(Value::NULL);
            };
            let seen_from = data
                .current
                .get()
                .unwrap_or_else(|| Target::Node(web.document()));
            Ok(retarget(web, Target::Node(source), seen_from).value(web))
        })],
    ),
    (
        "Event",
        &[
            call("type", |web, this, _| {
                Ok(event(&this).kind.get().to_value(&web.heap))
            }),
            call("target", |web, this, _| {
                Ok(event(&this)
                    .target
                    .get()
                    .map_or(Value::NULL, |to| to.value(web)))
            }),
            call("srcElement", |web, this, _| {
                Ok(event(&this)
                    .target
                    .get()
                    .map_or(Value::NULL, |to| to.value(web)))
            }),
            call("currentTarget", |web, this, _| {
                Ok(event(&this)
                    .current
                    .get()
                    .map_or(Value::NULL, |to| to.value(web)))
            }),
            call("composedPath", composed_path),
            call("eventPhase", |_, this, _| {
                Ok(u32::from(event(&this).phase.get()).into())
            }),
            call("stopPropagation", |_, this, _| {
                event(&this).put(flag::STOPPED, true);
                Ok(Value::UNDEFINED)
            }),
            both(
                "cancelBubble",
                read_flag::<{ flag::STOPPED }>,
                |_, this, args| {
                    if args[0] == Value::TRUE {
                        event(&this).put(flag::STOPPED, true);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("stopImmediatePropagation", |_, this, _| {
                event(&this).put(flag::STOPPED | flag::STOPPED_NOW, true);
                Ok(Value::UNDEFINED)
            }),
            call("bubbles", read_flag::<{ flag::BUBBLES }>),
            call("cancelable", read_flag::<{ flag::CANCELABLE }>),
            both(
                "returnValue",
                |_, this, _| Ok((!event(&this).has(flag::CANCELED)).into()),
                |_, this, args| {
                    if args[0] == Value::FALSE {
                        event(&this).cancel();
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("preventDefault", |_, this, _| {
                event(&this).cancel();
                Ok(Value::UNDEFINED)
            }),
            call("defaultPrevented", read_flag::<{ flag::CANCELED }>),
            call("composed", read_flag::<{ flag::COMPOSED }>),
            call("isTrusted", read_flag::<{ flag::TRUSTED }>),
            call("timeStamp", |_, this, _| Ok(event(&this).time.into())),
            call("initEvent", |web, this, args| init(web, this, args, &[])),
        ],
    ),
    (
        "BeforeUnloadEvent",
        &[both(
            "returnValue",
            |web, this, _| {
                let kept = head(&this).and_then(|head| head.kept("returnValue"));
                Ok(kept.unwrap_or_else(|| web.text("")))
            },
            |_, this, args| {
                if let Some(head) = head(&this) {
                    head.keep("returnValue", args[0]);
                }
                Ok(Value::UNDEFINED)
            },
        )],
    ),
    (
        "CustomEvent",
        &[call("initCustomEvent", |web, this, args| {
            init(web, this, args, &["detail"])
        })],
    ),
    (
        "UIEvent",
        &[
            call("initUIEvent", |web, this, args| {
                init(web, this, args, &["view", "detail"])
            }),
            call("which", |web, this, _| {
                let fields = event(&this).fields.get();
                let which = web.field(fields, "which");
                if !which.is_undefined() && which != Value::ZERO {
                    return Ok(which);
                }
                let button = web.field(fields, "button").as_number();
                Ok(match button {
                    Some(button) => Value::number(button + 1.0),
                    None => coordinate(web, this, "keyCode")?,
                })
            }),
        ],
    ),
    (
        "MouseEvent",
        &[
            call("getModifierState", modifier_state),
            call("pageX", |web, this, _| Ok(page_point(web, this).0.into())),
            call("pageY", |web, this, _| Ok(page_point(web, this).1.into())),
            call("x", |web, this, _| coordinate(web, this, "clientX")),
            call("y", |web, this, _| coordinate(web, this, "clientY")),
            call("offsetX", |web, this, _| {
                Ok(offset_point(web, this).0.into())
            }),
            call("offsetY", |web, this, _| {
                Ok(offset_point(web, this).1.into())
            }),
            call("layerX", |web, this, _| coordinate(web, this, "clientX")),
            call("layerY", |web, this, _| coordinate(web, this, "clientY")),
            call("initMouseEvent", |web, this, args| {
                let names = [
                    "view",
                    "detail",
                    "screenX",
                    "screenY",
                    "clientX",
                    "clientY",
                    "ctrlKey",
                    "altKey",
                    "shiftKey",
                    "metaKey",
                    "button",
                    "relatedTarget",
                ];
                init(web, this, args, &names)
            }),
        ],
    ),
    (
        "KeyboardEvent",
        &[
            call("getModifierState", modifier_state),
            call("initKeyboardEvent", |web, this, args| {
                let names = [
                    "view", "key", "location", "ctrlKey", "altKey", "shiftKey", "metaKey",
                ];
                init(web, this, args, &names)
            }),
        ],
    ),
    (
        "CompositionEvent",
        &[call("initCompositionEvent", |web, this, args| {
            init(web, this, args, &["view", "data"])
        })],
    ),
    (
        "TextEvent",
        &[call("initTextEvent", |web, this, args| {
            init(web, this, args, &["view", "data"])
        })],
    ),
    (
        "MessageEvent",
        &[
            call("initMessageEvent", |web, this, args| {
                let names = ["data", "origin", "lastEventId", "source", "ports"];
                init(web, this, args, &names)
            }),
            call("ports", |web, this, _| {
                let ports = web.field(event(&this).fields.get(), "ports");
                if let Some(ports) = ports.as_object() {
                    web.freeze(ports);
                    return Ok(ports.into());
                }
                web.kept(this, "ports", || {
                    let ports = web.new_array(&[]);
                    web.freeze(ports);
                    Ok(ports)
                })
            }),
        ],
    ),
    (
        "StorageEvent",
        &[call("initStorageEvent", |web, this, args| {
            let names = ["key", "oldValue", "newValue", "url", "storageArea"];
            init(web, this, args, &names)
        })],
    ),
    (
        "HashChangeEvent",
        &[call("initHashChangeEvent", |web, this, args| {
            init(web, this, args, &["oldURL", "newURL"])
        })],
    ),
    (
        "NavigateEvent",
        &[call("intercept", |web, this, args| {
            if let Some(head) = head(&this) {
                let handler = web.field(args[0], "handler");
                head.keep("intercept", handler);
            }
            Ok(Value::UNDEFINED)
        })],
    ),
];

/// Fails because a member is not what it should be.
#[cold]
pub fn fail_type(web: &Web, message: &str) -> js::value::Thrown {
    web.fail(ErrorKind::Type, message)
}
