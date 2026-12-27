//! Windows, frames and what programs find in them.

use crate::bind::{Class, both, call};
use crate::custom::Registry;
use crate::document::{self, Ready, blank, document_of, info};
use crate::exotic::Rules;
use crate::fetching::Request;
use crate::idl::Interface;
use crate::object::Platform;
use crate::origin::Origin;
use crate::web::{WINDOW, Web};
use dom::{Mode, NodeRef, Tree, name};
use gc::{Gc, List, Marker, Trace};
use js::object::{Obj, Object};
use js::value::{Kind as ValueKind, Result, Value};
use js::vm::{OuterData, Realm};
use std::cell::{Cell, RefCell};
use std::time::Duration;
use url::{Part, Url};

/// What only windows have.
pub struct Window {
    /// The document it shows.
    document: Cell<Option<NodeRef>>,
    /// The event listeners are told about.
    pub event: Cell<Value>,
    /// The custom elements.
    pub registry: Registry,
    /// The window around it.
    pub parent: Cell<Option<Obj>>,
    /// The element it is shown in.
    pub frame: Cell<Option<NodeRef>>,
    /// The window that opened it.
    pub opener: Cell<Option<Obj>>,
    /// Its name.
    pub name: RefCell<String>,
    /// Whether it is gone.
    pub is_closed: Cell<bool>,
}

unsafe impl Trace for Window {
    fn trace(&self, marker: &mut Marker) {
        self.document.trace(marker);
        self.event.trace(marker);
        self.registry.trace(marker);
        self.parent.trace(marker);
        self.frame.trace(marker);
        self.opener.trace(marker);
    }
}

impl Window {
    /// Makes the data of a window without a document.
    fn new() -> Window {
        Window {
            document: Cell::new(None),
            event: Cell::new(Value::UNDEFINED),
            registry: Registry::default(),
            parent: Cell::new(None),
            frame: Cell::new(None),
            opener: Cell::new(None),
            name: RefCell::default(),
            is_closed: Cell::new(false),
        }
    }

    /// Returns the document.
    pub fn document(&self) -> NodeRef {
        self.document.get().expect("windows have documents")
    }
}

/// Returns what the running program may see of another window.
///
/// # Errors
///
/// Never fails.
pub fn enter(web: &Web, _outer: Obj, global: Obj) -> Result<Obj> {
    Ok(crate::origin::enter(web, global))
}

/// The properties elements and frames give a window.
static NAMES: Rules = Rules {
    named: Some(|web, _, wanted| {
        if wanted.is_empty() {
            return None;
        }
        let scope = web.scope();
        let document = scope.window.as_ref()?.document();
        for frame in web.frames(document) {
            if let Some(window) = web.scope_of(frame)
                && *window.window().name.borrow() == *wanted
            {
                return Some(web.outer_of(frame));
            }
        }
        dom::Atom::find(wanted)?;
        let goes_by = |node: &NodeRef| {
            node.as_element().is_some_and(|element| {
                element.id() == *wanted
                    || ([name::embed, name::form, name::img, name::object].contains(&element.local)
                        && element
                            .attribute(name::name)
                            .is_some_and(|name| *name == *wanted))
            })
        };
        let mut nodes = document.descendants().filter(goes_by);
        let first = nodes.next()?;
        if nodes.next().is_none() {
            return Some(web.wrap(first));
        }
        let wanted = dom::Atom::new(wanted);
        let filter = crate::collection::Filter::Goes(crate::collection::has_name, wanted);
        Some(crate::collection::elements(web, document, filter).into())
    }),
    ..Rules::NONE
};

/// The properties frames give a window by index.
static FRAMES: Rules = Rules {
    item: Some(|web, object, index| {
        let document = web.scope_of(object)?.window.as_ref()?.document();
        let frame = web.frames(document).get(index as usize).copied()?;
        Some(web.outer_of(frame))
    }),
    ..Rules::NONE
};

impl Web {
    /// Makes the object between the prototypes of windows and event targets.
    pub fn new_window_properties(&self, parent: Obj) -> Obj {
        let platform = Platform {
            head: crate::object::Head::new(Interface::named("EventTarget")),
            data: (),
        };
        platform.head.rules.set(Some(&NAMES));
        let shape = self.root_shape(Some(parent));
        let object = Object::with(self, ValueKind::Host, shape, platform);
        self.add_tag(object, "WindowProperties");
        object
    }

