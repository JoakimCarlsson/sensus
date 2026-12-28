//! Frames and their documents: the `Page` domain.

use crate::agent::{Agent, Command, Frame, Preload, Session, Topic, Visit};
use crate::deep::Maker;
use crate::message::{self, Answer, fail, invalid, is_set, nothing, text, timestamp, unknown};
use dom::NodeRef;
use js::object::Obj;
use js::value::Value;
use json::{Json, object};
use net::{Head, Headers};
use page::Tap;
use page::tap::Login;
use std::rc::Rc;
use std::time::Instant;
use url::Url;
use web::Web;
use web::dialog::Question;
use web::document::Ready;
use web::fetching::{Mode, Request, Response};
use web::navigation::{How, Opening};
use web::passkeys::Passkey;
use web::watch::Watcher;
use web::worker::Failure;

/// Runs a command. Returns nothing if the answer comes later.
pub fn run(
    agent: &Rc<Agent>,
    session: &Rc<Session>,
    name: &str,
    command: &Command,
) -> Option<Answer> {
    let params = &command.params;
    let answer = match name {
        "enable" => {
            session.follow(Topic::Page, true);
            session
                .follows_files
                .set(is_set(params, "enableFileChooserOpenedEvent"));
            Ok(nothing())
        }
        "disable" => {
            session.follow(Topic::Page, false);
            Ok(nothing())
        }
        "setLifecycleEventsEnabled" => {
            follow_lifecycle(agent, session, is_set(params, "enabled"));
            Ok(nothing())
        }
        "getFrameTree" => Ok(object! { "frameTree": tree(agent, session.place) }),
        "getResourceTree" => {
            let mut tree = tree(agent, session.place);
            tree.set("resources", Json::Array(Vec::new()));
            Ok(object! { "frameTree": tree })
        }
        "navigate" => return navigate(agent, session, command).transpose(),
        "reload" => {
            if let Some(window) = agent.window_at(session.place) {
                agent.is_going.set(true);
                if is_set(params, "ignoreCache") {
                    agent.loader().reload_anew();
                }
                agent.web().reload(window, is_set(params, "ignoreCache"));
                agent.is_going.set(false);
            }
            Ok(nothing())
        }
        "stopLoading" => {
            for place in inside(agent, session.place) {
                if let Some(window) = agent.window_at(place) {
                    agent.web().stop_visit(window);
                }
            }
            Ok(nothing())
        }
        "getNavigationHistory" => history(agent, session),
        "navigateToHistoryEntry" => visit_entry(agent, session, params),
        "resetNavigationHistory" => Ok(nothing()),
        "addScriptToEvaluateOnNewDocument" => add_script(agent, session, params),
        "removeScriptToEvaluateOnNewDocument" => text(params, "identifier").map(|name| {
            let mut scripts = session.scripts.borrow_mut();
            scripts.retain(|script| script.name != name);
            nothing()
        }),
        "createIsolatedWorld" => create_world(agent, session, params),
        "setDocumentContent" => set_content(agent, session, params),
        "handleJavaScriptDialog" => fail("No dialog is showing"),
        "close" => {
            agent.close(session.place);
            Ok(nothing())
        }
        "setInterceptFileChooserDialog" => {
            session.intercepts_files.set(is_set(params, "enabled"));
            session.cancels_files.set(is_set(params, "cancel"));
            Ok(nothing())
        }
        "getLayoutMetrics" => crate::capture::metrics(agent, session),
        "captureScreenshot" => crate::capture::screenshot(agent, session, params),
        "printToPDF" => crate::print::to_pdf(agent, session, params),
        "setBypassCSP" => {
            agent.web().bypasses_csp.set(is_set(params, "enabled"));
            Ok(nothing())
        }
        "startScreencast" => {
            crate::capture::start(session, params);
            Ok(nothing())
        }
        "stopScreencast" => {
            session.cast.replace(None);
            Ok(nothing())
        }
        "screencastFrameAck" => {
            crate::capture::acknowledge(session);
            Ok(nothing())
        }
        "bringToFront" => {
            agent
                .host
                .activated(agent.engine, agent.top_of(session.place));
            Ok(nothing())
        }
        "setFontFamilies"
        | "setFontSizes"
        | "setWebLifecycleState"
        | "setAdBlockingEnabled"
        | "setPrerenderingAllowed"
        | "clearCompilationCache"
        | "setRPHRegistrationMode"
        | "setSPCTransactionMode" => Ok(nothing()),
        _ => unknown(&command.method),
    };
    Some(answer)
}

/// Returns the places of a frame and those in it, outer ones first, without
/// those that are shown apart.
fn inside(agent: &Agent, place: u32) -> Vec<u32> {
    let mut found = under(agent, place);
    found.retain(|one| *one == place || agent.root_of(*one) == agent.root_of(place));
    found
}

/// Returns the places of a frame and all in it, outer ones first.
fn under(agent: &Agent, place: u32) -> Vec<u32> {
    let mut found = vec![place];
    let mut at = 0;
    while at < found.len() {
        let frames = agent.kept.frames.borrow();
        let inner = frames
            .iter()
            .filter(|frame| frame.parent == Some(found[at]));
        let inner: Vec<u32> = inner.map(|frame| frame.place).collect();
        found.extend(inner);
        at += 1;
    }
    found
}

