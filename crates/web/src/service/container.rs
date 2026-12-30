//! What pages and workers see of service workers.

use super::registry::{Job, News, Seen, Sender, Shown, State, Version, What, open, tell};
use crate::bind::{Class, both, call};
use crate::clone::{Message, given_in};
use crate::error::new_exception;
use crate::event;
use crate::idl::Interface;
use crate::object::data;
use crate::port;
use crate::web::Web;
use gc::{AnyGc, List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use url::Url;

/// What an engine knows of service workers.
#[derive(Default)]
pub struct Services {
    /// The objects that stand for registrations and workers.
    objects: RefCell<Vec<Obj>>,
    /// Promises that wait for something, with their number and global object.
    waits: RefCell<Vec<(u32, Obj, Obj)>>,
    /// The registrations as programs see them now.
    shown: RefCell<Vec<Shown>>,
    /// How far workers are as programs see them now.
    states: RefCell<Vec<(u32, State)>>,
}

unsafe impl Trace for Services {
    fn trace(&self, marker: &mut Marker) {
        self.objects.borrow().trace(marker);
        for (_, promise, global) in &*self.waits.borrow() {
            promise.trace(marker);
            global.trace(marker);
        }
    }
}

impl Services {
    /// Notes how far a worker is. Returns whether that is new.
    fn note_state(&self, id: u32, state: State) -> bool {
        let mut states = self.states.borrow_mut();
        match states.iter_mut().find(|(known, _)| *known == id) {
            Some((_, old)) if *old >= state => false,
            Some((_, old)) => {
                *old = state;
                true
            }
            None => {
                states.push((id, state));
                true
            }
        }
    }

    /// Notes what a registration is like now, unless something newer is known.
    pub fn note(&self, shown: &Shown) {
        let mut all = self.shown.borrow_mut();
        match all.iter_mut().find(|own| own.id == shown.id) {
            Some(own) if own.stamp >= shown.stamp => return,
            Some(own) => own.clone_from(shown),
            None => all.push(shown.clone()),
        }
        drop(all);
        for (version, state) in shown.slots.iter().flatten() {
            self.note_state(version.id, *state);
        }
    }

    /// Returns a registration as programs see it now.
    fn shown(&self, id: u32) -> Option<Shown> {
        let all = self.shown.borrow();
        all.iter().find(|own| own.id == id).cloned()
    }

    /// Returns how far a worker is as programs see it now.
    fn state(&self, version: &Version) -> State {
        let states = self.states.borrow();
        let found = states.iter().find(|(known, _)| *known == version.id);
        found.map_or_else(|| version.state(), |(_, state)| *state)
    }
}

/// The data of a `ServiceWorker`.
struct WorkerData {
    /// The worker.
    version: Arc<Version>,
    /// The global object it was made in.
    global: Obj,
}

unsafe impl Trace for WorkerData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// The data of a `ServiceWorkerRegistration`.
struct RegistrationData {
    /// Its number.
    id: u32,
    /// The global object it was made in.
    global: Obj,
}

unsafe impl Trace for RegistrationData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// The data of a `ServiceWorkerContainer`.
struct ContainerData {
    /// The global object it belongs to.
    global: Obj,
    /// Whether messages are handed over.
    is_started: Cell<bool>,
    /// Messages that wait.
    queue: RefCell<VecDeque<(Message, Arc<Version>)>>,
    /// The promise for a registration that serves.
    ready: Cell<Option<Obj>>,
}

unsafe impl Trace for ContainerData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.ready.trace(marker);
    }
}

/// The data of a `NavigationPreloadManager`: the number of its registration.
struct PreloadData(u32);

unsafe impl Trace for PreloadData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the data of a registration.
fn registration(object: &Obj) -> &RegistrationData {
    data::<RegistrationData>(object).expect("the object is a registration")
}

/// Returns the data of a worker.
fn worker(object: &Obj) -> &WorkerData {
    data::<WorkerData>(object).expect("the object is a worker")
}

/// Returns the data of a container.
fn container(object: &Obj) -> &ContainerData {
    data::<ContainerData>(object).expect("the object is a container")
}

