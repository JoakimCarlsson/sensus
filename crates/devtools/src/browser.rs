//! The browser around pages: the `Browser` and `Target` domains, and who
//! follows which page.

use crate::agent::{Agent, Command, Host, Link, Note, SILENT};
use crate::frames::Eyes;
use crate::message::{
    self, Answer, Sink, fail, frame_name, invalid, is_set, nothing, text, unknown, write_answer,
    write_event,
};
use json::{Json, object};
use net::{Client, Jar};
use page::{Page, Settings};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, Weak};
use url::Url;
use web::random;
use web::shared::{Shared, lock};

/// The size of the stack of a page.
const STACK_SIZE: usize = 16 * 1024 * 1024;
/// The version clients are told.
pub const VERSION: &str = "151.0.7922.108";

/// Pages that share cookies and storage.
struct Group {
    /// Its name.
    name: String,
    /// The cookies.
    jar: Arc<Mutex<Jar>>,
    /// What pages stored.
    shared: Arc<Shared>,
    /// How its pages are made.
    settings: Settings,
    /// What happens to what its pages store.
    saving: Saving,
}

/// What happens to what pages store.
#[derive(Clone, Default)]
struct Saving {
    /// The folder it goes to, if it is kept.
    folder: Option<PathBuf>,
    /// Whether files are named by number and not as pages want.
    is_numbered: bool,
    /// Whether clients are told.
    is_told: bool,
}

impl Saving {
    /// Stores something. Returns the path, if that worked.
    fn store(&self, guid: &str, name: &str, body: &[u8]) -> Option<PathBuf> {
        let folder = self.folder.as_ref()?;
        let mut path = folder.join(if self.is_numbered { guid } else { name });
        let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
        let mut number = 1;
        while path.exists() {
            let end = if end.is_empty() {
                String::new()
            } else {
                format!(".{end}")
            };
            path = folder.join(format!("{stem} ({number}){end}"));
            number += 1;
        }
        std::fs::create_dir_all(folder).ok()?;
        std::fs::write(&path, body).ok()?;
        Some(path)
    }
}

/// Returns the name pages use for something a client allows, if it is known.
fn grant_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "ar" | "vr" | "handTracking" => "xr-spatial-tracking",
        "audioCapture" => "microphone",
        "automaticFullscreen" => "fullscreen",
        "backgroundFetch" => "background-fetch",
        "backgroundSync" | "periodicBackgroundSync" => "background-sync",
        "cameraPanTiltZoom" | "videoCapture" => "camera",
        "capturedSurfaceControl" => "captured-surface-control",
        "clipboardReadWrite" => "clipboard-read",
        "clipboardSanitizedWrite" => "clipboard-write",
        "displayCapture" => "display-capture",
        "durableStorage" => "persistent-storage",
        "geolocation" => "geolocation",
        "idleDetection" => "idle-detection",
        "keyboardLock" => "keyboard-lock",
        "localFonts" => "local-fonts",
        "localNetwork" => "local-network",
        "localNetworkAccess" => "local-network-access",
        "loopbackNetwork" => "loopback-network",
        "midi" | "midiSysex" => "midi",
        "nfc" => "nfc",
        "notifications" => "notifications",
        "paymentHandler" => "payment-handler",
        "pointerLock" => "pointer-lock",
        "protectedMediaIdentifier" => "protected-media-identifier",
        "sensors" => "accelerometer",
        "smartCard" => "smart-card",
        "speakerSelection" => "speaker-selection",
        "storageAccess" => "storage-access",
        "topLevelStorageAccess" => "top-level-storage-access",
        "wakeLockScreen" | "wakeLockSystem" => "screen-wake-lock",
        "webAppInstallation" => "web-app-installation",
        "webPrinting" => "web-printing",
        "windowManagement" => "window-management",
        _ => return None,
    })
}

/// A window or worker clients can follow.
struct Target {
    /// What it is.
    kind: &'static str,
    /// The target whose worker it is.
    parent: Option<String>,
    /// The frame it was made in.
    frame: Option<String>,
    /// Its name.
    name: String,
    /// The number of the page.
    engine: u32,
    /// The place in it.
    place: u32,
    /// Leads to the page.
    link: Arc<Link>,
    /// The name of its group.
    group: String,
    /// The window that opened it.
    opener: Option<String>,
    /// What it shows.
    url: String,
    /// The title of that.
    title: String,
}

/// Which new targets a session follows.
#[derive(Clone, Copy)]
struct Auto {
    /// Whether they wait until it is ready.
    waits: bool,
}

