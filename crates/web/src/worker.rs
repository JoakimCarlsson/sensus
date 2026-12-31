//! Workers: programs without a document that run in threads of their own.

use crate::audio::worklet;
use crate::bind::{Class, NEW, call};
use crate::clone::{Message, given_in};
use crate::event;
use crate::fetching::Response;
use crate::fetching::{Credentials, Mode, Outcome, Request};
use crate::idl::Interface;
use crate::isolation::Embedding;
use crate::object::data;
use crate::origin::Origin;
use crate::port::{self, End};
use crate::resource::Record;
use crate::service::registry::{Seen, Shown, Version, open};
use crate::service::scope as service;
use crate::shared::{Mailbox, Note, Shared, SharedWorker, lock};
use crate::web::{Client, Web};
use encoding::Encoding;
use gc::{Gc, Marker, Trace};
use js::code::Mark;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{ErrorKind, Module};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use url::Url;

/// What a worker is made with.
pub struct Start {
    /// The address of its script.
    url: Url,
    /// Its name.
    name: String,
    /// Whether the script is a module.
    is_module: bool,
    /// Whether several pages use it.
    is_shared: bool,
    /// Whether cookies are sent for a module.
    credentials: Credentials,
    /// The first port that is connected to it, unless it is a service worker.
    port: Option<End>,
    /// What the content security policy it inherits says about trusted types.
    policies: Vec<crate::trusted::Policy>,
    /// Its mailbox.
    mailbox: Arc<Mailbox>,
    /// The mailbox of the engine that made it and its number there.
    parent: (Arc<Mailbox>, u32),
    /// What all workers of a page share.
    shared: Arc<Shared>,
    /// The origin of its maker.
    origin: Origin,
    /// The address of its maker.
    referrer: Url,
    /// How much others are told about that address.
    policy: String,
    /// Whether its maker is safe from others.
    is_secure: bool,
    /// Whether its maker can share memory.
    is_isolated: bool,
    /// What its maker's document demands of what it embeds.
    embedding: Embedding,
    /// The number service workers know its maker by.
    client: u32,
    /// What it is as a service worker, with its registration.
    service: Option<(Arc<Version>, Shown)>,
    /// A program that runs before the script.
    prelude: String,
    /// What it starts with as a worklet for sound.
    audio: Option<worklet::Seed>,
    /// What was behind the address of its script, if that is a `blob:` one.
    blob: Option<crate::files::Blob>,
}

impl Start {
    /// Makes what the service worker of an extension starts with. `shared` is
    /// what the workers of its pages share, and `prelude` runs before the
    /// script.
    pub fn extension(url: Url, is_module: bool, shared: Arc<Shared>, prelude: String) -> Start {
        let (version, shown) = Version::detached(url.clone(), is_module);
        Start {
            origin: Origin::of(&url).unwrap_or_default(),
            referrer: url.clone(),
            url,
            name: String::new(),
            is_module,
            is_shared: false,
            credentials: Credentials::SameOrigin,
            port: None,
            mailbox: Arc::clone(&version.mailbox),
            parent: (Arc::default(), 0),
            shared,
            policy: String::new(),
            is_secure: true,
            is_isolated: false,
            client: 0,
            service: Some((version, shown)),
            policies: Vec::new(),
            embedding: Embedding::Open,
            prelude,
            audio: None,
            blob: None,
        }
    }

    /// Makes what a worklet for sound of the current program starts with. It has
    /// no script of its own.
    pub fn audio(web: &Web, mailbox: Arc<Mailbox>, seed: worklet::Seed) -> Start {
        let scope = web.scope();
        let info = crate::document::info(scope.document());
        let referrer = web.referrer_url(scope.document());
        Start {
            url: referrer.clone(),
            name: String::new(),
            is_module: true,
            is_shared: false,
            credentials: Credentials::SameOrigin,
            port: None,
            policies: Vec::new(),
            mailbox,
            parent: (Arc::clone(&web.mailbox), 0),
            shared: Arc::clone(&web.shared),
            origin: scope.origin.borrow().clone(),
            referrer,
            policy: info.map_or_else(String::new, |info| info.policy.borrow().clone()),
            is_secure: scope.is_secure.get(),
            is_isolated: scope.is_isolated.get(),
            embedding: web.embedding_of(scope.global()),
            client: scope.visitor.get(),
            service: None,
            prelude: String::new(),
            blob: None,
            audio: Some(seed),
        }
    }