    /// Makes a window with an empty document.
    pub fn new_window(&self, parent: Option<Obj>, frame: Option<NodeRef>) -> Obj {
        let global = self.new_scope(WINDOW, Some(Window::new()), None);
        let outer = self.new_outer(global);
        self.set_up_window(global, outer, blank(), parent, frame);
        let window = self.scope_of(global).expect("just made").window();
        window.parent.set(parent);
        window.frame.set(frame);
        global
    }

    /// Gives a new window its document and members of its own.
    fn set_up_window(
        &self,
        global: Obj,
        outer: Obj,
        url: Url,
        near: Option<Obj>,
        frame: Option<NodeRef>,
    ) {
        let scope = self.scope_of(global).expect("the object is a window");
        scope.realm().outer.set(Some(outer));
        if let Some(head) = crate::object::head(&global) {
            head.rules.set(Some(&FRAMES));
        }
        let near = near.and_then(|near| self.scope_of(near));
        let is_secure = ["https", "wss", "file", "data"].contains(&url.scheme())
            || ["localhost", "127.0.0.1", "[::1]"].contains(&url.hostname().as_str())
            || url.hostname().ends_with(".localhost")
            || url.scheme() == "about" && near.is_none_or(|near| near.is_secure.get());
        scope.is_secure.set(is_secure);
        let is_apart = frame.is_some_and(|frame| {
            let allowed = crate::form::attribute(frame, name::sandbox);
            allowed.is_some_and(|allowed| {
                !allowed
                    .split_ascii_whitespace()
                    .any(|word| word.eq_ignore_ascii_case("allow-same-origin"))
            })
        });
        *scope.origin.borrow_mut() = if is_apart {
            Origin::opaque()
        } else {
            let own = Origin::of(&url);
            own.or_else(|| Some(near?.origin.borrow().clone()))
                .unwrap_or_default()
        };
        let document = self.new_document(Mode::Html, url, "text/html");
        info(document).expect("just made").global.set(Some(global));
        scope.window().document.set(Some(document));
        scope.set_document(document);
        self.in_realm(scope.realm(), || self.add_unforgeable(global, WINDOW));
    }

    /// Replaces what a window shows. Returns the new global object and
    /// document.
    pub fn navigate_window(&self, old: Obj, url: Url) -> (Obj, NodeRef) {
        let before = self.scope_of(old).expect("the object is a window");
        let outer = before.realm().outer.get();
        self.destroy_window(old);
        let global = self.new_scope(WINDOW, Some(Window::new()), None);
        let outer = outer.unwrap_or_else(|| self.new_outer(global));
        if let Some(data) = outer.data::<OuterData>() {
            data.global.set(global);
        }
        let near = before
            .window()
            .frame
            .get()
            .and_then(|frame| self.global_for(frame.owner()));
        let near = near.or_else(|| before.window().opener.get());
        self.set_up_window(global, outer, url, near, before.window().frame.get());
        let (from, to) = (
            before.window(),
            self.scope_of(global).expect("just made").window(),
        );
        to.parent.set(from.parent.get());
        to.frame.set(from.frame.get());
        to.opener.set(from.opener.get());
        *to.name.borrow_mut() = from.name.borrow().clone();
        from.is_closed.set(true);
        if let Some(frame) = to.frame.get() {
            self.info(frame).window.set(Some(global));
        }
        self.roots
            .globals
            .borrow_mut()
            .retain(|known| *known != old);
        (global, to.document())
    }

    /// Stops everything a window does.
    pub fn destroy_window(&self, global: Obj) {
        let Some(scope) = self.scope_of(global) else {
            return;
        };
        let window = scope.window();
        let document = window.document();
        for frame in self.frames(document) {
            self.destroy_window(frame);
        }
        if let Some(info) = info(document) {
            info.parser.borrow_mut().take();
            info.deferred.borrow_mut().clear();
            info.ordered.borrow_mut().clear();
        }
        window.is_closed.set(true);
        self.roots.tasks.drop_for(global);
        self.drop_ports(global);
        self.stop_workers(Some(global));
    }