/// What a client follows: the browser or a target.
struct Session {
    /// Its name; that of the first one of a connection is empty.
    name: String,
    /// The number of the connection.
    connection: u32,
    /// The name of the session that made it.
    parent: String,
    /// The target, if it is not the browser.
    target: Option<String>,
    /// Whether it is told about targets.
    discovers: bool,
    /// Which targets it follows on its own.
    auto: Option<Auto>,
    /// Which requests it holds, those of workers of its target too.
    holds: Option<Json>,
}

/// A connection of a client.
struct Connection {
    /// Its number.
    number: u32,
    /// Where messages go.
    sink: Sink,
}

/// All that changes.
#[derive(Default)]
struct State {
    /// The groups; the first one is the default.
    groups: Vec<Group>,
    /// The targets.
    targets: Vec<Target>,
    /// The sessions.
    sessions: Vec<Session>,
    /// The connections.
    connections: Vec<Connection>,
    /// The number of the last page or connection.
    last: u32,
}

/// The browser.
pub struct Browser {
    /// Itself, for the threads of pages.
    this: Weak<Browser>,
    /// Tells it from others.
    pub id: String,
    /// The connections of all pages.
    client: Arc<Client>,
    /// What changes.
    state: Mutex<State>,
}

impl State {
    /// Sends an event to a session.
    fn send(&self, session: &Session, method: &str, params: Json) {
        let mut connections = self.connections.iter();
        if let Some(to) = connections.find(|to| to.number == session.connection) {
            (to.sink)(write_event(method, params, &session.name));
        }
    }

    /// Returns the place of the group a command names; without a name that of
    /// the first one.
    fn group_at(&self, params: &Json) -> Result<usize, message::Failure> {
        let Some(wanted) = params.get("browserContextId").as_str() else {
            return Ok(0);
        };
        match self.groups.iter().position(|group| group.name == wanted) {
            Some(at) => Ok(at),
            None => fail("Browser context not found"),
        }
    }

    /// Describes a target.
    fn describe(&self, target: &Target) -> Json {
        let is_attached = self
            .sessions
            .iter()
            .any(|session| session.target.as_ref() == Some(&target.name));
        let mut shown = object! {
            "targetId": target.name.clone(),
            "type": target.kind,
            "title": target.title.clone(),
            "url": target.url.clone(),
            "attached": is_attached,
            "canAccessOpener": target.opener.is_some(),
            "browserContextId": target.group.clone(),
        };
        if let Some(frame) = &target.frame {
            shown.set("parentFrameId", frame.clone());
        }
        if let Some(opener) = &target.opener {
            shown.set("openerId", opener.clone());
            shown.set("openerFrameId", opener.clone());
        }
        shown
    }

    /// Returns the target with a name.
    fn target(&self, name: &str) -> Option<&Target> {
        self.targets.iter().find(|target| target.name == name)
    }

    /// Tells those who are interested about a target.
    fn announce(&self, method: &str, target: &Target) {
        for session in self.sessions.iter().filter(|session| session.discovers) {
            let shown = self.describe(target);
            self.send(session, method, object! { "targetInfo": shown });
        }
    }

    /// Lets a session follow a target. Returns the name of the new session.
    fn attach(&mut self, parent: &str, connection: u32, target: &str, waits: bool) -> String {
        let name = random::uuid().replace('-', "").to_uppercase();
        self.sessions.push(Session {
            name: name.clone(),
            connection,
            parent: parent.to_owned(),
            target: Some(target.to_owned()),
            discovers: false,
            auto: None,
            holds: None,
        });
        let found = self.target(target).expect("the target is there");
        let sink = self
            .connections
            .iter()
            .find(|known| known.number == connection);
        if let Some(to) = sink {
            found.link.put(Note::Attach {
                session: name.clone(),
                place: found.place,
                sink: Arc::clone(&to.sink),
                is_shadow: false,
            });
        }
        let params = object! {
            "sessionId": name.clone(),
            "targetInfo": self.describe(found),
            "waitingForDebugger": waits,
        };
        let mut sessions = self.sessions.iter();
        let above = sessions.find(|above| above.name == parent && above.connection == connection);
        if let Some(above) = above {
            self.send(above, "Target.attachedToTarget", params);
        }
        name
    }

    /// Lets everybody who wants to follow a new target. Returns whether it has
    /// to wait.
    fn attach_all(&mut self, target: &str) -> bool {
        let parent = self.target(target).and_then(|found| found.parent.clone());
        let followers: Vec<(String, u32, Auto)> = self
            .sessions
            .iter()
            .filter(|session| session.target == parent)
            .filter_map(|session| Some((session.name.clone(), session.connection, session.auto?)))
            .collect();
        let mut waits = false;
        for (name, connection, auto) in followers {
            self.attach(&name, connection, target, auto.waits);
            waits |= auto.waits;
        }
        waits
    }