/// Returns the object that stands for a worker in the current realm.
pub fn worker_object(web: &Web, version: &Arc<Version>) -> Obj {
    let global = web.scope().global();
    let found = web
        .roots
        .services
        .objects
        .borrow()
        .iter()
        .copied()
        .find(|object| {
            data::<WorkerData>(object)
                .is_some_and(|own| own.global == global && own.version.id == version.id)
        });
    found.unwrap_or_else(|| {
        let made = WorkerData {
            version: Arc::clone(version),
            global,
        };
        let object = web.new_platform(Interface::named("ServiceWorker"), made);
        web.roots.services.objects.borrow_mut().push(object);
        object
    })
}

/// Returns the object that stands for a registration in the current realm.
pub fn registration_object(web: &Web, id: u32) -> Obj {
    let global = web.scope().global();
    let found = web
        .roots
        .services
        .objects
        .borrow()
        .iter()
        .copied()
        .find(|object| {
            data::<RegistrationData>(object).is_some_and(|own| own.global == global && own.id == id)
        });
    found.unwrap_or_else(|| {
        let interface = Interface::named("ServiceWorkerRegistration");
        let object = web.new_platform(interface, RegistrationData { id, global });
        web.roots.services.objects.borrow_mut().push(object);
        object
    })
}

/// Returns the container of a global object.
fn container_of(web: &Web, global: Obj) -> Obj {
    let made = web.kept(global, "serviceWorker", || {
        let made = ContainerData {
            global,
            is_started: Cell::new(false),
            queue: RefCell::default(),
            ready: Cell::new(None),
        };
        Ok(web.new_platform(Interface::named("ServiceWorkerContainer"), made))
    });
    let made = made.ok().and_then(|made| made.as_object());
    made.expect("globals keep values")
}

/// Makes a promise somebody is told the result for. Returns its number too.
pub fn wait(web: &Web) -> (u32, Obj) {
    let ticket = web.next_number();
    let promise = web.new_promise();
    let global = web.scope().global();
    let mut waits = web.roots.services.waits.borrow_mut();
    waits.push((ticket, promise, global));
    (ticket, promise)
}

/// Settles a promise that waits, in a task of its global object.
pub fn settle(web: &Web, ticket: u32, work: impl FnOnce(&Web, Obj) + 'static) {
    let found = {
        let mut waits = web.roots.services.waits.borrow_mut();
        let place = waits.iter().position(|(known, ..)| *known == ticket);
        place.map(|at| waits.swap_remove(at))
    };
    if let Some((_, promise, global)) = found {
        later(web, global, promise, move |web, promise| {
            work(web, promise);
            web.checkpoint();
        });
    }
}

/// Runs a function with an object in a task of a global object.
fn later(web: &Web, global: Obj, object: Obj, work: impl FnOnce(&Web, Obj) + 'static) {
    web.queue_task(vec![global.erase(), object.erase()], move |web, held| {
        let (global, object) = (object_of(held[0]), object_of(held[1]));
        if !web.is_gone(global) {
            web.in_realm(web.realm_of_window(global), || work(web, object));
        }
    });
}

/// Returns the object a cell is.
fn object_of(cell: AnyGc) -> Obj {
    unsafe { gc::Gc::from_ptr(cell.as_ptr().cast()) }
}

/// Does something with all objects of service workers that fit.
fn each(web: &Web, fits: impl Fn(&Obj) -> bool, work: impl Fn(Obj)) {
    let found: Vec<Obj> = {
        let objects = web.roots.services.objects.borrow();
        objects.iter().copied().filter(|own| fits(own)).collect()
    };
    for object in List::from_vec(&web.heap, found).iter() {
        work(*object);
    }
}

/// Tells the objects that stand for something about a plain event.
fn fire(web: &Web, object: Obj, global: Obj, kind: &str) {
    if !web.is_gone(global) {
        web.in_realm(web.realm_of_window(global), || {
            event::fire(web, object, kind, 0);
        });
    }
}