/// Tells a session how far documents are from now on, and how far they are.
fn follow_lifecycle(agent: &Agent, session: &Session, is_on: bool) {
    if !session.follow(Topic::Lifecycle, is_on) || !is_on {
        return;
    }
    for place in inside(agent, session.place) {
        let known = agent.frame(place, |frame| (frame.ticket, frame.states.clone()));
        let Some((ticket, states)) = known else {
            continue;
        };
        for (state, time) in states {
            let shown = agent.lifecycle(place, ticket, state, time);
            session.send("Page.lifecycleEvent", shown);
        }
    }
}

/// Describes a frame.
fn describe(agent: &Agent, place: u32) -> Json {
    let known = agent.frame(place, |frame| {
        let mime = frame.mime.clone();
        (
            frame.window,
            frame.parent,
            frame.ticket,
            mime,
            frame.is_blank,
        )
    });
    let Some((window, parent, ticket, mime, is_blank)) = known else {
        return nothing();
    };
    let web = agent.web();
    let scope = web.scope_of(window).expect("frames are windows");
    let own = web::document::info(scope.document());
    let broken = own.filter(|own| own.is_broken.get());
    let unreachable = broken.map(|own| own.url.borrow().to_string());
    let url = own.map(|own| own.url.borrow().clone());
    let url = url.filter(|_| unreachable.is_none());
    let fragment = url.as_ref().and_then(|url| url.fragment());
    let fragment = fragment.map(|fragment| format!("#{fragment}"));
    let address = url.as_ref().map(address_of).unwrap_or_default();
    let origin = scope.origin.borrow().text().to_owned();
    let mut shown = object! {
        "id": agent.frame_id(place),
        "loaderId": agent.loader_id(ticket),
        "url": if is_blank { String::new() } else { address },
        "domainAndRegistry": "",
        "securityOrigin": if origin == "null" { "://".to_owned() } else { origin },
        "mimeType": mime,
        "adFrameStatus": object! { "adFrameType": "none" },
        "secureContextType": if scope.is_secure.get() { "Secure" } else { "InsecureScheme" },
        "crossOriginIsolatedContextType": match scope.is_isolated.get() {
            true => "Isolated",
            false => "NotIsolated",
        },
        "gatedAPIFeatures": Json::Array(Vec::new()),
    };
    if let Some(unreachable) = unreachable {
        shown.set("url", "chrome-error://chromewebdata/");
        shown.set("unreachableUrl", unreachable);
    }
    if let Some(fragment) = fragment {
        shown.set("urlFragment", fragment);
    }
    if let Some(parent) = parent {
        shown.set("parentId", agent.frame_id(parent));
        let name = scope.window().name.borrow().clone();
        let id = scope.window().frame.get().and_then(|frame| {
            let element = frame.as_element()?;
            let id = element.attribute(dom::name::id)?;
            Some(id.to_string())
        });
        let name = match name.is_empty() {
            true => id.unwrap_or_default(),
            false => name,
        };
        shown.set("name", name);
    }
    shown
}

/// Returns an address without its fragment.
fn address_of(url: &Url) -> String {
    let mut url = url.clone();
    url.set_raw_fragment(None);
    url.to_string()
}

/// Describes a frame and those in it.
fn tree(agent: &Agent, place: u32) -> Json {
    let mut shown = object! { "frame": describe(agent, place) };
    let inner: Vec<u32> = {
        let frames = agent.kept.frames.borrow();
        let inner = frames
            .iter()
            .filter(|frame| frame.parent == Some(place) && !frame.is_remote);
        inner.map(|frame| frame.place).collect()
    };
    if !inner.is_empty() {
        let inner = inner.into_iter().map(|place| tree(agent, place));
        shown.set("childFrames", Json::Array(inner.collect()));
    }
    shown
}

/// Goes to an address.
fn navigate(
    agent: &Agent,
    session: &Rc<Session>,
    command: &Command,
) -> Result<Option<Json>, message::Failure> {
    let params = &command.params;
    let place = agent.place_in(session, params)?;
    let address = text(params, "url")?;
    let Some(url) = Url::parse(address, None) else {
        return fail("Cannot navigate to invalid URL");
    };
    if url.scheme() == "chrome" && url.hostname() == "crash" {
        agent.emit_all(place, "Inspector.targetCrashed", nothing);
        agent.host.crashed(agent.engine, agent.top_of(place));
        return Ok(None);
    }
    let window = agent.window_at(place).expect("the place was checked");
    let web = agent.web();
    let mut request = Request::get(url, "document");
    request.mode = Mode::Navigate;
    if let Some(referrer) = params.get("referrer").as_str() {
        request.referrer = Url::parse(referrer, None);
        "unsafe-url".clone_into(&mut request.policy);
    }
    let before = current_ticket(web, window);
    web.note_address_given(window, false);
    agent.is_going.set(true);
    let may_leave = web.send(window, window, request, How::Push);
    agent.is_going.set(false);
    let ticket = current_ticket(web, window);
    let mut shown = object! { "frameId": agent.frame_id(place) };
    if !may_leave {
        shown.set("loaderId", agent.loader_id(before));
        shown.set("errorText", "net::ERR_ABORTED");
        return Ok(Some(shown));
    }
    if ticket == before {
        return Ok(Some(shown));
    }
    web.note_address_given(window, true);
    shown.set("loaderId", agent.loader_id(ticket));
    agent.visits.borrow_mut().push(Visit {
        ticket,
        command: command.id,
        session: Rc::clone(session),
        place,
        since: None,
    });
    Ok(None)
}

