//! The state all windows of a page share, and running programs in them.

use crate::bind::{Classes, HOOKS};
use crate::fetching::{Request, Response, Waiting};
use crate::idl::Interface;
use crate::object::{data, is_a};
use crate::range::WeakList;
use crate::script::{ImportMap, Modules};
use crate::shared::{Mailbox, Shared, Waker};
use crate::task::Tasks;
use crate::watch::{Twin, Watcher};
use crate::window::Window;
use css::SelectorList;
use dom::{FastMap, NodeRef};
use gc::{AnyGc, Gc, Marker, Trace};
use js::object::Obj;
use js::string::JsStr;
use js::symbol::Key;
use js::value::{Kind, Result, Thrown, Value};
use js::vm::{Module, Realm, Vm};
use std::cell::{Cell, RefCell};
use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use time::clock;
use url::Url;

/// The interface of windows.
pub const WINDOW: Interface = Interface::named("Window");

/// The data of a global object.
pub struct Scope {
    /// The interface of the global object.
    pub interface: Interface,
    /// Which kind of global it is, as a bit of `Exposed`.
    pub exposure: u8,
    /// Whether its address is safe from others.
    pub is_secure: Cell<bool>,
    /// Whether it shares no process with others, so that it can share memory.
    pub is_isolated: Cell<bool>,
    /// What its document demands of what it embeds, if the server of that one
    /// could say. Otherwise the window around it decides.
    pub embedding: Cell<Option<crate::isolation::Embedding>>,
    /// The prototypes and constructors.
    pub classes: Classes,
    /// The realm.
    realm: Cell<Option<Gc<Realm>>>,
    /// When the global was made.
    pub started: Cell<Instant>,
    /// The milliseconds from 1970 to then.
    pub origin_time: Cell<f64>,
    /// What only windows have.
    pub window: Option<Window>,
    /// What only workers have.
    pub worker: Option<crate::worker::Scope>,
    /// Where it comes from.
    pub origin: RefCell<crate::origin::Origin>,
    /// The document.
    pub document: Cell<Option<NodeRef>>,
    /// The number service workers know it by, or 0.
    pub visitor: Cell<u32>,
    /// How deep timers started each other.
    pub nesting: Cell<u32>,
    /// What it sees of windows and locations of other origins.
    pub strangers: RefCell<Vec<(Obj, Obj)>>,
    /// The `blob:` addresses it gave out, which go when it does.
    pub blob_urls: RefCell<Vec<String>>,
    /// What it does before the next picture.
    pub callbacks: crate::frame::Callbacks,
    /// What it measured.
    pub timeline: crate::timing::Timeline,
    /// The media queries it asked about.
    pub queries: RefCell<Vec<Obj>>,
    /// Its fonts.
    pub book: Rc<layout::Book>,
    /// What it counts with the console.
    pub counters: crate::console::Counters,
    /// What it knows about trusted types.
    pub trusted: crate::trusted::State,
}

unsafe impl Trace for Scope {
    fn trace(&self, marker: &mut Marker) {
        self.classes.trace(marker);
        self.realm.trace(marker);
        self.window.trace(marker);
        self.worker.trace(marker);
        self.document.trace(marker);
        self.strangers.borrow().trace(marker);
        self.callbacks.trace(marker);
        self.timeline.trace(marker);
        self.queries.borrow().trace(marker);
        self.trusted.trace(marker);
    }
}

impl Scope {
    /// Returns the milliseconds since it was made, as programs are told: more
    /// exact for those that share no process with others.
    pub fn now(&self) -> f64 {
        let passed = clock::since(self.started.get()).as_nanos();
        match self.is_isolated.get() {
            true => (passed / 5_000) as f64 / 200.0,
            false => (passed / 100_000) as f64 / 10.0,
        }
    }

    /// Lets its time begin with the visit that led to it, or up to a tenth of a
    /// millisecond before: at a moment the clocks of all windows show alike, so
    /// that none is ahead of another.
    pub fn begin_at(&self, start: Instant) {
        let date = clock::date().saturating_sub(clock::since(start));
        let over = Duration::from_nanos((date.as_nanos() % 100_000) as u64);
        self.started.set(start.checked_sub(over).unwrap_or(start));
        self.origin_time.set(date_of(date));
    }

