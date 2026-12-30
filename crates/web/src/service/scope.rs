//! What runs in a service worker: its life, its events and what it sees of its
//! clients.

use super::container::{registration_object, run_jobs, wait, worker_object};
use super::registry::{Answer, Asked, News, Reply, Seen, Sender, State, Version, open, tell};
use crate::abort;
use crate::bind::{Class, call};
use crate::clone::{Message, given_in};
use crate::error::new_exception;
use crate::event::{self, flag};
use crate::fetching::{Outcome, Piece, Redirect, Response, Tainting};
use crate::http::{self, Guard};
use crate::idl::Interface;
use crate::object::{data, head};
use crate::port;
use crate::shared::{Note, lock};
use crate::streams::{self, mark_handled, readable};
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use url::Url;

/// What an event is for.
enum Kind {
    /// The worker prepares itself.
    Install,
    /// The worker takes over.
    Activate,
    /// Somebody asks for something.
    Fetch {
        /// Who gets the answer.
        reply: Reply,
        /// The address that is asked for.
        url: Url,
        /// The promise programs wait for to learn that it was answered.
        handled: Obj,
        /// Whether the program wants to answer.
        is_taken: bool,
        /// The body that is handed over part by part.
        stream: Option<Obj>,
    },
    /// Anything else.
    Other,
}

/// An event that is not over.
struct Running {
    /// The event.
    event: Obj,
    /// What it is for.
    kind: Kind,
    /// How many promises it waits for.
    pending: u32,
    /// Whether listeners are being told.
    is_dispatching: bool,
    /// Whether one of the promises was rejected.
    has_failed: bool,
}

/// What only service workers have.
pub struct Own {
    /// The worker as others see it.
    pub version: Arc<Version>,
    /// The events that are not over.
    running: RefCell<Vec<Running>>,
    /// Requests that came before it took over.
    early: RefCell<Vec<Box<Asked>>>,
}

unsafe impl Trace for Own {
    fn trace(&self, marker: &mut Marker) {
        for one in &*self.running.borrow() {
            one.event.trace(marker);
            if let Kind::Fetch {
                handled, stream, ..
            } = &one.kind
            {
                handled.trace(marker);
                stream.trace(marker);
            }
        }
    }
}

impl Own {
    /// Makes what a service worker has.
    pub fn new(version: Arc<Version>) -> Own {
        Own {
            version,
            running: RefCell::default(),
            early: RefCell::default(),
        }
    }
}

/// The data of a `Client`.
struct ClientData(Seen);

unsafe impl Trace for ClientData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns what is known about a client.
fn client(object: &Obj) -> &Seen {
    &data::<ClientData>(object)
        .expect("the object is a client")
        .0
}

/// Makes the object for a client.
pub fn client_object(web: &Web, seen: Seen) -> Obj {
    let interface = match seen.kind {
        "window" => Interface::named("WindowClient"),
        _ => Interface::named("Client"),
    };
    web.new_platform(interface, ClientData(seen))
}

/// Returns what only the service worker that runs has.
fn own(web: &Web) -> &Own {
    let own = web.scope().worker().service.as_ref();
    own.expect("the global object is that of a service worker")
}