/// Describes the size a program wants of a new window, as clients read it.
fn features(how: Opening) -> Json {
    let names = ["width", "height"].into_iter().zip(how.bounds);
    let given = names.filter(|(_, size)| *size > 0);
    let given = given.map(|(name, size)| Json::from(format!("{name}={size}")));
    Json::Array(given.collect())
}

/// Returns the number of the last request for a document of a window.
fn current_ticket(web: &Web, window: Obj) -> u32 {
    let scope = web.scope_of(window).expect("the object is a window");
    scope.window().place.visit.get()
}

/// Lists what a window showed.
fn history(agent: &Agent, session: &Session) -> Answer {
    let Some(window) = agent.window_at(session.place) else {
        return fail("Not attached to an active page");
    };
    let (at, entries) = agent.web().history(window);
    let title = agent
        .web()
        .scope_of(window)
        .map(|scope| web::document::title_of(scope.document()))
        .unwrap_or_default();
    let shown = entries.iter().enumerate().map(|(index, (_, url))| {
        object! {
            "id": index,
            "url": url.clone(),
            "userTypedURL": url.clone(),
            "title": if index == at { title.clone() } else { String::new() },
            "transitionType": "typed",
        }
    });
    Ok(object! { "currentIndex": at, "entries": Json::Array(shown.collect()) })
}

/// Goes to something a window showed.
fn visit_entry(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let Some(window) = agent.window_at(session.place) else {
        return fail("Not attached to an active page");
    };
    let wanted = message::number(params, "entryId")?;
    let (at, entries) = agent.web().history(window);
    if wanted < 0.0 || wanted as usize >= entries.len() {
        return invalid("No entry with passed id");
    }
    let by = wanted as i32 - i32::try_from(at).unwrap_or(0);
    agent.is_going.set(true);
    agent.web().traverse(window, by);
    agent.is_going.set(false);
    Ok(nothing())
}

/// Adds a program for new documents.
fn add_script(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let source = text(params, "source")?.to_owned();
    let world = params.get("worldName").as_str();
    let world = world.filter(|name| !name.is_empty()).map(str::to_owned);
    let name = agent.next().to_string();
    let channels = params.get("channels");
    let script = Rc::new(Preload {
        name: name.clone(),
        source,
        world,
        channels: (!channels.is_null()).then(|| channels.clone()),
    });
    let is_blank = agent.frame(session.place, |frame| frame.is_blank);
    if is_set(params, "runImmediately") && is_blank == Some(false) {
        for place in inside(agent, session.place) {
            if let Some(window) = agent.window_at(place) {
                agent.preload(session, window, &script);
            }
        }
    }
    session.scripts.borrow_mut().push(script);
    Ok(object! { "identifier": name })
}

/// Makes a world of its own in a frame.
fn create_world(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let place = agent.place_in(session, params)?;
    let window = agent.window_at(place).expect("the place was checked");
    let name = params.get("worldName").as_str().unwrap_or("");
    let id = agent.add_context(window, Some(name));
    Ok(object! { "executionContextId": id })
}

/// Replaces the content of a document.
fn set_content(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let place = agent.place_in(session, params)?;
    let window = agent.window_at(place).expect("the place was checked");
    let html = text(params, "html")?;
    let web = agent.web();
    let realm = web.realm_of_window(window);
    agent.frame(place, |frame| frame.states.clear());
    agent.reach(place, "init");
    let written = web.probe(realm, || {
        let source = "(html) => { document.open(); document.write(html); document.close(); }";
        let function = web.run_script(source.as_bytes(), "")?;
        web.call(function, Value::UNDEFINED, &[web.text(html)])
    });
    match written {
        Ok(_) => Ok(nothing()),
        Err(error) => fail(web.show(error)),
    }
}

impl Agent {
    /// Closes a window soon.
    fn close(&self, place: u32) {
        if let Some(window) = self.window_at(place) {
            let outer = self.web().outer_of(window).as_object();
            let outer = outer.expect("windows have one");
            self.web().queue_task(vec![outer.erase()], |web, held| {
                let outer: Obj = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
                if web.ask_to_leave(web.inner_of(outer)) {
                    web.close_top(outer);
                }
            });
        }
    }