    /// Reports whether it is a worklet for sound, which tools do not see.
    pub fn is_worklet(&self) -> bool {
        self.audio.is_some()
    }

    /// Returns the address of the script.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Returns the name of the worker.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Reports whether several pages use it.
    pub fn is_shared(&self) -> bool {
        self.is_shared
    }

    /// Reports whether it is a service worker.
    pub fn is_service(&self) -> bool {
        self.service.is_some()
    }
}

/// What only the global object of a worker has.
pub struct Scope {
    /// Its name.
    name: String,
    /// Whether its script is a module.
    is_module: bool,
    /// Whether what its script imports goes to other origins with cookies.
    sends_all: bool,
    /// Whether everything its script needs from the start is there.
    is_linked: Cell<bool>,
    /// Whether several pages use it.
    is_shared: bool,
    /// The port of its maker, which it does not see itself.
    port: Cell<Option<Obj>>,
    /// Ports that connect once the script ran.
    waiting: RefCell<Vec<End>>,
    /// The request for its script, until it is sent.
    first: RefCell<Option<Request>>,
    /// Whether the script ran.
    is_ready: Cell<bool>,
    /// Whether it wants to end.
    is_closing: Cell<bool>,
    /// The mailbox of the engine that made it and its number there.
    parent: (Arc<Mailbox>, u32),
    /// What only service workers have.
    pub service: Option<service::Own>,
    /// What only worklets for sound have.
    pub audio: Option<worklet::Own>,
}

impl Scope {
    /// Reports whether it may import modules now: service workers may only
    /// name them from the start.
    pub fn may_import(&self) -> bool {
        self.service.is_none() || self.is_module && !self.is_linked.get()
    }
}

unsafe impl Trace for Scope {
    fn trace(&self, marker: &mut Marker) {
        self.port.trace(marker);
        if let Some(service) = &self.service {
            service.trace(marker);
        }
        if let Some(audio) = &self.audio {
            audio.trace(marker);
        }
    }
}

/// What went wrong in a worker.
pub struct Failure {
    /// The message.
    pub message: String,
    /// The script.
    pub name: String,
    /// The line and column.
    pub place: (u32, u32),
}

/// The data of a `Worker` or `SharedWorker`.
struct WorkerData {
    /// Its number.
    number: u32,
    /// The mailbox of the worker.
    mailbox: Arc<Mailbox>,
    /// The port that is connected to it.
    port: Obj,
    /// The global object it was made in.
    global: Obj,
}

unsafe impl Trace for WorkerData {
    fn trace(&self, marker: &mut Marker) {
        self.port.trace(marker);
        self.global.trace(marker);
    }
}

/// Returns the data of a worker.
fn worker(object: &Obj) -> &WorkerData {
    data::<WorkerData>(object).expect("the object is a worker")
}

/// Reads the options of a constructor: the name, whether it is a module and
/// whether cookies are sent.
fn read_options(web: &Web, options: Value) -> (String, bool, Credentials) {
    if options.is_string() {
        return (web.string(options), false, Credentials::SameOrigin);
    }
    let read = |name: &str| web.string_field(options, name).unwrap_or_default();
    let credentials = match read("credentials").as_str() {
        "omit" => Credentials::Omit,
        "include" => Credentials::Include,
        _ => Credentials::SameOrigin,
    };
    (read("name"), read("type") == "module", credentials)
}