    /// Returns the object that stands for a window.
    pub fn outer_of(&self, global: Obj) -> Value {
        match self.scope_of(global) {
            Some(scope) => scope.realm().this(),
            None => global.into(),
        }
    }

    /// Returns the windows in the frames of a document.
    pub fn frames(&self, document: NodeRef) -> Vec<Obj> {
        let nodes = crate::node::with_shadows(document);
        nodes
            .filter(|node| node.is_html(name::iframe) || node.is_html(name::frame))
            .filter_map(|node| crate::info::info(node)?.window.get())
            .collect()
    }

    /// Loads the content of a frame.
    pub fn load_frame(&self, node: NodeRef) {
        let Some(parent) = self.global_for(node.owner()) else {
            return;
        };
        let info = self.info(node);
        let is_new = info.window.get().is_none();
        let global = match info.window.get() {
            Some(global) => global,
            None => {
                let global = self.new_window(Some(parent), Some(node));
                info.window.set(Some(global));
                self.fill_blank(global);
                global
            }
        };
        let element = node.as_element().expect("frames are elements");
        let read = |local| element.attribute(local).map(|value| value.to_string());
        if let Some(name) = read(name::name) {
            let scope = self.scope_of(global).expect("the object is a window");
            *scope.window().name.borrow_mut() = name;
        }
        if let Some(source) = read(name::srcdoc) {
            let url = Url::parse("about:srcdoc", None).expect("the address is valid");
            self.hold_load(node.owner());
            self.queue_task(vec![node.erase()], move |web, held| {
                let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                web.show_in_frame(node, url, &source, "text/html");
            });
            return;
        }
        let src = read(name::src).filter(|src| !src.is_empty());
        let url = src.and_then(|src| self.resolve_url(node.owner(), &src));
        let Some(url) = url.filter(|url| url.scheme() != "about") else {
            if is_new {
                crate::event::fire_at(self, node, "load", 0);
            }
            return;
        };
        self.navigate_frame(node, url);
    }

    /// Loads an address into a frame.
    pub fn navigate_frame(&self, node: NodeRef, url: Url) {
        let mut request = self.request(node.owner(), url, "iframe");
        request.mode = crate::fetching::Mode::Navigate;
        self.request_frame(node, request);
    }

    /// Returns the window with a name.
    pub fn window_named(&self, name: &str) -> Option<Obj> {
        let globals = self.roots.globals.borrow();
        let mut globals = globals.iter().copied();
        globals.find(|global| {
            let scope = self.scope_of(*global);
            let window = scope.and_then(|scope| scope.window.as_ref());
            window.is_some_and(|window| *window.name.borrow() == name)
        })
    }

    /// Takes a window to what a request returns.
    pub fn go_with(&self, global: Obj, request: Request) {
        match window(self, global).frame.get() {
            Some(frame) => self.request_frame(frame, request),
            None => self.client.submit(request),
        }
    }