    /// Notes the frame of a window.
    pub fn add_frame(&self, window: Obj) {
        let web = self.web();
        let place = web.place_number(window);
        let scope = web.scope_of(window).expect("the object is a global");
        let parent = scope.window.as_ref().and_then(|own| own.parent.get());
        let parent = parent.map(|parent| web.place_number(parent));
        let around = parent
            .and_then(|parent| self.frame(parent, |frame| (frame.site.clone(), frame.is_apart)));
        let (site, is_apart) = around.unwrap_or_else(|| {
            let origin = scope.origin.borrow();
            let site = (!origin.is_opaque()).then(|| origin.site());
            (site.unwrap_or_default(), false)
        });
        let frame = Frame {
            place,
            parent,
            window,
            ticket: 0,
            states: Vec::new(),
            loads: 0,
            quiet_since: Instant::now(),
            mime: "text/html".to_owned(),
            is_blank: true,
            site,
            is_apart,
            is_remote: false,
        };
        self.kept.frames.borrow_mut().push(frame);
    }

    /// Notes what site a new document belongs to. A frame that now belongs to
    /// another one than the frame around it is shown apart from it, and clients
    /// are told before its document is.
    fn settle_site(self: &Rc<Self>, window: Obj, response: &Response) {
        let web = self.web();
        let place = web.place_number(window);
        let known = self.frame(place, |frame| {
            (frame.parent, frame.site.clone(), frame.is_remote)
        });
        let Some((parent, mut site, was_remote)) = known else {
            return;
        };
        if response.status == 0 {
            return;
        }
        let scope = web.scope_of(window).expect("frames are windows");
        if ["http", "https"].contains(&response.url.scheme()) {
            if let Some(origin) = web::origin::Origin::of(&response.url) {
                site = origin.site();
            }
        } else if parent.is_none() && response.url.scheme() != "about" {
            site = scope.origin.borrow().site();
        }
        let around = parent
            .and_then(|parent| self.frame(parent, |frame| (frame.site.clone(), frame.is_apart)));
        let is_apart = web.is_apart(window) || around.as_ref().is_some_and(|around| around.1);
        let is_remote = around
            .is_some_and(|around| !around.0.is_empty() && around != (site.clone(), is_apart))
            && self.host.splits_frames();
        self.frame(place, |frame| {
            frame.site = site;
            frame.is_apart = is_apart;
            frame.is_remote = is_remote;
        });
        let Some(parent) = parent.filter(|_| is_remote != was_remote) else {
            return;
        };
        let params = || {
            object! {
                "frameId": self.frame_id(place),
                "parentFrameId": self.frame_id(parent),
            }
        };
        if !is_remote {
            self.emit(place, Topic::Page, "Page.frameAttached", params);
            self.host.joined(self.engine, place);
            return;
        }
        self.frame(place, |frame| {
            frame.window = window;
            frame.is_blank = true;
            frame.states.clear();
        });
        let around = self.root_of(parent);
        let url = response.url.to_string();
        let waits = self.host.isolated(self.engine, place, parent, around, &url);
        self.emit(parent, Topic::Page, "Page.frameDetached", || {
            object! { "frameId": self.frame_id(place), "reason": "swap" }
        });
        if waits {
            self.hold_apart(place);
        }
    }

    /// Tells clients that a window stays empty. They may be told later that it
    /// is loaded. Without an address it is reported as having shown nothing.
    pub fn show_blank(&self, window: Obj, is_loaded: bool, has_address: bool) {
        let place = self.web().place_number(window);
        self.frame(place, |frame| {
            frame.is_blank = !has_address;
        });
        let told = |method: &str| {
            if is_loaded {
                self.emit(place, Topic::Page, method, || {
                    object! { "frameId": self.frame_id(place) }
                });
            }
        };
        told("Page.frameStartedLoading");
        self.emit(place, Topic::Page, "Page.frameNavigated", || {
            object! { "frame": describe(self, place), "type": "Navigation" }
        });
        self.preload_all(window, place);
        let states = ["init", "commit", "DOMContentLoaded", "load"];
        for state in states.into_iter().take(if is_loaded { 4 } else { 3 }) {
            self.reach(place, state);
        }
        told("Page.frameStoppedLoading");
    }

    /// Runs a program of a client in a document that is new.
    fn preload(&self, session: &Session, window: Obj, script: &Preload) {
        let web = self.web();
        let realm = match script.world.as_deref() {
            Some(name) => {
                self.add_context(window, Some(name));
                web.world(window, name)
            }
            None => web.realm_of_window(window),
        };
        web.nested(|| {
            web.enter(realm, || {
                let Some(channels) = &script.channels else {
                    return web.run_script(script.source.as_bytes(), "");
                };
                let maker = Maker {
                    agent: self,
                    session,
                    place: web.place_number(window),
                };
                let list = web.new_array(&[]);
                for channel in channels.items() {
                    web.push(list, maker.channel(channel.get("value")));
                }
                let source = format!("({}\n)", script.source);
                let function = web.run_script(source.as_bytes(), "")?;
                web.call(function, Value::UNDEFINED, list.dense())
            })
        });
    }

