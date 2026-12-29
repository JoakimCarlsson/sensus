//! What a session knows about the browser: contexts, realms and who is told
//! what.

use crate::config::Configs;
use crate::failure::{Answer, Failure, fail, invalid};
use crate::network::Network;
use crate::state::navigation::{Navigation, Wait};
use devtools::message::Sink;
use devtools::server::Closer;
use json::{Json, object};
use std::collections::HashMap;
use std::sync::Weak;
use std::sync::mpsc::Sender;

pub mod navigation;

/// The name clients use for the user context that is always there.
pub const DEFAULT_USER: &str = "default";
/// How many entries of the log are kept for clients that ask later.
const MOST_KEPT: usize = 100;

/// The events of a session by module.
const EVENTS: &[&str] = &[
    "bluetooth.characteristicEventGenerated",
    "bluetooth.descriptorEventGenerated",
    "bluetooth.gattConnectionAttempted",
    "bluetooth.requestDevicePromptUpdated",
    "browsingContext.contextCreated",
    "browsingContext.contextDestroyed",
    "browsingContext.domContentLoaded",
    "browsingContext.downloadEnd",
    "browsingContext.downloadWillBegin",
    "browsingContext.fragmentNavigated",
    "browsingContext.historyUpdated",
    "browsingContext.load",
    "browsingContext.navigationAborted",
    "browsingContext.navigationCommitted",
    "browsingContext.navigationFailed",
    "browsingContext.navigationStarted",
    "browsingContext.userPromptClosed",
    "browsingContext.userPromptOpened",
    "input.fileDialogOpened",
    "log.entryAdded",
    "network.authRequired",
    "network.beforeRequestSent",
    "network.fetchError",
    "network.responseCompleted",
    "network.responseStarted",
    "script.message",
    "script.realmCreated",
    "script.realmDestroyed",
    "speculation.prefetchStatusUpdated",
];

/// A question of a page to the user.
#[derive(Clone, Debug)]
pub struct Prompt {
    /// Its kind: `alert`, `confirm`, `prompt` or `beforeunload`.
    pub kind: String,
    /// The text.
    pub message: String,
    /// The answer a client chose for a text.
    pub answer: Option<String>,
    /// Whether it was answered on behalf of clients, which do not see it then.
    pub is_answered: bool,
}

/// A window or frame.
pub struct Context {
    /// Its name.
    pub id: String,
    /// The one around it.
    pub parent: Option<String>,
    /// The user context, by the name clients use.
    pub user: String,
    /// The one that opened it.
    pub opener: Option<String>,
    /// The session of the browser that leads to it.
    pub target: String,
    /// The number of its window.
    pub window: u32,
    /// The name of its document.
    pub loader: Option<String>,
    /// Whether the document was read.
    pub is_read: bool,
    /// Whether all of it was loaded.
    pub is_loaded: bool,
    /// Whether it still shows what it began with.
    pub is_initial: bool,
    /// Whether a Bluetooth adapter is pretended.
    pub has_adapter: bool,
    /// The question about accounts it shows.
    pub dialog: Json,
    /// How often it went somewhere.
    pub moves: u32,
    /// The last ways it took to documents.
    pub navigations: Vec<Navigation>,
    /// The number of the one that goes on.
    pub pending: Option<u32>,
    /// The number of the last one that led to a document.
    pub last: u32,
    /// What its page asks the user.
    pub prompt: Option<Prompt>,
}

/// Where programs run.
#[derive(Clone)]
pub struct Realm {
    /// Its name.
    pub id: String,
    /// The number the browser gave it.
    pub number: i64,
    /// The session of the browser that leads to it.
    pub target: String,
    /// The window or frame it belongs to.
    pub context: Option<String>,
    /// The origin.
    pub origin: String,
    /// The name of its sandbox.
    pub sandbox: Option<String>,
    /// The word for its kind.
    pub kind: &'static str,
    /// The realm that made it, if it is one of a worker.
    pub owner: Option<String>,
}

/// A page or worker the browser told about.
pub struct Target {
    /// The session of the browser that leads to it.
    pub session: String,
    /// Its name.
    pub id: String,
    /// Its kind.
    pub kind: String,
    /// The user context, by the name clients use.
    pub user: String,
    /// The frame a worker was made in.
    pub frame: Option<String>,
    /// The stages requests are held in.
    pub stages: [bool; 3],
}

/// What a client wants to be told.
struct Subscription {
    /// Its name.
    id: String,
    /// The events.
    events: Vec<String>,
    /// The windows it is about; all if there are none here and below.
    contexts: Vec<String>,
    /// The user contexts it is about.
    users: Vec<String>,
    /// The connection.
    outlet: u32,
    /// The channel, which Chrome clients can name.
    channel: Json,
}