    /// Returns the links of the workers of a target and of their workers.
    fn workers_of(&self, name: &str) -> Vec<(u32, Arc<Link>)> {
        let mut found = Vec::new();
        let is_own = |target: &&Target| target.parent.as_deref() == Some(name);
        for worker in self.targets.iter().filter(is_own) {
            found.push((worker.place, Arc::clone(&worker.link)));
            found.extend(self.workers_of(&worker.name));
        }
        found
    }

    /// Lets a session hold requests of a worker.
    fn share_holds(&self, session: &Session, place: u32, link: &Link) {
        let mut connections = self.connections.iter();
        let to = connections.find(|to| to.number == session.connection);
        if let (Some(params), Some(to)) = (&session.holds, to) {
            link.put(Note::Attach {
                session: session.name.clone(),
                place,
                sink: Arc::clone(&to.sink),
                is_shadow: true,
            });
            link.put(Note::Command(Command {
                id: SILENT,
                session: session.name.clone(),
                method: "Fetch.enable".to_owned(),
                params: params.clone(),
            }));
        }
    }

    /// Lets sessions that hold requests of a page hold those of a new worker.
    fn share_all_holds(&self, target: &str) {
        let Some(worker) = self.target(target) else {
            return;
        };
        let mut parent = worker.parent.as_deref();
        while let Some(name) = parent {
            let followers = self
                .sessions
                .iter()
                .filter(|session| session.target.as_deref() == Some(name));
            for session in followers {
                self.share_holds(session, worker.place, &worker.link);
            }
            parent = self.target(name).and_then(|above| above.parent.as_deref());
        }
    }

    /// Passes on a command about requests that are held to the page or worker
    /// it is for.
    fn pass_fetch(&mut self, connection: u32, target: &str, command: Command) {
        let Some(found) = self.target(target) else {
            return;
        };
        let own = (found.engine, Arc::clone(&found.link));
        let holds = match command.method.as_str() {
            "Fetch.enable" => Some(command.params.clone()),
            "Fetch.disable" => None,
            _ => {
                let job = command.params.get("requestId").as_str();
                let engine = job.and_then(|job| job.rsplit('.').next()?.parse().ok());
                let mut targets = self.targets.iter();
                let link = targets
                    .find(|known| Some(known.engine) == engine)
                    .map_or(&own.1, |known| &known.link);
                link.put(Note::Command(command));
                return;
            }
        };
        let workers = self.workers_of(target);
        let mut sessions = self.sessions.iter_mut();
        let session =
            sessions.find(|known| known.connection == connection && known.name == command.session);
        let Some(at) = session.map(|session| {
            session.holds = holds;
            session.name.clone()
        }) else {
            return;
        };
        let mut sessions = self.sessions.iter();
        let session = sessions.find(|known| known.connection == connection && known.name == at);
        for (place, link) in workers {
            link.put(Note::Detach(at.clone()));
            if let Some(session) = session {
                self.share_holds(session, place, &link);
            }
        }
        own.1.put(Note::Command(command));
    }

    /// Ends a session.
    fn detach(&mut self, name: &str) {
        let Some(at) = self
            .sessions
            .iter()
            .position(|session| session.name == name && !name.is_empty())
        else {
            return;
        };
        let gone = self.sessions.remove(at);
        let mut params = object! { "sessionId": gone.name.clone() };
        if let Some(target) = &gone.target {
            params.set("targetId", target.clone());
            for (_, link) in self.workers_of(target) {
                link.put(Note::Detach(gone.name.clone()));
            }
            if let Some(target) = self.target(target) {
                target.link.put(Note::Detach(gone.name.clone()));
            }
        }
        let mut sessions = self.sessions.iter();
        let above =
            sessions.find(|above| above.name == gone.parent && above.connection == gone.connection);
        if let Some(above) = above {
            self.send(above, "Target.detachedFromTarget", params);
        }
    }

    /// Forgets a target.
    fn remove(&mut self, name: &str) {
        let is_own = |target: &&Target| target.parent.as_deref() == Some(name);
        let workers = self.targets.iter().filter(is_own);
        let workers: Vec<String> = workers.map(|target| target.name.clone()).collect();
        for worker in workers {
            self.remove(&worker);
        }
        let followers = self
            .sessions
            .iter()
            .filter(|session| session.target.as_deref() == Some(name));
        let followers: Vec<String> = followers.map(|session| session.name.clone()).collect();
        for follower in followers {
            self.detach(&follower);
        }
        self.targets.retain(|target| target.name != name);
        for session in self.sessions.iter().filter(|session| session.discovers) {
            let params = object! { "targetId": name };
            self.send(session, "Target.targetDestroyed", params);
        }
    }
}