    /// Runs a program of an extension in a document.
    pub fn add_program(&self, window: Obj, world: Option<&str>, source: &str) {
        let web = self.web();
        let realm = match world {
            Some(name) => {
                self.add_context(window, Some(name));
                web.world(window, name)
            }
            None => web.realm_of_window(window),
        };
        web.nested(|| web.enter(realm, || web.run_script(source.as_bytes(), "")));
    }

    /// Runs all programs of clients in a document that is new.
    fn preload_all(&self, window: Obj, place: u32) {
        self.extend(window, place, true);
        let root = self.root_of(place);
        let sessions = self.sessions.borrow().clone();
        for session in sessions.iter().filter(|session| session.place == root) {
            let scripts = session.scripts.borrow().clone();
            for script in scripts {
                self.preload(session, window, &script);
            }
        }
    }

    /// Answers the commands that asked for a document.
    pub fn visited(&self, place: u32, ticket: u32, why: Option<&str>) {
        let done: Vec<_> = {
            let mut visits = self.visits.borrow_mut();
            visits
                .extract_if(.., |visit| visit.ticket == ticket)
                .collect()
        };
        for Visit {
            command: id,
            session,
            ..
        } in done
        {
            let mut shown = object! {
                "frameId": self.frame_id(place),
                "loaderId": self.loader_id(ticket),
            };
            if let Some(why) = why {
                shown.set("errorText", why);
                if self.is_download.replace(false) {
                    shown.set("isDownload", true);
                }
            }
            self.answer(&session, id, Ok(shown));
        }
    }

    /// Tells the browser what a window shows.
    fn tell_target(&self, place: u32) {
        let Some(window) = self.window_at(place) else {
            return;
        };
        let scope = self.web().scope_of(window).expect("frames are windows");
        let Some(own) = web::document::info(scope.document()) else {
            return;
        };
        let title = web::document::title_of(scope.document());
        self.host
            .changed(self.engine, place, &title, &own.url.borrow().to_string());
    }
}

/// Follows a page for its agent.
pub struct Eyes(pub std::rc::Weak<Agent>);

impl Eyes {
    /// Does something with the agent as long as it is there.
    fn with<R: Default>(&self, body: impl FnOnce(&Rc<Agent>) -> R) -> R {
        self.0
            .upgrade()
            .map_or_else(R::default, |agent| body(&agent))
    }
}

impl Watcher for Eyes {
    fn tree_changed(&self, _: &Web, target: NodeRef, change: &web::observer::Change) {
        self.with(|agent| {
            for session in agent.sessions.borrow().iter() {
                crate::nodes::tree_changed(agent, session, target, change);
            }
        });
    }

    fn attribute_changed(&self, _: &Web, node: NodeRef, name: &str, value: Option<&str>) {
        self.with(|agent| {
            for session in agent.sessions.borrow().iter() {
                crate::nodes::attribute_changed(agent, session, node, name, value);
            }
        });
    }

    fn window_shown(&self, web: &Web, global: Obj, response: Option<&Response>) {
        self.with(|agent| {
            let place = web.place_number(global);
            let ticket = current_ticket(web, global);
            let is_new = agent.window_at(place).is_none();
            if is_new {
                agent.add_frame(global);
                let parent = agent.frame(place, |frame| frame.parent).flatten();
                if let Some(parent) = parent {
                    agent.emit(place, Topic::Page, "Page.frameAttached", || {
                        object! {
                            "frameId": agent.frame_id(place),
                            "parentFrameId": agent.frame_id(parent),
                        }
                    });
                }
            }
            if let Some(response) = response {
                agent.settle_site(global, response);
            }
            agent.frame(place, |frame| {
                frame.window = global;
                frame.ticket = ticket;
                frame.states.clear();
                if let Some(response) = response {
                    frame.is_blank = false;
                    let mime = response.header("content-type").unwrap_or("text/html");
                    let mime = mime.split(';').next().unwrap_or("").trim();
                    mime.clone_into(&mut frame.mime);
                }
            });
            if response.is_some() && agent.top_of(place) == place {
                agent.forget_bodies(&agent.loader_id(ticket));
            }
            if response.is_some() {
                agent.reach(place, "init");
                agent.emit(place, Topic::Page, "Page.frameNavigated", || {
                    object! { "frame": describe(agent, place), "type": "Navigation" }
                });
                agent.reach(place, "commit");
                agent.visited(place, ticket, None);
            }
            agent.add_context(global, None);
            if response.is_some() || agent.top_of(place) == place {
                agent.preload_all(global, place);
            }
            if agent.root_of(place) == place {
                agent.tell_target(place);
            }
        });
    }

    fn stays_blank(&self, web: &Web, global: Obj, has_address: bool) {
        self.with(|agent| {
            let place = web.place_number(global);
            agent.show_blank(global, agent.top_of(place) != place, has_address);
        });
    }

    fn downloads(&self, web: &Web, global: Obj, _: &Request, response: &Response, name: &str) {
        self.with(|agent| {
            agent.is_download.set(true);
            let place = web.place_number(global);
            let name = web::mime::download_name(response, name);
            let url = response.url.to_string();
            let body = &response.body;
            agent
                .host
                .downloaded(agent.engine, place, &url, &name, body);
        });
    }