/// Follows news about service workers that every engine gets.
pub fn follow(web: &Web, news: News) {
    match news {
        News::Slots(shown) => {
            web.queue_task(Vec::new(), move |web, _| {
                web.roots.services.note(&shown);
                look_for_ready(web);
            });
        }
        News::Found(id) => web.queue_task(Vec::new(), move |web, _| {
            let is_it = |own: &Obj| data::<RegistrationData>(own).is_some_and(|own| own.id == id);
            each(web, is_it, |own| {
                fire(web, own, registration(&own).global, "updatefound");
            });
        }),
        News::State(id, state) => web.queue_task(Vec::new(), move |web, _| {
            if web.roots.services.note_state(id, state) {
                let is_it =
                    |own: &Obj| data::<WorkerData>(own).is_some_and(|own| own.version.id == id);
                each(web, is_it, |own| {
                    fire(web, own, worker(&own).global, "statechange");
                });
            }
        }),
        News::Control(number, _) => {
            if let Some(global) = web.global_of_visitor(number) {
                later(web, global, global, |web, global| {
                    let own = container_of(web, global);
                    event::fire(web, own, "controllerchange", 0);
                });
            }
        }
        News::Registered(ticket, shown) => settle(web, ticket, move |web, promise| {
            web.roots.services.note(&shown);
            web.resolve_promise(promise, registration_object(web, shown.id).into());
        }),
        News::Listed(ticket, all) => settle(web, ticket, move |web, promise| {
            let list = web.new_array(&[]);
            for shown in &all {
                web.roots.services.note(shown);
                web.push(list, registration_object(web, shown.id).into());
            }
            web.freeze(list);
            web.resolve_promise(promise, list.into());
        }),
        News::Done(ticket, result) => settle(web, ticket, move |web, promise| {
            let value = result.map_or(Value::UNDEFINED, Value::from);
            web.resolve_promise(promise, value);
        }),
        News::Refused(ticket, name, message) => settle(web, ticket, move |web, promise| {
            let error = match name {
                "TypeError" => web.type_error(&message),
                _ => new_exception(web, name, &message).into(),
            };
            web.reject_promise(promise, error);
        }),
        News::Message(number, message, from) => {
            if let Some(global) = web.global_of_visitor(number) {
                later(web, global, global, move |web, global| {
                    let object = container_of(web, global);
                    let own = container(&object);
                    own.queue.borrow_mut().push_back((message, from));
                    if own.is_started.get() || is_read(web, global) {
                        flush(web, object);
                    }
                });
            }
        }
        News::Answer(ticket, answer) => web.answered(ticket, answer),
        News::Piece(ticket, piece) => web.served_piece(ticket, piece),
        News::Navigate(number, url, reply) => match web.global_of_visitor(number) {
            Some(global) => web.go_for(global, url, reply),
            None => {
                let message = "The client is gone.".to_owned();
                tell(&reply.0, News::Went(reply.1, Err(message)));
            }
        },
        News::Went(ticket, result) => settle(web, ticket, move |web, promise| match result {
            Ok(seen) => {
                let seen = seen.map_or(Value::NULL, |seen| {
                    super::scope::client_object(web, seen).into()
                });
                web.resolve_promise(promise, seen);
            }
            Err(message) => web.reject_promise(promise, web.type_error(&message)),
        }),
        news => super::scope::follow(web, news),
    }
}

/// Reports whether the document of a global object was read.
fn is_read(web: &Web, global: Obj) -> bool {
    let scope = web.scope_of(global).expect("the object is a global");
    let info = crate::document::info(scope.document());
    let read = crate::document::Moment::ReadEnd as usize;
    scope.window.is_none() || info.is_some_and(|info| info.moments.get()[read] > 0.0)
}

/// Hands over the messages that wait.
fn flush(web: &Web, object: Obj) {
    let own = container(&object);
    loop {
        let next = own.queue.borrow_mut().pop_front();
        let Some((message, from)) = next else { return };
        let origin = web.origin_of(own.global);
        let source = worker_object(web, &from).into();
        port::hand_over(web, object, &message, &origin, source);
    }
}

/// Hands over messages to a document that was read.
pub fn document_read(web: &Web, global: Obj) {
    let kept = crate::object::head(&global).and_then(|head| head.kept("serviceWorker"));
    if let Some(object) = kept.and_then(|kept| kept.as_object()) {
        web.in_realm(web.realm_of_window(global), || flush(web, object));
    }
}