/// An entry of the log for clients that ask later.
struct Kept {
    /// The window or frame.
    context: String,
    /// The entry.
    params: Json,
    /// The channels it was sent to, whichever connection used them.
    seen: Vec<Json>,
}

/// A program for new documents.
pub struct Preload {
    /// Its name.
    pub id: String,
    /// The windows it is for.
    pub contexts: Vec<String>,
    /// The user contexts it is for.
    pub users: Vec<String>,
    /// What the browser is told to add it.
    pub params: Json,
    /// The sessions of the browser that have it, with its name there.
    pub added: Vec<(String, String)>,
}

/// A download that goes on.
pub struct Download {
    /// Its name.
    pub guid: String,
    /// The window or frame.
    pub context: String,
    /// The address.
    pub url: String,
    /// The name of the navigation that led to it.
    pub navigation: Json,
}

/// What a session knows.
#[derive(Default)]
pub struct State {
    /// The windows and frames, outer ones first.
    pub contexts: Vec<Context>,
    /// Where programs run.
    pub realms: Vec<Realm>,
    /// The pages and workers.
    pub targets: Vec<Target>,
    /// The connections of clients that speak WebDriver BiDi.
    pub outlets: Vec<(u32, Sink)>,
    /// What ends them.
    pub closers: Vec<(u32, Closer)>,
    /// What clients want to be told.
    subscriptions: Vec<Subscription>,
    /// The names of subscriptions that ended by the names of events.
    ended: Vec<String>,
    /// The last entries of the log.
    kept: Vec<Kept>,
    /// Commands that wait for documents.
    pub waits: Vec<Wait>,
    /// Who waits for something a question of the page in a window would hold up.
    pub interrupts: Vec<(String, Weak<Sender<Answer>>)>,
    /// Programs for new documents.
    pub preloads: Vec<Preload>,
    /// What is pretended for whom.
    pub configs: Configs,
    /// The requests.
    pub network: Network,
    /// Downloads that go on.
    pub downloads: Vec<Download>,
    /// The names of user contexts clients made.
    pub users: Vec<String>,
    /// Input devices by the name of the window.
    pub inputs: HashMap<String, crate::input::Devices>,
    /// The number of the last navigation.
    pub last: u32,
    /// Whether the session is over.
    pub is_over: bool,
    /// Whether questions are answered as soon as they are there.
    pub answers_prompts: bool,
}

/// Returns the milliseconds since 1970.
pub fn now() -> f64 {
    (devtools::message::wall_time() * 1000.0).floor()
}

/// Returns the names of events a name stands for.
///
/// # Errors
///
/// Fails when nobody knows it.
fn events_named(name: &str) -> Result<Vec<String>, Failure> {
    if name == "goog:cdp" || name.starts_with("goog:cdp.") {
        return Ok(vec![name.to_owned()]);
    }
    if EVENTS.contains(&name) {
        return Ok(vec![name.to_owned()]);
    }
    let in_module = |event: &&&str| {
        event
            .split_once('.')
            .is_some_and(|(module, _)| module == name)
    };
    let found: Vec<String> = EVENTS
        .iter()
        .filter(in_module)
        .map(|event| (*event).to_owned())
        .collect();
    match found.is_empty() {
        true => invalid(format!("Unknown event: {name}")),
        false => Ok(found),
    }
}

impl State {
    /// Returns the place of a context in the list.
    pub fn at(&self, id: &str) -> Option<usize> {
        self.contexts.iter().position(|context| context.id == id)
    }

    /// Returns a context.
    ///
    /// # Errors
    ///
    /// Fails when it is not there.
    pub fn context(&self, id: &str) -> Result<&Context, Failure> {
        match self.at(id) {
            Some(at) => Ok(&self.contexts[at]),
            None => fail("no such frame", format!("Context {id} not found")),
        }
    }

    /// Returns a window, not a frame in one.
    ///
    /// # Errors
    ///
    /// Fails when it is not there or something else.
    pub fn window(&self, id: &str) -> Result<&Context, Failure> {
        let context = self.context(id)?;
        match context.parent {
            None => Ok(context),
            Some(_) => invalid(format!("Context {id} is not a top-level one")),
        }
    }

    /// Returns the name of the window around a context.
    pub fn top_of(&self, id: &str) -> Option<&str> {
        let mut context = &self.contexts[self.at(id)?];
        while let Some(parent) = &context.parent {
            context = &self.contexts[self.at(parent)?];
        }
        Some(&context.id)
    }