/// Makes a `Worker` or `SharedWorker`.
fn construct(web: &Web, proto: Obj, args: &[Value], is_shared: bool) -> Result {
    let sink = if is_shared {
        "SharedWorker constructor"
    } else {
        "Worker constructor"
    };
    let given = web.compliant(args[0], crate::trusted::Trust::ScriptUrl, sink)?;
    let text = web.string(given);
    let document = web.document();
    let Some(url) = web.resolve_url(document, &text) else {
        let message = format!("The script address '{text}' is not valid.");
        return Err(web.fail_dom("SyntaxError", &message));
    };
    let (name, is_module, credentials) = read_options(web, args[1]);
    let scope = web.scope();
    let origin = scope.origin.borrow().clone();
    let is_own = ["data", "blob"].contains(&url.scheme()) || origin.text() == url.origin();
    if !is_own && !(url.scheme() == "file" && origin.text() == "file://") {
        let message = format!("Script at '{url}' cannot be accessed from another origin.");
        return Err(web.fail_dom("SecurityError", &message));
    }
    let number = web.next_port.get() + 1;
    web.next_port.set(number);
    let (near, far) = End::pair();
    let port = port::attach(web, near);
    let known = is_shared.then(|| SharedWorker {
        key: (origin.key(), url.to_string(), name.clone()),
        options: (
            is_module,
            credentials,
            web.flag(args[1], "extendedLifetime"),
        ),
        mailbox: Arc::default(),
        clients: vec![(Arc::clone(&web.mailbox), number)],
    });
    let mut mailbox = Arc::<Mailbox>::default();
    let mut is_known = false;
    let mut is_wrong = false;
    if let Some(mut made) = known {
        let mut all = lock(&web.shared.workers);
        all.retain(|one| !one.mailbox.is_stopped());
        match all.iter_mut().find(|one| one.key == made.key) {
            Some(one) => {
                is_known = true;
                is_wrong = one.options != made.options;
                mailbox = Arc::clone(&one.mailbox);
                if !is_wrong {
                    one.clients.append(&mut made.clients);
                }
            }
            None => {
                made.mailbox = Arc::clone(&mailbox);
                all.push(made);
            }
        }
    }
    let made = WorkerData {
        number,
        mailbox: Arc::clone(&mailbox),
        port,
        global: web.realm().global,
    };
    let interface = Interface::named(if is_shared { "SharedWorker" } else { "Worker" });
    let object = web.new_platform_with(proto, interface, made);
    web.roots.workers.borrow_mut().insert(number, object);
    if is_wrong {
        failed(web, number);
        return Ok(object.into());
    }
    if is_known {
        mailbox.put(Note::Connect(far));
        return Ok(object.into());
    }
    if !is_shared {
        port::redirect(port, object);
        port::start(web, port);
    }
    let wanted = crate::csp::Use::Load {
        destination: if is_shared { "sharedworker" } else { "worker" },
        url: &url,
        nonce: "",
        is_parsed: false,
    };
    if !web.allows(document, None, wanted) {
        failed(web, number);
        return Ok(object.into());
    }
    let info = crate::document::info(document);
    let policies = if ["data", "blob"].contains(&url.scheme()) {
        web.scope().trusted.policies.borrow().clone()
    } else {
        Vec::new()
    };
    let blob = web.blob_behind(&url);
    web.client.spawn(Start {
        url,
        name,
        is_module,
        is_shared,
        credentials,
        port: Some(far),
        policies,
        mailbox,
        parent: (Arc::clone(&web.mailbox), number),
        shared: Arc::clone(&web.shared),
        origin,
        referrer: web.referrer_url(document),
        policy: info.map_or_else(String::new, |info| info.policy.borrow().clone()),
        is_secure: scope.is_secure.get(),
        is_isolated: scope.is_isolated.get(),
        embedding: web.embedding_of(web.realm().global),
        client: scope.visitor.get(),
        service: None,
        audio: None,
        prelude: String::new(),
        blob,
    });
    Ok(object.into())
}

/// Starts a service worker on behalf of the current program.
pub fn spawn_service(web: &Web, version: Arc<Version>, shown: Shown) {
    let scope = web.scope();
    let info = crate::document::info(scope.document());
    let origin = Origin::of(&version.url);
    let origin = origin.unwrap_or_else(|| scope.origin.borrow().clone());
    web.client.spawn(Start {
        url: version.url.clone(),
        name: String::new(),
        is_module: version.is_module,
        is_shared: false,
        credentials: Credentials::SameOrigin,
        port: None,
        policies: Vec::new(),
        mailbox: Arc::clone(&version.mailbox),
        parent: (Arc::clone(&web.mailbox), 0),
        shared: Arc::clone(&web.shared),
        origin,
        referrer: web.referrer_url(scope.document()),
        policy: info.map_or_else(String::new, |info| info.policy.borrow().clone()),
        is_secure: true,
        is_isolated: false,
        embedding: Embedding::Open,
        client: 0,
        service: Some((version, shown)),
        audio: None,
        prelude: String::new(),
        blob: None,
    });
}