    /// Reports whether something is there for globals as bits say. No bits stand
    /// for worklets.
    pub fn is_exposed(&self, bits: u8) -> bool {
        bits & self.exposure != 0 || bits == 0 && self.is_worklet()
    }

    /// Reports whether it is that of a worklet.
    fn is_worklet(&self) -> bool {
        let worker = self.worker.as_ref();
        worker.is_some_and(|worker| worker.audio.is_some())
    }

    /// Reports whether an interface that workers have is there, of which
    /// worklets have few.
    pub fn allows(&self, interface: Interface) -> bool {
        const FEW: [&str; 23] = [
            "console",
            "ByteLengthQueuingStrategy",
            "CountQueuingStrategy",
            "Event",
            "EventTarget",
            "MessageEvent",
            "MessagePort",
            "QuotaExceededError",
            "ReadableByteStreamController",
            "ReadableStream",
            "ReadableStreamBYOBReader",
            "ReadableStreamBYOBRequest",
            "ReadableStreamDefaultController",
            "ReadableStreamDefaultReader",
            "TransformStream",
            "TransformStreamDefaultController",
            "WebAssembly",
            "WritableStream",
            "WritableStreamDefaultController",
            "WritableStreamDefaultWriter",
            "WorkletGlobalScope",
            "AudioWorkletGlobalScope",
            "AudioWorkletProcessor",
        ];
        !self.is_worklet() || FEW.contains(&interface.name())
    }

    /// Returns the realm.
    pub fn realm(&self) -> Gc<Realm> {
        self.realm.get().expect("a scope belongs to a realm")
    }

    /// Returns the global object.
    pub fn global(&self) -> Obj {
        self.realm().global
    }

    /// Returns what only windows have.
    ///
    /// # Panics
    ///
    /// Panics in workers.
    pub fn window(&self) -> &Window {
        self.window.as_ref().expect("the global is a window")
    }

    /// Returns what only workers have.
    ///
    /// # Panics
    ///
    /// Panics in windows.
    pub fn worker(&self) -> &crate::worker::Scope {
        self.worker.as_ref().expect("the global is a worker")
    }

    /// Returns the document. That of a worker is never shown.
    ///
    /// # Panics
    ///
    /// Panics while the global object is made.
    pub fn document(&self) -> NodeRef {
        self.document.get().expect("globals have documents")
    }

    /// Sets the document.
    pub fn set_document(&self, document: NodeRef) {
        self.document.set(Some(document));
    }
}

/// Returns the milliseconds of a time since 1970, as exact as programs are told.
fn date_of(date: std::time::Duration) -> f64 {
    (date.as_micros() / 100) as f64 / 10.0
}

/// What a page tells the program that shows it.
pub trait Client {
    /// Something was written to the console.
    fn console(&self, level: &str, text: &str);
    /// Something is needed; [`Web::fetched`] is told once it is there.
    fn fetch(&self, ticket: u32, request: Request);
    /// Something is not needed anymore.
    fn stop(&self, ticket: u32);
    /// All that came of a response to a request with [`Request::is_paced`] was
    /// of use, so that more may come.
    fn took(&self, ticket: u32);
    /// Opens a web socket; [`Web::socket_event`] is told what happens to it.
    fn open_socket(&self, ticket: u32, opening: crate::websocket::Opening);
    /// Sends a message over a socket.
    fn send(&self, ticket: u32, message: crate::websocket::Message);
    /// Ends a socket the way both sides agree on, with a code and a reason.
    fn close_socket(&self, ticket: u32, end: Option<(u16, String)>);
    /// Forgets a socket.
    fn drop_socket(&self, ticket: u32);
    /// Waits for what a request returns, which [`Client::fetch`] was told
    /// about. Returns nothing if it was woken up before.
    fn wait(&self, ticket: u32) -> Option<crate::fetching::Outcome>;
    /// Returns the cookies programs of an address see among the pages `site`
    /// names.
    fn cookies(&self, url: &Url, site: Option<&crate::fetching::Site>) -> String;
    /// Changes a cookie the way a program of an address says.
    fn set_cookie(&self, url: &Url, text: &str, site: Option<&crate::fetching::Site>);
    /// Asks the user something. Returns the answer, or nothing for no.
    fn ask(&self, kind: crate::dialog::Question, text: &str, given: &str) -> Option<String>;
    /// Returns what the browser calls itself.
    fn user_agent(&self) -> String;
    /// Returns the system pages are told it runs on.
    fn platform(&self) -> String;
    /// Returns what else pages are told about the browser.
    fn hints(&self) -> crate::hints::Hints;
    /// Returns the languages the user reads as servers are told.
    fn language(&self) -> String;
    /// Returns a function that ends the wait for something new.
    fn waker(&self) -> Waker;
    /// Starts a thread for a worker: makes its engine with
    /// [`Web::new_worker`] and runs it until it is over.
    fn spawn(&self, start: crate::worker::Start);
    /// A service worker is asked for something instead of the network.
    fn passes(&self, ticket: u32, request: &Request);
    /// The browser itself answered a request.
    fn made(&self, ticket: u32, request: &Request, response: &Response);
    /// The service worker answered, or failed to.
    fn served(&self, ticket: u32, request: &Request, outcome: &crate::fetching::Outcome);
}