    /// Returns the windows.
    pub fn windows(&self) -> impl Iterator<Item = &Context> {
        self.contexts
            .iter()
            .filter(|context| context.parent.is_none())
    }

    /// Returns the names of a context and those in it, outer ones first.
    pub fn inside(&self, id: &str) -> Vec<String> {
        let mut found = vec![id.to_owned()];
        let mut at = 0;
        while at < found.len() {
            let inner = self.contexts.iter();
            let inner = inner.filter(|context| context.parent.as_ref() == Some(&found[at]));
            let inner: Vec<String> = inner.map(|context| context.id.clone()).collect();
            found.extend(inner);
            at += 1;
        }
        found
    }

    /// Checks the names of user contexts.
    ///
    /// # Errors
    ///
    /// Fails when one is not there.
    pub fn check_users(&self, users: &[String]) -> Result<(), Failure> {
        let is_known = |user: &String| user == DEFAULT_USER || self.users.contains(user);
        match users.iter().find(|user| !is_known(user)) {
            Some(user) => fail(
                "no such user context",
                format!("User context {user} not found"),
            ),
            None => Ok(()),
        }
    }

    /// Returns the name clients use for a user context of the browser.
    pub fn user_named(&self, name: &str) -> String {
        match self.users.iter().any(|user| user == name) {
            true => name.to_owned(),
            false => DEFAULT_USER.to_owned(),
        }
    }

    /// Describes a context with those in it down to a depth; without a depth
    /// all are shown.
    pub fn describe(&self, id: &str, depth: Option<u32>, has_parent: bool) -> Json {
        let Some(at) = self.at(id) else {
            return Json::Null;
        };
        let context = &self.contexts[at];
        let children = match depth {
            Some(0) => Json::Null,
            depth => {
                let inner = self.contexts.iter();
                let inner = inner.filter(|inner| inner.parent.as_deref() == Some(id));
                let depth = depth.map(|depth| depth - 1);
                Json::Array(
                    inner
                        .map(|inner| self.describe(&inner.id, depth, false))
                        .collect(),
                )
            }
        };
        let mut shown = object! {
            "context": id,
            "url": context.url(),
            "userContext": context.user.clone(),
            "originalOpener": context.opener.clone(),
            "clientWindow": context.window.to_string(),
            "children": children,
        };
        if has_parent {
            shown.set("parent", context.parent.clone());
        }
        shown
    }

    /// Reports whether a subscription is about an event of a context.
    fn is_about(&self, own: &Subscription, event: &str, context: Option<&str>) -> bool {
        let module = event.split(['.', ':']).next().unwrap_or("");
        let is_named = own.events.iter().any(|known| {
            known == event
                || module == "goog"
                    && (known == "goog:cdp" || event.starts_with(&format!("{known}.")))
        });
        if !is_named {
            return false;
        }
        if own.contexts.is_empty() && own.users.is_empty() {
            return true;
        }
        let Some(at) = context.and_then(|context| self.at(context)) else {
            return false;
        };
        if own.users.contains(&self.contexts[at].user) {
            return true;
        }
        let top = self.top_of(&self.contexts[at].id);
        top.is_some_and(|top| own.contexts.iter().any(|known| known == top))
    }

    /// Reports whether anybody wants an event of a context.
    pub fn is_wanted(&self, event: &str, context: Option<&str>) -> bool {
        let mut all = self.subscriptions.iter();
        all.any(|own| self.is_about(own, event, context))
    }

    /// Reports whether anybody wants events of a module.
    pub fn is_module_wanted(&self, module: &str) -> bool {
        let mut events = self.subscriptions.iter().flat_map(|own| &own.events);
        events.any(|event| event.split('.').next() == Some(module))
    }

    /// Sends a message to a connection.
    fn post(&self, outlet: u32, channel: &Json, method: &str, params: &Json) {
        let mut message = object! { "type": "event", "method": method, "params": params.clone() };
        if !channel.is_null() {
            message.set("goog:channel", channel.clone());
        }
        if let Some((_, sink)) = self.outlets.iter().find(|(number, _)| *number == outlet) {
            sink(message.to_string());
        }
    }