    /// Loads what a request returns into a frame.
    fn request_frame(&self, node: NodeRef, request: Request) {
        let url = request.url.clone();
        if url.scheme() == "javascript" {
            return;
        }
        let ticket = self.info(node).ticket.get();
        self.stop_fetch(ticket);
        self.hold_load(node.owner());
        let ticket = self.fetch(request, vec![node.erase()], move |web, held, outcome| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            match outcome {
                Ok(response) => {
                    let mut shown = response.url.clone();
                    if shown.fragment().is_none() {
                        shown.set_raw_fragment(url.fragment().map(str::to_owned));
                    }
                    let kind = response
                        .header("content-type")
                        .unwrap_or("text/html")
                        .to_owned();
                    let text =
                        crate::script::decode(&response.body, &kind, encoding::Encoding::UTF_8);
                    web.show_in_frame(node, shown, &text, &kind);
                }
                Err(_) => web.show_in_frame(node, url, "", "text/html"),
            }
        });
        self.info(node).ticket.set(ticket);
    }

    /// Shows a source in a frame.
    fn show_in_frame(&self, node: NodeRef, url: Url, source: &str, kind: &str) {
        let Some(global) = self.info(node).window.get() else {
            self.release_load(node.owner());
            return;
        };
        let (global, document) = self.navigate_window(global, url);
        let _ = global;
        self.load_source(document, source, kind);
    }

    /// Gives an empty window the elements all documents have.
    fn fill_blank(&self, global: Obj) {
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.window().document();
        let mut parser = html::Parser::new(document, html::Options::default());
        parser.finish();
        while !matches!(parser.run(&self.heap), html::Step::Done) {}
        document_of(document).quirks.set(dom::Quirks::Yes);
    }

    /// Forgets the window of a frame that was removed.
    pub fn unload_frame(&self, node: NodeRef) {
        let info = self.info(node);
        if let Some(global) = info.window.take() {
            self.stop_fetch(info.ticket.get());
            self.destroy_window(global);
            self.roots
                .globals
                .borrow_mut()
                .retain(|known| *known != global);
        }
    }

    /// Keeps a document from being complete.
    pub fn hold_load(&self, document: NodeRef) {
        if let Some(info) = info(document) {
            info.blockers.set(info.blockers.get() + 1);
        }
    }

    /// Undoes [`Web::hold_load`].
    pub fn release_load(&self, document: NodeRef) {
        if let Some(info) = info(document) {
            info.blockers.set(info.blockers.get().saturating_sub(1));
            self.finish_load(document);
        }
    }

    /// Completes a document if nothing is missing.
    pub fn finish_load(&self, document: NodeRef) {
        let Some(info) = info(document) else { return };
        if info.ready.get() != Ready::Interactive || info.blockers.get() > 0 {
            return;
        }
        info.blockers.set(1);
        self.queue_task(vec![document.erase()], |web, held| {
            let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let info = document::info(document).expect("the document has data");
            info.blockers.set(info.blockers.get() - 1);
            if info.blockers.get() > 0 {
                return;
            }
            let Some(global) = info.global.get() else {
                return;
            };
            let scope = web.scope_of(global).expect("the object is a window");
            if scope.window().is_closed.get() {
                return;
            }
            web.set_ready(document, Ready::Complete);
            web.in_realm(scope.realm(), || {
                let made = crate::event::new_event(web, crate::event::EVENT, "load", 0, &[]);
                let target = crate::event::Target::Object(global);
                let named = crate::event::Target::Node(document);
                crate::event::dispatch_to(web, target, made, Some(named));
                let interface = Interface::named("PageTransitionEvent");
                let fields = [("persisted", Value::FALSE)];
                let shown = crate::event::new_event(web, interface, "pageshow", 0, &fields);
                crate::event::dispatch_to(web, target, shown, Some(named));
            });
            if let Some(frame) = scope.window().frame.get() {
                crate::event::fire_at(web, frame, "load", 0);
                web.release_load(frame.owner());
            }
        });
    }

    /// Returns the realm of a window.
    pub fn realm_of_window(&self, global: Obj) -> Gc<Realm> {
        self.scope_of(global)
            .expect("the object is a window")
            .realm()
    }
}

/// Starts a timer.
fn set_timer(web: &Web, args: &[Value], repeats: bool) -> Result {
    let delay = args[1].as_number().unwrap_or(0.0).max(0.0);
    let given = args.get(2..).unwrap_or_default();
    let nesting = web.scope().nesting.get();
    let number = start_timer(web, args[0], delay, repeats, given, 0, nesting + 1);
    Ok(number.into())
}

/// Starts a timer again, or a new one if its number is 0.
fn start_timer(
    web: &Web,
    handler: Value,
    delay: f64,
    repeats: bool,
    given: &[Value],
    number: u32,
    nesting: u32,
) -> u32 {
    let global = web.realm().global;
    let values = web.new_array(given);
    let holder = web.new_array(&[handler, values.into()]);
    let wait = if nesting > 5 { delay.max(4.0) } else { delay };
    let wait = Duration::from_micros((wait.min(1e12) * 1000.0) as u64);
    let own = Cell::new(number);
    let held = vec![global.erase(), holder.erase()];
    let shared = std::rc::Rc::new(own);
    let inner = shared.clone();
    let made = web.queue_timer(wait, number, held, move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let holder: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let parts = holder.dense();
        let (handler, given) = (parts[0], parts[1].as_object().expect("it is an array"));
        let Some(scope) = web.scope_of(global) else {
            return;
        };
        scope.nesting.set(nesting);
        let given = List::from_vec(&web.heap, given.dense().to_vec());
        if repeats {
            web.running_timer.set(inner.get());
        }
        web.enter(scope.realm(), || {
            if handler.is_object() {
                return web.call(handler, web.outer_of(global), &given);
            }
            let source = web.string(handler);
            web.run_script(source.as_bytes(), "")
        });
        scope.nesting.set(0);
        if repeats && web.running_timer.replace(0) == inner.get() {
            web.in_realm(scope.realm(), || {
                start_timer(web, handler, delay, true, &given, inner.get(), nesting + 1);
            });
        }
    });
    shared.set(made);
    made
}