impl Browser {
    /// Makes a browser without pages.
    pub fn new(settings: Settings) -> Arc<Browser> {
        let client = Arc::new(Client::new(settings.config.clone()));
        let group = Group {
            name: random::uuid().replace('-', "").to_uppercase(),
            jar: Arc::default(),
            shared: Arc::default(),
            settings,
            saving: Saving::default(),
        };
        Arc::new_cyclic(|this| Browser {
            this: Weak::clone(this),
            id: random::uuid(),
            client,
            state: Mutex::new(State {
                groups: vec![group],
                ..State::default()
            }),
        })
    }

    /// Adds a connection of a client. Returns its number.
    pub fn connect(&self, sink: Sink) -> u32 {
        let mut state = lock(&self.state);
        state.last += 1;
        let number = state.last;
        state.connections.push(Connection { number, sink });
        state.sessions.push(Session {
            name: String::new(),
            connection: number,
            parent: String::new(),
            target: None,
            discovers: false,
            auto: None,
            holds: None,
        });
        number
    }

    /// Forgets a connection.
    pub fn disconnect(&self, number: u32) {
        let mut state = lock(&self.state);
        state.connections.retain(|known| known.number != number);
        let gone: Vec<Session> = state
            .sessions
            .extract_if(.., |session| session.connection == number)
            .collect();
        for session in gone {
            let Some(target) = session.target else {
                continue;
            };
            for (_, link) in state.workers_of(&target) {
                link.put(Note::Detach(session.name.clone()));
            }
            if let Some(target) = state.target(&target) {
                target.link.put(Note::Detach(session.name));
            }
        }
    }

    /// Lets a connection follow a target directly, without a session of the
    /// browser. Returns whether there is such a target.
    pub fn follow(&self, connection: u32, target: &str) -> bool {
        let mut state = lock(&self.state);
        let State {
            sessions,
            targets,
            connections,
            ..
        } = &mut *state;
        let Some(target) = targets.iter().find(|known| known.name == target) else {
            return false;
        };
        let own = sessions
            .iter_mut()
            .find(|session| session.connection == connection);
        if let Some(own) = own {
            own.target = Some(target.name.clone());
            own.name = format!("direct-{connection}");
        }
        let to = connections.iter().find(|to| to.number == connection);
        if let Some(to) = to {
            target.link.put(Note::Attach {
                session: format!("direct-{connection}"),
                place: target.place,
                sink: Arc::clone(&to.sink),
                is_shadow: false,
            });
        }
        true
    }

    /// Returns what the browser calls itself.
    pub fn user_agent(&self) -> String {
        lock(&self.state).groups[0].settings.user_agent.clone()
    }

    /// Describes all targets.
    pub fn list(&self) -> Vec<Json> {
        let state = lock(&self.state);
        let targets = state.targets.iter();
        targets.map(|target| state.describe(target)).collect()
    }

    /// Takes a message of a client.
    pub fn receive(&self, connection: u32, message: &str) {
        let Ok(message) = Json::parse(message) else {
            return;
        };
        let id = message.get("id").as_i64().unwrap_or(0);
        let given = message.get("sessionId").as_str().unwrap_or("").to_owned();
        let method = message.get("method").as_str().unwrap_or("").to_owned();
        let params = match message.get("params") {
            Json::Null => nothing(),
            params => params.clone(),
        };
        let (sink, target) = {
            let state = lock(&self.state);
            let to = state
                .connections
                .iter()
                .find(|known| known.number == connection);
            let Some(to) = to else { return };
            let sink = Arc::clone(&to.sink);
            let session = state
                .sessions
                .iter()
                .find(|session| session.connection == connection && session.name == given);
            let Some(session) = session else {
                drop(state);
                let gone = object! {
                    "id": id,
                    "error": object! {
                        "code": -32001, "message": "Session with given id not found.",
                    },
                };
                return sink(gone.to_string());
            };
            (sink, session.target.clone())
        };
        let (domain, name) = method.split_once('.').unwrap_or_default();
        let is_ours = matches!(domain, "Browser" | "Target" | "SystemInfo");
        if let Some(target) = &target
            && !is_ours
        {
            let mut state = lock(&self.state);
            let is_fetch = domain == "Fetch";
            let command = Command {
                id,
                session: given,
                method,
                params,
            };
            if is_fetch {
                state.pass_fetch(connection, target, command);
            } else if let Some(target) = state.target(target) {
                target.link.put(Note::Command(command));
            }
            return;
        }
        let answer = match domain {
            "Browser" => self.browser(name, &params, target.as_deref()),
            "Target" => self.target(name, &params, connection, &given, target.as_deref()),
            "Storage" => self.storage(name, &params),
            _ => unknown(&method),
        };
        sink(write_answer(id, answer, &given));
        if method == "Browser.close" {
            std::process::exit(0);
        }
    }