/// Settles the promises for registrations that serve, where there is one.
fn look_for_ready(web: &Web) {
    let globals = web.roots.globals.borrow().clone();
    for global in List::from_vec(&web.heap, globals).iter() {
        let kept = crate::object::head(global).and_then(|head| head.kept("serviceWorker"));
        let Some(object) = kept.and_then(|kept| kept.as_object()) else {
            continue;
        };
        let Some(promise) = container(&object).ready.get() else {
            continue;
        };
        if is_pending(promise) {
            web.in_realm(web.realm_of_window(*global), || {
                check_ready(web, *global, promise);
                web.checkpoint();
            });
        }
    }
}

/// Reports whether a promise is not settled.
fn is_pending(promise: Obj) -> bool {
    let own = promise.data::<js::PromiseData>();
    own.is_some_and(|own| own.state() == js::PromiseState::Pending)
}

/// Settles the promise for a registration that serves if there is one.
fn check_ready(web: &Web, global: Obj, promise: Obj) {
    let key = web.storage_key(global);
    let url = web.creation_url(global);
    adopt(web, &key);
    let shown = {
        let mut registry = open(&web.shared.services);
        let id = registry.find(&key, &url).map(|own| own.id);
        id.and_then(|id| registry.show(id))
    };
    let known = shown.filter(|shown| shown.slots[2].is_some());
    let own = known.and_then(|shown| {
        let own = web.roots.services.shown(shown.id);
        own.filter(|own| own.slots[2].is_some()).or(Some(shown))
    });
    if let Some(shown) = own {
        web.roots.services.note(&shown);
        web.resolve_promise(promise, registration_object(web, shown.id).into());
    }
}

/// Reads an address for a registration and checks that it can be one.
fn read_url(web: &Web, text: &str, base: &Url, what: &str) -> Result<Url> {
    let fail = |message: String| Err(web.fail(ErrorKind::Type, &message));
    let Some(url) = Url::parse(text, Some(base)) else {
        return fail(format!(
            "Failed to register a ServiceWorker: The {what} '{text}' is not a valid URL."
        ));
    };
    if !["http", "https"].contains(&url.scheme()) {
        return fail(format!(
            "Failed to register a ServiceWorker: The URL protocol of the {what} ('{url}') is not supported."
        ));
    }
    let path = url.path().to_ascii_lowercase();
    if path.contains("%2f") || path.contains("%5c") {
        return fail(format!(
            "Failed to register a ServiceWorker: The provided {what} ('{url}') includes a disallowed escape character."
        ));
    }
    Ok(url.without_fragment())
}

/// Fails unless an address is of the origin of the current program.
fn check_origin(web: &Web, url: &Url, what: &str) -> Result<()> {
    let own = web.origin_of(web.realm().global);
    if url.origin() == own {
        return Ok(());
    }
    let message = format!(
        "Failed to register a ServiceWorker: The origin of the provided {what} ('{}') does not match the current origin ('{own}').",
        url.origin()
    );
    Err(web.fail_dom("SecurityError", &message))
}

/// Adds a job and begins it if nothing else is done for its scope.
fn add_job(web: &Web, scope: Url, what: What) -> Obj {
    let (ticket, promise) = wait(web);
    let key = web.storage_key(web.realm().global);
    let reply = (Arc::clone(&web.mailbox), ticket);
    web.shared.use_services();
    web.note_focus();
    adopt(web, &key);
    let job = Job::new(key.clone(), scope.clone(), what, reply);
    let is_first = open(&web.shared.services).add_job(job);
    if is_first {
        run_jobs(web, &key, &scope);
    }
    promise
}

/// Notes the service workers of an owner that serve in other processes.
pub fn adopt(web: &Web, key: &str) {
    for kept in web.shared.take_services(key) {
        open(&web.shared.services).adopt(kept);
    }
}

/// Starts a service worker if only another process did.
pub fn awake(web: &Web, version: &Arc<Version>) {
    if version.is_idle.swap(false, Ordering::AcqRel) {
        let shown = open(&web.shared.services).show(version.registration);
        if let Some(shown) = shown {
            crate::worker::spawn_service(web, Arc::clone(version), shown);
        }
    }
}