/// Stops a timer.
fn clear_timer(web: &Web, _: Obj, args: &[Value]) -> Result {
    let number = args[0].as_number().unwrap_or(0.0) as u32;
    if number != 0 {
        web.stop_timer(number);
        if web.running_timer.get() == number {
            web.running_timer.set(0);
        }
    }
    Ok(Value::UNDEFINED)
}

/// Returns what only windows have.
fn window(web: &Web, this: Obj) -> &Window {
    web.scope_of(this)
        .expect("the interface was checked")
        .window()
}

/// Returns the global object of a location.
fn owner(this: Obj) -> Obj {
    let location = crate::object::data::<crate::origin::LocationData>(&this);
    location.expect("the interface was checked").0
}

/// Returns the address a location shows.
fn location(web: &Web, this: Obj) -> Url {
    let scope = web.scope_of(owner(this)).expect("locations have globals");
    info(scope.document()).map_or_else(blank, |info| info.url.borrow().clone())
}

impl Web {
    /// Takes a window to another address.
    pub fn go(&self, global: Obj, url: Url) {
        go(self, global, url);
    }
}

/// Goes to another address.
fn go(web: &Web, global: Obj, url: Url) {
    let document = window(web, global).document();
    let own = info(document).expect("the document has data");
    let old = own.url.borrow().clone();
    if url.fragment().is_some() && url.without_fragment() == old.without_fragment() {
        *own.url.borrow_mut() = url.clone();
        if old == url {
            return;
        }
        let target = url.fragment().and_then(|name| {
            let decoded =
                String::from_utf8_lossy(&url::percent_decode(name.as_bytes())).into_owned();
            crate::text::by_id(document, name).or_else(|| crate::text::by_id(document, &decoded))
        });
        own.target.set(target);
        web.queue_task(vec![global.erase()], move |web, held| {
            let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let realm = web.realm_of_window(global);
            web.in_realm(realm, || {
                let fields = [
                    ("oldURL", web.text(&old.to_string())),
                    ("newURL", web.text(&url.to_string())),
                ];
                let interface = Interface::named("HashChangeEvent");
                let made = crate::event::new_event(web, interface, "hashchange", 0, &fields);
                crate::event::dispatch(web, global, made);
            });
        });
        return;
    }
    match window(web, global).frame.get() {
        Some(frame) => web.navigate_frame(frame, url),
        None => web.client.navigate(url),
    }
}

/// Changes a part of the address.
fn set_part(web: &Web, this: Obj, part: Part, args: &[Value]) -> Result {
    let mut url = location(web, this);
    let mut text = web.string(args[0]);
    if part == Part::Hash && text.is_empty() {
        text = "#".to_owned();
    }
    url.set(part, &text);
    go(web, owner(this), url);
    Ok(Value::UNDEFINED)
}

/// Reads an address given by a program, which is relative to its own.
fn read_url(web: &Web, value: Value) -> Result<Url> {
    let text = web.string(value);
    let realm = web.running_realm().unwrap_or_else(|| web.realm());
    let scope = web.scope_of(realm.global).unwrap_or_else(|| web.scope());
    web.resolve_url(scope.document(), &text).ok_or_else(|| {
        let message = format!("'{text}' is not a valid URL.");
        web.fail_dom("SyntaxError", &message)
    })
}