    /// Tells clients about an event of a context.
    pub fn emit(&mut self, method: &str, context: Option<&str>, params: Json) {
        let mut seen: Vec<Json> = Vec::new();
        let mut told: Vec<(u32, &Json)> = Vec::new();
        for own in &self.subscriptions {
            let to = (own.outlet, &own.channel);
            if !told.contains(&to) && self.is_about(own, method, context) {
                self.post(own.outlet, &own.channel, method, &params);
                told.push(to);
                seen.push(own.channel.clone());
            }
        }
        if method != "log.entryAdded" {
            return;
        }
        let Some(context) = context else { return };
        self.kept.push(Kept {
            context: context.to_owned(),
            params,
            seen,
        });
        let own = self.kept.iter().filter(|kept| kept.context == context);
        if own.count() > MOST_KEPT
            && let Some(first) = self.kept.iter().position(|kept| kept.context == context)
        {
            self.kept.remove(first);
        }
    }

    /// Forgets what was logged in a context.
    pub fn forget_log(&mut self, context: &str) {
        self.kept.retain(|kept| kept.context != context);
    }

    /// Lets a connection be told about events. Returns the name of the
    /// subscription.
    ///
    /// # Errors
    ///
    /// Fails when an event, context or user context is not known.
    pub fn subscribe(&mut self, outlet: u32, params: &Json, channel: &Json) -> Answer {
        let texts = |name: &str| -> Vec<String> {
            let items = params.get(name).items().iter();
            items
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        };
        let mut events = Vec::new();
        for name in texts("events") {
            for event in events_named(&name)? {
                if !events.contains(&event) {
                    events.push(event);
                }
            }
        }
        let (contexts, users) = (texts("contexts"), texts("userContexts"));
        if !contexts.is_empty() && !users.is_empty() {
            return invalid("Both userContexts and contexts cannot be specified.");
        }
        let mut windows = Vec::new();
        for context in &contexts {
            self.context(context)?;
            let top = self.top_of(context).unwrap_or(context).to_owned();
            if !windows.contains(&top) {
                windows.push(top);
            }
        }
        self.check_users(&users)?;
        let known: Vec<String> = match (windows.is_empty(), users.is_empty()) {
            (false, _) => windows.clone(),
            (_, true) => self.windows().map(|window| window.id.clone()).collect(),
            _ => {
                let own = self.windows().filter(|window| users.contains(&window.user));
                own.map(|window| window.id.clone()).collect()
            }
        };
        let is_new = |event: &str| -> Vec<String> {
            let mut known = known.clone();
            known.retain(|id| !self.is_wanted(event, Some(id)));
            known
        };
        let new_contexts = is_new("browsingContext.contextCreated");
        let new_realms = is_new("script.realmCreated");
        let id = web::random::uuid();
        self.subscriptions.push(Subscription {
            id: id.clone(),
            events: events.clone(),
            contexts: windows,
            users,
            outlet,
            channel: channel.clone(),
        });
        let has = |name: &str| events.iter().any(|event| event == name);
        if has("log.entryAdded") {
            self.replay_log(outlet, channel, &known);
        }
        if has("browsingContext.contextCreated") {
            for window in new_contexts {
                for context in self.inside(&window) {
                    let shown = self.describe(&context, Some(0), true);
                    self.post(outlet, channel, "browsingContext.contextCreated", &shown);
                }
            }
        }
        if has("script.realmCreated") {
            for window in new_realms {
                let inside = self.inside(&window);
                let own = self.realms.iter().filter(|realm| {
                    let context = realm.context.as_ref();
                    context.is_some_and(|context| inside.contains(context))
                });
                for realm in own {
                    let shown = self.describe_realm(realm);
                    self.post(outlet, channel, "script.realmCreated", &shown);
                }
            }
        }
        Ok(object! { "subscription": id })
    }

    /// Sends a connection what was logged before it asked.
    fn replay_log(&mut self, outlet: u32, channel: &Json, windows: &[String]) {
        let mut kept = std::mem::take(&mut self.kept);
        for at in 0..kept.len() {
            let context = kept[at].context.clone();
            let is_own = windows.contains(&context);
            let mut rest = kept[at..].iter();
            if is_own && !rest.any(|one| one.context == context && one.seen.contains(channel)) {
                self.post(outlet, channel, "log.entryAdded", &kept[at].params);
                kept[at].seen.push(channel.clone());
            }
        }
        self.kept = kept;
    }

