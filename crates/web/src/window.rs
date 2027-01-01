//! Windows, frames and what programs find in them.

use crate::bind::{Class, both, call};
use crate::confines::Confines;
use crate::custom::Registry;
use crate::document::{Moment, blank, document_of, info};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::idl::MemberKind;
use crate::navigation::{How, Place, Source};
use crate::object::Platform;
use crate::origin::Origin;
use crate::web::{Scope, WINDOW, Web};
use dom::{Mode, NodeRef, Tree, name};
use gc::{Gc, List, Marker, Trace};
use js::object::{Obj, Object};
use js::shape::Attributes;
use js::value::{Kind as ValueKind, Result, Value};
use js::vm::{Descriptor, OuterData, Realm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;
use url::{Part, Url};

/// How much has to be allocated before a new page is a reason to collect.
const DEAD_BYTES: usize = 2 << 20;

/// What only windows have.
pub struct Window {
    /// The document it shows.
    document: Cell<Option<NodeRef>>,
    /// The event listeners are told about.
    pub event: Cell<Value>,
    /// The registry of custom elements, once it was asked for.
    pub registry: Cell<Option<Gc<Registry>>>,
    /// The window around it.
    pub parent: Cell<Option<Obj>>,
    /// The element it is shown in.
    pub frame: Cell<Option<NodeRef>>,
    /// The object that stands for the window that opened it.
    pub opener: Cell<Option<Obj>>,
    /// Its name.
    pub name: RefCell<String>,
    /// Whether it is gone.
    pub is_closed: Cell<bool>,
    /// Where it is shown.
    pub place: Rc<Place>,
    /// What a program keeps with the shown entry of the history.
    pub state: Cell<Value>,
    /// Whether it shares nothing with other origins of its site.
    pub is_keyed: Cell<bool>,
    /// The global objects of worlds of their own.
    pub worlds: RefCell<Vec<Obj>>,
    /// What its document is kept from.
    pub confines: Cell<Confines>,
    /// The part of that its server asked for.
    pub declared: Cell<Confines>,
    /// The origins around its document as it may tell them, noted when that
    /// was made. Without them they are those of the windows around it.
    pub ancestors: RefCell<Option<Vec<String>>>,
}

unsafe impl Trace for Window {
    fn trace(&self, marker: &mut Marker) {
        self.document.trace(marker);
        self.event.trace(marker);
        self.registry.trace(marker);
        self.parent.trace(marker);
        self.frame.trace(marker);
        self.opener.trace(marker);
        self.state.trace(marker);
        self.worlds.borrow().trace(marker);
    }
}

impl Window {
    /// Makes the data of a window without a document.
    fn new(place: Rc<Place>) -> Window {
        Window {
            document: Cell::new(None),
            event: Cell::new(Value::UNDEFINED),
            registry: Cell::new(None),
            parent: Cell::new(None),
            frame: Cell::new(None),
            opener: Cell::new(None),
            name: RefCell::default(),
            is_closed: Cell::new(false),
            place,
            state: Cell::new(Value::NULL),
            is_keyed: Cell::new(false),
            worlds: RefCell::default(),
            confines: Cell::default(),
            ancestors: RefCell::default(),
            declared: Cell::default(),
        }
    }

    /// Returns the document.
    pub fn document(&self) -> NodeRef {
        self.document.get().expect("windows have documents")
    }

    /// Returns the element it is shown in, unless the window is gone. A gone
    /// window's document may hold that very element.
    pub fn shown_frame(&self) -> Option<NodeRef> {
        self.frame.get().filter(|_| !self.is_closed.get())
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

/// The data of the object between the prototypes of a window and of event
/// targets: the window it holds the names of.
struct Owner(Obj);

unsafe impl Trace for Owner {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The properties elements and frames give a window.
static NAMES: Rules = Rules {
    is_shadowable: true,
    named: Some(|web, this, wanted| {
        if wanted.is_empty() {
            return None;
        }
        let scope = web.scope_of(crate::object::data::<Owner>(&this)?.0)?;
        let document = scope.window.as_ref()?.document();
        for frame in web.frames(document) {
            if let Some(window) = web.scope_of(frame)
                && *window.window().name.borrow() == *wanted
            {
                return Some(web.outer_of(frame));
            }
        }
        let goes_by = |node: &NodeRef| crate::collection::has_window_name(*node, wanted);
        let mut nodes = document.descendants().filter(goes_by);
        let first = nodes.next()?;
        if nodes.next().is_none() {
            return Some(web.wrap(first));
        }
        let wanted = dom::Atom::new(wanted);
        let filter = crate::collection::Filter::Goes(crate::collection::has_window_name, wanted);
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
    /// Returns the origins of the documents around that of a window, the
    /// nearest first, as its own may tell them.
    pub fn ancestor_origins(&self, global: Obj) -> Vec<String> {
        let own = |global| Some(self.scope_of(global)?.window());
        let Some(window) = own(global) else {
            return Vec::new();
        };
        if let Some(noted) = window.ancestors.borrow().clone() {
            return noted;
        }
        let Some(parent) = window.parent.get() else {
            return Vec::new();
        };
        let mut list = vec![self.origin_of(parent)];
        list.extend(self.ancestor_origins(parent));
        list
    }

    /// Settles what the new document of a frame may tell about those around
    /// it, as the `referrerpolicy` of its element says. A hidden origin stays
    /// hidden where it repeats further out.
    pub fn note_ancestor_origins(&self, global: Obj) {
        let Some(window) = self.scope_of(global).map(Scope::window) else {
            return;
        };
        let (Some(parent), Some(frame)) = (window.parent.get(), window.frame.get()) else {
            return;
        };
        let policy = crate::form::attribute(frame, name::referrerpolicy).unwrap_or_default();
        let around = self.origin_of(parent);
        let mut is_hidden = policy.eq_ignore_ascii_case("no-referrer")
            || policy.eq_ignore_ascii_case("same-origin") && self.origin_of(global) != around;
        let hidden = |is_hidden: bool, origin: &str| match is_hidden {
            true => "null".to_owned(),
            false => origin.to_owned(),
        };
        let mut list = vec![hidden(is_hidden, &around)];
        for origin in self.ancestor_origins(parent) {
            is_hidden &= origin == around;
            list.push(hidden(is_hidden, &origin));
        }
        *window.ancestors.borrow_mut() = Some(list);
    }

    /// Makes the object between the prototypes of windows and event targets.
    pub fn new_window_properties(&self, parent: Obj, owner: Obj) -> Obj {
        let platform = Platform {
            head: crate::object::Head::new(Interface::named("EventTarget")),
            data: Owner(owner),
        };
        platform.head.rules.set(Some(&NAMES));
        let shape = self.root_shape(Some(parent));
        let object = Object::with(self, ValueKind::Host, shape, platform);
        self.add_tag(object, "WindowProperties");
        object
    }

    /// Makes a window with an empty document.
    pub fn new_window(
        &self,
        parent: Option<Obj>,
        frame: Option<NodeRef>,
        source: Option<&Source>,
        place: Rc<Place>,
    ) -> Obj {
        let global = self.new_scope(WINDOW, Some(Window::new(place)), None);
        let outer = self.new_outer(global);
        let window = self.scope_of(global).expect("just made").window();
        window.parent.set(parent);
        window.frame.set(frame);
        self.set_up_window(global, outer, blank(), source, false);
        global
    }

    /// Gives a new window its document and members of its own.
    fn set_up_window(
        &self,
        global: Obj,
        outer: Obj,
        url: Url,
        source: Option<&Source>,
        is_broken: bool,
    ) {
        let scope = self.scope_of(global).expect("the object is a window");
        scope.realm().outer.set(Some(outer));
        let name = self.key("globalThis");
        self.put(global, name, outer.into(), Attributes::HIDDEN);
        if let Some(head) = crate::object::head(&global) {
            head.rules.set(Some(&FRAMES));
        }
        *scope.origin.borrow_mut() = self.origin_for(global, &url, source, is_broken);
        self.give_document(global, url, source);
        self.in_realm(scope.realm(), || self.add_unforgeable(global, WINDOW));
        self.add_mobile_members(global);
        self.enter_window(global);
        self.tell(|watcher| watcher.window_made(self, global));
    }

    /// Returns the origin of a document that a window is about to show.
    fn origin_for(
        &self,
        global: Obj,
        url: &Url,
        source: Option<&Source>,
        is_broken: bool,
    ) -> Origin {
        let declared = self.confines_declared(global, url, source);
        let confines = self.confines_around(global).and(declared);
        if is_broken || confines.has(Confines::ORIGIN) {
            return Origin::opaque();
        }
        let own = Origin::of(url);
        own.or_else(|| source.map(|source| source.origin.clone()))
            .unwrap_or_default()
    }

    /// Gives a window a new empty document.
    fn give_document(&self, global: Obj, url: Url, source: Option<&Source>) {
        let scope = self.scope_of(global).expect("the object is a window");
        let declared = self.confines_declared(global, &url, source);
        scope.window().declared.set(declared);
        let confines = self.confines_around(global).and(declared);
        scope.window().confines.set(confines);
        if url.scheme() == "about"
            && let Some(parent) = scope.window().parent.get()
            && let Some(above) = self.scope_of(parent)
        {
            let policies = above.trusted.policies.borrow().clone();
            *scope.trusted.policies.borrow_mut() = policies;
        }
        let is_secure = ["https", "wss", "file", "data"].contains(&url.scheme())
            || ["localhost", "127.0.0.1", "[::1]"].contains(&url.hostname().as_str())
            || url.hostname().ends_with(".localhost")
            || url.scheme() == "about" && source.is_none_or(|source| source.is_secure);
        let around = self.parent_of(global);
        let around = around.and_then(|parent| self.scope_of(parent));
        let is_held_safely = around.is_none_or(|around| around.is_secure.get());
        scope.is_secure.set(is_secure && is_held_safely);
        let document = self.new_document(Mode::Html, url, "text/html");
        let own = info(document).expect("just made");
        own.global.set(Some(global));
        *own.fallback.borrow_mut() = source.map(|source| source.base.clone());
        scope.window().document.set(Some(document));
        scope.set_document(document);
    }

    /// Replaces the empty document a window began with, and keeps everything
    /// else.
    fn replace_first(&self, global: Obj, url: Url, source: Option<&Source>) {
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.document();
        for frame in self.frames(document) {
            self.destroy_window(frame);
        }
        self.fail_flows(document);
        if let Some(own) = info(document) {
            own.parser.borrow_mut().take();
            own.global.set(None);
        }
        self.tell(|watcher| watcher.window_gone(self, global));
        self.drop_services(global);
        if let Some(head) = crate::object::head(&global) {
            head.forget("history");
        }
        scope.window().registry.set(None);
        self.give_document(global, url, source);
        self.enter_window(global);
    }

    /// Replaces what a window shows. Returns the global object and the
    /// document. The first flag leaves the object that stood for the window to
    /// stand for a closed one, and the window joins a group of its own, without
    /// name or opener. The second one keeps the global object if the next
    /// document has the same origin.
    pub fn navigate_window(
        &self,
        old: Obj,
        url: Url,
        source: Option<&Source>,
        is_broken: bool,
        (severs, stays): (bool, bool),
    ) -> (Obj, NodeRef) {
        let before = self.scope_of(old).expect("the object is a window");
        let origin = self.origin_for(old, &url, source, is_broken);
        if stays && before.origin.borrow().key() == origin.key() {
            *before.origin.borrow_mut() = origin;
            self.replace_first(old, url, source);
            return (old, before.document());
        }
        let held = before.realm().outer.get();
        let outer = held.filter(|_| !severs);
        self.destroy_window(old);
        let window = Window::new(Rc::clone(&before.window().place));
        let global = self.new_scope(WINDOW, Some(window), None);
        let outer = outer.unwrap_or_else(|| self.new_outer(global));
        if let Some(data) = outer.data::<OuterData>() {
            data.global.set(global);
        }
        let (from, to) = (
            before.window(),
            self.scope_of(global).expect("just made").window(),
        );
        to.parent.set(from.parent.get());
        to.frame.set(from.frame.get());
        if severs {
            self.roots
                .tops
                .borrow_mut()
                .iter_mut()
                .filter(|top| Some(**top) == held)
                .for_each(|top| *top = outer);
            to.place.session().part(self.next_number());
        } else {
            to.opener.set(from.opener.get());
            *to.name.borrow_mut() = from.name.borrow().clone();
        }
        self.set_up_window(global, outer, url, source, is_broken);
        if !severs && to.place.is_first() && self.origin_of(old) == self.origin_of(global) {
            crate::event::move_listeners(old, global);
        }
        from.is_closed.set(true);
        if let Some(frame) = to.frame.get() {
            self.info(frame).window.set(Some(global));
        }
        self.roots
            .globals
            .borrow_mut()
            .retain(|known| *known != old);
        if to.frame.get().is_none() {
            self.heap.collect_grown(DEAD_BYTES);
        }
        let document = to.document();
        if let Some(own) = crate::document::info(document) {
            own.is_broken.set(is_broken);
        }
        (global, document)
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
        self.fail_flows(document);
        if let Some(info) = info(document) {
            info.parser.borrow_mut().take();
            info.deferred.borrow_mut().clear();
            info.ordered.borrow_mut().clear();
        }
        window.is_closed.set(true);
        self.tell(|watcher| watcher.window_gone(self, global));
        let mut gone = window.worlds.borrow().clone();
        gone.push(global);
        self.roots
            .globals
            .borrow_mut()
            .retain(|known| !gone.contains(known));
        for global in &gone {
            self.roots.tasks.drop_for(*global);
        }
        self.drop_observers(&gone);
        self.forget_hand();
        self.drop_ports(global);
        self.drop_sockets(global);
        self.drop_databases(global);
        self.stop_fetches(global);
        self.send_deferred(global);
        self.drop_services(global);
        self.drop_sources(global, false);
        self.drop_sounds(global);
        self.drop_codecs(global);
        self.drop_players(global);
        self.stop_workers(Some(global));
        self.drop_blob_urls(&gone);
    }

    /// Returns the object that stands for a window.
    pub fn outer_of(&self, global: Obj) -> Value {
        match self.scope_of(global) {
            Some(scope) => scope.realm().this(),
            None => global.into(),
        }
    }

    /// Returns the windows in the frames of a document, in the order they were
    /// made in.
    pub fn frames(&self, document: NodeRef) -> Vec<Obj> {
        let is_frame = |node: &NodeRef| {
            [name::iframe, name::frame, name::object, name::embed]
                .iter()
                .any(|local| node.is_html(*local))
        };
        let nodes = crate::node::with_shadows(document).filter(is_frame);
        let mut found: Vec<Obj> = nodes
            .filter_map(|node| crate::info::info(node)?.window.get())
            .collect();
        found.sort_by_key(|global| self.place_number(*global));
        found
    }

    /// Gives an empty window the elements all documents have.
    pub fn fill_blank(&self, global: Obj) {
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.window().document();
        let mut parser = html::Parser::new(document, html::Options::default());
        parser.finish();
        while !matches!(parser.run(&self.heap), html::Step::Done) {}
        document_of(document).quirks.set(dom::Quirks::Yes);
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

    /// Returns the realm of a window.
    pub fn realm_of_window(&self, global: Obj) -> Gc<Realm> {
        self.scope_of(global)
            .expect("the object is a window")
            .realm()
    }

    /// Gives a location the members of its own that no program can change:
    /// `toString`, which its prototype then lacks, `valueOf` and an empty
    /// `Symbol.toPrimitive`.
    ///
    /// # Errors
    ///
    /// Fails if a member cannot be read or removed.
    fn fix_location(&self, location: Obj) -> Result<()> {
        let (text, value) = (self.key("toString"), self.key("valueOf"));
        let interface = crate::origin::LOCATION;
        let mut members = interface.members();
        if let Some(member) = members.find(|own| own.kind() == MemberKind::Stringifier) {
            self.add_member(location, interface, member, text);
            let shown = self.get(location, text)?;
            self.put(location, text, shown, Attributes::ENUMERABLE);
        }
        let plain = self.get(location, value)?;
        self.put(location, value, plain, Attributes::NONE);
        let primitive = self.state.keys.to_primitive;
        self.put(location, primitive, Value::UNDEFINED, Attributes::NONE);
        Ok(())
    }
}

/// Returns the milliseconds from 1970 to when the document of the current
/// window got somewhere, or 0.
///
/// # Errors
///
/// Never fails, but has the form of what programs read.
#[inline(never)]
fn date_at(web: &Web, moment: Moment) -> Result {
    Ok(date_of(web, web.moment(moment)))
}

/// Returns the milliseconds from 1970 to a time of the current window, or 0 if
/// that is 0.
fn date_of(web: &Web, time: f64) -> Value {
    match time {
        0.0 => Value::ZERO,
        _ => (web.scope().origin_time.get() + time).floor().into(),
    }
}

/// Returns the milliseconds from the start of the current window to a time of
/// `PerformanceTiming`, or nothing if what it names has not happened.
pub fn named_time(web: &Web, name: &str) -> Option<f64> {
    let time = match name {
        "navigationStart" => return Some(0.0),
        "unloadEventStart" => web.unloaded().0,
        "unloadEventEnd" => web.unloaded().1,
        "domLoading" => web.moment(Moment::Loading),
        "domInteractive" => web.moment(Moment::Interactive),
        "domContentLoadedEventStart" => web.moment(Moment::ReadStart),
        "domContentLoadedEventEnd" => web.moment(Moment::ReadEnd),
        "domComplete" => web.moment(Moment::Complete),
        "loadEventStart" => web.moment(Moment::LoadStart),
        "loadEventEnd" => web.moment(Moment::LoadEnd),
        _ => web.arrived_at(name),
    };
    let start = web.scope().origin_time.get();
    let has_happened = time != 0.0 || name == "fetchStart";
    has_happened.then(|| (start + time).floor() - start.floor())
}

/// Starts a timer.
fn set_timer(web: &Web, args: &[Value], repeats: bool) -> Result {
    let delay = args[1].as_number().unwrap_or(0.0).max(0.0);
    let given = args.get(2..).unwrap_or_default();
    let nesting = web.scope().nesting.get();
    let is_function = args[0]
        .as_object()
        .is_some_and(|object| object.is_callable());
    let handler = if is_function {
        args[0]
    } else {
        let owner = match web.scope().window {
            Some(_) => "Window",
            None => "WorkerGlobalScope",
        };
        let method = if repeats { "setInterval" } else { "setTimeout" };
        let sink = format!("{owner} {method}");
        web.compliant(args[0], crate::trusted::Trust::Script, &sink)?
    };
    let number = start_timer(web, handler, delay, repeats, given, 0, nesting + 1);
    Ok(number.into())
}

/// Calls a function once after some milliseconds, as a timer of the current
/// window.
pub fn after(web: &Web, handler: Value, delay: f64) {
    start_timer(web, handler, delay, false, &[], 0, 0);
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
    let mark = web.text_mark();
    let made = web.queue_timer(wait, number, held, move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let holder: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let parts = holder.dense();
        let (handler, given) = (parts[0], parts[1].as_object().expect("it is an array"));
        let Some(scope) = web.scope_of(global) else {
            return;
        };
        let window = scope.window.as_ref();
        if window.is_some_and(|window| window.is_closed.get()) {
            return;
        }
        if !web.device.get().has_scripts {
            if repeats {
                let given = List::from_vec(&web.heap, given.dense().to_vec());
                web.in_realm(scope.realm(), || {
                    start_timer(
                        web,
                        handler,
                        delay,
                        true,
                        &given,
                        inner.get(),
                        nesting.max(6),
                    )
                });
            }
            return;
        }
        scope.nesting.set(nesting);
        let given = List::from_vec(&web.heap, given.dense().to_vec());
        if repeats {
            web.running_timer.set(inner.get());
        }
        if web.device.get().has_scripts {
            let own = handler.as_object().and_then(|it| web.realm_of(it).ok());
            web.enter(own.unwrap_or_else(|| scope.realm()), || {
                if handler.is_object() {
                    return web.call(handler, web.outer_of(global), &given);
                }
                let source = web.string(handler);
                web.check_evaluation()?;
                web.marked(&mark, || web.run_script(source.as_bytes(), ""))
            });
        }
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

/// Takes a window to another address for the running program.
///
/// # Errors
///
/// Fails if a sandbox forbids it.
fn go(web: &Web, global: Obj, url: Url) -> Result<()> {
    let from = web.running_realm().unwrap_or_else(|| web.realm()).global;
    let is_over = info(window(web, global).document()).is_some_and(|info| info.is_over.get());
    let how = if is_over { How::Push } else { How::Replace };
    steer(web, global, from, url, how)
}

/// Takes a window to another address on behalf of a second one.
///
/// # Errors
///
/// Fails if a sandbox forbids it.
fn steer(web: &Web, global: Obj, from: Obj, url: Url, how: How) -> Result<()> {
    if !web.may_steer(from, global) {
        let message = format!(
            "The current window does not have permission to navigate the target frame to '{url}'."
        );
        return Err(web.fail_dom("SecurityError", &message));
    }
    web.go(global, from, url, how);
    Ok(())
}

/// Changes a part of the address.
fn set_part(web: &Web, this: Obj, part: Part, args: &[Value]) -> Result {
    let old = location(web, this);
    let mut url = old.clone();
    let mut text = web.string(args[0]);
    if part == Part::Protocol {
        let clean = text.replace(['\t', '\n', '\r'], "");
        let scheme = clean.split(':').next().unwrap_or_default();
        let is_valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
        if !is_valid {
            let message = format!("'{text}' is an invalid protocol.");
            return Err(web.fail_dom("SyntaxError", &message));
        }
    }
    if part == Part::Hash && text.is_empty() {
        text = "#".to_owned();
    }
    url.set(part, &text);
    if part == Part::Hash && url.fragment().unwrap_or("") == old.fragment().unwrap_or("") {
        return Ok(Value::UNDEFINED);
    }
    go(web, owner(this), url)?;
    Ok(Value::UNDEFINED)
}

/// Reads an address given by a program, which is relative to its own.
fn read_url(web: &Web, value: Value) -> Result<Url> {
    let text = web.string(value);
    let realm = web.entry_realm().unwrap_or_else(|| web.realm());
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

/// Returns how many processors there are for this process, as they were when
/// this was asked first. Whatever draws or decodes keeps to that number too.
pub fn processors() -> u32 {
    static COUNT: OnceLock<u32> = OnceLock::new();
    *COUNT.get_or_init(|| gl::processors().max(video::processors()) as u32)
}

/// Returns the document inside a frame or object if a program may reach it,
/// or null.
fn content_document(web: &Web, this: Obj) -> Result {
    let inner = crate::info::info(web.node(this)).and_then(|info| info.window.get());
    let Some(inner) = inner else {
        let own = web.origin_of(web.realm().global);
        let is_ours = |drawing: &NodeRef| {
            let shown = info(*drawing).map(|info| info.url.borrow().clone());
            shown.is_some_and(|url| url.scheme() == "blob" || url.origin() == own)
        };
        let drawing = crate::picture::drawing_of(web.node(this));
        return Ok(match drawing.filter(is_ours) {
            Some(own) => web.wrap(own),
            None => Value::NULL,
        });
    };
    if !web.is_near(inner, web.realm().global) {
        return Ok(Value::NULL);
    }
    Ok(web.wrap(window(web, inner).document()))
}

/// Checks a scheme and an address that are to be registered as the handler of
/// links. Nothing is kept: there is nowhere to choose such a handler.
///
/// # Errors
///
/// Fails with `SecurityError` if the scheme may not be taken over or the address
/// is of another origin, and with `SyntaxError` if it is no address with `%s`.
fn check_handler(web: &Web, scheme: Value, address: Value) -> Result {
    const SAFE: [&str; 24] = [
        "bitcoin",
        "ftp",
        "ftps",
        "geo",
        "im",
        "irc",
        "ircs",
        "magnet",
        "mailto",
        "matrix",
        "mms",
        "news",
        "nntp",
        "openpgp4fpr",
        "sftp",
        "sip",
        "sms",
        "smsto",
        "ssh",
        "tel",
        "urn",
        "webcal",
        "wtai",
        "xmpp",
    ];
    let scheme = web.string(scheme).to_ascii_lowercase();
    let is_own = scheme
        .strip_prefix("web+")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_lowercase()));
    if !is_own && !SAFE.contains(&scheme.as_str()) {
        let message = "The scheme may not be handled by a page.";
        return Err(web.fail_dom("SecurityError", message));
    }
    let text = web.string(address);
    let base = web.base_url(web.document());
    let url = text.contains("%s").then(|| Url::parse(&text, Some(&base)));
    let Some(url) = url.flatten() else {
        let message = "The address is no URL with %s in it.";
        return Err(web.fail_dom("SyntaxError", message));
    };
    if !matches!(url.scheme(), "http" | "https") || url.origin() != base.origin() {
        let message = "Only a page of the same origin can handle links.";
        return Err(web.fail_dom("SecurityError", message));
    }
    Ok(Value::UNDEFINED)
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
            call("location", |web, this, _| {
                web.kept(this, "location", || {
                    web.in_realm(web.realm_of_window(this), || {
                        let made = crate::origin::LocationData(this);
                        let made = web.new_platform(crate::origin::LOCATION, made);
                        web.add_unforgeable(made, crate::origin::LOCATION);
                        web.fix_location(made)?;
                        Ok(web.new_outer(made))
                    })
                })
            }),
            call("parent", |web, this, _| {
                let own = window(web, this);
                if own.is_closed.get() {
                    return Ok(Value::NULL);
                }
                Ok(web.outer_of(own.parent.get().unwrap_or(this)))
            }),
            call("top", |web, this, _| {
                if window(web, this).is_closed.get() {
                    return Ok(Value::NULL);
                }
                let up = |at: &Obj| window(web, *at).parent.get();
                let top = std::iter::successors(Some(this), up).last();
                Ok(web.outer_of(top.unwrap_or(this)))
            }),
            call("frameElement", |web, this, _| {
                let own = window(web, this);
                let near = own.parent.get();
                let near = near.filter(|_| !own.is_closed.get());
                let near = near.filter(|parent| web.is_near(*parent, this));
                Ok(web.wrap_or_null(near.and(own.frame.get())))
            }),
            both(
                "opener",
                |web, this, _| {
                    let own = window(web, this);
                    let is_gone = |outer: Obj| {
                        let scope = web.scope_of(web.inner_of(outer));
                        scope.is_none_or(|scope| scope.window().is_closed.get())
                    };
                    let opener = own.opener.get().filter(|_| !own.is_closed.get());
                    let opener = opener.filter(|opener| !is_gone(*opener));
                    Ok(opener.map_or(Value::NULL, Into::into))
                },
                |web, this, args| {
                    if args[0].is_null() {
                        window(web, this).opener.set(None);
                    } else {
                        let own = Descriptor::data(args[0], Attributes::ALL);
                        web.define(this, web.key("opener"), own)?;
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "name",
                |web, this, _| {
                    let own = window(web, this);
                    let is_closed = own.is_closed.get();
                    let name = own.name.borrow();
                    Ok(web.text(if is_closed { "" } else { &name }))
                },
                |web, this, args| {
                    let own = window(web, this);
                    let name = web.string(args[0]);
                    if !own.is_closed.get() {
                        *own.name.borrow_mut() = name;
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("length", |web, this, _| {
                let own = window(web, this);
                if own.is_closed.get() {
                    return Ok(Value::int(0));
                }
                Ok((web.frames(own.document()).len() as u32).into())
            }),
            both(
                "status",
                |web, this, _| {
                    let head = crate::object::head(&this).and_then(|head| head.kept("status"));
                    Ok(head.unwrap_or_else(|| web.text("")))
                },
                |web, this, args| {
                    if let Some(head) = crate::object::head(&this) {
                        head.keep("status", web.text(&web.string(args[0])));
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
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
                web.in_realm(web.realm_of_window(this), || {
                    let registry = web.window_registry(window(web, this));
                    Ok(web.registry_object(registry).into())
                })
            }),
            call("postMessage", crate::port::post_to_window),
            call("innerWidth", |web, this, _| {
                Ok(web.device_for(Some(this)).width.into())
            }),
            call("innerHeight", |web, this, _| {
                Ok(web.device_for(Some(this)).height.into())
            }),
            call("outerWidth", |web, _, _| {
                let device = web.device.get();
                Ok(device.outer.map_or(device.width, |(width, _)| width).into())
            }),
            call("outerHeight", |web, _, _| {
                let device = web.device.get();
                Ok(device
                    .outer
                    .map_or(device.height, |(_, height)| height)
                    .into())
            }),
            call("devicePixelRatio", |web, _, _| {
                Ok(web.device.get().ratio.into())
            }),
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
                Ok(web.scope().origin_time.get().into())
            }),
            call("timing", |web, this, _| {
                let interface = Interface::named("PerformanceTiming");
                web.kept(this, "timing", || Ok(web.new_platform(interface, ())))
            }),
            call("navigation", |web, this, _| {
                let interface = Interface::named("PerformanceNavigation");
                web.kept(this, "navigation", || Ok(web.new_platform(interface, ())))
            }),
        ],
    ),
    (
        "PerformanceNavigation",
        &[
            call("type", |web, _, _| Ok(web.visit_kind().0.into())),
            call("redirectCount", |web, _, _| Ok(web.visit_kind().1.into())),
        ],
    ),
    (
        "PerformanceTiming",
        &[
            call("navigationStart", |web, _, _| {
                Ok(web.scope().origin_time.get().floor().into())
            }),
            call("unloadEventStart", |web, _, _| {
                Ok(date_of(web, web.unloaded().0))
            }),
            call("unloadEventEnd", |web, _, _| {
                Ok(date_of(web, web.unloaded().1))
            }),
            call("redirectStart", |web, _, _| {
                Ok(date_of(web, web.arrived_at("redirectStart")))
            }),
            call("redirectEnd", |web, _, _| {
                Ok(date_of(web, web.arrived_at("redirectEnd")))
            }),
            call("fetchStart", |web, _, _| {
                let start = web.scope().origin_time.get();
                Ok((start + web.arrived_at("fetchStart")).floor().into())
            }),
            call("domainLookupStart", |web, _, _| {
                Ok(date_of(web, web.arrived_at("domainLookupStart")))
            }),
            call("domainLookupEnd", |web, _, _| {
                Ok(date_of(web, web.arrived_at("domainLookupEnd")))
            }),
            call("connectStart", |web, _, _| {
                Ok(date_of(web, web.arrived_at("connectStart")))
            }),
            call("connectEnd", |web, _, _| {
                Ok(date_of(web, web.arrived_at("connectEnd")))
            }),
            call("secureConnectionStart", |web, _, _| {
                Ok(date_of(web, web.arrived_at("secureConnectionStart")))
            }),
            call("requestStart", |web, _, _| {
                Ok(date_of(web, web.arrived_at("requestStart")))
            }),
            call("responseStart", |web, _, _| {
                Ok(date_of(web, web.arrived_at("responseStart")))
            }),
            call("responseEnd", |web, _, _| {
                Ok(date_of(web, web.arrived_at("responseEnd")))
            }),
            call("domLoading", |web, _, _| date_at(web, Moment::Loading)),
            call("domInteractive", |web, _, _| {
                date_at(web, Moment::Interactive)
            }),
            call("domContentLoadedEventStart", |web, _, _| {
                date_at(web, Moment::ReadStart)
            }),
            call("domContentLoadedEventEnd", |web, _, _| {
                date_at(web, Moment::ReadEnd)
            }),
            call("domComplete", |web, _, _| date_at(web, Moment::Complete)),
            call("loadEventStart", |web, _, _| {
                date_at(web, Moment::LoadStart)
            }),
            call("loadEventEnd", |web, _, _| date_at(web, Moment::LoadEnd)),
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
            call("platform", |web, _, _| Ok(web.text(&web.client.platform()))),
            call("language", |web, _, _| {
                let languages = web.languages();
                Ok(web.text(languages.first().map_or("", String::as_str)))
            }),
            call("languages", |web, this, _| {
                web.kept(this, "languages", || {
                    let names = web.languages();
                    let names: Vec<Value> = names.iter().map(|name| web.text(name)).collect();
                    let list = web.new_array(&names);
                    web.freeze(list);
                    Ok(list)
                })
            }),
            call("onLine", |web, _, _| Ok(web.is_online.get().into())),
            call("cookieEnabled", |_, _, _| Ok(Value::TRUE)),
            call("webdriver", |web, _, _| Ok(web.is_controlled.get().into())),
            call("pdfViewerEnabled", |_, _, _| Ok(Value::FALSE)),
            call("maxTouchPoints", |web, _, _| {
                Ok(web.device.get().touches.into())
            }),
            call("hardwareConcurrency", |_, _, _| Ok(processors().into())),
            call("javaEnabled", |_, _, _| Ok(Value::FALSE)),
            call("registerProtocolHandler", |web, _, args| {
                check_handler(web, args[0], args[1])
            }),
            call("unregisterProtocolHandler", |web, _, args| {
                check_handler(web, args[0], args[1])
            }),
        ],
    ),
    (
        "Location WorkerLocation",
        &[
            both(
                "href",
                |web, this, _| Ok(web.text(&location(web, this).to_string())),
                |web, this, args| {
                    go(web, owner(this), read_url(web, args[0])?)?;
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
                go(web, owner(this), read_url(web, args[0])?)?;
                Ok(Value::UNDEFINED)
            }),
            call("replace", |web, this, args| {
                let url = read_url(web, args[0])?;
                let from = web.running_realm().unwrap_or_else(|| web.realm()).global;
                steer(web, owner(this), from, url, How::Replace)?;
                Ok(Value::UNDEFINED)
            }),
            call("reload", |web, this, _| {
                web.reload(owner(this), false);
                Ok(Value::UNDEFINED)
            }),
            call("ancestorOrigins", |web, this, _| {
                let global = owner(this);
                if window(web, global).is_closed.get() {
                    return web.kept(global, "ancestorOriginsClosed", || {
                        Ok(crate::dialog::new_texts(web, Vec::new()))
                    });
                }
                web.kept(global, "ancestorOrigins", || {
                    let list = web.ancestor_origins(global);
                    web.in_realm(web.realm_of_window(global), || {
                        Ok(crate::dialog::new_texts(web, list))
                    })
                })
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
                content_document(web, this)
            }),
        ],
    ),
    (
        "HTMLIFrameElement HTMLObjectElement HTMLEmbedElement",
        &[call("getSVGDocument", |web, this, _| {
            let found = content_document(web, this)?;
            let is_svg = web
                .as_node(found)
                .and_then(crate::document::info)
                .is_some_and(|info| info.content_type.borrow().starts_with("image/svg+xml"));
            Ok(if is_svg { found } else { Value::NULL })
        })],
    ),
];