    fn download_failed(&self, web: &Web, global: Obj, url: &str, name: &str) {
        self.with(|agent| {
            let place = web.place_number(global);
            agent.host.download_failed(agent.engine, place, url, name);
        });
    }

    fn window_gone(&self, web: &Web, global: Obj) {
        self.with(|agent| {
            agent.drop_contexts(global);
            let place = web.place_number(global);
            if agent.root_of(place) == place && !web.is_closing(global) {
                agent.emit(
                    place,
                    Topic::Runtime,
                    "Runtime.executionContextsCleared",
                    nothing,
                );
            }
        });
    }

    fn frame_gone(&self, web: &Web, global: Obj) {
        self.with(|agent| {
            let place = web.place_number(global);
            let mut gone = under(agent, place);
            gone.reverse();
            for place in gone {
                let known = agent.frame(place, |frame| (frame.parent, frame.is_remote));
                let around = known.and_then(|(parent, is_remote)| parent.filter(|_| is_remote));
                if around.is_some() {
                    agent.host.joined(agent.engine, place);
                }
                if !web.is_closing(global) {
                    let at = around.unwrap_or(place);
                    agent.emit(at, Topic::Page, "Page.frameDetached", || {
                        object! { "frameId": agent.frame_id(place), "reason": "remove" }
                    });
                }
                agent
                    .kept
                    .frames
                    .borrow_mut()
                    .retain(|frame| frame.place != place);
            }
        });
    }

    fn chooses_files(&self, web: &Web, node: dom::NodeRef) -> bool {
        self.with(|agent| {
            let Some(window) = web.global_for(node.owner()) else {
                return false;
            };
            let place = web.place_number(window);
            let top = agent.root_of(place);
            let is_many = node
                .as_element()
                .is_some_and(|own| own.has_attribute(dom::name::multiple));
            let sessions = agent.sessions.borrow().clone();
            let mut is_taken = false;
            let mut is_canceled = false;
            for session in sessions.iter().filter(|session| session.place == top) {
                let intercepts = session.intercepts_files.get();
                is_taken |= intercepts;
                is_canceled |= intercepts && session.cancels_files.get();
                if !intercepts && !session.follows_files.get() {
                    continue;
                }
                let params = object! {
                    "frameId": agent.frame_id(place),
                    "mode": if is_many { "selectMultiple" } else { "selectSingle" },
                    "backendNodeId": agent.number_of(node),
                };
                session.send("Page.fileChooserOpened", params);
            }
            if is_canceled {
                web.cancel_choice(node);
            }
            is_taken
        })
    }

    fn drags(&self, web: &Web, node: dom::NodeRef, transfer: Obj) -> bool {
        self.with(|agent| {
            let Some(window) = web.global_for(node.owner()) else {
                return false;
            };
            let top = agent.top_of(web.place_number(window));
            let sessions = agent.sessions.borrow().clone();
            let mut takers = sessions
                .iter()
                .filter(|session| session.place == top && session.intercepts_drags.get());
            let Some(session) = takers.next() else {
                return false;
            };
            session.send("Input.dragIntercepted", crate::hands::show_drag(transfer));
            true
        })
    }

    fn asks_account(&self, web: &Web) {
        self.with(|agent| {
            let shown = web
                .roots
                .dialog
                .borrow()
                .as_ref()
                .map(crate::passkeys::show);
            if let Some(shown) = shown {
                agent.tell_dialog("FedCm.dialogShown", &shown);
            }
        });
    }

    fn key_used(&self, web: &Web, authenticator: &str, key: &Passkey, is_new: bool) {
        self.with(|agent| {
            let place = web.place_number(web.realm().global);
            let method = match is_new {
                true => "WebAuthn.credentialAdded",
                false => "WebAuthn.credentialAsserted",
            };
            agent.emit_all(place, method, || {
                object! {
                    "authenticatorId": authenticator,
                    "credential": crate::passkeys::describe(key),
                }
            });
        });
    }

    fn visit_began(&self, web: &Web, global: Obj, ticket: u32, request: &Request) {
        self.with(|agent| {
            let place = web.place_number(global);
            let url = request.url.to_string();
            if !agent.is_going.get() {
                agent.emit(place, Topic::Page, "Page.frameRequestedNavigation", || {
                    object! {
                        "frameId": agent.frame_id(place),
                        "reason": "scriptInitiated",
                        "url": url.clone(),
                        "disposition": "currentTab",
                    }
                });
            }
            agent.emit(place, Topic::Page, "Page.frameStartedNavigating", || {
                object! {
                    "frameId": agent.frame_id(place),
                    "url": url.clone(),
                    "loaderId": agent.loader_id(ticket),
                    "navigationType": "differentDocument",
                }
            });
            agent.emit(place, Topic::Page, "Page.frameStartedLoading", || {
                object! { "frameId": agent.frame_id(place) }
            });
            if !matches!(
                request.url.scheme(),
                "http" | "https" | "file" | "about" | "data" | "blob" | "javascript"
            ) {
                agent.turned_down(place, ticket, &url);
            }
        });
    }