/// Encodes bytes given as characters.
fn btoa(web: &Web, _: Obj, args: &[Value]) -> Result {
    let text = web.to_str(args[0])?;
    let bytes: Option<Vec<u8>> = text
        .chars()
        .units()
        .map(|unit| u8::try_from(unit).ok())
        .collect();
    let Some(bytes) = bytes else {
        let message = "The string to be encoded contains characters outside of the Latin1 range.";
        return Err(web.fail_dom("InvalidCharacterError", message));
    };
    Ok(web.text(&crate::coding::to_base64(&bytes)))
}

/// Decodes bytes to characters.
fn atob(web: &Web, _: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    let Some(bytes) = crate::coding::from_base64(text.as_bytes()) else {
        let message = "The string to be decoded is not correctly encoded.";
        return Err(web.fail_dom("InvalidCharacterError", message));
    };
    Ok(js::string::Str::latin1(&web.heap, &bytes).into())
}

/// Writes to the console.
fn log(web: &Web, level: &str, args: &[Value]) -> Result {
    let parts: Vec<String> = args
        .iter()
        .map(|value| match value.as_string() {
            Some(text) => text.to_string(),
            None => web.show(*value),
        })
        .collect();
    web.client.console(level, &parts.join(" "));
    Ok(Value::UNDEFINED)
}