/// Forgets a worker and stops it if nobody else uses it.
fn release(web: &Web, object: Obj) {
    let own = worker(&object);
    web.roots.workers.borrow_mut().remove(&own.number);
    port::close(web, own.port);
    let mut all = lock(&web.shared.workers);
    let known = all
        .iter_mut()
        .find(|one| Arc::ptr_eq(&one.mailbox, &own.mailbox));
    if let Some(known) = known {
        let is_mine = |client: &(Arc<Mailbox>, u32)| {
            client.1 == own.number && Arc::ptr_eq(&client.0, &web.mailbox)
        };
        known.clients.retain(|client| !is_mine(client));
        if !known.clients.is_empty() || known.options.2 {
            return;
        }
    }
    own.mailbox.stop();
}

/// Tells a worker object in a task that its script is broken or missing.
pub fn failed(web: &Web, number: u32) {
    tell(web, number, |web, object| {
        release(web, object);
        event::fire(web, object, "error", 0);
    });
}

/// Tells programs what is known about the request for the script of a worker.
pub fn asked(web: &Web, number: u32, record: Box<Record>) {
    let object = web.roots.workers.borrow().get(&number).copied();
    if let Some(object) = object {
        web.note_record(worker(&object).global, record);
    }
}

/// Does something with a worker object in a task.
fn tell(web: &Web, number: u32, work: impl FnOnce(&Web, Obj) + 'static) {
    let object = web.roots.workers.borrow().get(&number).copied();
    let Some(object) = object else { return };
    let held = vec![worker(&object).global.erase(), object.erase()];
    web.queue_task(held, move |web, held| {
        let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let realm = web.realm_of_window(worker(&object).global);
        web.in_realm(realm, || work(web, object));
    });
}

/// Tells a worker object about an error its program did not handle.
pub fn thrown(web: &Web, number: u32, failure: Failure) {
    tell(web, number, move |web, object| {
        let fields = [
            ("message", web.text(&failure.message)),
            ("filename", web.text(&failure.name)),
            ("lineno", failure.place.0.into()),
            ("colno", failure.place.1.into()),
            ("error", Value::NULL),
        ];
        let interface = Interface::named("ErrorEvent");
        let made = event::new_event(web, interface, "error", 2, &fields);
        if event::dispatch(web, object, made) {
            crate::error::report_failure(web, &failure, Value::NULL);
        }
    });
}

/// Forgets a worker that ended, once what it said before was heard.
pub fn ended(web: &Web, number: u32) {
    tell(web, number, move |web, object| {
        web.roots.workers.borrow_mut().remove(&number);
        port::close(web, worker(&object).port);
    });
}

/// Reports whether a response is a script that may run in a worker.
pub(crate) fn is_script(response: &crate::fetching::Response) -> bool {
    let is_remote = ["http", "https"].contains(&response.url.scheme());
    let is_script = response.mime().is_some_and(|mime| mime.is_script());
    response.is_ok() && (is_script || !is_remote)
}