    /// Lets a connection not be told about events anymore.
    ///
    /// # Errors
    ///
    /// Fails when it was not.
    pub fn unsubscribe(&mut self, outlet: u32, params: &Json) -> Answer {
        let ids = params.get("subscriptions").items();
        if !ids.is_empty() {
            let is_known = |id: &Json| {
                let id = id.as_str().unwrap_or("");
                self.subscriptions.iter().any(|own| own.id == id)
                    || self.ended.iter().any(|known| known == id)
            };
            if !ids.iter().all(is_known) {
                return invalid("No subscription found");
            }
            let is_given = |known: &str| ids.iter().any(|id| id.as_str() == Some(known));
            self.subscriptions.retain(|own| !is_given(&own.id));
            self.ended.retain(|known| !is_given(known));
            return Ok(object! {});
        }
        let mut events: Vec<String> = Vec::new();
        for name in params.get("events").items() {
            events.extend(events_named(name.as_str().unwrap_or(""))?);
        }
        let is_whole = |own: &Subscription| {
            own.outlet == outlet && own.contexts.is_empty() && own.users.is_empty()
        };
        let is_there = |event: &String| {
            let mut all = self.subscriptions.iter().filter(|own| is_whole(own));
            all.any(|own| own.events.contains(event))
        };
        if !events.iter().all(is_there) {
            return invalid("No subscription found");
        }
        for own in &mut self.subscriptions {
            if is_whole(own) {
                own.events.retain(|event| !events.contains(event));
                if own.events.is_empty() {
                    self.ended.push(own.id.clone());
                }
            }
        }
        self.subscriptions.retain(|own| !own.events.is_empty());
        Ok(object! {})
    }

    /// Forgets a connection.
    pub fn drop_outlet(&mut self, outlet: u32) {
        self.closers.retain(|(number, _)| *number != outlet);
        self.outlets.retain(|(number, _)| *number != outlet);
        self.subscriptions.retain(|own| own.outlet != outlet);
    }

    /// Describes a realm.
    pub fn describe_realm(&self, realm: &Realm) -> Json {
        let mut shown = object! {
            "realm": realm.id.clone(), "origin": realm.origin.clone(), "type": realm.kind,
        };
        match realm.kind {
            "window" => {
                let id = realm.context.clone().unwrap_or_default();
                let user = self.context(&id).map(|context| context.user.clone());
                shown.set("context", id);
                shown.set("userContext", user.unwrap_or_default());
                if let Some(sandbox) = &realm.sandbox {
                    shown.set("sandbox", sandbox.clone());
                }
            }
            "dedicated-worker" => {
                let owner = realm.owner.clone().map(Json::from);
                shown.set("owners", Json::Array(owner.into_iter().collect()));
            }
            _ => {}
        }
        shown
    }

    /// Describes where something came from.
    pub fn source_of(&self, realm: &Realm) -> Json {
        let mut shown = object! { "realm": realm.id.clone() };
        if let Some(id) = &realm.context {
            shown.set("context", id.clone());
            if let Ok(context) = self.context(id) {
                shown.set("userContext", context.user.clone());
            }
        }
        shown
    }

    /// Returns the realm a session of the browser has a number for.
    pub fn realm_at(&self, target: &str, number: i64) -> Option<&Realm> {
        let mut realms = self.realms.iter();
        realms.find(|realm| realm.target == target && realm.number == number)
    }

    /// Adds a realm and tells clients.
    pub fn add_realm(&mut self, realm: Realm) {
        let shown = self.describe_realm(&realm);
        let context = realm.context.clone();
        self.realms.push(realm);
        self.emit("script.realmCreated", context.as_deref(), shown);
    }

    /// Forgets realms and tells clients.
    pub fn drop_realms(&mut self, fits: impl Fn(&Realm) -> bool) {
        let gone: Vec<Realm> = self.realms.extract_if(.., |realm| fits(realm)).collect();
        for realm in gone {
            let shown = object! { "realm": realm.id };
            self.emit("script.realmDestroyed", realm.context.as_deref(), shown);
        }
    }

    /// Adds a context and tells clients.
    pub fn add_context(&mut self, context: Context) {
        let id = context.id.clone();
        self.contexts.push(context);
        let shown = self.describe(&id, Some(0), true);
        self.emit("browsingContext.contextCreated", Some(&id), shown);
    }

    /// Forgets a context and those in it, and tells clients unless it leaves
    /// with one they are told about.
    pub fn drop_context(&mut self, id: &str) {
        if self.at(id).is_none() {
            return;
        }
        let shown = self.describe(id, None, true);
        for inner in self.inside(id).iter().rev() {
            self.dispose_navigations(inner);
            self.drop_realms(|realm| realm.context.as_ref() == Some(inner));
        }
        self.emit("browsingContext.contextDestroyed", Some(id), shown);
        for inner in self.inside(id).iter().rev() {
            self.forget_log(inner);
            self.configs.forget(inner);
            self.inputs.remove(inner);
            self.contexts.retain(|context| context.id != *inner);
        }
    }
}