    fn visit_ended(&self, web: &Web, global: Obj, ticket: u32, why: Option<&str>) {
        self.with(|agent| {
            let place = web.place_number(global);
            agent.visited(place, ticket, why);
            match why {
                Some("net::ERR_ABORTED") => {
                    agent.came_to_nothing(ticket);
                    agent.emit(place, Topic::Page, "Page.frameStoppedLoading", || {
                        object! { "frameId": agent.frame_id(place) }
                    });
                }
                Some(why) => agent.refused(ticket, why),
                None => {}
            }
        });
    }

    fn moved_inside(&self, web: &Web, global: Obj, by_history: bool) {
        self.with(|agent| {
            let place = web.place_number(global);
            let scope = web.scope_of(global).expect("the object is a window");
            let own = web::document::info(scope.document());
            let url = own.map(|own| own.url.borrow().to_string());
            let url = url.unwrap_or_default();
            agent.emit(place, Topic::Page, "Page.navigatedWithinDocument", || {
                object! {
                    "frameId": agent.frame_id(place),
                    "url": url.clone(),
                    "navigationType": if by_history { "historyApi" } else { "fragment" },
                }
            });
            if agent.root_of(place) == place {
                agent.tell_target(place);
            }
        });
    }

    fn became(&self, web: &Web, global: Obj, ready: Ready) {
        self.with(|agent| {
            let place = web.place_number(global);
            let is_top = agent.top_of(place) == place;
            let (state, method) = match ready {
                Ready::Interactive => ("DOMContentLoaded", "Page.domContentEventFired"),
                Ready::Complete => ("load", "Page.loadEventFired"),
                Ready::Loading => return,
            };
            if is_top {
                agent.emit(place, Topic::Page, method, || {
                    object! { "timestamp": timestamp() }
                });
            }
            if ready == Ready::Interactive && agent.root_of(place) == place {
                agent.emit(place, Topic::Dom, "DOM.documentUpdated", nothing);
            }
            agent.reach(place, state);
            if ready == Ready::Interactive {
                agent.extend(global, place, false);
            }
            if ready == Ready::Complete {
                let scope = web.scope_of(global).expect("the object is a window");
                let _ = web.view_of(scope.document());
                agent.frame(place, |frame| frame.quiet_since = Instant::now());
                if is_top {
                    crate::capture::draw_once(agent, global);
                }
                agent.emit(place, Topic::Page, "Page.frameStoppedLoading", || {
                    object! { "frameId": agent.frame_id(place) }
                });
            }
            if agent.root_of(place) == place {
                agent.tell_target(place);
            }
        });
    }

    fn opened(&self, web: &Web, global: Obj, from: Obj, url: &str, how: Opening) -> bool {
        self.with(|agent| {
            let place = web.place_number(global);
            let opener = agent.top_of(web.place_number(from));
            agent.emit(opener, Topic::Page, "Page.windowOpen", || {
                object! {
                    "url": url,
                    "windowName": "",
                    "windowFeatures": features(how),
                    "userGesture": !how.is_popup,
                }
            });
            let opener = (!how.is_users).then_some(opener);
            agent.host.opened(agent.engine, place, opener, url)
        })
    }

    fn holds(&self, web: &Web, global: Obj) {
        self.with(|agent| agent.greet(web.place_number(global)));
    }

    fn closed(&self, web: &Web, outer: Obj) {
        self.with(|agent| {
            let place = web.place_number(web.inner_of(outer));
            for place in under(agent, place) {
                let mut frames = agent.kept.frames.borrow_mut();
                frames.retain(|frame| frame.place != place);
            }
            agent.host.closed(agent.engine, place);
        });
    }

    fn logged(&self, _: &Web, level: &str, args: &[Value]) {
        self.with(|agent| agent.tell_logged(level, args));
    }
    fn reported(&self, web: &Web, global: Obj, source: &str, text: &str) {
        self.with(|agent| {
            let place = web.place_number(global);
            agent.emit(place, Topic::Log, "Log.entryAdded", || {
                object! {
                    "entry": object! {
                        "source": source,
                        "level": "error",
                        "text": text,
                        "timestamp": crate::message::wall_time() * 1000.0,
                    },
                }
            });
        });
    }

    fn violated(&self, web: &Web, global: Obj, violation: &web::watch::Violation) {
        self.with(|agent| {
            let place = web.place_number(global);
            agent.emit(place, Topic::Audits, "Audits.issueAdded", || {
                crate::measure::show_violation(violation)
            });
        });
    }

    fn threw(&self, _: &Web, error: Value, failure: &Failure, promise: Option<Obj>) {
        self.with(|agent| agent.tell_thrown(error, failure, promise));
    }

    fn worker_ready(&self, _: &Web) {
        self.with(|agent| {
            for session in &*agent.sessions.borrow() {
                if !session.is_shadow {
                    session.send("Inspector.workerScriptLoaded", nothing());
                }
            }
        });
    }

    fn sent(&self, _: &Web, global: Obj, session: &str, channel: &str, value: Value) {
        self.with(|agent| agent.tell_sent(global, session, channel, value));
    }