/// Everything cells of the heap are kept alive for by the page itself.
#[derive(Default)]
pub struct Roots {
    /// The windows and workers by their global objects.
    pub globals: RefCell<Vec<Obj>>,
    /// The objects that stand for windows of their own, in the order in which
    /// they were opened.
    pub tops: RefCell<Vec<Obj>>,
    /// Elements whose reactions wait, one list for each call that caused some.
    pub reactions: RefCell<Vec<Vec<NodeRef>>>,
    /// Elements whose reactions run in a microtask.
    pub late_reactions: RefCell<Vec<NodeRef>>,
    /// What servers allowed when they were asked before requests.
    pub grants: RefCell<Vec<crate::fetching::Grant>>,
    /// Whether the documents of each origin have agents of their own, as the
    /// first of them decided.
    pub clusters: RefCell<FastMap<String, bool>>,
    /// The form-associated custom elements, which changes of the tree may
    /// have something to tell.
    pub faces: RefCell<Vec<NodeRef>>,
    /// The constructors that run for definitions, with their registries.
    pub constructing: RefCell<Vec<(Value, Gc<crate::custom::Registry>)>>,
    /// Observers of mutations.
    pub observers: RefCell<Vec<Obj>>,
    /// Observers of places and sizes.
    pub lookers: crate::sight::Lookers,
    /// Smooth scrolls that are under way.
    pub glides: crate::glide::Glides,
    /// Slots whose nodes changed.
    pub slots: RefCell<Vec<NodeRef>>,
    /// Ranges that follow changes.
    pub ranges: WeakList,
    /// Iterators that follow changes.
    pub iterators: WeakList,
    /// Anything else.
    pub others: RefCell<Vec<AnyGc>>,
    /// What was asked for and is not there yet.
    pub fetches: RefCell<FastMap<u32, Waiting>>,
    /// Who follows responses that come in pieces.
    pub flows: RefCell<FastMap<u32, crate::fetching::Flow>>,
    /// Web sockets by number.
    pub sockets: RefCell<FastMap<u32, Obj>>,
    /// Requests of `fetchLater` that were not sent yet.
    pub deferred: RefCell<Vec<crate::fetch_later::Pending>>,
    /// Open databases and requests to open some, by number.
    pub databases: RefCell<FastMap<u32, Obj>>,
    /// Transactions made by the program that runs.
    pub new_transactions: RefCell<Vec<Obj>>,
    /// The contexts that drew with WebGL since the last picture.
    pub drawings: RefCell<Vec<Obj>>,
    /// Sources of events that are not closed.
    pub sources: RefCell<Vec<Obj>>,
    /// Modules by window, kind and address.
    pub modules: RefCell<FastMap<(usize, String, String), Gc<Module>>>,
    /// The errors of modules that cannot be read, by the same.
    pub broken_modules: RefCell<FastMap<(usize, String, String), Value>>,
    /// Open ports and channels by number.
    pub ports: RefCell<FastMap<u32, Obj>>,
    /// Workers by number.
    pub workers: RefCell<FastMap<u32, Obj>>,
    /// Media elements and sources by number.
    pub players: crate::media::Known,
    /// The video in the small window.
    pub inset: crate::media::inset::Inset,
    /// Contexts of sound that something may happen to, by number.
    pub sounds: RefCell<FastMap<u32, Obj>>,
    /// Decoders of programs that have something to do, by number.
    pub codecs: RefCell<FastMap<u32, Obj>>,
    /// What is to be done later.
    pub tasks: Tasks,
    /// What the user does with the mouse.
    pub hand: crate::input::Hand,
    /// What the user does with fingers.
    pub fingers: crate::touch::Fingers,
    /// What is known of service workers.
    pub services: crate::service::container::Services,
    /// What the user is asked about accounts.
    pub dialog: RefCell<Option<crate::identity::Dialog>>,
}