    /// Runs a command of the `Browser` domain.
    fn browser(&self, name: &str, params: &Json, target: Option<&str>) -> Answer {
        match name {
            "getVersion" => {
                let state = lock(&self.state);
                Ok(object! {
                    "protocolVersion": "1.3",
                    "product": format!("HeadlessChrome/{VERSION}"),
                    "revision": "@sensus",
                    "userAgent": state.groups[0].settings.user_agent.clone(),
                    "jsVersion": "15.1",
                })
            }
            "getWindowForTarget" => {
                let given = params.get("targetId").as_str().or(target);
                let state = lock(&self.state);
                let mut targets = state.targets.iter();
                match targets.position(|known| Some(known.name.as_str()) == given) {
                    Some(at) => Ok(object! { "windowId": at + 1, "bounds": bounds() }),
                    None => fail("No web contents for the given target id"),
                }
            }
            "getWindowBounds" => Ok(object! { "bounds": bounds() }),
            "setDownloadBehavior" => {
                let behavior = text(params, "behavior")?;
                let folder = params.get("downloadPath").as_str().map(PathBuf::from);
                let saving = Saving {
                    folder: folder.filter(|_| behavior.starts_with("allow")),
                    is_numbered: behavior == "allowAndName",
                    is_told: is_set(params, "eventsEnabled"),
                };
                let mut state = lock(&self.state);
                let at = state.group_at(params)?;
                state.groups[at].saving = saving;
                Ok(nothing())
            }
            "grantPermissions" | "setPermission" | "resetPermissions" => {
                self.grant(name, params, target)
            }
            "close" | "setWindowBounds" | "cancelDownload" | "setContentsSize" | "setDockTile" => {
                Ok(nothing())
            }
            _ => unknown(&format!("Browser.{name}")),
        }
    }

    /// Changes what pages may do.
    fn grant(&self, name: &str, params: &Json, target: Option<&str>) -> Answer {
        let origin = params.get("origin").as_str();
        let origin = origin.and_then(|origin| Url::parse(origin, None));
        let origin = origin.map(|origin| origin.origin());
        let state = lock(&self.state);
        let own = target.and_then(|name| state.target(name));
        let at = match own.filter(|_| params.get("browserContextId").is_null()) {
            Some(own) => {
                let mut groups = state.groups.iter();
                groups
                    .position(|group| group.name == own.group)
                    .unwrap_or(0)
            }
            None => state.group_at(params)?,
        };
        let group = &state.groups[at];
        let mut grants = lock(&group.shared.grants);
        match name {
            "grantPermissions" => {
                let mut names = Vec::new();
                for name in params.get("permissions").items() {
                    let name = name.as_str().unwrap_or("");
                    match grant_name(name) {
                        Some(known) => names.push(known.to_owned()),
                        None => return invalid(format!("Unknown permission type: {name}")),
                    }
                }
                grants.give(origin, names);
            }
            "setPermission" => {
                let name = params.get("permission").get("name").as_str().unwrap_or("");
                grants.set(origin, name, text(params, "setting")?);
            }
            _ => grants.clear(),
        }
        drop(grants);
        for target in state
            .targets
            .iter()
            .filter(|target| target.group == group.name)
        {
            target.link.put(Note::Granted);
        }
        Ok(nothing())
    }

