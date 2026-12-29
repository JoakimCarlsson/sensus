//! A session: a browser, what is known about it and who drives it.

use crate::capabilities::Wishes;
use crate::classic::Place;
use crate::config::commands;
use crate::failure::{Answer, Failure, fail};
use crate::state::navigation::{Level, Reply, Wait, is_blank};
use crate::state::{Context, DEFAULT_USER, Download, Prompt, Realm, State, Target, now};
use crate::values;
use crate::wire::{Item, Wire};
use devtools::browser::Browser;
use json::{Json, object};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use web::shared::lock;

/// The name of the world the programs of this driver run in.
pub const OWN_WORLD: &str = "sensus:driver";
/// How long a new window may take to begin.
pub const PATIENCE: Duration = Duration::from_secs(30);
/// The settings a new page is told about.
const SETTINGS: &[&str] = &[
    "viewport",
    "userAgent",
    "locale",
    "timezone",
    "geolocation",
    "maxTouchPoints",
    "mediaFeatures",
    "networkConditions",
    "scriptingEnabled",
    "extraHeaders",
    "acceptInsecureCerts",
    "cacheBehavior",
];

/// A session.
pub struct Session {
    /// Itself.
    this: Weak<Session>,
    /// Its name.
    pub id: String,
    /// The browser.
    pub browser: Arc<Browser>,
    /// Whether the browser ends with it.
    owns_browser: bool,
    /// The connection to the browser.
    pub wire: Wire,
    /// What is known.
    state: Mutex<State>,
    /// Told when something changed.
    changed: Condvar,
    /// Where commands of classic WebDriver go.
    pub place: Mutex<Place>,
    /// What the client asked for.
    pub wishes: Wishes,
    /// Whether clients may speak WebDriver BiDi.
    pub speaks_bidi: bool,
}

/// How the browser of a session is chosen.
pub struct Start {
    /// The browser.
    pub browser: Arc<Browser>,
    /// Whether it ends with the session.
    pub owns_browser: bool,
    /// What the client asked for.
    pub wishes: Wishes,
    /// Whether clients may speak WebDriver BiDi.
    pub speaks_bidi: bool,
}

impl Session {
    /// Begins a session and waits until its first window is there.
    pub fn start(start: Start) -> Arc<Session> {
        let (wire, items) = Wire::new(&start.browser);
        let mut state = State::default();
        state.answers_prompts = start.speaks_bidi;
        let handlers = start.wishes.prompts.for_bidi();
        state
            .configs
            .set(crate::config::Whom::All, "userPromptHandler", handlers);
        let session = Arc::new_cyclic(|this| Session {
            this: Weak::clone(this),
            id: web::random::uuid().replace('-', ""),
            browser: start.browser,
            owns_browser: start.owns_browser,
            wire,
            state: Mutex::new(state),
            changed: Condvar::new(),
            place: Mutex::default(),
            wishes: start.wishes,
            speaks_bidi: start.speaks_bidi,
        });
        let own = Arc::clone(&session);
        let thread = std::thread::Builder::new().name("driver".to_owned());
        let _ = thread.spawn(move || own.follow(&items));
        if session.wishes.is_insecure {
            let params = object! { "ignore": true };
            session
                .wire
                .tell("", "Security.setIgnoreCertificateErrors", params);
        }
        if session.speaks_bidi {
            let params = object! { "behavior": "default", "eventsEnabled": true };
            session.wire.tell("", "Browser.setDownloadBehavior", params);
        }
        if let Some(folder) = &session.wishes.downloads {
            let params = object! {
                "behavior": "allow", "downloadPath": folder.clone(), "eventsEnabled": true,
            };
            session.wire.tell("", "Browser.setDownloadBehavior", params);
        }
        let known = session
            .wire
            .call("", "Target.getBrowserContexts", object! {});
        if let Ok(known) = known {
            let names = known.get("browserContextIds").items().iter();
            let names = names.filter_map(|name| name.as_str().map(str::to_owned));
            session.state().users.extend(names);
        }
        session.browser.keep_whole();
        let _ = session.wire.call("", "Target.setAutoAttach", auto_attach());
        session
    }