unsafe impl Trace for Roots {
    fn trace(&self, marker: &mut Marker) {
        self.globals.borrow().trace(marker);
        self.tops.borrow().trace(marker);
        for list in &*self.reactions.borrow() {
            list.trace(marker);
        }
        self.late_reactions.borrow().trace(marker);
        self.faces.borrow().trace(marker);
        for (class, registry) in &*self.constructing.borrow() {
            class.trace(marker);
            registry.trace(marker);
        }
        self.observers.borrow().trace(marker);
        self.drawings.borrow().trace(marker);
        self.lookers.trace(marker);
        self.glides.trace(marker);
        self.slots.borrow().trace(marker);
        self.ranges.trace(marker);
        self.iterators.trace(marker);
        for waiting in self.fetches.borrow().values() {
            waiting.held.trace(marker);
            for (held, _) in &waiting.others {
                held.trace(marker);
            }
        }
        for flow in self.flows.borrow().values() {
            flow.held.trace(marker);
        }
        for socket in self.sockets.borrow().values() {
            socket.trace(marker);
        }
        for database in self.databases.borrow().values() {
            database.trace(marker);
        }
        self.new_transactions.borrow().trace(marker);
        if let Some(dialog) = &*self.dialog.borrow() {
            dialog.trace(marker);
        }
        self.sources.borrow().trace(marker);
        for module in self.modules.borrow().values() {
            module.trace(marker);
        }
        for error in self.broken_modules.borrow().values() {
            error.trace(marker);
        }
        self.others.borrow().trace(marker);
        for worker in self.workers.borrow().values() {
            worker.trace(marker);
        }
        self.players.trace(marker);
        self.inset.trace(marker);
        for sound in self.sounds.borrow().values() {
            sound.trace(marker);
        }
        for codec in self.codecs.borrow().values() {
            codec.trace(marker);
        }
        for port in self.ports.borrow().values() {
            port.trace(marker);
        }
        self.tasks.trace(marker);
        self.hand.trace(marker);
        self.fingers.trace(marker);
        self.services.trace(marker);
    }
}