/// Goes on with the jobs of a scope.
pub fn run_jobs(web: &Web, key: &str, scope: &Url) {
    let (version, shown) = {
        let mut registry = open(&web.shared.services);
        let Some(version) = registry.run_jobs(key, scope) else {
            return;
        };
        let shown = registry.show(version.registration);
        (version, shown)
    };
    if let Some(shown) = shown {
        crate::worker::spawn_service(web, version, shown);
    }
}

/// Registers a service worker.
fn register(web: &Web, _: Obj, args: &[Value]) -> Result {
    let sink = "ServiceWorkerContainer register";
    let given = web.compliant(args[0], crate::trusted::Trust::ScriptUrl, sink)?;
    let text = web.string(given);
    let base = web.base_url(web.document());
    let url = read_url(web, &text, &base, "scriptURL")?;
    let scope = match web.string_field(args[1], "scope") {
        Some(scope) => read_url(web, &scope, &base, "scope")?,
        None => read_url(web, "./", &url, "scope")?,
    };
    check_origin(web, &url, "scriptURL")?;
    check_origin(web, &scope, "scope")?;
    let is_module = web.string_field(args[1], "type").as_deref() == Some("module");
    let via = web.string_field(args[1], "updateViaCache");
    let via = via.unwrap_or_else(|| "imports".to_owned());
    Ok(add_job(web, scope, What::Register(url, is_module, via)).into())
}

/// Returns the registration for an address, once programs were told all that
/// happened before.
fn get_registration(web: &Web, _: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    let Some(url) = web.resolve_plain_url(web.document(), &text) else {
        let message = format!("'{text}' is not a valid URL.");
        return Err(web.fail(ErrorKind::Type, &message));
    };
    check_origin(web, &url, "documentURL")?;
    let (ticket, promise) = wait(web);
    let key = web.storage_key(web.realm().global);
    adopt(web, &key);
    let mut registry = open(&web.shared.services);
    let id = registry.find(&key, &url).map(|own| own.id);
    let news = match id.and_then(|id| registry.show(id)) {
        Some(shown) => News::Registered(ticket, shown),
        None => News::Done(ticket, None),
    };
    tell(&web.mailbox, news);
    Ok(promise.into())
}

/// Returns all registrations of the origin.
fn get_registrations(web: &Web, _: Obj, _: &[Value]) -> Result {
    let (ticket, promise) = wait(web);
    let key = web.storage_key(web.realm().global);
    adopt(web, &key);
    let mut registry = open(&web.shared.services);
    let all = registry.show_all(&key);
    tell(&web.mailbox, News::Listed(ticket, all));
    Ok(promise.into())
}

/// Returns a worker of a registration as programs see it now, or `null`.
fn slot(web: &Web, this: Obj, at: usize) -> Value {
    let shown = web.roots.services.shown(registration(&this).id);
    let found = shown.and_then(|shown| shown.slots[at].clone());
    found.map_or(Value::NULL, |(version, _)| {
        worker_object(web, &version).into()
    })
}