    fn called(&self, _: &Web, global: Obj, name: &str, payload: &str) {
        self.with(|agent| agent.tell_called(global, name, payload));
    }
}

impl Tap for Eyes {
    fn asks(&self, ticket: u32, request: &Request) -> bool {
        self.with(|agent| agent.asks(ticket, request))
    }

    fn passes(&self, ticket: u32, request: &Request) {
        self.with(|agent| agent.passes(ticket, request));
    }

    fn made(&self, ticket: u32, request: &Request, response: &web::fetching::Response) {
        self.with(|agent| agent.made(ticket, request, response));
    }

    fn reused(&self, ticket: u32) {
        self.with(|agent| agent.reused(ticket));
    }

    fn served(&self, ticket: u32, request: &Request, outcome: &web::fetching::Outcome) {
        self.with(|agent| agent.served(ticket, request, outcome));
    }

    fn sent(&self, ticket: u32, request: &Request, headers: &Headers) {
        self.with(|agent| agent.sent(ticket, request, headers));
    }

    fn answered(&self, ticket: u32, request: &Request, head: &Head) -> bool {
        self.with(|agent| {
            let is_held = agent.answered(ticket, request, head);
            if !is_held {
                for visit in &mut *agent.visits.borrow_mut() {
                    if visit.ticket == ticket {
                        visit.since = Some(std::time::Instant::now());
                    }
                }
            }
            is_held
        })
    }

    fn received(&self, ticket: u32, data: &[u8]) {
        self.with(|agent| agent.received(ticket, data));
    }

    fn finished(&self, ticket: u32, request: &Request, body: &[u8], size: usize) {
        self.with(|agent| agent.finished(ticket, request, body, size));
    }

    fn failed(&self, ticket: u32, _: &Request, why: &str) {
        self.with(|agent| agent.failed(ticket, why));
    }

    fn stopped(&self, ticket: u32, _: &Request) {
        self.with(|agent| agent.failed(ticket, "net::ERR_ABORTED"));
    }

    fn parked(&self, ticket: u32) {
        self.with(|agent| agent.parked(ticket));
    }

    fn woken(&self) {
        self.with(|agent| agent.run_network());
    }

    fn asks_login(&self, ticket: u32, request: &Request, head: &Head) -> Login {
        let agent = self.0.upgrade();
        agent.map_or(Login::Decline, |agent| {
            agent.asks_login(ticket, request, head)
        })
    }

    fn socket_opened(&self, ticket: u32, opening: &web::websocket::Opening, headers: &Headers) {
        self.with(|agent| {
            let text = opening.url.to_string();
            let url = format!("ws{}", text.trim_start_matches("http"));
            agent.socket_opened(ticket, opening.place, &url, headers);
        });
    }

    fn socket_answered(&self, ticket: u32, head: &Head, headers: &Headers) {
        self.with(|agent| agent.socket_answered(ticket, head, headers));
    }

    fn socket_message(&self, ticket: u32, is_text: bool, data: &[u8], is_sent: bool) {
        self.with(|agent| agent.socket_message(ticket, is_text, data, is_sent));
    }

    fn socket_closed(&self, ticket: u32, why: Option<&str>) {
        self.with(|agent| agent.socket_closed(ticket, why));
    }

    fn spawns(&self, start: web::worker::Start) -> Option<web::worker::Start> {
        self.with(|agent| {
            agent.host.spawned(agent, start);
            None
        })
    }

    fn asks_user(&self, kind: Question, text: &str, given: &str) -> Option<String> {
        self.with(|agent| agent.ask(kind, text, given))
    }
}

impl Agent {
    /// Asks clients what to answer a page. Nobody there means no.
    pub fn ask(self: &Rc<Self>, kind: Question, message: &str, given: &str) -> Option<String> {
        let global = self.web().realm().global;
        let place = self.web().place_number(global);
        let top = self.top_of(place);
        self.greet(top);
        let root = self.root_of(place);
        let listeners = self.listeners(root, Topic::Page);
        if listeners.is_empty() {
            return (kind == Question::Leave).then(String::new);
        }
        let name = match kind {
            Question::Alert => "alert",
            Question::Confirm => "confirm",
            Question::Prompt => "prompt",
            Question::Leave => "beforeunload",
        };
        let url = describe(self, place).get("url").clone();
        for session in &listeners {
            let params = object! {
                "url": url.clone(),
                "frameId": self.frame_id(place),
                "message": message,
                "type": name,
                "hasBrowserHandler": false,
                "defaultPrompt": given,
            };
            session.send("Page.javascriptDialogOpening", params);
        }
        let command = self.wait_for_command(root, "Page.handleJavaScriptDialog")?;
        let is_accepted = is_set(&command.params, "accept");
        let answer = command.params.get("promptText").as_str().unwrap_or("");
        if let Some(session) = self.session(&command.session) {
            self.answer(&session, command.id, Ok(nothing()));
        }
        for session in &listeners {
            let params = object! {
                "frameId": self.frame_id(place),
                "result": is_accepted,
                "userInput": answer,
            };
            session.send("Page.javascriptDialogClosed", params);
        }
        is_accepted.then(|| answer.to_owned())
    }
}