/// The engine with all that windows share.
pub struct Web {
    /// The engine.
    vm: Vm,
    /// What is kept alive.
    pub roots: Gc<Roots>,
    /// The program that shows the page.
    pub client: Rc<dyn Client>,
    /// How many programs of the page run inside each other.
    depth: Cell<u32>,
    /// Whether microtasks run.
    is_flushing: Cell<bool>,
    /// Whether a program uses the browser instead of a user.
    pub is_controlled: Cell<bool>,
    /// Whether pages are to believe that they are looked at.
    pub is_watched: Cell<bool>,
    /// Whether observers are to be told about mutations.
    pub notifies: Cell<bool>,
    /// Whether nobody will see the page, so that style sheets need not move
    /// anything and fonts do not matter.
    pub is_unseen: Cell<bool>,
    /// Whether nothing is skipped for being far from the view, as more than that
    /// is drawn.
    pub shows_all: crate::info::Noted<bool>,
    /// The fonts that were read and are in use, by the hash of their files.
    pub read_fonts: RefCell<dom::FastMap<Vec<u8>, std::sync::Weak<font::Face>>>,
    /// Whether programs want to be told about animations of style sheets.
    pub hears_motion: Cell<bool>,
    /// Whether there was a shadow root.
    pub has_shadows: Cell<bool>,
    /// Whether there was a place for copies of the chosen option of a list.
    pub has_chosen_copies: Cell<bool>,
    /// Whether the parser gave a form a control that is not inside of it.
    pub has_parsed_owners: Cell<bool>,
    /// The number of the next listener.
    pub next_number: Cell<u32>,
    /// The number of the next request.
    pub next_ticket: Cell<u32>,
    /// The repeating timer that runs, or 0 once it was stopped.
    pub running_timer: Cell<u32>,
    /// Selectors that were read before.
    pub known_selectors: RefCell<FastMap<String, Rc<SelectorList>>>,
    /// What it shares with its workers.
    pub shared: Arc<Shared>,
    /// Where other threads leave notes.
    pub mailbox: Arc<Mailbox>,
    /// The number of the last port or channel.
    pub next_port: Cell<u32>,
    /// Whether the page is being told about an error.
    pub is_reporting: Cell<bool>,
    /// How many programs of the page failed.
    pub failures: Cell<u32>,
    /// The import maps by the address of their window.
    pub import_maps: RefCell<Vec<(usize, ImportMap)>>,
    /// Whether there will be another picture.
    pub is_frame_due: Cell<bool>,
    /// Whether there is a network as far as programs know.
    pub is_online: Cell<bool>,
    /// How fast programs are told the network is.
    pub speed: Cell<crate::hints::Speed>,
    /// When the engine was made.
    pub started: Instant,
    /// Whether requests go past service workers.
    pub bypasses_workers: Cell<bool>,
    /// What pages are shown on.
    pub device: Cell<css::media::Device>,
    /// Whether a `style` attribute is written from its declarations.
    pub is_writing_style: Cell<bool>,
    /// Whether a tool told the page to ignore its content security policies.
    pub bypasses_csp: Cell<bool>,
    /// How many programs of tools run, which may evaluate texts.
    pub inspecting: Cell<u32>,
    /// The number of the task that runs.
    pub turn: Cell<u64>,
    /// What was copied, as texts by type.
    pub clipboard: RefCell<Vec<(String, String)>>,
    /// Where the device is said to be.
    pub spot: Cell<Option<crate::grants::Spot>>,
    /// The authenticators a tool pretends to have.
    pub authenticators: RefCell<Vec<crate::passkeys::Authenticator>>,
    /// Is told what happens.
    pub watcher: RefCell<Option<Rc<dyn Watcher>>>,
    /// The pictures that move.
    pub plays: crate::play::Plays,
    /// What instances of WebAssembly share, once there are any.
    pub instances: crate::wasm::Place,
}

impl Deref for Web {
    type Target = Vm;

    fn deref(&self) -> &Vm {
        &self.vm
    }
}

impl Web {
    /// Makes an engine without windows.
    pub fn new(client: Rc<dyn Client>) -> Rc<Web> {
        let mailbox = Arc::<Mailbox>::default();
        mailbox.set_waker(client.waker());
        Web::with(client, mailbox, Arc::default())
    }

    /// Makes an engine with a mailbox that shares something with others.
    pub fn with(client: Rc<dyn Client>, mailbox: Arc<Mailbox>, shared: Arc<Shared>) -> Rc<Web> {
        let vm = Vm::new();
        let roots = vm.heap.alloc(Roots::default());
        vm.heap.add_root(move |marker| marker.mark(roots));
        vm.can_block.set(false);
        let web = Rc::new(Web {
            vm,
            roots,
            client,
            depth: Cell::new(0),
            is_flushing: Cell::new(false),
            is_controlled: Cell::new(false),
            is_watched: Cell::new(false),
            notifies: Cell::new(false),
            is_unseen: Cell::new(false),
            shows_all: crate::info::Noted::new(false),
            read_fonts: RefCell::default(),
            hears_motion: Cell::new(false),
            has_shadows: Cell::new(false),
            has_chosen_copies: Cell::new(false),
            has_parsed_owners: Cell::new(false),
            next_number: Cell::new(1),
            next_ticket: Cell::new(1),
            running_timer: Cell::new(0),
            known_selectors: RefCell::default(),
            shared,
            mailbox,
            next_port: Cell::new(0),
            is_reporting: Cell::new(false),
            failures: Cell::new(0),
            import_maps: RefCell::default(),
            is_frame_due: Cell::new(false),
            is_online: Cell::new(true),
            speed: Cell::default(),
            started: clock::now(),
            device: Cell::default(),
            bypasses_workers: Cell::new(false),
            is_writing_style: Cell::new(false),
            bypasses_csp: Cell::new(false),
            inspecting: Cell::new(0),
            turn: Cell::new(1),
            clipboard: RefCell::default(),
            spot: Cell::default(),
            authenticators: RefCell::default(),
            watcher: RefCell::default(),
            plays: crate::play::Plays::default(),
            instances: crate::wasm::Place::new(),
        });
        let this: *const Web = &*web;
        web.extra.set(this.cast());
        web.hooks.set(Some(&HOOKS));
        *web.host.borrow_mut() = Some(Rc::new(Modules));
        web
    }