    /// Returns what is known, to look at or change it.
    pub fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Waits until something is found or a time is over.
    pub fn wait_for<R>(
        &self,
        end: Instant,
        mut find: impl FnMut(&mut State) -> Option<R>,
    ) -> Option<R> {
        let mut state = self.state();
        loop {
            if let Some(found) = find(&mut state) {
                return Some(found);
            }
            let left = end.checked_duration_since(Instant::now())?;
            let waited = self.changed.wait_timeout(state, left);
            state = waited.unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
    }

    /// Ends the session, and the browser if it is its own.
    pub fn end(&self) {
        let closers = {
            let mut state = self.state();
            if std::mem::replace(&mut state.is_over, true) {
                return;
            }
            state.waits.clear();
            std::mem::take(&mut state.closers)
        };
        closers.iter().for_each(|(_, close)| close());
        self.wire.close();
        self.changed.notify_all();
        if self.owns_browser {
            self.browser.end();
            if let Some(port) = lock(&self.place).port {
                let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
            }
        }
    }

    /// Reports whether the session is over.
    pub fn is_over(&self) -> bool {
        self.state().is_over
    }

    /// Takes what the browser says until the session is over.
    fn follow(&self, items: &Receiver<Item>) {
        while let Ok(Item::Message(text)) = items.recv() {
            if let Some((target, method, params)) = self.wire.read(&text) {
                let gone = match method.as_str() {
                    "Target.detachedFromTarget" => {
                        params.get("sessionId").as_str().map(str::to_owned)
                    }
                    _ => None,
                };
                self.on_event(&target, &method, params);
                if let Some(gone) = gone {
                    self.wire.lose(&gone);
                }
                self.changed.notify_all();
            }
        }
    }

    /// Takes an event of the browser.
    fn on_event(&self, target: &str, method: &str, params: Json) {
        let mut state = self.state();
        if state.is_module_wanted("goog:cdp") {
            let name = format!("goog:cdp.{method}");
            let window = state.targets.iter().find(|known| known.session == target);
            let window = window.map(|window| window.id.clone());
            let shown = object! {
                "event": method, "params": params.clone(), "session": target,
            };
            state.emit(&name, window.as_deref(), shown);
        }
        let (domain, name) = method.split_once('.').unwrap_or_default();
        match domain {
            "Target" => self.on_target(&mut state, name, &params),
            "Page" => self.on_page(&mut state, target, name, &params),
            "Runtime" => on_runtime(&mut state, target, name, &params),
            "Network" | "Fetch" => state.on_network(&self.wire, target, method, params),
            "Browser" => on_download(&mut state, name, &params),
            "FedCm" => {
                let is_shown = name == "dialogShown";
                let mut contexts = state.contexts.iter_mut();
                let own = contexts.find(|own| own.target == target && own.parent.is_none());
                if let Some(own) = own {
                    own.dialog = if is_shown { params } else { Json::Null };
                }
            }
            _ => {}
        }
    }

    /// Takes an event about pages and workers.
    fn on_target(&self, state: &mut State, name: &str, params: &Json) {
        let session = params.get("sessionId").as_str().unwrap_or("").to_owned();
        match name {
            "attachedToTarget" => {
                let info = params.get("targetInfo");
                let kind = info.get("type").as_str().unwrap_or("").to_owned();
                let id = info.get("targetId").as_str().unwrap_or("").to_owned();
                if state.targets.iter().any(|known| known.id == id) {
                    let release = "Runtime.runIfWaitingForDebugger";
                    self.wire.tell(&session, release, object! {});
                    let params = object! { "sessionId": session };
                    self.wire.tell("", "Target.detachFromTarget", params);
                    return;
                }
                let user = info.get("browserContextId").as_str().unwrap_or("");
                let user = state.user_named(user);
                state.targets.push(Target {
                    session: session.clone(),
                    id: id.clone(),
                    kind: kind.clone(),
                    user: user.clone(),
                    frame: info.get("parentFrameId").as_str().map(str::to_owned),
                    stages: [false; 3],
                });
                if kind != "page" {
                    self.prepare_worker(&session);
                    return;
                }
                let url = match info.get("url").as_str() {
                    None | Some("") => "about:blank",
                    Some(url) => url,
                };
                let opener = info.get("openerId").as_str().map(str::to_owned);
                state.last += 1;
                let mut context = Context {
                    id: id.clone(),
                    parent: None,
                    user: user.clone(),
                    opener,
                    target: session.clone(),
                    window: self.browser.window_of(&id),
                    loader: None,
                    is_read: false,
                    is_loaded: false,
                    is_initial: true,
                    has_adapter: false,
                    dialog: Json::Null,
                    moves: 0,
                    navigations: Vec::new(),
                    pending: None,
                    last: 0,
                    prompt: None,
                };
                add_first_way(state, &mut context, url);
                state.add_context(context);
                self.prepare_page(state, &session, &id, &user);
            }
            "detachedFromTarget" => {
                let Some(at) = state
                    .targets
                    .iter()
                    .position(|known| known.session == session)
                else {
                    return;
                };
                let gone = state.targets.remove(at);
                for preload in &mut state.preloads {
                    preload.added.retain(|(known, _)| *known != session);
                }
                state.drop_requests(&session);
                if gone.kind == "page" {
                    state.drop_context(&gone.id);
                }
                state.drop_realms(|realm| realm.target == session);
            }
            _ => {}
        }
    }

    /// Tells the browser what is wanted from a new page, and lets it begin.
    fn prepare_page(&self, state: &mut State, session: &str, id: &str, user: &str) {
        let tell = |method: &str, params: Json| self.wire.tell(session, method, params);
        tell(
            "Page.enable",
            object! { "enableFileChooserOpenedEvent": true },
        );
        tell(
            "Page.setLifecycleEventsEnabled",
            object! { "enabled": true },
        );
        tell("FedCm.enable", object! {});
        if self.speaks_bidi {
            tell("Runtime.enable", object! { "copies": true });
            tell("Network.enable", object! {});
            tell("Target.setAutoAttach", auto_attach());
            let config = state.configs.active(Some(id), user);
            let handlers = config.get("userPromptHandler");
            let handler = handlers.get("file").as_str();
            let handler = handler.or(handlers.get("default").as_str());
            if handler.is_some_and(|handler| handler != "ignore") {
                let params = object! { "enabled": true, "cancel": true };
                tell("Page.setInterceptFileChooserDialog", params);
            }
            state.update_holds(&self.wire);
        }
        let config = state.configs.active(Some(id), user);
        let names: Vec<&str> = SETTINGS
            .iter()
            .copied()
            .filter(|name| {
                let with = match *name {
                    "viewport" => &[
                        "viewport",
                        "devicePixelRatio",
                        "screenOrientation",
                        "screenArea",
                        "scrollbarType",
                        "viewportMeta",
                    ][..],
                    "userAgent" => &["userAgent", "clientHints"][..],
                    _ => std::slice::from_ref(name),
                };
                with.iter().any(|name| !config.get(name).is_null())
            })
            .collect();
        for (method, params) in commands(&config, &names) {
            tell(method, params);
        }
        let fits = |preload: &&mut crate::state::Preload| {
            (preload.contexts.is_empty() && preload.users.is_empty())
                || preload.contexts.iter().any(|known| known == id)
                || preload.users.iter().any(|known| known == user)
        };
        for preload in state.preloads.iter_mut().filter(fits) {
            self.add_preload(session, &preload.id, &preload.params);
        }
        let own = Weak::clone(&self.this);
        let page = session.to_owned();
        self.wire
            .send(session, "Page.getFrameTree", object! {}, move |answer| {
                if let (Some(own), Ok(answer)) = (own.upgrade(), answer) {
                    let mut state = own.state();
                    let tree = answer.get("frameTree");
                    let frame = tree.get("frame");
                    let part = |name| frame.get(name).as_str().unwrap_or("");
                    state.catch_up(part("id"), part("url"), part("loaderId"));
                    add_frames(&mut state, &page, tree);
                }
            });
        tell("Runtime.runIfWaitingForDebugger", object! {});
    }

    /// Tells the browser what is wanted from a new worker, and lets it begin.
    fn prepare_worker(&self, session: &str) {
        let tell = |method: &str, params: Json| self.wire.tell(session, method, params);
        if self.speaks_bidi {
            tell("Runtime.enable", object! { "copies": true });
            tell("Network.enable", object! {});
            tell("Target.setAutoAttach", auto_attach());
        }
        tell("Runtime.runIfWaitingForDebugger", object! {});
    }

    /// Adds a program for new documents to a page.
    pub fn add_preload(&self, session: &str, id: &str, params: &Json) {
        let own = Weak::clone(&self.this);
        let (id, page) = (id.to_owned(), session.to_owned());
        let method = "Page.addScriptToEvaluateOnNewDocument";
        self.wire
            .send(session, method, params.clone(), move |answer| {
                let (Some(own), Ok(answer)) = (own.upgrade(), answer) else {
                    return;
                };
                let name = answer.get("identifier").as_str().unwrap_or("").to_owned();
                let mut state = own.state();
                match state.preloads.iter_mut().find(|known| known.id == id) {
                    Some(preload) => preload.added.push((page, name)),
                    None => {
                        let params = object! { "identifier": name };
                        let method = "Page.removeScriptToEvaluateOnNewDocument";
                        own.wire.tell(&page, method, params);
                    }
                }
            });
    }

    /// Takes an event about a page.
    fn on_page(&self, state: &mut State, target: &str, name: &str, params: &Json) {
        let text = |name: &str| params.get(name).as_str().unwrap_or("");
        let frame = match name {
            "frameNavigated" => params.get("frame").get("id").as_str().unwrap_or(""),
            _ => text("frameId"),
        };
        if name == "frameAttached" {
            let parent = text("parentFrameId");
            if state.at(frame).is_none()
                && let Some(context) = child_of(state, target, frame, parent)
            {
                state.add_context(context);
            }
            return;
        }
        let Some(at) = state.at(frame) else { return };
        match name {
            "frameDetached" => state.drop_context(frame),
            "frameNavigated" => {
                let shown = params.get("frame");
                let read = |name: &str| shown.get(name).as_str().unwrap_or("");
                let url = format!("{}{}", read("url"), read("urlFragment"));
                let url = if url.is_empty() { "about:blank" } else { &url };
                let loader = read("loaderId").to_owned();
                state.frame_went(at, url, &loader);
                if let Some(at) = state.at(frame) {
                    state.document_changed(at, &loader);
                }
            }
            "frameStartedNavigating" => {
                let kind = text("navigationType");
                let is_fragment = matches!(kind, "sameDocument" | "historySameDocument");
                state.frame_goes(at, text("url"), text("loaderId"), is_fragment);
            }
            "navigatedWithinDocument" => {
                let is_fragment = text("navigationType") == "fragment";
                state.frame_moved(at, text("url"), is_fragment);
            }
            "lifecycleEvent" => {
                let loader = text("loaderId").to_owned();
                match text("name") {
                    "init" => return state.document_changed(at, &loader),
                    "commit" => {
                        state.contexts[at].loader = Some(loader);
                        return;
                    }
                    _ => {}
                }
                let own = state.contexts[at].loader.get_or_insert(loader.clone());
                if *own != loader {
                    return;
                }
                match text("name") {
                    "DOMContentLoaded" => state.document_reached(at, false),
                    "load" => state.document_reached(at, true),
                    _ => {}
                }
            }
            "javascriptDialogOpening" => self.prompt_opened(state, at, target, params),
            "javascriptDialogClosed" => {
                let is_accepted = params.get("result").as_bool() == Some(true);
                let context = &mut state.contexts[at];
                let prompt = context.prompt.take();
                let mut shown = object! {
                    "context": frame,
                    "accepted": is_accepted,
                    "type": prompt.map_or_else(String::new, |prompt| prompt.kind),
                    "userContext": context.user.clone(),
                };
                let answer = text("userInput");
                if is_accepted && !answer.is_empty() {
                    shown.set("userText", answer);
                }
                state.emit("browsingContext.userPromptClosed", Some(frame), shown);
            }
            "fileChooserOpened" => {
                let context = &state.contexts[at];
                let mut shown = object! {
                    "context": frame,
                    "multiple": text("mode") == "selectMultiple",
                    "userContext": context.user.clone(),
                };
                if let (Some(number), Some(loader)) =
                    (params.get("backendNodeId").as_i64(), &context.loader)
                {
                    let name = format!("f.{frame}.d.{loader}.e.{number}");
                    shown.set("element", object! { "sharedId": name });
                }
                state.emit("input.fileDialogOpened", Some(frame), shown);
            }
            _ => {}
        }
    }

    /// Notes a question of a page and answers it if nobody else does.
    fn prompt_opened(&self, state: &mut State, at: usize, target: &str, params: &Json) {
        let kind = params.get("type").as_str().unwrap_or("alert").to_owned();
        let message = params.get("message").as_str().unwrap_or("").to_owned();
        let (id, user) = (
            state.contexts[at].id.clone(),
            state.contexts[at].user.clone(),
        );
        let window = state.top_of(&id).unwrap_or(&id).to_owned();
        state.contexts[at].prompt = Some(Prompt {
            kind: kind.clone(),
            message: message.clone(),
            answer: (kind == "prompt").then(|| {
                params
                    .get("defaultPrompt")
                    .as_str()
                    .unwrap_or("")
                    .to_owned()
            }),
            is_answered: false,
        });
        let config = state.configs.active(Some(&window), &user);
        let handlers = config.get("userPromptHandler");
        let name = if kind == "beforeunload" {
            "beforeUnload"
        } else {
            &kind
        };
        let missing = if kind == "beforeunload" {
            "accept"
        } else {
            "dismiss"
        };
        let handler = handlers.get(name).as_str();
        let handler = handler.or(handlers.get("default").as_str());
        let handler = handler.unwrap_or(missing).to_owned();
        let mut shown = object! {
            "context": id.clone(),
            "handler": handler.clone(),
            "type": kind.clone(),
            "message": message,
            "userContext": user,
        };
        if kind == "prompt" {
            shown.set("defaultValue", params.get("defaultPrompt").clone());
        }
        state.emit("browsingContext.userPromptOpened", Some(&id), shown);
        let is_answered = match state.answers_prompts {
            true => handler != "ignore",
            false => kind == "beforeunload",
        };
        if is_answered {
            if let Some(prompt) = &mut state.contexts[at].prompt {
                prompt.is_answered = true;
            }
            let accepts = handler == "accept" || !state.answers_prompts;
            let params = object! { "accept": accepts };
            self.wire
                .tell(target, "Page.handleJavaScriptDialog", params);
        } else {
            self.interrupt(state, &window);
        }
    }

    /// Lets commands of classic WebDriver that wait for a page go on, which
    /// asks the user something.
    fn interrupt(&self, state: &State, window: &str) {
        for (known, sender) in &state.interrupts {
            if let Some(sender) = sender.upgrade().filter(|_| known == window) {
                let why = Failure::new("unexpected alert open", "the page asks something");
                let _ = sender.send(Err(why));
            }
        }
    }

    /// Lets a context go to an address.
    pub fn navigate(&self, id: &str, url: &str, level: Level, reply: Reply) {
        let mut state = self.state();
        let Some(at) = state.at(id) else {
            return reply(fail("no such frame", format!("Context {id} not found")));
        };
        let number = state.begin_way(at, url, false);
        let target = state.contexts[at].target.clone();
        self.add_wait(&mut state, id, number, level, reply);
        drop(state);
        let params = object! { "url": url, "frameId": id };
        self.go(&target, "Page.navigate", params, id, number);
    }

    /// Loads the document of a context again, past responses that were kept if
    /// the flag is set.
    pub fn reload(&self, id: &str, is_fresh: bool, level: Level, reply: Reply) {
        let mut state = self.state();
        let Some(at) = state.at(id) else {
            return reply(fail("no such frame", format!("Context {id} not found")));
        };
        let url = state.contexts[at].url().to_owned();
        let number = state.begin_way(at, &url, false);
        let target = state.contexts[at].target.clone();
        self.add_wait(&mut state, id, number, level, reply);
        drop(state);
        let params = object! { "frameId": id, "ignoreCache": is_fresh };
        self.go(&target, "Page.reload", params, id, number);
    }

    /// Lets a command wait for a document.
    fn add_wait(&self, state: &mut State, id: &str, navigation: u32, level: Level, reply: Reply) {
        state.waits.push(Wait {
            context: id.to_owned(),
            navigation,
            level,
            is_answered: false,
            reply,
        });
    }

    /// Sends a command that leads to a document.
    fn go(&self, target: &str, method: &str, params: Json, id: &str, number: u32) {
        let own = Weak::clone(&self.this);
        let id = id.to_owned();
        self.wire.send(target, method, params, move |answer| {
            if let Some(own) = own.upgrade() {
                own.state().way_answered(&id, number, answer);
            }
        });
    }

    /// Opens a window. Returns its name once it is there.
    ///
    /// # Errors
    ///
    /// Fails when there is no such user context.
    pub fn open(&self, is_window: bool, user: &str, is_behind: bool) -> Result<String, Failure> {
        let mut params = object! {
            "url": "about:blank", "newWindow": is_window, "background": is_behind,
        };
        if user != DEFAULT_USER {
            params.set("browserContextId", user);
        }
        let made = self.wire.call("", "Target.createTarget", params)?;
        let id = made.get("targetId").as_str().unwrap_or("").to_owned();
        let end = Instant::now() + PATIENCE;
        let found = self.wait_for(end, |state| {
            let context = &state.contexts[state.at(&id)?];
            context.is_loaded.then_some(())
        });
        match found {
            Some(()) => Ok(id),
            None => fail("unknown error", "the window did not open"),
        }
    }

    /// Closes a window. Returns once it is gone.
    ///
    /// # Errors
    ///
    /// Fails when the page does not want to be left.
    pub fn close(&self, id: &str, asks: bool) -> Result<(), Failure> {
        let target = self.state().window(id)?.target.clone();
        if asks {
            self.wire.tell(&target, "Page.close", object! {});
        } else {
            let params = object! { "targetId": id };
            self.wire.call("", "Target.closeTarget", params)?;
        }
        let end = Instant::now() + PATIENCE;
        self.wait_for(end, |state| state.at(id).is_none().then_some(()));
        Ok(())
    }

    /// Answers what the page in a window asks.
    pub fn answer_prompt(&self, id: &str, accepts: bool, text: Option<&str>, reply: Reply) {
        let state = self.state();
        let window = state.top_of(id).map(str::to_owned);
        let Some(window) = window else {
            return reply(fail("no such frame", format!("Context {id} not found")));
        };
        let asking = state.inside(&window).into_iter().find(|inner| {
            let context = state.context(inner);
            context.is_ok_and(|context| context.question().is_some())
        });
        let Some(target) = asking.and_then(|id| Some(state.context(&id).ok()?.target.clone()))
        else {
            return reply(fail("no such alert", "No dialog is showing"));
        };
        drop(state);
        let mut params = object! { "accept": accepts };
        if let Some(text) = text {
            params.set("promptText", text);
        }
        let method = "Page.handleJavaScriptDialog";
        self.wire.send(&target, method, params, move |answer| {
            reply(answer.map(|_| object! {}));
        });
    }

    /// Returns itself to keep.
    pub fn own(&self) -> Option<Arc<Session>> {
        self.this.upgrade()
    }

    /// Lets a question of the page in a window end a wait.
    pub fn interrupt_with(&self, window: &str, sender: &Arc<Sender<Answer>>) {
        let mut state = self.state();
        state
            .interrupts
            .retain(|(_, known)| known.strong_count() > 0);
        state
            .interrupts
            .push((window.to_owned(), Arc::downgrade(sender)));
    }

    /// Sends a command to the page in a window. The answer comes over a channel,
    /// or a failure if the page asks something before it.
    pub fn ask_page(
        &self,
        window: &str,
        target: &str,
        method: &str,
        params: Json,
    ) -> Receiver<Answer> {
        let (sender, receiver) = channel();
        let sender = Arc::new(sender);
        self.interrupt_with(window, &sender);
        self.wire.send(target, method, params, move |answer| {
            let _ = sender.send(answer);
        });
        let state = self.state();
        let is_asked = state.inside(window).iter().any(|id| {
            let context = state.context(id);
            context.is_ok_and(|context| context.question().is_some())
        });
        if is_asked {
            self.interrupt(&state, window);
        }
        receiver
    }

    /// Returns where a frame is in its window.
    ///
    /// # Errors
    ///
    /// Fails when it is gone.
    pub fn frame_offset(&self, frame: &str) -> Result<(f64, f64), Failure> {
        let (target, is_inner) = {
            let state = self.state();
            let context = state.context(frame)?;
            (context.target.clone(), context.parent.is_some())
        };
        if !is_inner {
            return Ok((0.0, 0.0));
        }
        let params = object! { "frameId": frame };
        let owner = self.wire.call(&target, "DOM.getFrameOwner", params)?;
        let params = object! { "backendNodeId": owner.get("backendNodeId").clone() };
        let model = self.wire.call(&target, "DOM.getBoxModel", params)?;
        let corner = model.get("model").get("content").items();
        let read = |at: usize| corner.get(at).and_then(Json::as_f64).unwrap_or(0.0);
        Ok((read(0), read(1)))
    }

    /// Brings a point of a frame into the part of the page that is shown.
    ///
    /// # Errors
    ///
    /// Fails when the frame is gone.
    pub fn reveal_spot(&self, frame: &str, place: (f64, f64)) -> Result<(), Failure> {
        let (target, window) = {
            let state = self.state();
            let context = state.context(frame)?;
            if context.parent.is_none() {
                return Ok(());
            }
            let window = state.top_of(frame).unwrap_or(frame).to_owned();
            (context.target.clone(), window)
        };
        let offset = self.frame_offset(frame)?;
        let size = self.window_size(&window)?;
        let (x, y) = (offset.0 + place.0, offset.1 + place.1);
        if (0.0..size.0).contains(&x) && (0.0..size.1).contains(&y) {
            return Ok(());
        }
        let owner = object! { "frameId": frame };
        let owner = self.wire.call(&target, "DOM.getFrameOwner", owner)?;
        let node = object! { "backendNodeId": owner.get("backendNodeId").clone() };
        self.wire
            .call(&target, "DOM.scrollIntoViewIfNeeded", node)?;
        Ok(())
    }

    /// Returns the size of the part of a page that is shown.
    ///
    /// # Errors
    ///
    /// Fails when the window is gone.
    pub fn window_size(&self, window: &str) -> Result<(f64, f64), Failure> {
        let size = self.atom(window, "size", Vec::new())?;
        let read = |at: usize| size.items().get(at).and_then(Json::as_f64).unwrap_or(0.0);
        Ok((read(0), read(1)))
    }

    /// Ends the session and the browser, whoever began that.
    pub fn close_browser(&self) {
        self.end();
        self.browser.end();
        if !self.owns_browser {
            std::process::exit(0);
        }
    }
}

/// Returns how the driver follows all pages and workers.
fn auto_attach() -> Json {
    object! { "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }
}

/// Lets a new context begin with an address.
fn add_first_way(state: &mut State, context: &mut Context, url: &str) {
    let number = state.last;
    context.last = number;
    context
        .navigations
        .push(crate::state::navigation::Navigation {
            number,
            id: web::random::uuid(),
            url: url.to_owned(),
            loader: None,
            is_initial: is_blank(url),
            is_started: true,
            is_committed: true,
            is_fragment: Some(false),
            end: None,
        });
}

/// Makes the context of a frame in another one.
fn child_of(state: &mut State, target: &str, frame: &str, parent: &str) -> Option<Context> {
    let above = state.context(parent).ok()?;
    let (user, window) = (above.user.clone(), above.window);
    state.last += 1;
    let mut context = Context {
        id: frame.to_owned(),
        parent: Some(parent.to_owned()),
        user,
        opener: None,
        target: target.to_owned(),
        window,
        loader: None,
        is_read: false,
        is_loaded: false,
        is_initial: true,
        has_adapter: false,
        dialog: Json::Null,
        moves: 0,
        navigations: Vec::new(),
        pending: None,
        last: 0,
        prompt: None,
    };
    add_first_way(state, &mut context, "about:blank");
    Some(context)
}

/// Adds the frames that were there before the session.
fn add_frames(state: &mut State, target: &str, tree: &Json) {
    let above = tree.get("frame").get("id").as_str().unwrap_or("");
    for inner in tree.get("childFrames").items() {
        let frame = inner.get("frame");
        let id = frame.get("id").as_str().unwrap_or("");
        if state.at(id).is_none()
            && let Some(mut context) = child_of(state, target, id, above)
        {
            context.loader = frame.get("loaderId").as_str().map(str::to_owned);
            (context.is_read, context.is_loaded) = (true, true);
            context.is_initial = false;
            if let (Some(way), Some(url)) =
                (context.navigations.first_mut(), frame.get("url").as_str())
            {
                url.clone_into(&mut way.url);
            }
            state.add_context(context);
        }
        add_frames(state, target, inner);
    }
}

/// Takes an event about running programs.
fn on_runtime(state: &mut State, target: &str, name: &str, params: &Json) {
    match name {
        "executionContextCreated" => {
            let shown = params.get("context");
            let world = shown.get("name").as_str().unwrap_or("");
            let more = shown.get("auxData");
            let is_main = more.get("isDefault").as_bool() == Some(true);
            if world == OWN_WORLD || !is_main && world.is_empty() {
                return;
            }
            let mut targets = state.targets.iter();
            let Some(own) = targets.find(|known| known.session == target) else {
                return;
            };
            let kind = match own.kind.as_str() {
                "worker" => "dedicated-worker",
                "shared_worker" => "shared-worker",
                "service_worker" => "service-worker",
                _ => "window",
            };
            let context = match kind {
                "window" => more.get("frameId").as_str().map(str::to_owned),
                "dedicated-worker" => own.frame.clone(),
                _ => own.frame.clone(),
            };
            let mut realms = state.realms.iter();
            let owner = realms.find(|realm| {
                realm.kind == "window" && realm.context == context && realm.sandbox.is_none()
            });
            let owner = owner.filter(|_| kind == "dedicated-worker");
            let owner = owner.map(|realm| realm.id.clone());
            let origin = match shown.get("origin").as_str() {
                None | Some("" | "://") => "null",
                Some(origin) => origin,
            };
            let realm = Realm {
                id: shown.get("uniqueId").as_str().unwrap_or("").to_owned(),
                number: shown.get("id").as_i64().unwrap_or(0),
                target: target.to_owned(),
                context,
                origin: origin.to_owned(),
                sandbox: (!is_main).then(|| world.to_owned()),
                kind,
                owner,
            };
            state.add_realm(realm);
        }
        "executionContextDestroyed" => {
            let number = params.get("executionContextId").as_i64();
            state.drop_realms(|realm| realm.target == target && Some(realm.number) == number);
        }
        "channelCalled" => {
            let number = params.get("executionContextId").as_i64().unwrap_or(0);
            let Some(realm) = state.realm_at(target, number) else {
                return;
            };
            let context = realm.context.clone();
            let mut data = params.get("data").clone();
            values::tidy(&mut data);
            let shown = object! {
                "channel": params.get("channel").clone(),
                "data": data,
                "source": state.source_of(realm),
            };
            state.emit("script.message", context.as_deref(), shown);
        }
        "consoleAPICalled" | "exceptionThrown" => {
            let details = params.get("exceptionDetails");
            let number = params.get("executionContextId").as_i64();
            let number = number.or_else(|| details.get("executionContextId").as_i64());
            let Some(realm) = state.realm_at(target, number.unwrap_or(0)) else {
                return;
            };
            let context = realm.context.clone();
            let source = state.source_of(realm);
            let time = params.get("timestamp").as_f64().unwrap_or(0.0).floor();
            let shown = match name {
                "consoleAPICalled" => crate::log::show_logged(params, source, time),
                _ => crate::log::show_thrown(details, source, time),
            };
            state.emit("log.entryAdded", context.as_deref(), shown);
        }
        _ => {}
    }
}

/// Takes an event about downloads.
fn on_download(state: &mut State, name: &str, params: &Json) {
    let text = |name: &str| params.get(name).as_str().unwrap_or("").to_owned();
    let guid = text("guid");
    if name == "downloadWillBegin" {
        let frame = text("frameId");
        let Some(at) = state.at(&frame) else { return };
        let context = &state.contexts[at];
        let is_empty = context.way(context.last).is_some_and(|way| way.is_initial);
        let opener = context.opener.clone().filter(|_| is_empty);
        let opener = opener.filter(|opener| state.at(opener).is_some());
        let navigation = state.take_download(at);
        let to = opener.clone().unwrap_or(frame);
        let user = state.context(&to).map(|context| context.user.clone());
        let user = user.unwrap_or_default();
        let url = text("url");
        state.downloads.push(Download {
            guid: guid.clone(),
            context: to.clone(),
            url: url.clone(),
            navigation: navigation.clone(),
        });
        let mut shown = object! {
            "context": to.clone(),
            "navigation": navigation.clone(),
            "timestamp": now(),
            "url": url,
            "userContext": user,
        };
        if opener.is_some() && !navigation.is_null() {
            state.emit(
                "browsingContext.navigationStarted",
                Some(&to),
                shown.clone(),
            );
        }
        shown.set("download", guid);
        shown.set("suggestedFilename", text("suggestedFilename"));
        state.emit("browsingContext.downloadWillBegin", Some(&to), shown);
        return;
    }
    if name != "downloadProgress" || text("state") == "inProgress" {
        return;
    }
    let mut downloads = state.downloads.iter();
    let Some(at) = downloads.position(|known| known.guid == guid) else {
        return;
    };
    let gone = state.downloads.remove(at);
    let user = state.context(&gone.context);
    let user = user.map(|context| context.user.clone()).unwrap_or_default();
    let is_complete = text("state") == "completed";
    let mut shown = object! {
        "status": if is_complete { "complete" } else { "canceled" },
        "context": gone.context.clone(),
        "download": gone.guid,
        "navigation": gone.navigation,
        "timestamp": now(),
        "url": gone.url,
        "userContext": user,
    };
    if is_complete {
        shown.set("filepath", params.get("filePath").clone());
    }
    state.emit("browsingContext.downloadEnd", Some(&gone.context), shown);
}