    /// Runs a command of the `Target` domain.
    fn target(
        &self,
        name: &str,
        params: &Json,
        connection: u32,
        session: &str,
        own: Option<&str>,
    ) -> Answer {
        let is_this =
            |known: &&mut Session| known.connection == connection && known.name == session;
        match name {
            "setDiscoverTargets" => {
                let is_on = is_set(params, "discover");
                let mut state = lock(&self.state);
                if let Some(known) = state.sessions.iter_mut().find(is_this) {
                    known.discovers = is_on;
                }
                if is_on {
                    let known = state
                        .sessions
                        .iter()
                        .find(|known| known.connection == connection && known.name == session);
                    for target in &state.targets {
                        if let Some(known) = known {
                            let shown = state.describe(target);
                            let shown = object! { "targetInfo": shown };
                            state.send(known, "Target.targetCreated", shown);
                        }
                    }
                }
                Ok(nothing())
            }
            "setAutoAttach" => {
                let is_on = is_set(params, "autoAttach");
                let auto = Auto {
                    waits: is_set(params, "waitForDebuggerOnStart"),
                };
                let mut state = lock(&self.state);
                if let Some(known) = state.sessions.iter_mut().find(is_this) {
                    known.auto = is_on.then_some(auto);
                }
                if is_on {
                    let followed: Vec<String> = state
                        .sessions
                        .iter()
                        .filter(|known| known.connection == connection && known.parent == session)
                        .filter_map(|known| known.target.clone())
                        .collect();
                    let names: Vec<String> = state
                        .targets
                        .iter()
                        .filter(|target| target.parent.as_deref() == own)
                        .map(|target| target.name.clone())
                        .filter(|name| !followed.contains(name))
                        .collect();
                    for name in names {
                        state.attach(session, connection, &name, false);
                    }
                }
                Ok(nothing())
            }
            "createBrowserContext" => self.add_group(params),
            "disposeBrowserContext" => self.remove_group(text(params, "browserContextId")?),
            "getBrowserContexts" => {
                let state = lock(&self.state);
                let names = state.groups.iter().skip(1);
                let names = names.map(|group| Json::from(group.name.clone())).collect();
                Ok(object! { "browserContextIds": Json::Array(names) })
            }
            "getTargets" => Ok(object! { "targetInfos": Json::Array(self.list()) }),
            "getTargetInfo" => {
                let state = lock(&self.state);
                match params.get("targetId").as_str().or(own) {
                    Some(name) => match state.target(name) {
                        Some(target) => Ok(object! { "targetInfo": state.describe(target) }),
                        None => fail("No target with given id found"),
                    },
                    None => Ok(object! { "targetInfo": object! {
                        "targetId": self.id.clone(),
                        "type": "browser",
                        "title": "",
                        "url": "",
                        "attached": true,
                        "canAccessOpener": false,
                    } }),
                }
            }
            "createTarget" => {
                let group = params.get("browserContextId").as_str();
                let made = self.open(text(params, "url")?, group)?;
                Ok(object! { "targetId": made })
            }
            "attachToTarget" => {
                let name = text(params, "targetId")?;
                let mut state = lock(&self.state);
                if state.target(name).is_none() {
                    return invalid("No target with given id found");
                }
                let made = state.attach(session, connection, name, false);
                Ok(object! { "sessionId": made })
            }
            "attachToBrowserTarget" => {
                let made = random::uuid().replace('-', "").to_uppercase();
                let mut state = lock(&self.state);
                state.sessions.push(Session {
                    name: made.clone(),
                    connection,
                    parent: session.to_owned(),
                    target: None,
                    discovers: false,
                    auto: None,
                    holds: None,
                });
                Ok(object! { "sessionId": made })
            }
            "detachFromTarget" => {
                let given = params.get("sessionId").as_str().unwrap_or(session);
                lock(&self.state).detach(given);
                Ok(nothing())
            }
            "closeTarget" => {
                let state = lock(&self.state);
                match state.target(text(params, "targetId")?) {
                    Some(target) => {
                        target.link.put(Note::Close(target.place));
                        Ok(object! { "success": true })
                    }
                    None => fail("No target with given id found"),
                }
            }
            "activateTarget" | "setRemoteLocations" | "exposeDevToolsProtocol" => Ok(nothing()),
            _ => unknown(&format!("Target.{name}")),
        }
    }

    /// Runs a command of the `Storage` domain.
    fn storage(&self, name: &str, params: &Json) -> Answer {
        let state = lock(&self.state);
        let wanted = params.get("browserContextId").as_str();
        let mut groups = state.groups.iter();
        let group = match wanted {
            Some(wanted) => groups.find(|group| group.name == wanted),
            None => groups.next(),
        };
        let Some(group) = group else {
            return fail("Browser context not found");
        };
        crate::cookies::run(&group.jar, name, params)
            .unwrap_or_else(|| unknown(&format!("Storage.{name}")))
    }

    /// Adds a group of pages.
    fn add_group(&self, params: &Json) -> Answer {
        let mut state = lock(&self.state);
        let mut settings = state.groups[0].settings.clone();
        if let Some(server) = params.get("proxyServer").as_str() {
            let hosts = params.get("proxyBypassList").as_str().unwrap_or("");
            match net::Proxy::parse(server) {
                Some(mut proxy) => {
                    proxy.bypass = split_hosts(hosts);
                    settings.proxy = Some(Arc::new(proxy));
                }
                None => return invalid("Invalid proxy server"),
            }
        }
        let name = random::uuid().replace('-', "").to_uppercase();
        state.groups.push(Group {
            name: name.clone(),
            jar: Arc::default(),
            shared: Arc::default(),
            settings,
            saving: Saving::default(),
        });
        Ok(object! { "browserContextId": name })
    }