    /// Returns what an engine belongs to.
    #[inline]
    pub fn of(vm: &Vm) -> &Web {
        unsafe { &*vm.extra.get().cast::<Web>() }
    }

    /// Makes a realm with a global object, which has what only windows or only
    /// workers have.
    pub fn new_scope(
        &self,
        interface: Interface,
        window: Option<Window>,
        worker: Option<crate::worker::Scope>,
    ) -> Obj {
        let exposure = match interface.name() {
            "Window" => 1,
            "SharedWorkerGlobalScope" => 4,
            "ServiceWorkerGlobalScope" => 8,
            _ => 2,
        };
        let before = self.state.realm.get();
        let realm = self.new_realm_with(|shape| {
            let platform = crate::object::Platform {
                head: crate::object::Head::new(interface),
                data: Scope {
                    interface,
                    exposure,
                    is_secure: Cell::new(true),
                    is_isolated: Cell::new(false),
                    embedding: Cell::new(None),
                    classes: Classes::default(),
                    realm: Cell::new(None),
                    started: Cell::new(clock::now()),
                    origin_time: Cell::new(date_of(clock::date())),
                    window,
                    worker,
                    origin: RefCell::default(),
                    document: Cell::new(None),
                    visitor: Cell::new(0),
                    nesting: Cell::new(0),
                    strangers: RefCell::default(),
                    blob_urls: RefCell::default(),
                    callbacks: crate::frame::Callbacks::default(),
                    timeline: crate::timing::Timeline::default(),
                    queries: RefCell::default(),
                    book: Rc::default(),
                    counters: crate::console::Counters::default(),
                    trusted: crate::trusted::State::default(),
                },
            };
            js::object::Object::with(self, Kind::Host, shape, platform)
        });
        let global = realm.global;
        self.roots.globals.borrow_mut().push(global);
        let scope = self.scope_of(global).expect("just made");
        scope.begin_at(scope.started.get());
        scope.realm.set(Some(realm));
        self.state.realm.set(Some(realm));
        let proto = self.proto_in(scope, interface);
        global.set_proto(self, Some(proto));
        global.set_lazy(true);
        self.state.realm.set(before.or(Some(realm)));
        global
    }

    /// Keeps a cell alive until [`Web::release`].
    pub fn keep(&self, cell: AnyGc) {
        self.roots.others.borrow_mut().push(cell);
    }

    /// Does not keep a cell alive anymore.
    pub fn release(&self, cell: AnyGc) {
        let mut others = self.roots.others.borrow_mut();
        if let Some(at) = others.iter().position(|own| *own == cell) {
            others.swap_remove(at);
        }
    }

    /// Returns a number that was not used before.
    pub fn next_number(&self) -> u32 {
        let number = self.next_number.get();
        self.next_number.set(number + 1);
        number
    }

    /// Returns the data of a global object.
    #[inline]
    pub fn scope_of(&self, global: Obj) -> Option<&Scope> {
        let scope = match data::<Scope>(&global) {
            Some(scope) => scope,
            None => data::<Scope>(&data::<Twin>(&global)?.main)?,
        };
        let scope: *const Scope = scope;
        Some(unsafe { &*scope })
    }

    /// Returns the data of the current global object.
    ///
    /// # Panics
    ///
    /// Panics if the current realm is none of the web.
    #[inline]
    pub fn scope(&self) -> &Scope {
        self.scope_of(self.realm().global)
            .expect("the realm belongs to a window or worker")
    }

    /// Returns the fonts of the current global object.
    pub fn book(&self) -> Rc<layout::Book> {
        self.scope().book.clone()
    }

    /// Returns what the document of a global object demands of what it embeds.
    pub fn embedding_of(&self, global: Obj) -> crate::isolation::Embedding {
        let up = |at: &Obj| self.parent_of(*at);
        let mut around = std::iter::successors(Some(global), up);
        let said = around.find_map(|at| self.scope_of(at)?.embedding.get());
        said.unwrap_or_default()
    }