impl Web {
    /// Makes the engine of a worker, which does nothing until
    /// [`Web::begin_worker`].
    pub fn new_worker(client: Rc<dyn Client>, start: Start) -> Rc<Web> {
        start.mailbox.set_waker(client.waker());
        let web = Web::with(
            client,
            Arc::clone(&start.mailbox),
            Arc::clone(&start.shared),
        );
        web.mailbox.set_interrupt(Arc::clone(&web.interrupt));
        let is_service = start.service.is_some();
        web.can_block.set(!start.is_shared && !is_service);
        let interface = Interface::named(if is_service {
            "ServiceWorkerGlobalScope"
        } else if start.audio.is_some() {
            "AudioWorkletGlobalScope"
        } else if start.is_shared {
            "SharedWorkerGlobalScope"
        } else {
            "DedicatedWorkerGlobalScope"
        });
        let service = start.service.map(|(version, shown)| {
            web.roots.services.note(&shown);
            service::Own::new(version)
        });
        let is_worklet = start.audio.is_some();
        let audio = start
            .audio
            .map(|seed| worklet::Own::new(seed, &web.mailbox));
        let own = Scope {
            name: start.name,
            is_module: start.is_module,
            sends_all: start.credentials == Credentials::Include,
            is_linked: Cell::new(false),
            is_shared: start.is_shared,
            port: Cell::new(None),
            waiting: RefCell::default(),
            first: RefCell::default(),
            is_ready: Cell::new(false),
            is_closing: Cell::new(false),
            parent: start.parent,
            service,
            audio,
        };
        let global = web.new_scope(interface, None, Some(own));
        let scope = web.scope_of(global).expect("just made");
        let origin = if start.url.scheme() == "data" {
            Origin::opaque()
        } else {
            start.origin.clone()
        };
        *scope.origin.borrow_mut() = origin;
        *scope.trusted.policies.borrow_mut() = start.policies;
        scope.is_secure.set(start.is_secure);
        scope.is_isolated.set(start.is_isolated);
        web.hide_shared_memory(global, start.is_isolated);
        scope.embedding.set(Some(start.embedding));
        let document = web.new_document(dom::Mode::Html, start.url.clone(), "text/html");
        let info = crate::document::info(document).expect("just made");
        info.global.set(Some(global));
        scope.set_document(document);
        if !start.prelude.is_empty() {
            web.enter(scope.realm(), || {
                web.run_script(start.prelude.as_bytes(), "")
            });
        }
        let own = scope.worker();
        if let Some(end) = start.port {
            if start.is_shared {
                own.waiting.borrow_mut().push(end);
            } else {
                let port = port::attach(&web, end);
                port::redirect(port, global);
                own.port.set(Some(port));
            }
        }
        if is_worklet {
            scope.visitor.set(start.client);
            return web;
        }
        let (destination, kind) = match (is_service, start.is_shared) {
            (true, _) => ("serviceworker", ""),
            (_, true) => ("sharedworker", "sharedworker"),
            _ => ("worker", "worker"),
        };
        if !is_service {
            let is_local = start.url.scheme() == "blob";
            let above = open(&web.shared.services)
                .controller(start.client)
                .map(|own| own.registration);
            let seen = Seen {
                number: 0,
                id: crate::random::uuid(),
                url: start.url.clone(),
                kind,
                frame: "none",
                is_focused: false,
                focused_at: 0,
                around: Vec::new(),
            };
            web.enter_visitor(global, seen, above.filter(|_| is_local));
        }
        let mut request = Request::get(start.url, destination);
        request.blob = start.blob;
        start.origin.text().clone_into(&mut request.origin);
        request.referrer = Some(start.referrer);
        request.policy = start.policy;
        if start.is_module {
            request.mode = Mode::Cors;
            request.credentials = start.credentials;
        } else {
            request.mode = Mode::SameOrigin;
            request.credentials = Credentials::SameOrigin;
        }
        request.client = start.client;
        request.embedding = start.embedding;
        if is_service {
            service::dress(&mut request);
        }
        *scope.worker().first.borrow_mut() = Some(request);
        web
    }

    /// Loads the script of a worker, unless that began before.
    pub fn begin_worker(&self) {
        let first = self.scope().worker().first.take();
        if let Some(request) = first {
            if let Some(known) = service::known_script(self) {
                return self.queue_task(Vec::new(), |web, _| web.run_worker(Ok(known)));
            }
            let is_told = request.destination == "worker";
            let request = request.made_by(if is_told { "other" } else { "" });
            self.fetch(request, Vec::new(), |web, _, outcome| {
                web.run_worker(outcome);
            });
        }
    }

    /// Reports whether the script of a worker ran.
    pub fn is_worker_ready(&self) -> bool {
        self.scope().worker().is_ready.get()
    }