    /// Closes the pages of a group and forgets it.
    fn remove_group(&self, name: &str) -> Answer {
        let mut state = lock(&self.state);
        let Some(at) = state.groups.iter().position(|group| group.name == name) else {
            return fail(format!("Failed to find context with id {name}"));
        };
        if at == 0 {
            return fail("The default context cannot be disposed");
        }
        state.groups.remove(at).shared.close();
        let targets = state.targets.iter().filter(|target| target.group == name);
        let targets: Vec<String> = targets.map(|target| target.name.clone()).collect();
        for target in targets {
            if let Some(target) = state.target(&target) {
                target.link.put(Note::Quit);
            }
            state.remove(&target);
        }
        Ok(nothing())
    }

    /// Opens a page. Returns the name of its target.
    ///
    /// # Errors
    ///
    /// Fails when there is no such group or the address is not valid.
    pub fn open(&self, address: &str, group: Option<&str>) -> Result<String, message::Failure> {
        let address = if address.is_empty() {
            "about:blank"
        } else {
            address
        };
        let Some(url) = Url::parse(address, None) else {
            return fail("Failed to open a new tab");
        };
        let link = Arc::<Link>::default();
        let (engine, settings, jar, shared, group) = {
            let mut state = lock(&self.state);
            state.last += 1;
            let engine = state.last;
            let mut groups = state.groups.iter();
            let found = match group {
                Some(name) => groups.find(|known| known.name == name),
                None => groups.next(),
            };
            let Some(found) = found else {
                return fail("Failed to find browser context with id");
            };
            (
                engine,
                found.settings.clone(),
                Arc::clone(&found.jar),
                Arc::clone(&found.shared),
                found.name.clone(),
            )
        };
        let host: Arc<dyn Host> = self.this.upgrade().expect("the browser is there");
        let (sender, receiver) = channel();
        let (client, own) = (Arc::clone(&self.client), Arc::clone(&link));
        let start = (address != "about:blank").then_some(url);
        let work = move || {
            let page = Page::with(settings, client, jar, shared);
            let agent = Agent::new(page, engine, own, host, None);
            *agent.start.borrow_mut() = start;
            let place = agent.kept.frames.borrow()[0].place;
            let _ = sender.send(place);
            follow(&agent);
        };
        let thread = std::thread::Builder::new()
            .name(format!("page-{engine}"))
            .stack_size(STACK_SIZE);
        if thread.spawn(work).is_err() {
            return fail("There are too many pages");
        }
        let Ok(place) = receiver.recv() else {
            return fail("The page did not start");
        };
        let name = frame_name(engine, place);
        let mut state = lock(&self.state);
        state.targets.push(Target {
            kind: "page",
            parent: None,
            frame: None,
            name: name.clone(),
            engine,
            place,
            link: Arc::clone(&link),
            group,
            opener: None,
            url: "about:blank".to_owned(),
            title: "about:blank".to_owned(),
        });
        let made = state.target(&name).expect("just added");
        state.announce("Target.targetCreated", made);
        if !state.attach_all(&name) {
            link.put(Note::Release(place));
        }
        Ok(name)
    }
}