    /// Reports whether the current program can share memory with others.
    pub fn is_isolated(&self) -> bool {
        self.scope().is_isolated.get()
    }

    /// Reports whether a global object is not to have a name, as one without
    /// memory to share has no `SharedArrayBuffer`.
    pub fn is_withheld(&self, global: Obj, key: Key) -> bool {
        key == self.key("SharedArrayBuffer")
            && self
                .scope_of(global)
                .is_some_and(|scope| !scope.is_isolated.get())
    }

    /// Takes `SharedArrayBuffer` from a new global object whose program cannot
    /// share memory with others, as other browsers do, if it has one already.
    pub fn hide_shared_memory(&self, global: Obj, is_isolated: bool) {
        let key = self.key("SharedArrayBuffer");
        if !is_isolated && global.find(key).is_some() {
            global.remove(self, key);
        }
    }

    /// Runs a program of the page in a realm and what is to be done after it.
    /// What it throws is reported.
    pub fn enter<R>(&self, realm: Gc<Realm>, body: impl FnOnce() -> Result<R>) -> Option<R> {
        self.depth.set(self.depth.get() + 1);
        let result = self.in_realm(realm, || {
            let result = body();
            if result.is_err() {
                let error = self.take_exception();
                self.failures.set(self.failures.get().wrapping_add(1));
                crate::error::report(self, error);
            }
            result.ok()
        });
        self.depth.set(self.depth.get() - 1);
        self.checkpoint();
        result
    }

    /// Does something with an object in a task and in the realm of a window or
    /// worker, unless that is gone by then.
    pub fn queue_in(&self, global: Obj, object: Obj, work: impl FnOnce(&Web, Obj) + 'static) {
        self.queue_task(vec![global.erase(), object.erase()], move |web, held| {
            let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            if let Some(scope) = web.scope_of(global).filter(|_| !web.is_gone(global)) {
                web.in_realm(scope.realm(), || work(web, object));
            }
        });
    }

    /// Runs a function during which no microtasks run.
    pub fn nested<R>(&self, body: impl FnOnce() -> R) -> R {
        self.depth.set(self.depth.get() + 1);
        let result = body();
        self.depth.set(self.depth.get() - 1);
        result
    }

    /// Calls a function of the page. What it throws is reported.
    pub fn invoke(&self, function: Value, this: Value, list: &[Value]) -> Option<Value> {
        let realm = function
            .as_object()
            .and_then(|object| self.realm_of(object).ok())
            .unwrap_or_else(|| self.realm());
        self.enter(realm, || self.call(function, this, list))
    }

    /// Calls a function of the page that is one by itself or has a method with
    /// a name.
    ///
    /// # Errors
    ///
    /// Fails when it does or there is no such method.
    pub fn call_object(
        &self,
        callback: Value,
        method: &str,
        this: Value,
        list: &[Value],
    ) -> Result {
        let object = self.to_object(callback)?;
        if object.is_callable() {
            return self.call(callback, this, list);
        }
        let function = self.get(object, self.key(method))?;
        if !function
            .as_object()
            .is_some_and(|object| object.is_callable())
        {
            let message = format!("The object has no method {method}");
            return Err(self.fail(js::vm::ErrorKind::Type, &message));
        }
        self.call(function, callback, list)
    }

    /// Reports whether no program of the page runs.
    pub fn is_idle(&self) -> bool {
        self.depth.get() == 0
    }

    /// Runs microtasks if no program runs.
    pub fn checkpoint(&self) {
        if self.depth.get() != 0 || self.is_flushing.replace(true) {
            return;
        }
        self.depth.set(1);
        let realm = self.state.realm.get();
        loop {
            self.run_jobs();
            let errors = self.state.errors.take();
            if errors.is_empty() && self.state.jobs.borrow().is_empty() {
                break;
            }
            for error in errors {
                crate::error::report(self, error);
            }
        }
        self.state.realm.set(realm);
        self.depth.set(0);
        self.is_flushing.set(false);
        self.state.kept.borrow_mut().clear();
        crate::database::transaction::settle_new(self);
        crate::error::report_rejections(self);
    }