    /// Reports whether the script of a worker is on its way.
    pub fn is_worker_loading(&self) -> bool {
        let own = self.scope().worker();
        own.first.borrow().is_none() && !own.is_ready.get()
    }

    /// Ends a worker soon.
    pub fn stop_worker(&self) {
        self.mailbox.stop();
    }

    /// Notes what a worker's script demands of what it embeds, which one from
    /// a blob or data address takes from its owner. Reports whether that is
    /// enough for the owner of a dedicated worker.
    fn takes_policy_of(&self, response: &Response) -> bool {
        let scope = self.scope();
        if !matches!(response.url.scheme(), "http" | "https") || !scope.is_secure.get() {
            return true;
        }
        let owners = scope.embedding.replace(Some(Embedding::of(response)));
        scope.worker().is_shared
            || owners.unwrap_or_default() == Embedding::Open
            || Embedding::of(response) != Embedding::Open
    }

    /// Runs the script of a worker.
    fn run_worker(&self, outcome: Outcome) {
        let is_service = self.scope().worker().service.is_some();
        let response = if is_service {
            match service::check_script(self, outcome) {
                Some(response) => response,
                None => return,
            }
        } else {
            match outcome {
                Ok(mut response) if is_script(&response) => {
                    if let Some(record) = response.record.take() {
                        let parent = &self.scope().worker().parent;
                        parent.0.put(Note::Asked(parent.1, record));
                    }
                    response
                }
                _ => return self.fail_worker(),
            }
        };
        let scope = self.scope();
        if !is_service && !self.takes_policy_of(&response) {
            return self.fail_worker();
        }
        let declared = crate::trusted::from_headers(&response);
        scope.trusted.policies.borrow_mut().extend(declared);
        let name = response.url.to_string();
        let mark = Rc::new(Mark {
            sends_all: scope.worker().sends_all,
            policy: response.referrer_policy().unwrap_or_default(),
            ..Mark::default()
        });
        if let Some(info) = crate::document::info(scope.document()) {
            if response.header("referrer-policy").is_some() {
                *info.policy.borrow_mut() = mark.policy.clone();
            }
            *info.url.borrow_mut() = response.url;
        }
        let text = crate::script::module_text(&response.body);
        if scope.worker().is_module {
            return self.marked(&mark, || self.run_worker_module(&text, &name));
        }
        match self.marked(&mark, || self.read_script(text.as_bytes(), &name, 1)) {
            Ok(program) => {
                let before = self.failures.get();
                self.enter(scope.realm(), || self.run_program(&program));
                if is_service && self.failures.get() != before {
                    return self.fail_worker();
                }
                self.worker_ready();
            }
            Err(_) => {
                self.take_exception();
                self.fail_worker();
            }
        }
    }

    /// Loads what the module of a worker needs and runs it.
    fn run_worker_module(&self, text: &str, name: &str) {
        let Ok(module) = self.parse_module(text.as_bytes(), name, 1) else {
            self.take_exception();
            return self.fail_worker();
        };
        let loaded = self.load_requests(module);
        let captures = vec![Value::cell(module)];
        let done: js::vm::NativeFn = |vm, args| {
            let web = Web::of(vm);
            let module = unsafe { args.capture(0).cast::<Module>() };
            web.queue_task(vec![module.erase()], |web, held| {
                let module: Gc<Module> = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                if web.link(module).is_err() {
                    web.take_exception();
                    return web.fail_worker();
                }
                let own = web.scope().worker();
                own.is_linked.set(true);
                let is_service = own.service.is_some();
                let promise = web.enter(web.realm(), || {
                    let promise = web.evaluate(module);
                    if !is_service {
                        web.report_rejection(promise);
                    }
                    Ok(promise)
                });
                let promise = promise.and_then(|own| Some(own.data::<js::PromiseData>()?.state()));
                if is_service && promise == Some(js::PromiseState::Rejected) {
                    return web.fail_worker();
                }
                web.worker_ready();
            });
            Ok(Value::UNDEFINED)
        };
        let failed: js::vm::NativeFn = |vm, _| {
            Web::of(vm).fail_worker();
            Ok(Value::UNDEFINED)
        };
        let done = self.new_native(self.key(""), 0, done, captures);
        let failed = self.new_native(self.key(""), 1, failed, Vec::new());
        self.then(loaded, done.into(), failed.into());
        self.checkpoint();
    }