/// Returns the hosts of a list that skip the proxy.
pub fn split_hosts(text: &str) -> Vec<String> {
    let hosts = text.split([',', ';']).map(str::trim);
    hosts
        .filter(|host| !host.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Describes the size of a window.
fn bounds() -> Json {
    object! {
        "left": 0, "top": 0, "width": 1280, "height": 720, "windowState": "normal",
    }
}

/// Runs an agent that is told what its page does.
fn follow(agent: &Rc<Agent>) {
    let eyes = Rc::new(Eyes(Rc::downgrade(agent)));
    agent.web().watch(Some(eyes.clone()));
    *agent.loader().tap.borrow_mut() = Some(eyes);
    agent.run();
    agent.web().watch(None);
    *agent.loader().tap.borrow_mut() = None;
}

impl Host for Browser {
    fn spawned(&self, agent: &Agent, start: web::worker::Start) {
        let web = agent.web();
        let place = web.place_number(web.realm().global);
        let owner = agent.frame_id(place);
        let above = frame_name(agent.engine, agent.top_of(place));
        let link = Arc::<Link>::default();
        let mut state = lock(&self.state);
        state.last += 1;
        let engine = state.last;
        let Some(group) = state.target(&above).map(|above| above.group.clone()) else {
            return;
        };
        let is_service = start.is_service();
        let (is_apart, name) = (start.is_shared() || is_service, frame_name(engine, 0));
        state.targets.push(Target {
            kind: match (is_service, is_apart) {
                (true, _) => "service_worker",
                (_, true) => "shared_worker",
                _ => "worker",
            },
            parent: (!is_apart).then_some(above),
            frame: (!is_apart).then(|| owner.clone()),
            name: name.clone(),
            engine,
            place: 0,
            link: Arc::clone(&link),
            group,
            opener: None,
            url: start.url().to_string(),
            title: match is_service {
                true => format!("Service Worker {}", start.url()),
                false => start.name().to_owned(),
            },
        });
        state.share_all_holds(&name);
        let made = state.target(&name).expect("just added");
        state.announce("Target.targetCreated", made);
        if !state.attach_all(&name) {
            link.put(Note::Release(0));
        }
        drop(state);
        let host: Arc<dyn Host> = self.this.upgrade().expect("the browser is there");
        let twin = agent.loader().twin();
        let work = move || {
            let page = Page::worker(twin(), start);
            follow(&Agent::new(page, engine, link, host, Some(owner)));
        };
        let thread = std::thread::Builder::new()
            .name(format!("worker-{engine}"))
            .stack_size(STACK_SIZE);
        if thread.spawn(work).is_err() {
            lock(&self.state).remove(&name);
        }
    }

    fn opened(&self, engine: u32, place: u32, opener: Option<u32>, url: &str) -> bool {
        let mut state = lock(&self.state);
        let opener = opener.map(|opener| frame_name(engine, opener));
        let mut targets = state.targets.iter();
        let Some(from) = targets.find(|target| target.engine == engine) else {
            return false;
        };
        let name = frame_name(engine, place);
        let made = Target {
            kind: "page",
            parent: None,
            frame: None,
            name: name.clone(),
            engine,
            place,
            link: Arc::clone(&from.link),
            group: from.group.clone(),
            opener,
            url: url.to_owned(),
            title: url.to_owned(),
        };
        state.targets.push(made);
        let made = state.target(&name).expect("just added");
        state.announce("Target.targetCreated", made);
        state.attach_all(&name)
    }

    fn changed(&self, engine: u32, place: u32, title: &str, url: &str) {
        let mut state = lock(&self.state);
        let name = frame_name(engine, place);
        let Some(target) = state.targets.iter_mut().find(|target| target.name == name) else {
            return;
        };
        let title = if title.is_empty() { url } else { title };
        if target.title == title && target.url == url {
            return;
        }
        title.clone_into(&mut target.title);
        url.clone_into(&mut target.url);
        let changed = state.target(&name).expect("it was found");
        state.announce("Target.targetInfoChanged", changed);
    }

    fn downloaded(&self, engine: u32, place: u32, url: &str, name: &str, body: &[u8]) {
        let saving = {
            let state = lock(&self.state);
            let mut targets = state.targets.iter();
            let target = targets.find(|target| target.engine == engine);
            let group = target.map(|target| target.group.clone());
            let mut groups = state.groups.iter();
            let group = groups.find(|known| Some(&known.name) == group.as_ref());
            group.map(|group| group.saving.clone())
        };
        let Some(saving) = saving else { return };
        let guid = random::uuid();
        let tell = |method: &str, params: Json| {
            let state = lock(&self.state);
            for session in state
                .sessions
                .iter()
                .filter(|session| session.target.is_none())
            {
                state.send(session, method, params.clone());
            }
        };
        let progress = |state: &str, received: usize| {
            object! {
                "guid": guid.clone(),
                "totalBytes": body.len(),
                "receivedBytes": received,
                "state": state,
            }
        };
        if saving.is_told {
            let params = object! {
                "frameId": frame_name(engine, place),
                "guid": guid.clone(),
                "url": url,
                "suggestedFilename": name,
            };
            tell("Browser.downloadWillBegin", params);
            tell("Browser.downloadProgress", progress("inProgress", 0));
        }
        let path = saving.store(&guid, name, body);
        if saving.is_told {
            let params = match path {
                Some(path) => {
                    let mut params = progress("completed", body.len());
                    params.set("filePath", path.to_string_lossy().into_owned());
                    params
                }
                None => progress("canceled", 0),
            };
            tell("Browser.downloadProgress", params);
        }
    }

    fn closed(&self, engine: u32, place: u32) {
        lock(&self.state).remove(&frame_name(engine, place));
    }

    fn ended(&self, engine: u32) {
        let mut state = lock(&self.state);
        let gone = state
            .targets
            .iter()
            .filter(|target| target.engine == engine);
        let gone: Vec<String> = gone.map(|target| target.name.clone()).collect();
        for name in gone {
            state.remove(&name);
        }
    }
}