    /// Runs a function of the engine in a microtask.
    pub fn queue_microtask(&self, function: js::vm::NativeFn, captures: Vec<Value>) {
        let function = self.new_native(self.key(""), 0, function, captures);
        self.queue_job(js::Job::Call(function.into()));
    }

    /// Returns milliseconds since the current global was made.
    pub fn now(&self) -> f64 {
        self.scope().now()
    }

    /// Returns a string of the page as text.
    pub fn string(&self, value: Value) -> String {
        value
            .as_string()
            .map(|text| text.to_string())
            .unwrap_or_default()
    }

    /// Returns text as a value, or `null` if there is none.
    pub fn optional(&self, text: Option<&str>) -> Value {
        text.map_or(Value::NULL, |text| self.text(text))
    }

    /// Throws an exception of the platform.
    pub fn fail_dom(&self, name: &str, message: &str) -> Thrown {
        self.fail_with(crate::error::new_exception(self, name, message), None)
    }

    /// Returns the current document.
    pub fn document(&self) -> NodeRef {
        self.scope().document()
    }

    /// Returns the global object of a document, if it is shown.
    pub fn global_for(&self, document: NodeRef) -> Option<Obj> {
        crate::document::info(document)?.global.get()
    }

    /// Returns the realm objects for a node belong to.
    pub fn realm_for(&self, node: NodeRef) -> Gc<Realm> {
        self.global_for(node.owner())
            .and_then(|global| self.scope_of(global))
            .map_or_else(|| self.realm(), Scope::realm)
    }

    /// Returns the node an object stands for.
    #[inline]
    pub fn node(&self, object: Obj) -> NodeRef {
        data::<NodeData>(&object)
            .expect("the object stands for a node")
            .0
    }

    /// Returns the node a value stands for, if it does.
    pub fn as_node(&self, value: Value) -> Option<NodeRef> {
        let object = value.as_object()?;
        data::<NodeData>(&object).map(|data| data.0)
    }

    /// Returns the object that stands for a node.
    pub fn wrapper(&self, node: NodeRef) -> Obj {
        if let Some(wrapper) = node.wrapper.get() {
            return unsafe { Gc::from_ptr(wrapper.as_ptr().cast()) };
        }
        let interface = crate::node::interface_of(node);
        let realm = self.realm_for(node);
        let scope = self.scope_of(realm.global).unwrap_or_else(|| self.scope());
        let proto = self.proto_in(scope, interface);
        self.wrap_with(node, interface, proto)
    }

    /// Makes the object that stands for a node.
    pub fn wrap_with(&self, node: NodeRef, interface: Interface, proto: Obj) -> Obj {
        let rules = match node.kind() {
            dom::Kind::Document => Some(&crate::document::RULES),
            _ if node.is_html(dom::name::select) => Some(&crate::select::SELECT),
            _ if node.is_html(dom::name::form) => Some(&crate::form::RULES),
            _ => None,
        };
        let kind = if rules.is_some() {
            Kind::Host
        } else {
            Kind::Platform
        };
        let wrapper = self.new_platform_of(kind, proto, interface, NodeData(node));
        if let Some(head) = crate::object::head(&wrapper) {
            head.rules.set(rules);
        }
        node.wrapper.set(Some(wrapper.erase()));
        if node.kind() == dom::Kind::Document {
            self.add_unforgeable(wrapper, interface);
        }
        wrapper
    }

    /// Returns the object that stands for a node as a value.
    #[inline]
    pub fn wrap(&self, node: NodeRef) -> Value {
        self.wrapper(node).into()
    }

    /// Returns the object that stands for a node, or `null` if there is none.
    #[inline]
    pub fn wrap_or_null(&self, node: Option<NodeRef>) -> Value {
        node.map_or(Value::NULL, |node| self.wrap(node))
    }

    /// Returns a string as a key.
    pub fn key_of(&self, text: JsStr) -> js::symbol::Key {
        self.atoms.key(&self.heap, text)
    }

    /// Returns text of any kind as a key.
    pub fn key_from(&self, text: &str) -> js::symbol::Key {
        self.key_of(js::string::Str::from_text(&self.heap, text))
    }

    /// Reports whether an object is a window.
    pub fn is_window(&self, object: Obj) -> bool {
        is_a(object, WINDOW)
    }
}

/// The data of an object that stands for a node.
pub struct NodeData(pub NodeRef);

unsafe impl Trace for NodeData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}