/// Ends the job of a worker whose script is not used, for a reason if that is a
/// failure.
fn give_up(web: &Web, why: Option<(&'static str, String)>) {
    let version = &own(web).version;
    let owner = {
        let mut registry = open(&web.shared.services);
        let owner = registry.owner(version);
        registry.give_up(version, why);
        if let Some((key, scope)) = &owner {
            registry.end_job_of(key, scope);
        }
        owner
    };
    if let Some((key, scope)) = owner {
        run_jobs(web, &key, &scope);
    }
}

/// Ends a worker whose script cannot be used.
pub fn refuse(web: &Web, name: &'static str, why: &str) {
    let version = &own(web).version;
    let owner = open(&web.shared.services).owner(version);
    let scope = owner.map_or_else(String::new, |(_, scope)| scope.to_string());
    let url = &version.url;
    let message = format!(
        "Failed to register a ServiceWorker for scope ('{scope}') with script ('{url}'): {why}"
    );
    give_up(web, Some((name, message)));
}

/// Reports whether the server lets a script serve a scope.
fn may_serve(response: &Response, script: &Url, scope: &Url) -> bool {
    let wanted = response.header("service-worker-allowed").unwrap_or("./");
    let widest = Url::parse(wanted, Some(script));
    widest.is_some_and(|widest| {
        widest.origin() == script.origin() && scope.path().starts_with(&widest.path())
    })
}

/// Reports whether the scripts of a worker are still what they were.
fn is_unchanged(web: &Web, version: &Version, body: &[u8]) -> bool {
    let newest = {
        let registry = open(&web.shared.services);
        let known = registry.registration(version.registration);
        known.and_then(|known| known.newest().cloned())
    };
    let Some(newest) = newest else { return false };
    let main = version.url.to_string();
    let scripts = lock(&newest.scripts).clone();
    let is_same = newest.url == version.url
        && newest.is_module == version.is_module
        && scripts.get(&main).is_some_and(|own| own.body == body);
    is_same
        && scripts
            .iter()
            .filter(|(name, _)| **name != main)
            .all(|(name, old)| {
                let Some(url) = Url::parse(name, None) else {
                    return true;
                };
                let request = web.request(web.document(), url, "script");
                web.fetch_now(request)
                    .map_or(true, |new| !new.is_ok() || new.body == old.body)
            })
}

/// Returns the script of the service worker that runs if it served in another
/// process before.
pub fn known_script(web: &Web) -> Option<Response> {
    let own = web.scope().worker().service.as_ref()?;
    let version = &own.version;
    let is_known = version.state() >= State::Activated;
    let scripts = lock(&version.scripts);
    let found = scripts.get(&version.url.to_string());
    found.filter(|_| is_known).cloned()
}

/// Checks the script of a service worker. Returns it if it is to be run.
pub fn check_script(web: &Web, outcome: Outcome) -> Option<Response> {
    let version = &own(web).version;
    let Ok(response) = outcome else {
        let why = "An unknown error occurred when fetching the script.";
        refuse(web, "TypeError", why);
        return None;
    };
    if version.state() >= State::Activated {
        return Some(response);
    }
    if response.tainting == Tainting::Redirect {
        let why = "The script resource is behind a redirect, which is disallowed.";
        refuse(web, "SecurityError", why);
        return None;
    }
    if !response.is_ok() {
        let status = response.status;
        let why =
            format!("A bad HTTP response code ({status}) was received when fetching the script.");
        refuse(web, "TypeError", &why);
        return None;
    }
    if !response.mime().is_some_and(|mime| mime.is_script()) {
        let kind = response.header("content-type").unwrap_or("");
        let why = format!("The script has an unsupported MIME type ('{kind}').");
        refuse(web, "SecurityError", &why);
        return None;
    }
    if version.registration == 0 {
        return Some(response);
    }
    let owner = open(&web.shared.services).owner(version);
    if !owner.is_some_and(|(_, scope)| may_serve(&response, &version.url, &scope)) {
        let why = "The path of the provided scope is not under the max scope allowed. Adjust the scope, move the Service Worker script, or use the Service-Worker-Allowed HTTP header to allow the scope.";
        refuse(web, "SecurityError", why);
        return None;
    }
    if is_unchanged(web, version, &response.body) {
        give_up(web, None);
        return None;
    }
    lock(&version.scripts).insert(version.url.to_string(), response.clone());
    Some(response)
}

/// Goes on once the script of a service worker ran.
pub fn evaluated(web: &Web) {
    let version = &own(web).version;
    if version.state() >= State::Activated {
        return;
    }
    let key = web.key("fetch");
    let listens = head(&web.scope().global())
        .and_then(|head| Some(head.listeners()?.iter().any(|own| own.kind == key)));
    version
        .handles_fetch
        .store(listens == Some(true), Ordering::Release);
    if version.registration == 0 {
        let _ = version.give(News::Install);
        let _ = version.give(News::Activate);
        return;
    }
    open(&web.shared.services).install(version);
}

/// Returns a script a service worker imported before, or whether it may not
/// import others anymore.
pub fn imported(web: &Web, url: &Url) -> std::result::Result<Option<Response>, ()> {
    let Some(own) = &web.scope().worker().service else {
        return Ok(None);
    };
    let known = lock(&own.version.scripts).get(&url.to_string()).cloned();
    match known {
        Some(known) => Ok(Some(known)),
        None if own.version.state() > State::Installing => Err(()),
        None => Ok(None),
    }
}

/// Remembers a script a service worker imported.
pub fn remember(web: &Web, url: &Url, response: &Response) {
    if let Some(own) = &web.scope().worker().service {
        lock(&own.version.scripts).insert(url.to_string(), response.clone());
    }
}

/// Follows news only service workers get.
pub fn follow(web: &Web, news: News) {
    let Some(global) = web.roots.globals.borrow().first().copied() else {
        return;
    };
    let is_service = web
        .scope_of(global)
        .and_then(|scope| scope.worker.as_ref())
        .is_some_and(|own| own.service.is_some());
    if !is_service {
        return;
    }
    web.queue_task(vec![global.erase()], move |web, _| match news {
        News::Install => {
            let made = event::new_event(web, Interface::named("InstallEvent"), "install", 0, &[]);
            run(web, made, Kind::Install);
        }
        News::Activate => {
            let interface = Interface::named("ExtendableEvent");
            let made = event::new_event(web, interface, "activate", 0, &[]);
            run(web, made, Kind::Activate);
        }
        News::Ask(asked) => {
            if own(web).version.state() < State::Activated {
                own(web).early.borrow_mut().push(asked);
            } else {
                answer(web, *asked);
            }
        }
        News::GiveUp(reply) => forget(web, &reply),
        News::Say(message, from, origin) => {
            let source = match from {
                Sender::Client(seen) => client_object(web, seen),
                Sender::Version(version) => worker_object(web, &version),
            };
            let interface = Interface::named("ExtendableMessageEvent");
            let made = port::message_event(web, interface, &message, &origin, source.into());
            run(web, made, Kind::Other);
        }
        _ => {}
    });
}

/// Tells the listeners of the global object about an event and waits for what
/// they do. Returns whether nobody stopped what would happen.
fn run(web: &Web, made: Obj, kind: Kind) {
    own(web).running.borrow_mut().push(Running {
        event: made,
        kind,
        pending: 0,
        is_dispatching: true,
        has_failed: false,
    });
    let is_free = event::dispatch(web, web.scope().global(), made);
    let missing = with(web, made, |one| {
        one.is_dispatching = false;
        matches!(
            one.kind,
            Kind::Fetch {
                is_taken: false,
                ..
            }
        )
    });
    if missing == Some(true) {
        let answer = match is_free {
            true => Answer::Pass,
            false => Answer::Fail("the service worker prevented it".to_owned()),
        };
        reply_to(web, made, answer);
    }
    end_if_over(web, made);
}

/// Does something with an event that is not over.
fn with<R>(web: &Web, made: Obj, work: impl FnOnce(&mut Running) -> R) -> Option<R> {
    let mut running = own(web).running.borrow_mut();
    running.iter_mut().find(|one| one.event == made).map(work)
}

/// Answers the request an event is about.
fn reply_to(web: &Web, made: Obj, answer: Answer) {
    let found = with(web, made, |one| match &one.kind {
        Kind::Fetch { reply, handled, .. } => Some((reply.clone(), *handled)),
        _ => None,
    });
    let Some((reply, handled)) = found.flatten() else {
        return;
    };
    match &answer {
        Answer::Fail(why) => web.reject_promise(handled, web.type_error(why)),
        _ => web.resolve_promise(handled, Value::UNDEFINED),
    }
    tell(&reply.0, News::Answer(reply.1, answer));
}

/// Goes on after an event that waits for nothing anymore.
fn end_if_over(web: &Web, made: Obj) {
    let one = {
        let mut running = own(web).running.borrow_mut();
        let place = running
            .iter()
            .position(|one| one.event == made && !one.is_dispatching && one.pending == 0);
        place.map(|at| running.remove(at))
    };
    let Some(one) = one else { return };
    let version = &own(web).version;
    let mut registry = open(&web.shared.services);
    match one.kind {
        Kind::Install => {
            let owner = registry.owner(version);
            registry.installed(version, !one.has_failed);
            if let Some((key, scope)) = &owner {
                registry.end_job_of(key, scope);
            }
            registry.end_event(version);
            drop(registry);
            if let Some((key, scope)) = owner {
                run_jobs(web, &key, &scope);
            }
        }
        Kind::Activate => {
            registry.activated(version);
            registry.end_event(version);
            drop(registry);
            for asked in own(web).early.take() {
                answer(web, *asked);
            }
        }
        _ => registry.end_event(version),
    }
}

/// Lets an event wait for a promise.
fn extend(web: &Web, made: Obj, promise: Obj) {
    with(web, made, |one| one.pending += 1);
    web.when_settled(promise, streams::held([made.into()]), |vm, result, held| {
        let web = Web::of(vm);
        let made = streams::object(held[0]);
        with(web, made, |one| one.has_failed |= result.is_err());
        web.queue_microtask(
            |vm, args| {
                let web = Web::of(vm);
                let made = streams::object(args.capture(0));
                with(web, made, |one| one.pending -= 1);
                end_if_over(web, made);
                Ok(Value::UNDEFINED)
            },
            vec![made.into()],
        );
    });
}

/// Tells the program about a request.
fn answer(web: &Web, asked: Asked) {
    let url = asked.request.url.clone();
    let mut request = asked.request;
    (request.place, request.client, request.in_pieces) = (0, 0, false);
    let preload = asked.preload.and_then(|value| {
        let mut own = request.clone();
        let name = "Service-Worker-Navigation-Preload".to_owned();
        own.headers.push((name, value));
        own.initiator = http::AHEAD;
        let object = http::show_request(web, own, Guard::Immutable).ok()?;
        let promise = http::send(web, object).ok()?.as_object()?;
        mark_handled(promise);
        Some(promise)
    });
    let preload = preload.unwrap_or_else(|| web.resolved(Value::UNDEFINED));
    let Ok(shown) = http::show_request(web, request, Guard::Immutable) else {
        web.take_exception();
        return;
    };
    let handled = web.new_promise();
    mark_handled(handled);
    let fields = [
        ("request", shown.into()),
        ("preloadResponse", preload.into()),
        ("clientId", web.text(&asked.client)),
        ("resultingClientId", web.text(&asked.resulting)),
        ("handled", handled.into()),
    ];
    let interface = Interface::named("FetchEvent");
    let made = event::new_event(web, interface, "fetch", flag::CANCELABLE, &fields);
    let kind = Kind::Fetch {
        reply: asked.reply,
        url,
        handled,
        is_taken: false,
        stream: None,
    };
    run(web, made, kind);
}

/// Stops what is done for a request nobody waits for anymore.
fn forget(web: &Web, wanted: &Reply) {
    let is_it = |reply: &Reply| reply.1 == wanted.1 && Arc::ptr_eq(&reply.0, &wanted.0);
    let early = {
        let mut early = own(web).early.borrow_mut();
        let place = early.iter().position(|asked| is_it(&asked.reply));
        place.map(|at| early.remove(at))
    };
    if early.is_some() {
        open(&web.shared.services).end_event(&own(web).version);
        return;
    }
    let found = own(web)
        .running
        .borrow()
        .iter()
        .find_map(|one| match &one.kind {
            Kind::Fetch { reply, stream, .. } if is_it(reply) => Some((one.event, *stream)),
            _ => None,
        });
    let Some((made, stream)) = found else { return };
    if let Some(stream) = stream {
        let reason = new_exception(web, "AbortError", "The user aborted a request.");
        mark_handled(readable::cancel(web, stream, reason.into()));
        web.checkpoint();
        return;
    }
    let request = web.field(event::event(&made).fields.get(), "request");
    if let Some(request) = request.as_object() {
        let reason = new_exception(web, "AbortError", "The user aborted a request.");
        abort::abort(web, http::signal_of(request), reason.into());
        web.checkpoint();
    }
}

/// Hands over a part of the body of an answer, with the event.
fn pass_on(web: &Web, held: &streams::Held, piece: Piece) {
    let made = streams::object(held[0]);
    let is_last = !matches!(piece, Piece::Data(_));
    let reply = with(web, made, |one| match &one.kind {
        Kind::Fetch { reply, .. } => Some(reply.clone()),
        _ => None,
    });
    if let Some((mailbox, ticket)) = reply.flatten() {
        tell(&mailbox, News::Piece(ticket, piece));
    }
    if is_last {
        with(web, made, |one| one.pending -= 1);
        end_if_over(web, made);
    }
}

/// Answers a request with the head of a `Response` and hands over its body as it
/// comes. Returns whether the body is a stream.
fn respond_in_parts(web: &Web, made: Obj, response: Obj) -> bool {
    let url = with(web, made, |one| match &one.kind {
        Kind::Fetch { url, .. } => Some(url.clone()),
        _ => None,
    });
    let packed = http::pack(web, response, Value::NULL);
    let Some(mut head) = url.flatten().and_then(|url| packed.into_response(&url)) else {
        return false;
    };
    if !http::is_streamed(response) {
        return false;
    }
    head.is_partial = true;
    with(web, made, |one| one.pending += 1);
    reply_to(web, made, Answer::Give(Box::new(head)));
    let found = http::stream_body(web, response, streams::held([made.into()]), pass_on);
    with(web, made, |one| {
        if let Kind::Fetch { stream, .. } = &mut one.kind {
            *stream = found;
        }
    });
    true
}

/// Answers a request with what the program returned for it.
fn respond(web: &Web, made: Obj, value: Value) {
    let fail = |why: &str| reply_to(web, made, Answer::Fail(why.to_owned()));
    if !http::is_response(value) {
        return fail("the service worker answered with something that is no Response");
    }
    let response = streams::object(value);
    if http::check_unused(web, response).is_err() {
        web.take_exception();
        return fail("the service worker answered with a Response that was read");
    }
    if respond_in_parts(web, made, response) {
        return;
    }
    let body = http::read_body(web, response);
    let held = streams::held([made.into(), value]);
    with(web, made, |one| one.pending += 1);
    web.when_settled(body, held, |vm, body, held| {
        let web = Web::of(vm);
        let (made, response) = (streams::object(held[0]), streams::object(held[1]));
        let url = with(web, made, |one| match &one.kind {
            Kind::Fetch { url, .. } => Some(url.clone()),
            _ => None,
        });
        let packed = body.map(|body| http::pack(web, response, body));
        let found = match (packed, url.flatten()) {
            (Ok(packed), Some(url)) => packed.into_response(&url),
            _ => None,
        };
        let answer = match found {
            Some(found) => Answer::Give(Box::new(found)),
            None => Answer::Fail("the service worker answered with a failure".to_owned()),
        };
        reply_to(web, made, answer);
        with(web, made, |one| one.pending -= 1);
        end_if_over(web, made);
    });
}

/// `respondWith`
fn respond_with(web: &Web, this: Obj, args: &[Value]) -> Result {
    let taken = with(web, this, |one| match &mut one.kind {
        Kind::Fetch { is_taken, .. } if one.is_dispatching => {
            Some(std::mem::replace(is_taken, true))
        }
        _ => None,
    });
    let message = match taken.flatten() {
        Some(false) => {
            let own = event::event(&this);
            own.put(flag::STOPPED | flag::STOPPED_NOW, true);
            let promise = web.promise_of(args[0])?;
            web.when_settled(promise, streams::held([this.into()]), |vm, result, held| {
                let web = Web::of(vm);
                let made = streams::object(held[0]);
                match result {
                    Ok(value) => respond(web, made, value),
                    Err(_) => {
                        let why = "the promise of the service worker was rejected".to_owned();
                        reply_to(web, made, Answer::Fail(why));
                    }
                }
            });
            extend(web, this, promise);
            return Ok(Value::UNDEFINED);
        }
        Some(true) => "The event has already been responded to.",
        None => "The event handler is already finished.",
    };
    Err(web.fail_dom("InvalidStateError", message))
}

/// `waitUntil`
fn wait_until(web: &Web, this: Obj, args: &[Value]) -> Result {
    let is_active = with(web, this, |one| one.is_dispatching || one.pending > 0);
    if is_active != Some(true) {
        let message = "The event handler is already finished and no extend lifetime promises are outstanding.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let promise = web.promise_of(args[0])?;
    extend(web, this, promise);
    Ok(Value::UNDEFINED)
}

/// Returns the windows and workers of the origin.
fn match_all(web: &Web, _: Obj, args: &[Value]) -> Result {
    let all = web.flag(args[0], "includeUncontrolled");
    let kind = web.string_field(args[0], "type");
    let kind = kind.unwrap_or_else(|| "window".to_owned());
    let found = open(&web.shared.services).clients(&own(web).version, all);
    let list = web.new_array(&[]);
    for seen in found {
        if kind == "all" || kind == seen.kind {
            web.push(list, client_object(web, seen).into());
        }
    }
    web.freeze(list);
    Ok(list.into())
}

/// Takes a client to another address.
fn navigate(web: &Web, this: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    let fail = |message: &str| Err(web.fail(ErrorKind::Type, message));
    let Some(url) = web.resolve_plain_url(web.document(), &text) else {
        return fail(&format!("'{text}' is not a valid URL."));
    };
    if url.scheme() == "about" {
        return fail(&format!("'{url}' cannot navigate."));
    }
    let seen = client(&this);
    let version = &own(web).version;
    let (ticket, promise) = wait(web);
    let reply = (Arc::clone(&web.mailbox), ticket);
    let registry = open(&web.shared.services);
    let is_own = registry
        .controller(seen.number)
        .is_some_and(|own| own.id == version.id);
    if !is_own {
        drop(registry);
        return fail("This service worker is not the client's active service worker.");
    }
    registry.tell_visitor(seen.number, News::Navigate(seen.number, url, reply));
    Ok(promise.into())
}

/// Ends a service worker: answers requests nobody handles anymore.
pub fn end(web: &Web) {
    let Some(own) = &web.scope().worker().service else {
        return;
    };
    let mut replies: Vec<Reply> = Vec::new();
    for note in web.mailbox.close() {
        if let Note::Service(News::Ask(asked)) = note {
            replies.push(asked.reply);
        }
    }
    replies.extend(own.early.take().into_iter().map(|asked| asked.reply));
    for one in own.running.take() {
        if let Kind::Fetch { reply, .. } = one.kind {
            replies.push(reply);
        }
    }
    for (mailbox, ticket) in replies {
        let answer = Answer::Fail("the service worker ended".to_owned());
        tell(&mailbox, News::Answer(ticket, answer));
    }
}

/// Fails because only a user may cause something.
fn needs_user(web: &Web, what: &str) -> Result {
    let message = format!("Not allowed to {what} a window.");
    Err(web.fail_dom("InvalidAccessError", &message))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "ServiceWorkerGlobalScope",
        &[
            call("clients", |web, this, _| {
                web.kept(this, "clients", || {
                    Ok(web.new_platform(Interface::named("Clients"), ()))
                })
            }),
            call("registration", |web, _, _| {
                Ok(registration_object(web, own(web).version.registration).into())
            }),
            call("serviceWorker", |web, _, _| {
                Ok(worker_object(web, &own(web).version).into())
            }),
            call("skipWaiting", |web, _, _| {
                let version = &own(web).version;
                version.skips.store(true, Ordering::Release);
                open(&web.shared.services).try_activate(version.registration);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    ("ExtendableEvent", &[call("waitUntil", wait_until)]),
    (
        "InstallEvent",
        &[call("addRoutes", |web, _, _| {
            let message = "Static routes are not supported.";
            Err(web.fail_dom("NotSupportedError", message))
        })],
    ),
    ("FetchEvent", &[call("respondWith", respond_with)]),
    (
        "ExtendableMessageEvent",
        &[call("ports", |web, this, _| {
            let ports = web.field(event::event(&this).fields.get(), "ports");
            if ports.is_object() {
                return Ok(ports);
            }
            let list = web.new_array(&[]);
            web.freeze(list);
            Ok(list.into())
        })],
    ),
    (
        "Clients",
        &[
            call("get", |web, _, args| {
                let id = web.string(args[0]);
                let found = open(&web.shared.services).clients(&own(web).version, true);
                let found = found.into_iter().find(|seen| seen.id == id);
                Ok(found.map_or(Value::UNDEFINED, |seen| client_object(web, seen).into()))
            }),
            call("matchAll", match_all),
            call("claim", |web, _, _| {
                let version = &own(web).version;
                if ![State::Activating, State::Activated].contains(&version.state()) {
                    let message = "Only the active worker can claim clients.";
                    return Err(web.fail_dom("InvalidStateError", message));
                }
                open(&web.shared.services).claim(version);
                Ok(Value::UNDEFINED)
            }),
            call("openWindow", |web, _, args| {
                let text = web.string(args[0]);
                if web.resolve_plain_url(web.document(), &text).is_none() {
                    let message = format!("'{text}' is not a valid URL.");
                    return Err(web.fail(ErrorKind::Type, &message));
                }
                needs_user(web, "open")
            }),
        ],
    ),
    (
        "Client",
        &[
            call("url", |web, this, _| {
                Ok(web.text(&client(&this).url.to_string()))
            }),
            call(
                "frameType",
                |web, this, _| Ok(web.text(client(&this).frame)),
            ),
            call("id", |web, this, _| Ok(web.text(&client(&this).id))),
            call("type", |web, this, _| Ok(web.text(client(&this).kind))),
            call("postMessage", |web, this, args| {
                let given = given_in(web, args[1]);
                let message = Message::pack(web, args[0], &given)?;
                let number = client(&this).number;
                let from = Arc::clone(&own(web).version);
                let news = News::Message(number, message, from);
                open(&web.shared.services).tell_visitor(number, news);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "WindowClient",
        &[
            call("visibilityState", |web, _, _| Ok(web.text("visible"))),
            call("focused", |_, this, _| Ok(client(&this).is_focused.into())),
            call("ancestorOrigins", |web, this, _| {
                web.kept(this, "ancestorOrigins", || {
                    let around = client(&this).around.iter();
                    let around: Vec<Value> = around.map(|own| web.text(own)).collect();
                    let list = web.new_array(&around);
                    web.freeze(list);
                    Ok(list)
                })
            }),
            call("focus", |web, _, _| needs_user(web, "focus")),
            call("navigate", navigate),
        ],
    ),
];

/// Changes the request for the script of a service worker to what servers are
/// told about it.
pub fn dress(request: &mut crate::fetching::Request) {
    request.redirect = Redirect::Manual;
    let mut add = |name: &str, value: &str| {
        request
            .own_headers
            .push((name.to_owned(), value.to_owned()));
    };
    add("Service-Worker", "script");
    add("Cache-Control", "max-age=0");
}