    /// Ends a worker whose script cannot run.
    fn fail_worker(&self) {
        let own = self.scope().worker();
        own.is_closing.set(true);
        if own.service.is_some() {
            let why = "ServiceWorker script evaluation failed";
            return service::refuse(self, "TypeError", why);
        }
        if !own.is_shared {
            return own.parent.0.put(Note::Failed(own.parent.1));
        }
        self.mailbox.stop();
        for one in lock(&self.shared.workers).iter() {
            if Arc::ptr_eq(&one.mailbox, &self.mailbox) {
                for (mailbox, number) in &one.clients {
                    mailbox.put(Note::Failed(*number));
                }
            }
        }
    }

    /// Hands over messages that came while the script of a worker ran.
    fn worker_ready(&self) {
        let own = self.scope().worker();
        own.is_ready.set(true);
        if let Some(port) = own.port.get() {
            port::start(self, port);
        }
        for end in own.waiting.take() {
            self.connect(end);
        }
        self.tell(|watcher| watcher.worker_ready(self));
        if own.service.is_some() {
            service::evaluated(self);
        }
    }

    /// Tells a shared worker about a page that wants to use it.
    pub fn connect(&self, end: End) {
        let scope = self.scope();
        let own = scope.worker();
        if !own.is_ready.get() {
            return own.waiting.borrow_mut().push(end);
        }
        let port = port::attach(self, end);
        self.queue_task(vec![scope.global().erase(), port.erase()], |web, held| {
            let port: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            let ports = web.new_array(&[port.into()]);
            let fields = [
                ("data", web.text("")),
                ("source", port.into()),
                ("ports", ports.into()),
            ];
            let interface = Interface::named("MessageEvent");
            let made = event::new_event(web, interface, "connect", 0, &fields);
            event::dispatch(web, web.realm().global, made);
        });
    }

    /// Reports whether a worker is to end.
    pub fn is_over(&self) -> bool {
        self.mailbox.is_stopped() || self.scope().worker().is_closing.get()
    }

    /// Notes that a worker has nothing to do until somebody tells it
    /// something.
    pub fn rest(&self) {
        if self.mailbox.rest() {
            self.scope().worker().parent.0.wake();
        }
    }