/// Looks for a new script.
fn update(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = registration(&this);
    let scope = web.scope();
    let is_new = scope.worker.as_ref().and_then(|own| own.service.as_ref());
    if is_new.is_some_and(|own| own.version.state() <= State::Installing) {
        let message =
            "Failed to update a ServiceWorker: the worker that asks is not installed yet.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let shown = web.roots.services.shown(own.id);
    let is_there = open(&web.shared.services).registration(own.id).is_some();
    match shown.filter(|_| is_there) {
        Some(shown) => Ok(add_job(web, shown.scope, What::Update).into()),
        None => {
            let message = "Failed to update a ServiceWorker: the registration is gone.";
            Err(web.fail(ErrorKind::Type, message))
        }
    }
}

/// Removes a registration.
fn unregister(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = registration(&this);
    let Some(shown) = web.roots.services.shown(own.id) else {
        return Ok(Value::FALSE);
    };
    Ok(add_job(web, shown.scope, What::Unregister).into())
}

/// Sends a message to a service worker.
fn post(web: &Web, this: Obj, args: &[Value]) -> Result {
    let given = given_in(web, args[1]);
    let message = Message::pack(web, args[0], &given)?;
    let version = &worker(&this).version;
    if web.is_gone(worker(&this).global) {
        let message = "The document of the ServiceWorker is gone.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let scope = web.scope();
    let origin = web.origin_of(scope.global());
    let registry = open(&web.shared.services);
    let service = scope.worker.as_ref().and_then(|own| own.service.as_ref());
    let from = match service {
        Some(own) => Sender::Version(Arc::clone(&own.version)),
        None => match registry.seen(scope.visitor.get()) {
            Some(seen) => Sender::Client(seen.clone()),
            None => return Ok(Value::UNDEFINED),
        },
    };
    drop(registry);
    awake(web, version);
    let _ = version.give(News::Say(message, from, origin));
    Ok(Value::UNDEFINED)
}

/// Does something with the switches for requests sent while a worker starts.
fn change_preload(web: &Web, this: Obj, change: impl FnOnce(&mut (bool, String))) -> Result {
    let id = data::<PreloadData>(&this).map_or(0, |own| own.0);
    let mut registry = open(&web.shared.services);
    match registry
        .registration_mut(id)
        .filter(|own| own.active().is_some())
    {
        Some(own) => {
            change(&mut own.preload);
            Ok(Value::UNDEFINED)
        }
        None => {
            drop(registry);
            let message = "The registration does not have an active worker.";
            Err(web.fail_dom("InvalidStateError", message))
        }
    }
}

/// Returns the container of the navigator of the current program.
fn of_navigator(web: &Web, _: Obj, _: &[Value]) -> Result {
    let global = web.scope().global();
    if web.scope().origin.borrow().is_opaque() {
        let message = "Service worker is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag.";
        return Err(web.fail_dom("SecurityError", message));
    }
    Ok(container_of(web, global).into())
}

/// Returns the promise for a registration that serves the current program.
fn ready(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = container(&this);
    if let Some(promise) = own.ready.get() {
        return Ok(promise.into());
    }
    let promise = web.new_promise();
    own.ready.set(Some(promise));
    check_ready(web, own.global, promise);
    Ok(promise.into())
}

/// Returns the worker that serves the current program, or `null`.
fn controller(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = container(&this);
    let scope = web.scope_of(own.global).expect("the object is a global");
    let version = {
        let registry = open(&web.shared.services);
        registry.controller(scope.visitor.get()).cloned()
    };
    Ok(version.map_or(Value::NULL, |version| worker_object(web, &version).into()))
}

impl Web {
    /// Returns the window or worker of this engine with a number service
    /// workers know it by.
    pub fn global_of_visitor(&self, number: u32) -> Option<Obj> {
        let globals = self.roots.globals.borrow();
        let mut globals = globals.iter().copied();
        globals.find(|global| {
            let scope = self.scope_of(*global);
            scope.is_some_and(|scope| scope.visitor.get() == number)
        })
    }

    /// Tells service workers which windows the user is in.
    pub fn note_focus(&self) {
        if !self.shared.has_services() {
            return;
        }
        let globals = self.roots.globals.borrow();
        let windows = globals.iter().filter_map(|global| {
            let scope = self.scope_of(*global)?;
            scope.window.as_ref()?;
            Some((scope.visitor.get(), self.has_focus(scope.document())))
        });
        let windows: Vec<(u32, bool)> = windows.collect();
        open(&self.shared.services).focus(&windows);
    }

    /// Returns the address a global object was made with.
    pub fn creation_url(&self, global: Obj) -> Url {
        let scope = self.scope_of(global).expect("the object is a global");
        let registry = open(&self.shared.services);
        let seen = registry.seen(scope.visitor.get());
        match seen {
            Some(seen) => seen.url.clone(),
            None => crate::document::info(scope.document())
                .map_or_else(crate::document::blank, |own| own.url.borrow().clone()),
        }
    }

    /// Notes a window or worker service workers can serve, which the worker of
    /// a registration does at once.
    pub fn enter_visitor(&self, global: Obj, seen: Seen, registration: Option<u32>) {
        let scope = self.scope_of(global).expect("the object is a global");
        if scope.origin.borrow().is_opaque() {
            return;
        }
        let key = self.storage_key(global);
        let mut registry = open(&self.shared.services);
        let number = registry.enter(seen, key, Arc::clone(&self.mailbox), registration);
        scope.visitor.set(number);
    }

    /// Forgets what programs of a global object do with service workers.
    pub fn drop_services(&self, global: Obj) {
        let scope = self.scope_of(global).expect("the object is a global");
        let number = scope.visitor.take();
        if number != 0 {
            open(&self.shared.services).leave(number);
        }
        let services = &self.roots.services;
        services
            .waits
            .borrow_mut()
            .retain(|(_, _, own)| *own != global);
        services.objects.borrow_mut().retain(|own| {
            let owner = match data::<WorkerData>(own) {
                Some(own) => own.global,
                None => registration(own).global,
            };
            owner != global
        });
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator WorkerNavigator",
        &[call("serviceWorker", of_navigator)],
    ),
    (
        "ServiceWorkerContainer",
        &[
            call("controller", controller),
            call("ready", ready),
            call("register", register),
            call("getRegistration", get_registration),
            call("getRegistrations", get_registrations),
            call("startMessages", |web, this, _| {
                container(&this).is_started.set(true);
                flush(web, this);
                Ok(Value::UNDEFINED)
            }),
            both(
                "onmessage",
                |web, this, _| event::get_handler(web, this, "onmessage"),
                |web, this, args| {
                    event::set_handler(web, this, "onmessage", args[0])?;
                    container(&this).is_started.set(true);
                    later(web, container(&this).global, this, flush);
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "ServiceWorkerRegistration",
        &[
            call("installing", |web, this, _| Ok(slot(web, this, 0))),
            call("waiting", |web, this, _| Ok(slot(web, this, 1))),
            call("active", |web, this, _| Ok(slot(web, this, 2))),
            call("navigationPreload", |web, this, _| {
                web.kept(this, "navigationPreload", || {
                    let interface = Interface::named("NavigationPreloadManager");
                    Ok(web.new_platform(interface, PreloadData(registration(&this).id)))
                })
            }),
            call("scope", |web, this, _| {
                let shown = web.roots.services.shown(registration(&this).id);
                Ok(web.text(&shown.map_or_else(String::new, |own| own.scope.to_string())))
            }),
            call("updateViaCache", |web, this, _| {
                let id = registration(&this).id;
                let known = open(&web.shared.services)
                    .registration(id)
                    .map(|own| own.via.clone());
                let known = known.or_else(|| Some(web.roots.services.shown(id)?.via));
                Ok(web.text(&known.unwrap_or_default()))
            }),
            call("update", update),
            call("unregister", unregister),
        ],
    ),
    (
        "ServiceWorker",
        &[
            call("scriptURL", |web, this, _| {
                Ok(web.text(&worker(&this).version.url.to_string()))
            }),
            call("state", |web, this, _| {
                let state = web.roots.services.state(&worker(&this).version);
                Ok(web.text(state.name()))
            }),
            call("postMessage", post),
        ],
    ),
    (
        "NavigationPreloadManager",
        &[
            call("enable", |web, this, _| {
                change_preload(web, this, |own| own.0 = true)
            }),
            call("disable", |web, this, _| {
                change_preload(web, this, |own| own.0 = false)
            }),
            call("setHeaderValue", |web, this, args| {
                let value = web.string(args[0]);
                if !crate::http::is_value(&value) {
                    let message = "The string provided is not a valid HTTP header field value.";
                    return Err(web.fail(ErrorKind::Type, message));
                }
                change_preload(web, this, |own| own.1 = value)
            }),
            call("getState", |web, this, _| {
                let id = data::<PreloadData>(&this).map_or(0, |own| own.0);
                let state = open(&web.shared.services)
                    .registration(id)
                    .map(|own| own.preload.clone());
                let (is_on, value) = state.unwrap_or((false, "true".to_owned()));
                let fields = [("enabled", is_on.into()), ("headerValue", web.text(&value))];
                Ok(web.object_with(&fields).into())
            }),
        ],
    ),
];