/// Makes a plain object of an interface that a window has once.
fn single(web: &Web, this: Obj, name: &'static str, interface: Interface) -> Result {
    web.kept(this, name, || {
        web.in_realm(web.realm_of_window(this), || {
            let made = web.new_platform(interface, ());
            web.add_unforgeable(made, interface);
            Ok(made)
        })
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window",
        &[
            call("window", |web, this, _| Ok(web.outer_of(this))),
            call("self", |web, this, _| Ok(web.outer_of(this))),
            call("frames", |web, this, _| Ok(web.outer_of(this))),
            call("document", |web, this, _| {
                Ok(web.wrap(window(web, this).document()))
            }),
            both(
                "location",
                |web, this, _| {
                    web.kept(this, "location", || {
                        web.in_realm(web.realm_of_window(this), || {
                            let made = crate::origin::LocationData(this);
                            let made = web.new_platform(crate::origin::LOCATION, made);
                            web.add_unforgeable(made, crate::origin::LOCATION);
                            Ok(web.new_outer(made))
                        })
                    })
                },
                |web, this, args| {
                    let text = web.to_str(args[0])?;
                    go(web, this, read_url(web, text.into())?);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("parent", |web, this, _| {
                Ok(web.outer_of(window(web, this).parent.get().unwrap_or(this)))
            }),
            call("top", |web, this, _| {
                let up = |at: &Obj| window(web, *at).parent.get();
                let top = std::iter::successors(Some(this), up).last();
                Ok(web.outer_of(top.unwrap_or(this)))
            }),
            call("frameElement", |web, this, _| {
                Ok(web.wrap_or_null(window(web, this).frame.get()))
            }),
            both(
                "opener",
                |web, this, _| {
                    let opener = window(web, this).opener.get();
                    Ok(opener.map_or(Value::NULL, |opener| web.outer_of(opener)))
                },
                |web, this, args| {
                    if args[0].is_null() {
                        window(web, this).opener.set(None);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "name",
                |web, this, _| Ok(web.text(&window(web, this).name.borrow())),
                |web, this, args| {
                    *window(web, this).name.borrow_mut() = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("length", |web, this, _| {
                Ok((web.frames(window(web, this).document()).len() as u32).into())
            }),
            call("closed", |web, this, _| {
                Ok(window(web, this).is_closed.get().into())
            }),
            call("close", |_, _, _| Ok(Value::UNDEFINED)),
            call("stop", |_, _, _| Ok(Value::UNDEFINED)),
            call("focus", |_, _, _| Ok(Value::UNDEFINED)),
            call("blur", |_, _, _| Ok(Value::UNDEFINED)),
            call("event", |web, this, _| Ok(window(web, this).event.get())),
            call("navigator", |web, this, _| {
                single(web, this, "navigator", Interface::named("Navigator"))
            }),
            call("clientInformation", |web, this, _| {
                single(web, this, "navigator", Interface::named("Navigator"))
            }),
            call("customElements", |web, this, _| {
                let interface = Interface::named("CustomElementRegistry");
                single(web, this, "customElements", interface)
            }),
            call("postMessage", crate::port::post_to_window),
            call("innerWidth", |_, _, _| Ok(Value::int(1280))),
            call("innerHeight", |_, _, _| Ok(Value::int(720))),
            call("outerWidth", |_, _, _| Ok(Value::int(1280))),
            call("outerHeight", |_, _, _| Ok(Value::int(720))),
            call("devicePixelRatio", |_, _, _| Ok(Value::int(1))),
        ],
    ),
    (
        "Window WorkerGlobalScope",
        &[
            call("setTimeout", |web, _, args| set_timer(web, args, false)),
            call("setInterval", |web, _, args| set_timer(web, args, true)),
            call("clearTimeout", clear_timer),
            call("clearInterval", clear_timer),
            call("queueMicrotask", |web, _, args| {
                let run: js::vm::NativeFn = |vm, args| {
                    let web = Web::of(vm);
                    web.invoke(args.capture(0), Value::UNDEFINED, &[]);
                    Ok(Value::UNDEFINED)
                };
                web.queue_microtask(run, vec![args[0]]);
                Ok(Value::UNDEFINED)
            }),
            call("btoa", btoa),
            call("atob", atob),
            call("origin", |web, this, _| Ok(web.text(&web.origin_of(this)))),
            call("isSecureContext", |web, this, _| {
                let scope = web.scope_of(this).expect("the interface was checked");
                Ok(scope.is_secure.get().into())
            }),
            call("crossOriginIsolated", |web, _, _| {
                Ok(web.is_isolated().into())
            }),
            call("performance", |web, this, _| {
                single(web, this, "performance", Interface::named("Performance"))
            }),
            call("reportError", |web, _, args| {
                crate::error::report(web, args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Performance",
        &[
            call("now", |web, _, _| Ok(web.now().into())),
            call("timeOrigin", |web, _, _| {
                let since = std::time::SystemTime::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default();
                Ok((since.as_secs_f64() * 1000.0 - web.now()).into())
            }),
        ],
    ),
    (
        "Navigator WorkerNavigator",
        &[
            call("userAgent", |web, _, _| {
                Ok(web.text(&web.client.user_agent()))
            }),
            call("appVersion", |web, _, _| {
                let agent = web.client.user_agent();
                Ok(web.text(agent.strip_prefix("Mozilla/").unwrap_or(&agent)))
            }),
            call("appName", |web, _, _| Ok(web.text("Netscape"))),
            call("appCodeName", |web, _, _| Ok(web.text("Mozilla"))),
            call("product", |web, _, _| Ok(web.text("Gecko"))),
            call("productSub", |web, _, _| Ok(web.text("20030107"))),
            call("vendor", |web, _, _| Ok(web.text("Google Inc."))),
            call("vendorSub", |web, _, _| Ok(web.text(""))),
            call("platform", |web, _, _| Ok(web.text("Linux x86_64"))),
            call("language", |web, _, _| Ok(web.text("en-US"))),
            call("languages", |web, this, _| {
                web.kept(this, "languages", || {
                    let list = web.new_array(&[web.text("en-US"), web.text("en")]);
                    web.freeze(list);
                    Ok(list)
                })
            }),
            call("onLine", |_, _, _| Ok(Value::TRUE)),
            call("cookieEnabled", |_, _, _| Ok(Value::TRUE)),
            call("webdriver", |_, _, _| Ok(Value::FALSE)),
            call("pdfViewerEnabled", |_, _, _| Ok(Value::FALSE)),
            call("maxTouchPoints", |_, _, _| Ok(Value::ZERO)),
            call("hardwareConcurrency", |_, _, _| {
                let count = std::thread::available_parallelism().map_or(1, |count| count.get());
                Ok((count as u32).into())
            }),
            call("javaEnabled", |_, _, _| Ok(Value::FALSE)),
        ],
    ),
    (
        "Location WorkerLocation",
        &[
            both(
                "href",
                |web, this, _| Ok(web.text(&location(web, this).to_string())),
                |web, this, args| {
                    go(web, owner(this), read_url(web, args[0])?);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("origin", |web, this, _| {
                Ok(web.text(&location(web, this).origin()))
            }),
            both(
                "protocol",
                |web, this, _| Ok(web.text(&format!("{}:", location(web, this).scheme()))),
                |web, this, args| set_part(web, this, Part::Protocol, args),
            ),
            both(
                "host",
                |web, this, _| Ok(web.text(&location(web, this).host_and_port())),
                |web, this, args| set_part(web, this, Part::Host, args),
            ),
            both(
                "hostname",
                |web, this, _| Ok(web.text(&location(web, this).hostname())),
                |web, this, args| set_part(web, this, Part::Hostname, args),
            ),
            both(
                "port",
                |web, this, _| {
                    let port = location(web, this).port();
                    Ok(web.text(&port.map(|port| port.to_string()).unwrap_or_default()))
                },
                |web, this, args| set_part(web, this, Part::Port, args),
            ),
            both(
                "pathname",
                |web, this, _| Ok(web.text(&location(web, this).path())),
                |web, this, args| set_part(web, this, Part::Pathname, args),
            ),
            both(
                "search",
                |web, this, _| {
                    let url = location(web, this);
                    let query = url.query().filter(|query| !query.is_empty());
                    Ok(web.text(&query.map(|query| format!("?{query}")).unwrap_or_default()))
                },
                |web, this, args| set_part(web, this, Part::Search, args),
            ),
            both(
                "hash",
                |web, this, _| {
                    let url = location(web, this);
                    let hash = url.fragment().filter(|hash| !hash.is_empty());
                    Ok(web.text(&hash.map(|hash| format!("#{hash}")).unwrap_or_default()))
                },
                |web, this, args| set_part(web, this, Part::Hash, args),
            ),
            call("assign", |web, this, args| {
                go(web, owner(this), read_url(web, args[0])?);
                Ok(Value::UNDEFINED)
            }),
            call("replace", |web, this, args| {
                go(web, owner(this), read_url(web, args[0])?);
                Ok(Value::UNDEFINED)
            }),
            call("reload", |web, this, _| {
                let url = location(web, this);
                let global = owner(this);
                match window(web, global).frame.get() {
                    Some(frame) => web.navigate_frame(frame, url),
                    None => web.client.navigate(url),
                }
                Ok(Value::UNDEFINED)
            }),
            call("toString", |web, this, _| {
                Ok(web.text(&location(web, this).to_string()))
            }),
        ],
    ),
    (
        "HTMLIFrameElement HTMLFrameElement HTMLObjectElement",
        &[
            call("contentWindow", |web, this, _| {
                let window = crate::info::info(web.node(this)).and_then(|info| info.window.get());
                Ok(window.map_or(Value::NULL, |window| web.outer_of(window)))
            }),
            call("contentDocument", |web, this, _| {
                let inner = crate::info::info(web.node(this)).and_then(|info| info.window.get());
                let Some(inner) = inner else {
                    return Ok(Value::NULL);
                };
                if !web.is_near(inner, web.realm().global) {
                    return Ok(Value::NULL);
                }
                Ok(web.wrap(window(web, inner).document()))
            }),
        ],
    ),
    (
        "console",
        &[
            call("log", |web, _, args| log(web, "log", args)),
            call("info", |web, _, args| log(web, "info", args)),
            call("debug", |web, _, args| log(web, "debug", args)),
            call("warn", |web, _, args| log(web, "warning", args)),
            call("error", |web, _, args| log(web, "error", args)),
            call("trace", |web, _, args| log(web, "trace", args)),
            call("dir", |web, _, args| log(web, "dir", args)),
            call("dirxml", |web, _, args| log(web, "dirxml", args)),
            call("table", |web, _, args| log(web, "table", args)),
            call("group", |web, _, args| log(web, "startGroup", args)),
            call("groupCollapsed", |web, _, args| {
                log(web, "startGroupCollapsed", args)
            }),
            call("groupEnd", |web, _, _| log(web, "endGroup", &[])),
            call("clear", |web, _, _| log(web, "clear", &[])),
            call("assert", |web, _, args| {
                if args[0] == Value::TRUE {
                    return Ok(Value::UNDEFINED);
                }
                let mut list = vec![web.text("Assertion failed")];
                list.extend_from_slice(&args[1..]);
                log(web, "assert", &list)
            }),
        ],
    ),
];