    /// Stops what a worker started and tells its maker that it ended.
    pub fn end_worker(&self) {
        self.mailbox.stop();
        self.stop_workers(None);
        self.drop_ports(self.realm().global);
        self.drop_sockets(self.realm().global);
        self.drop_databases(self.realm().global);
        service::end(self);
        self.drop_services(self.realm().global);
        self.drop_sources(self.realm().global, false);
        self.drop_blob_urls(&[self.realm().global]);
        let parent = &self.scope().worker().parent;
        parent.0.put(Note::Ended(parent.1));
        self.interrupt
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Stops the workers of a window, or all if there is none.
    pub fn stop_workers(&self, global: Option<Obj>) {
        let all: Vec<Obj> = self.roots.workers.borrow().values().copied().collect();
        let all = gc::List::from_vec(&self.heap, all);
        for object in all.iter() {
            if global.is_none_or(|global| worker(object).global == global) {
                release(self, *object);
            }
        }
    }

    /// Reports whether a worker does something that may lead to a message.
    pub fn has_busy_workers(&self) -> bool {
        let workers = self.roots.workers.borrow();
        let is_busy = workers
            .values()
            .any(|object| !worker(object).mailbox.is_resting());
        if is_busy || !self.shared.has_services() {
            return is_busy;
        }
        let globals = self.roots.globals.borrow();
        let registry = open(&self.shared.services);
        let mut globals = globals.iter().filter(|global| {
            let scope = self.scope_of(**global);
            scope.is_some_and(|scope| scope.window.is_some() && scope.visitor.get() != 0)
        });
        globals.any(|global| registry.is_working(&self.storage_key(*global)))
    }

    /// Tells the maker of a worker about an error its program did not handle.
    /// Returns whether there is a maker who wants to know.
    pub fn tell_maker(&self, failure: Failure) -> bool {
        let Some(own) = &self.scope().worker else {
            return false;
        };
        if own.is_shared {
            return false;
        }
        own.parent.0.put(Note::Thrown(own.parent.1, failure));
        true
    }
}

/// Runs scripts in a worker one after another.
fn import_scripts(web: &Web, _: Obj, args: &[Value]) -> Result {
    if web.scope().worker().is_module {
        let message = "Module scripts don't support importScripts().";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let document = web.document();
    let mut urls = Vec::with_capacity(args.len());
    for text in args {
        let sink = "WorkerGlobalScope importScripts";
        let given = web.compliant(*text, crate::trusted::Trust::ScriptUrl, sink)?;
        let text = web.string(given);
        let Some(url) = web.resolve_url(document, &text) else {
            let message = format!("The URL '{text}' is invalid.");
            return Err(web.fail_dom("SyntaxError", &message));
        };
        urls.push(url);
    }
    for url in urls {
        let fail = || {
            let message = format!("The script at '{url}' failed to load.");
            web.fail_dom("NetworkError", &message)
        };
        let response = match service::imported(web, &url) {
            Err(()) => return Err(fail()),
            Ok(Some(known)) => known,
            Ok(None) => {
                let request = web.request(document, url.clone(), "script");
                match web.fetch_now(request.made_by("other")) {
                    Ok(response)
                        if is_script(&response)
                            && (response.url.scheme() == "file"
                                || response.mime().is_some_and(|mime| mime.is_script())) =>
                    {
                        response
                    }
                    _ => return Err(fail()),
                }
            }
        };
        service::remember(web, &url, &response);
        let text = encoding::decode(&response.body, Encoding::UTF_8);
        let name = response.url.to_string();
        let is_hidden = response.tainting == crate::fetching::Tainting::Opaque;
        let mark = Rc::new(Mark {
            base: is_hidden.then(|| "about:blank".to_owned()),
            ..Mark::default()
        });
        let result = web.marked(&mark, || web.run_script(text.as_bytes(), &name));
        if result.is_err() && is_hidden && !web.is_interrupted() {
            web.take_exception();
            return Err(fail());
        }
        result?;
    }
    Ok(Value::UNDEFINED)
}

/// Sends a message to the other side of a worker.
fn post(web: &Web, port: Obj, args: &[Value]) -> Result {
    let given = given_in(web, args[1]);
    let message = Message::pack(web, args[0], &given)?;
    port::post(web, port, message);
    Ok(Value::UNDEFINED)
}

/// Ends the worker that asks for it.
fn close(web: &Web, _: Obj, _: &[Value]) -> Result {
    web.scope().worker().is_closing.set(true);
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Worker",
        &[
            call(NEW, |web, proto, args| construct(web, proto, args, false)),
            call("postMessage", |web, this, args| {
                post(web, worker(&this).port, args)
            }),
            call("terminate", |web, this, _| {
                release(web, this);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "SharedWorker",
        &[
            call(NEW, |web, proto, args| construct(web, proto, args, true)),
            call("port", |_, this, _| Ok(worker(&this).port.into())),
        ],
    ),
    (
        "WorkerGlobalScope",
        &[
            call("self", |_, this, _| Ok(this.into())),
            call("importScripts", import_scripts),
            call("location", |web, this, _| {
                web.kept(this, "location", || {
                    let made = crate::origin::LocationData(this);
                    Ok(web.new_platform(Interface::named("WorkerLocation"), made))
                })
            }),
            call("navigator", |web, this, _| {
                web.kept(this, "navigator", || {
                    Ok(web.new_platform(Interface::named("WorkerNavigator"), ()))
                })
            }),
        ],
    ),
    (
        "DedicatedWorkerGlobalScope SharedWorkerGlobalScope",
        &[
            call("name", |web, _, _| Ok(web.text(&web.scope().worker().name))),
            call("close", close),
        ],
    ),
    (
        "DedicatedWorkerGlobalScope",
        &[call("postMessage", |web, _, args| {
            let port = web.scope().worker().port.get();
            post(web, port.expect("dedicated workers have a port"), args)
        })],
    ),
];
