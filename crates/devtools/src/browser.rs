//! The browser around pages: the `Browser` and `Target` domains, and who
//! follows which page.

use crate::agent::{Agent, Command, Host, Link, Note, SILENT, Shape};
use crate::apart::{Bank, Hatch, Nest, Process};
use crate::crew::Crew;
use crate::extensions::{Extension, Program};
use crate::frames::Eyes;
use crate::message::{
    self, Answer, Line, Sink, fail, frame_name, invalid, is_set, nothing, text, unknown,
    write_answer, write_event,
};
use crate::profile::Profile;
use ipc::Store;
use json::{Json, object};
use net::{Client, Jar};
use page::{Loader, Page, Settings};
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, Weak};
use url::Url;
use web::random;
use web::shared::{Shared, lock};

/// The version clients are told.
pub const VERSION: &str = "151.0.7922.108";

/// Pages that share cookies and storage.
struct Group {
    /// Its name.
    name: String,
    /// The cookies.
    jar: Arc<Store<Jar>>,
    /// What pages stored.
    shared: Arc<Shared>,
    /// How its pages are made.
    settings: Settings,
    /// What happens to what its pages store.
    saving: Saving,
    /// The responses its pages keep.
    cache: Arc<Mutex<page::cache::Cache>>,
    /// What knows which process has what they share, if they have such.
    bank: Option<Arc<Bank>>,
}

impl Group {
    /// Makes a group without pages, which run in processes of their own or not.
    fn new(settings: Settings, is_apart: bool) -> Group {
        let (bank, shared, jar) = match is_apart {
            true => {
                let (bank, shared, jar) = Bank::open();
                (Some(bank), shared, jar)
            }
            false => (None, Arc::default(), Arc::default()),
        };
        Group {
            name: random::uuid().replace('-', "").to_uppercase(),
            jar,
            shared,
            settings,
            saving: Saving::default(),
            cache: Arc::default(),
            bank,
        }
    }
}

/// Describes how far a download is.
fn progress(guid: &str, state: &str, received: usize, total: usize) -> Json {
    object! {
        "guid": guid,
        "totalBytes": total,
        "receivedBytes": received,
        "state": state,
    }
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
    /// The session that asked to be told.
    asker: String,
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

/// The names pages use for things that can be allowed.
const GRANTS: &[&str] = &[
    "accelerometer",
    "ambient-light-sensor",
    "background-fetch",
    "background-sync",
    "camera",
    "captured-surface-control",
    "clipboard-read",
    "clipboard-write",
    "display-capture",
    "fullscreen",
    "geolocation",
    "gyroscope",
    "hand-tracking",
    "idle-detection",
    "keyboard-lock",
    "local-fonts",
    "local-network",
    "local-network-access",
    "loopback-network",
    "magnetometer",
    "microphone",
    "midi",
    "nfc",
    "notifications",
    "payment-handler",
    "periodic-background-sync",
    "persistent-storage",
    "pointer-lock",
    "push",
    "screen-wake-lock",
    "speaker-selection",
    "storage-access",
    "system-wake-lock",
    "top-level-storage-access",
    "web-app-installation",
    "web-printing",
    "window-management",
    "xr-spatial-tracking",
];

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

/// A page, window or worker clients can follow.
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
    /// The target of the tab a page is in.
    tab: Option<String>,
    /// The number of the window a page or tab is in; 0 for others.
    window: u32,
    /// Whether it was told to be in front, and that its window is used.
    look: (bool, bool),
}

/// Which targets a session wants to hear of: kinds and whether they are left
/// out, the first entry that fits deciding. No kind stands for all.
type Filter = Vec<(Option<String>, bool)>;

/// Reads the filter a command gives. Without one the browser and tabs are left
/// out, as Chrome does.
fn read_filter(params: &Json) -> Filter {
    let given = params.get("filter");
    if given.is_null() {
        let left = |kind: &str| (Some(kind.to_owned()), true);
        return vec![left("browser"), left("tab"), (None, false)];
    }
    let entries = given.items().iter().map(|entry| {
        let kind = entry.get("type").as_str().map(str::to_owned);
        (kind, is_set(entry, "exclude"))
    });
    entries.collect()
}

/// Reports whether a filter lets a kind of target through.
fn admits(filter: &Filter, kind: &str) -> bool {
    let mut entries = filter.iter();
    let found = entries.find(|(known, _)| known.as_deref().is_none_or(|known| known == kind));
    found.is_some_and(|(_, is_left)| !is_left)
}

/// Which new targets a session follows.
#[derive(Clone)]
struct Auto {
    /// Whether they wait until it is ready.
    waits: bool,
    /// Which kinds.
    filter: Filter,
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
    /// Which targets it is told about, if it is.
    discovers: Option<Filter>,
    /// Which targets it follows on its own.
    auto: Option<Auto>,
    /// Which requests it holds, those of workers of its target too.
    holds: Option<Json>,
}

impl Session {
    /// Reports whether it is told about targets of a kind.
    fn hears_of(&self, kind: &str) -> bool {
        let mut filter = self.discovers.iter();
        filter.any(|filter| admits(filter, kind))
    }
}

/// A window of the browser, which holds tabs.
struct Frame {
    /// Its number.
    number: u32,
    /// Where it is while it is shown as usual.
    bounds: Shape,
    /// Where it is now.
    shown: Shape,
    /// The page in front.
    active: String,
}

/// A screen the browser pretends to have.
#[derive(Clone)]
struct Screen {
    /// Its name.
    id: u32,
    /// Where it is and how large.
    area: (f64, f64, f64, f64),
    /// The room taken at the top, left, bottom and right.
    insets: (f64, f64, f64, f64),
    /// How many bits a color has.
    depth: i64,
    /// How many dots a pixel has.
    ratio: f64,
    /// What it is called.
    label: String,
    /// Whether it is built into the device.
    is_internal: bool,
}

impl Screen {
    /// Describes it to a client. `is_primary` and `is_extended` say whether it
    /// is the first one and whether there are others.
    fn describe(&self, is_primary: bool, is_extended: bool) -> Json {
        let (left, top, width, height) = self.area;
        let (above, before, below, after) = self.insets;
        let kind = if width >= height {
            "landscapePrimary"
        } else {
            "portraitPrimary"
        };
        object! {
            "left": left,
            "top": top,
            "width": width,
            "height": height,
            "availLeft": left + before,
            "availTop": top + above,
            "availWidth": width - before - after,
            "availHeight": height - above - below,
            "devicePixelRatio": self.ratio,
            "colorDepth": self.depth,
            "orientation": object! { "angle": 0, "type": kind },
            "isExtended": is_extended,
            "isInternal": self.is_internal,
            "isPrimary": is_primary,
            "label": self.label.clone(),
            "id": self.id.to_string(),
        }
    }
}

/// A connection of a client.
struct Connection {
    /// Its number.
    number: u32,
    /// Where messages go.
    sink: Sink,
}

impl Connection {
    /// Returns what leads to the client.
    fn line(&self) -> Line {
        Line {
            number: self.number,
            send: Arc::clone(&self.sink),
        }
    }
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
    /// The windows.
    windows: Vec<Frame>,
    /// The extensions, which pages of the first group have.
    extensions: Vec<Extension>,
    /// The number of the window that is used.
    front: u32,
    /// The connections.
    connections: Vec<Connection>,
    /// The names of the targets whose windows crashed.
    crashed: Vec<String>,
    /// The names of the targets that are to be closed.
    closing: Vec<String>,
    /// The downloads under way, by their name and address.
    coming: Vec<(String, String)>,
    /// The addresses of downloads that were canceled while under way.
    canceled: Vec<String>,
    /// The number of the last page or connection.
    last: u32,
    /// The screens besides the first one.
    screens: Vec<Screen>,
    /// Whether frames of other sites stay parts of their pages.
    is_whole: bool,
    /// Whether it ended.
    is_over: bool,
    /// The names of pages with those of the targets of their developer tools.
    tools: Vec<(String, String)>,
    /// Whether every new page gets developer tools.
    opens_tools: bool,
    /// The web apps that are installed.
    apps: Vec<crate::pwa::App>,
    /// The name of the target that records a trace, if one does.
    tracer: Option<String>,
}

/// The browser.
pub struct Browser {
    /// Itself, for the threads of pages.
    this: Weak<Browser>,
    /// Tells it from others.
    pub id: String,
    /// The connections of all pages.
    client: Arc<Client>,
    /// The threads of pages and workers.
    crew: Crew,
    /// What changes.
    state: Mutex<State>,
    /// Where it keeps things between runs, if anywhere.
    profile: Mutex<Option<Profile>>,
    /// Whether pages run in processes of their own.
    is_apart: bool,
    /// The commands about devices, for processes that start later.
    devices: Mutex<Vec<(String, Json)>>,
    /// A process that waits for a page.
    spare: Mutex<Option<Arc<Process>>>,
    /// Starts processes.
    nest: Mutex<Nest>,
}

impl State {
    /// Returns the processes of all targets.
    fn processes(&self) -> Vec<&Arc<Process>> {
        let mut found: Vec<&Arc<Process>> = Vec::new();
        for process in self.targets.iter().filter_map(|own| own.link.process()) {
            if !found.iter().any(|known| Arc::ptr_eq(known, process)) {
                found.push(process);
            }
        }
        found
    }

    /// Notes which target records a trace, if a command starts or ends one.
    /// Reports whether it may: a browser records one at a time.
    fn may_trace(&mut self, target: &str, method: &str) -> bool {
        match method {
            "Tracing.start" => {
                let tracer = self.tracer.as_ref();
                if tracer.is_some_and(|known| known != target && self.target(known).is_some()) {
                    return false;
                }
                self.tracer = Some(target.to_owned());
            }
            "Tracing.end" => {
                self.tracer.take_if(|known| known == target);
            }
            _ => {}
        }
        true
    }

    /// Returns what happens to what the page of an engine stores.
    fn saving_of(&self, engine: u32) -> Option<Saving> {
        let mut targets = self.targets.iter();
        let group = &targets.find(|target| target.engine == engine)?.group;
        let mut groups = self.groups.iter();
        let group = groups.find(|known| known.name == *group)?;
        Some(group.saving.clone())
    }

    /// Sends an event to the sessions of the browser itself.
    fn tell_browser(&self, method: &str, params: &Json) {
        for session in self.sessions.iter().filter(|own| own.target.is_none()) {
            self.send(session, method, params.clone());
        }
    }

    /// Sends an event about a download to the sessions of the browser and to
    /// the one of a target that asked for such events.
    fn tell_download(&self, asker: &str, method: &str, params: &Json) {
        for session in self.sessions.iter() {
            if session.target.is_none() || session.name == asker {
                self.send(session, method, params.clone());
            }
        }
    }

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
        if let Some(opener) = &target.opener
            && !self.crashed.contains(opener)
        {
            shown.set("openerId", opener.clone());
            shown.set("openerFrameId", opener.clone());
        }
        shown
    }

    /// Returns the target with a name.
    fn target(&self, name: &str) -> Option<&Target> {
        self.targets.iter().find(|target| target.name == name)
    }

    /// Returns where a window is that nobody placed, for pages of a group.
    fn usual_shape(&self, group: &str) -> Shape {
        let mut groups = self.groups.iter();
        let found = groups.find(|known| known.name == group);
        let (width, height) = found.map_or((1280.0, 720.0), |group| group.settings.size);
        Shape {
            left: 0.0,
            top: 0.0,
            width,
            height,
            state: "normal",
        }
    }

    /// Tells pages whether they are in front.
    fn tell_looks(&mut self) {
        for target in self
            .targets
            .iter_mut()
            .filter(|target| target.kind == "page")
        {
            let mut windows = self.windows.iter();
            let is_shown = windows.any(|window| window.active == target.name);
            let look = (is_shown, is_shown && target.window == self.front);
            if target.look != look {
                target.look = look;
                target.link.put(Note::Shown {
                    place: target.place,
                    is_shown: look.0,
                    is_used: look.1,
                });
            }
        }
    }

    /// Returns the target of the page with a name or in the tab with one.
    fn page(&self, wanted: &str) -> Option<&Target> {
        let mut pages = self.targets.iter().filter(|target| target.kind == "page");
        pages.find(|page| page.name == wanted || page.tab.as_deref() == Some(wanted))
    }

    /// Tells those who are interested about a target.
    fn announce(&self, method: &str, target: &Target) {
        let interested = |session: &&Session| session.hears_of(target.kind);
        for session in self.sessions.iter().filter(interested) {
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
            discovers: None,
            auto: None,
            holds: None,
        });
        let found = self.target(target).expect("the target is there");
        let sink = self
            .connections
            .iter()
            .find(|known| known.number == connection);
        if let Some(to) = sink.filter(|_| found.kind != "tab") {
            found.link.put(Note::Attach {
                session: name.clone(),
                place: found.place,
                line: to.line(),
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
    /// to wait. `maker` is a page that is not above it and follows it all the same.
    fn attach_all(&mut self, target: &str, maker: Option<&str>) -> bool {
        let Some(found) = self.target(target) else {
            return false;
        };
        let (kind, parent, tab) = (found.kind, found.parent.clone(), found.tab.clone());
        let followers: Vec<(String, u32, bool)> = self
            .sessions
            .iter()
            .filter(|session| {
                session.target == parent
                    || (maker.is_some() && session.target.as_deref() == maker)
                    || (tab.is_some() && session.target == tab)
            })
            .filter_map(|session| {
                let auto = session.auto.as_ref()?;
                let is_wanted = admits(&auto.filter, kind);
                is_wanted.then(|| (session.name.clone(), session.connection, auto.waits))
            })
            .collect();
        let mut waits = false;
        for (name, connection, is_waiting) in followers {
            self.attach(&name, connection, target, is_waiting);
            waits |= is_waiting;
        }
        waits
    }

    /// Adds the target of a page and that of the tab around it, in a new window,
    /// in the one it names or in that of its group. Returns whether the page
    /// has to wait.
    fn add_page(&mut self, mut page: Target, window: Option<Shape>) -> bool {
        page.window = match window {
            Some(bounds) => {
                self.last += 1;
                self.windows.push(Frame {
                    number: self.last,
                    bounds,
                    shown: bounds,
                    active: page.name.clone(),
                });
                self.last
            }
            None if page.window != 0 => page.window,
            None => {
                let mut targets = self.targets.iter().rev();
                let near = targets.find(|known| known.window != 0 && known.group == page.group);
                near.map_or(0, |near| near.window)
            }
        };
        let name = page.name.clone();
        let tab = format!("T{name}");
        page.tab = Some(tab.clone());
        let around = Target {
            kind: "tab",
            parent: None,
            frame: None,
            name: tab.clone(),
            engine: page.engine,
            place: page.place,
            link: Arc::clone(&page.link),
            group: page.group.clone(),
            opener: None,
            url: match page.opener.is_some() && page.url != "about:blank" {
                true => String::new(),
                false => page.url.clone(),
            },
            title: page.title.clone(),
            tab: None,
            window: page.window,
            look: (true, true),
        };
        self.targets.push(around);
        self.targets.push(page);
        for made in [&tab, &name] {
            let made = self.target(made).expect("just added");
            self.announce("Target.targetCreated", made);
        }
        let waits = self.attach_all(&tab, None);
        self.attach_all(&name, None) || waits
    }

    /// Returns the pages of a window in the order they were opened.
    fn pages_in(&self, window: u32) -> impl Iterator<Item = &Target> {
        let targets = self.targets.iter();
        targets.filter(move |target| target.kind == "page" && target.window == window)
    }

    /// Puts a page in front of others and tells them all.
    fn activate(&mut self, name: &str) {
        let Some(found) = self.target(name) else {
            return;
        };
        let number = found.window;
        let front = match found.kind {
            "tab" => found.name.trim_start_matches('T').to_owned(),
            _ => found.name.clone(),
        };
        let mut windows = self.windows.iter_mut();
        let Some(window) = windows.find(|window| window.number == number) else {
            return;
        };
        window.active = front;
        self.front = number;
        self.tell_looks();
    }

    /// Returns the links of the workers of a target and of their workers.
    fn workers_of(&self, name: &str) -> Vec<(u32, Arc<Link>)> {
        let mut found = Vec::new();
        let is_own = |target: &&Target| target.parent.as_deref() == Some(name);
        for worker in self.targets.iter().filter(is_own) {
            if worker.kind != "iframe" {
                found.push((worker.place, Arc::clone(&worker.link)));
            }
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
                line: to.line(),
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
        if name.is_empty() {
            return;
        }
        let Some(found) = self.sessions.iter().find(|session| session.name == name) else {
            return;
        };
        let is_tab = found
            .target
            .as_deref()
            .and_then(|target| self.target(target))
            .is_some_and(|target| target.kind == "tab");
        if is_tab {
            let inner = self
                .sessions
                .iter()
                .filter(|session| session.parent == name);
            let inner: Vec<String> = inner.map(|session| session.name.clone()).collect();
            for session in inner {
                self.detach(&session);
            }
        }
        let Some(at) = self
            .sessions
            .iter()
            .position(|session| session.name == name)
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
            if let Some(target) = self.target(target).filter(|_| !is_tab) {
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

    /// Forgets a target, and the tab around it if it is a page.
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
        let Some(at) = self.targets.iter().position(|target| target.name == name) else {
            return;
        };
        let gone = self.targets.remove(at);
        self.closing.retain(|known| known != name);
        self.crashed.retain(|known| known != name);
        let pages = self.tools.iter().filter(|(page, _)| page == name);
        let pages: Vec<String> = pages.map(|(_, tool)| tool.clone()).collect();
        self.tools
            .retain(|(page, tool)| page != name && tool != name);
        for tool in pages {
            if let Some(tool) = self.target(&tool) {
                tool.link.put(Note::Quit);
            }
            self.remove(&tool);
        }
        for session in self.sessions.iter().filter(|own| own.hears_of(gone.kind)) {
            let params = object! { "targetId": name };
            self.send(session, "Target.targetDestroyed", params);
        }
        if let Some(tab) = &gone.tab {
            self.remove(tab);
        }
        if gone.kind == "page" {
            let next = self
                .pages_in(gone.window)
                .last()
                .map(|page| page.name.clone());
            let mut windows = self.windows.iter_mut();
            let window = windows.find(|window| window.number == gone.window);
            match (window, next) {
                (Some(window), Some(next)) if window.active == name => window.active = next,
                (_, None) => self.windows.retain(|window| window.number != gone.window),
                _ => {}
            }
            if self
                .windows
                .iter()
                .all(|window| window.number != self.front)
            {
                self.front = self.windows.last().map_or(0, |window| window.number);
            }
            self.tell_looks();
        }
    }
}

impl Browser {
    /// Makes a browser without pages, which goes on with what a profile kept.
    /// `is_apart` says whether pages get processes of their own, which can do
    /// little else.
    pub fn new(settings: Settings, profile: Option<Profile>, is_apart: bool) -> Arc<Browser> {
        let client = Arc::new(Client::new(settings.config.clone()));
        let group = Group::new(settings, is_apart);
        if let Some(profile) = &profile {
            profile.load(&mut group.jar.lock(), &group.shared);
        }
        let browser = Arc::new_cyclic(|this| Browser {
            this: Weak::clone(this),
            id: random::uuid(),
            client,
            crew: Crew::default(),
            state: Mutex::new(State {
                groups: vec![group],
                ..State::default()
            }),
            profile: Mutex::new(profile),
            is_apart,
            devices: Mutex::default(),
            spare: Mutex::default(),
            nest: Mutex::default(),
        });
        if is_apart {
            font::System::prepare();
            browser.prepare();
        }
        browser
    }

    /// Starts a process for the next page, if none waits.
    fn prepare(&self) {
        let settings = lock(&self.state).groups[0].settings.clone();
        let mut spare = lock(&self.spare);
        if spare.is_none() {
            let mut nest = lock(&self.nest);
            *spare = Process::start(&mut nest, Weak::clone(&self.this), &settings).ok();
        }
    }

    /// Returns a process for a page, and starts one for the next.
    fn process(&self, settings: &Settings) -> std::io::Result<Arc<Process>> {
        let waiting = lock(&self.spare).take().filter(|own| !own.is_gone());
        let process = match waiting {
            Some(process) => process,
            None => Process::start(&mut lock(&self.nest), Weak::clone(&self.this), settings)?,
        };
        for (name, params) in lock(&self.devices).iter() {
            process.emulate(name, params);
        }
        if let Some(browser) = self.this.upgrade() {
            let thread = std::thread::Builder::new().name("spare".to_owned());
            let _ = thread.spawn(move || browser.prepare());
        }
        Ok(process)
    }

    /// Reports whether a page or worker runs in a process.
    pub fn is_run_by(&self, engine: u32, process: &Process) -> bool {
        let state = lock(&self.state);
        let mut targets = state.targets.iter();
        targets.any(|target| target.engine == engine && target.link.is_in(process))
    }

    /// Takes care of the pages of a process that is gone. They stay as crashed
    /// ones; its workers do not.
    pub fn lost(&self, process: &Process) {
        let mut state = lock(&self.state);
        let own = state.targets.iter();
        let own = own.filter(|target| target.kind != "tab" && target.link.is_in(process));
        let own: Vec<(String, bool)> = own
            .map(|target| (target.name.clone(), target.kind == "page"))
            .collect();
        for (name, is_page) in own {
            if !is_page || state.closing.contains(&name) {
                state.remove(&name);
                continue;
            }
            let mut sessions = state.sessions.iter();
            let followers = sessions
                .by_ref()
                .filter(|session| session.target.as_ref() == Some(&name));
            for session in followers {
                state.send(session, "Inspector.targetCrashed", nothing());
            }
            if !state.crashed.contains(&name) {
                state.crashed.push(name);
            }
        }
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
            discovers: None,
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
                line: to.line(),
                is_shadow: false,
            });
        }
        true
    }

    /// Returns the number of the window on the desktop a page is in.
    pub fn window_of(&self, target: &str) -> u32 {
        let state = lock(&self.state);
        state.target(target).map_or(0, |target| target.window)
    }

    /// Has frames of other sites stay parts of their pages from now on instead
    /// of being targets of their own.
    pub fn keep_whole(&self) {
        lock(&self.state).is_whole = true;
    }

    /// Reports whether it ended.
    pub fn is_over(&self) -> bool {
        lock(&self.state).is_over
    }

    /// Keeps what outlives the browser, if there is a profile for it.
    fn keep(&self) {
        let Some(profile) = lock(&self.profile).take() else {
            return;
        };
        let (jar, shared) = {
            let state = lock(&self.state);
            let group = &state.groups[0];
            if let Some(bank) = &group.bank {
                bank.gather(&group.shared);
            }
            (Arc::clone(&group.jar), Arc::clone(&group.shared))
        };
        if let Err(error) = profile.save(&jar.lock(), &shared) {
            let _ = writeln!(
                std::io::stderr(),
                "sensus: cannot save the profile: {error}"
            );
        }
    }

    /// Ends all pages and keeps what outlives the browser.
    pub fn end(&self) {
        self.keep();
        lock(&self.spare).take();
        let mut state = lock(&self.state);
        for target in &state.targets {
            target.link.put(Note::Quit);
        }
        for group in &state.groups {
            group.shared.close();
        }
        state.targets.clear();
        state.is_over = true;
    }

    /// Returns what the browser calls itself.
    pub fn user_agent(&self) -> String {
        lock(&self.state).groups[0].settings.user_agent.clone()
    }

    /// Describes all targets.
    pub fn list(&self) -> Vec<Json> {
        let state = lock(&self.state);
        let targets = state.targets.iter();
        let targets =
            targets.filter(|target| target.kind != "tab" && !state.crashed.contains(&target.name));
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
            if state
                .target(target)
                .is_some_and(|found| found.kind == "tab")
            {
                let answer = state.run_on_tab(connection, &given, target, &method);
                drop(state);
                return sink(write_answer(id, answer, &given));
            }
            if !state.may_trace(target, &method) {
                drop(state);
                return sink(write_answer(id, fail(crate::tracing::TAKEN), &given));
            }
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
                if target.link.is_dead() {
                    let answer = write_answer(command.id, fail("Target crashed"), &command.session);
                    drop(state);
                    return sink(answer);
                }
                target.link.put(Note::Command(command));
            }
            return;
        }
        let answer = match domain {
            "Browser" => self.browser(name, &params, &given, target.as_deref()),
            "Target" => self.target(name, &params, connection, &given, target.as_deref()),
            "Storage" => self.storage(name, &params),
            "PWA" => self.apps(name, &params),
            "BluetoothEmulation" if web::devices::emulate(name, &params) => {
                lock(&self.devices).push((name.to_owned(), params.clone()));
                for process in lock(&self.state).processes() {
                    process.emulate(name, &params);
                }
                Ok(nothing())
            }
            "Extensions" => self.extensions(name, &params),
            "Emulation" => self.screens(name, &params),
            "Security" if name == "setIgnoreCertificateErrors" => {
                self.trust(is_set(&params, "ignore"));
                Ok(nothing())
            }
            _ => unknown(&method),
        };
        sink(write_answer(id, answer, &given));
        if method == "Browser.close" {
            self.keep();
            self.drop_targets();
            self.end();
            std::process::exit(0);
        }
    }

    /// Tells clients that every target is gone, as they should know before the
    /// browser ends.
    fn drop_targets(&self) {
        let mut state = lock(&self.state);
        while let Some(name) = state.targets.last().map(|target| target.name.clone()) {
            state.remove(&name);
        }
    }

    /// Runs a command about installed web apps.
    fn apps(&self, name: &str, params: &Json) -> Answer {
        let id = text(params, "manifestId")?;
        let missing = || fail(format!("Unknown web-app manifest id {id}"));
        if name == "install" {
            let page = params.get("installUrlOrBundleUrl").as_str().unwrap_or(id);
            let Some(app) = crate::pwa::install(&self.client, id, page) else {
                return fail(format!("Failed to install {id}"));
            };
            let mut state = lock(&self.state);
            state.apps.retain(|known| known.id != id);
            state.apps.push(app);
            return Ok(nothing());
        }
        let mut state = lock(&self.state);
        let Some(at) = state.apps.iter().position(|app| app.id == id) else {
            return missing();
        };
        match name {
            "uninstall" => {
                state.apps.remove(at);
                Ok(nothing())
            }
            "changeAppUserSettings" => {
                if let Some(mode) = params.get("displayMode").as_str() {
                    state.apps[at].is_standalone = mode == "standalone";
                }
                Ok(nothing())
            }
            "getOsAppState" => Ok(object! {
                "badgeCount": 0u32,
                "fileHandlers": Json::Array(Vec::new()),
            }),
            "launch" => {
                let app = &state.apps[at];
                let start = params.get("url").as_str().unwrap_or(&app.start).to_owned();
                let is_standalone = app.is_standalone;
                drop(state);
                let made = self.open(&start, None, false, false)?;
                if is_standalone && let Some(target) = lock(&self.state).target(&made) {
                    target.link.put(Note::Standalone);
                }
                Ok(object! { "targetId": format!("T{made}") })
            }
            _ => unknown(&format!("PWA.{name}")),
        }
    }

    /// Runs a command about the screens.
    fn screens(&self, name: &str, params: &Json) -> Answer {
        let mut state = lock(&self.state);
        match name {
            "getScreenInfos" => {
                let all = state.all_screens();
                let shown = all.iter().enumerate();
                let shown = shown.map(|(at, screen)| screen.describe(at == 0, all.len() > 1));
                Ok(object! { "screenInfos": Json::Array(shown.collect()) })
            }
            "addScreen" => {
                let read = |name: &str| params.get(name).as_f64().unwrap_or(0.0);
                let insets = params.get("workAreaInsets");
                let inset = |name: &str| insets.get(name).as_f64().unwrap_or(0.0);
                state.last += 1;
                let screen = Screen {
                    id: state.last,
                    area: (read("left"), read("top"), read("width"), read("height")),
                    insets: (inset("top"), inset("left"), inset("bottom"), inset("right")),
                    depth: params.get("colorDepth").as_i64().unwrap_or(24),
                    ratio: params.get("devicePixelRatio").as_f64().unwrap_or(1.0),
                    label: params.get("label").as_str().unwrap_or("").to_owned(),
                    is_internal: is_set(params, "isInternal"),
                };
                let shown = screen.describe(false, true);
                state.screens.push(screen);
                Ok(object! { "screenInfo": shown })
            }
            "removeScreen" => {
                let id = text(params, "screenId")?;
                let before = state.screens.len();
                state.screens.retain(|screen| screen.id.to_string() != id);
                match state.screens.len() < before {
                    true => Ok(nothing()),
                    false => fail("Screen not found"),
                }
            }
            _ => unknown(&format!("Emulation.{name}")),
        }
    }

    /// Lets all pages, present and new ones, accept any certificate or not.
    fn trust(&self, is_insecure: bool) {
        let mut state = lock(&self.state);
        for group in &mut state.groups {
            group.settings.insecure = is_insecure;
        }
        for target in &state.targets {
            target.link.put(Note::Trust(is_insecure));
        }
    }

    /// Runs a command of the `Browser` domain.
    fn browser(&self, name: &str, params: &Json, asker: &str, target: Option<&str>) -> Answer {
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
                let found = given.and_then(|name| state.target(name));
                let number = found.map(|found| found.window);
                let mut windows = state.windows.iter();
                match windows.find(|window| Some(window.number) == number) {
                    Some(window) => Ok(object! {
                        "windowId": window.number,
                        "bounds": show_bounds(&window.shown),
                    }),
                    None => fail("No web contents for the given target id"),
                }
            }
            "getWindowBounds" => {
                let number = message::number(params, "windowId")?;
                let state = lock(&self.state);
                let mut windows = state.windows.iter();
                match windows.find(|window| f64::from(window.number) == number) {
                    Some(window) => Ok(object! { "bounds": show_bounds(&window.shown) }),
                    None => fail("Browser window not found"),
                }
            }
            "setWindowBounds" | "setContentsSize" => {
                let number = message::number(params, "windowId")?;
                lock(&self.state).resize(name, number, params)
            }
            "setDownloadBehavior" => {
                let behavior = text(params, "behavior")?;
                let folder = params.get("downloadPath").as_str().map(PathBuf::from);
                let saving = Saving {
                    folder: folder.filter(|_| behavior.starts_with("allow")),
                    is_numbered: behavior == "allowAndName",
                    is_told: is_set(params, "eventsEnabled"),
                    asker: asker.to_owned(),
                };
                let mut state = lock(&self.state);
                let at = state.group_at(params)?;
                state.groups[at].saving = saving;
                Ok(nothing())
            }
            "grantPermissions" | "setPermission" | "resetPermissions" => {
                self.grant(name, params, target)
            }
            "cancelDownload" => {
                self.cancel_download(text(params, "guid")?);
                Ok(nothing())
            }
            "close" | "setDockTile" => Ok(nothing()),
            _ => unknown(&format!("Browser.{name}")),
        }
    }

    /// Gives up a download that is under way.
    fn cancel_download(&self, guid: &str) {
        let mut state = lock(&self.state);
        if let Some(at) = state.coming.iter().position(|(known, _)| known == guid) {
            let (guid, url) = state.coming.remove(at);
            state.canceled.push(url);
            let params = progress(&guid, "canceled", 0, 0);
            state.tell_browser("Browser.downloadProgress", &params);
        }
    }

    /// Changes what pages may do.
    fn grant(&self, name: &str, params: &Json, target: Option<&str>) -> Answer {
        let read = |name: &str| {
            let origin = Url::parse(params.get(name).as_str()?, None)?;
            Some(origin.origin())
        };
        let origin = match (read("origin"), read("embeddedOrigin")) {
            (Some(around), Some(own)) if around != own => Some(web::grants::inside(&around, &own)),
            (origin, _) => origin,
        };
        let (group, shared) = {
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
            (group.name.clone(), Arc::clone(&group.shared))
        };
        let mut grants = shared.grants.lock();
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
                let is_known = grant_name(name).is_some() || GRANTS.contains(&name);
                if !is_known {
                    return invalid(format!("Invalid PermissionDescriptor name: {name}"));
                }
                grants.set(origin, name, text(params, "setting")?);
            }
            _ => grants.clear(),
        }
        drop(grants);
        let state = lock(&self.state);
        for target in state.targets.iter().filter(|target| target.group == group) {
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
                let filter = is_set(params, "discover").then(|| read_filter(params));
                let mut state = lock(&self.state);
                if let Some(known) = state.sessions.iter_mut().find(is_this) {
                    known.discovers = filter;
                }
                let mut sessions = state.sessions.iter();
                let known =
                    sessions.find(|known| known.connection == connection && known.name == session);
                if let Some(known) = known {
                    if known.hears_of("browser") {
                        let shown = object! { "targetInfo": self.describe_browser() };
                        state.send(known, "Target.targetCreated", shown);
                    }
                    let alive = state.targets.iter();
                    let alive = alive.filter(|target| !state.crashed.contains(&target.name));
                    for target in alive.filter(|target| known.hears_of(target.kind)) {
                        let shown = object! { "targetInfo": state.describe(target) };
                        state.send(known, "Target.targetCreated", shown);
                    }
                }
                Ok(nothing())
            }
            "setAutoAttach" => {
                let auto = is_set(params, "autoAttach").then(|| Auto {
                    waits: is_set(params, "waitForDebuggerOnStart"),
                    filter: read_filter(params),
                });
                let mut state = lock(&self.state);
                if let Some(known) = state.sessions.iter_mut().find(is_this) {
                    known.auto = auto.clone();
                }
                if let Some(auto) = auto {
                    let followed: Vec<String> = state
                        .sessions
                        .iter()
                        .filter(|known| known.connection == connection && known.parent == session)
                        .filter_map(|known| known.target.clone())
                        .collect();
                    let is_below = |target: &&Target| {
                        target.parent.as_deref() == own
                            || (own.is_some() && target.tab.as_deref() == own)
                    };
                    let names: Vec<String> = state
                        .targets
                        .iter()
                        .filter(is_below)
                        .filter(|target| admits(&auto.filter, target.kind))
                        .filter(|target| !state.crashed.contains(&target.name))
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
            "getTargets" => {
                let filter = read_filter(params);
                let state = lock(&self.state);
                let targets = state.targets.iter().filter(|target| {
                    admits(&filter, target.kind) && !state.crashed.contains(&target.name)
                });
                let mut shown: Vec<Json> = targets.map(|target| state.describe(target)).collect();
                if admits(&filter, "browser") {
                    shown.push(self.describe_browser());
                }
                Ok(object! { "targetInfos": Json::Array(shown) })
            }
            "getTargetInfo" => {
                let state = lock(&self.state);
                match params.get("targetId").as_str().or(own) {
                    Some(name) if name != self.id => match state.target(name) {
                        Some(target) => {
                            let mut shown = state.describe(target);
                            if target.kind == "tab" {
                                shown.set("embedderData", state.place_in_strip(target));
                            }
                            Ok(object! { "targetInfo": shown })
                        }
                        None => fail("No target with given id found"),
                    },
                    _ => Ok(object! { "targetInfo": self.describe_browser() }),
                }
            }
            "createTarget" => {
                let made = self.create(params)?;
                Ok(object! { "targetId": made })
            }
            "attachToTarget" => {
                let name = text(params, "targetId")?;
                if name == self.id {
                    return Ok(self.attach_browser(connection, session));
                }
                let mut state = lock(&self.state);
                if state.target(name).is_none() {
                    return invalid("No target with given id found");
                }
                let made = state.attach(session, connection, name, false);
                Ok(object! { "sessionId": made })
            }
            "attachToBrowserTarget" => Ok(self.attach_browser(connection, session)),
            "detachFromTarget" => {
                let given = params.get("sessionId").as_str().unwrap_or(session);
                lock(&self.state).detach(given);
                Ok(nothing())
            }
            "closeTarget" => {
                let name = text(params, "targetId")?;
                if name == self.id {
                    return fail("Specified target doesn't support closing");
                }
                let mut state = lock(&self.state);
                let Some(target) = state.target(name) else {
                    return fail("No target with given id found");
                };
                let is_dead = target.link.is_dead();
                target.link.put(Note::Close(target.place));
                let name = target.name.trim_start_matches('T').to_owned();
                match is_dead {
                    true => state.remove(&name),
                    false => state.closing.push(name),
                }
                Ok(object! { "success": true })
            }
            "activateTarget" => {
                lock(&self.state).activate(text(params, "targetId")?);
                Ok(nothing())
            }
            "openDevTools" => {
                let tool = self.open_tools(text(params, "targetId")?)?;
                Ok(object! { "targetId": tool })
            }
            "getDevToolsTarget" => {
                let wanted = text(params, "targetId")?;
                let state = lock(&self.state);
                let Some(page) = state.page(wanted) else {
                    return fail("No target with given id found");
                };
                let mut tools = state.tools.iter();
                Ok(match tools.find(|(own, _)| *own == page.name) {
                    Some((_, tool)) => object! { "targetId": tool.clone() },
                    None => nothing(),
                })
            }
            "setRemoteLocations" | "exposeDevToolsProtocol" => Ok(nothing()),
            _ => unknown(&format!("Target.{name}")),
        }
    }

    /// Describes the target that stands for the browser itself.
    fn describe_browser(&self) -> Json {
        object! {
            "targetId": self.id.clone(),
            "type": "browser",
            "title": "",
            "url": "",
            "attached": true,
            "canAccessOpener": false,
        }
    }

    /// Gives a connection another session of the browser.
    fn attach_browser(&self, connection: u32, parent: &str) -> Json {
        let made = random::uuid().replace('-', "").to_uppercase();
        lock(&self.state).sessions.push(Session {
            name: made.clone(),
            connection,
            parent: parent.to_owned(),
            target: None,
            discovers: None,
            auto: None,
            holds: None,
        });
        object! { "sessionId": made }
    }

    /// Opens the page a command asks for, in the window and at the place it
    /// says. Returns the name of its target.
    ///
    /// # Errors
    ///
    /// Fails as [`Browser::open`] does.
    fn create(&self, params: &Json) -> Result<String, message::Failure> {
        let group = params.get("browserContextId").as_str();
        let read = |name: &str| params.get(name).as_f64();
        let mut bounds = {
            let state = lock(&self.state);
            state.usual_shape(&state.groups[state.group_at(params)?].name)
        };
        let size = read("width").zip(read("height"));
        bounds.left = read("left").unwrap_or(bounds.left);
        bounds.top = read("top").unwrap_or(bounds.top);
        (bounds.width, bounds.height) = size.unwrap_or((bounds.width, bounds.height));
        let state = params.get("windowState").as_str();
        let is_placed = size.is_some() || state.is_some_and(|state| state != "normal");
        let wants_window = is_placed || is_set(params, "newWindow");
        let how = Placement {
            window: wants_window.then_some(bounds),
            is_sized: size.is_some(),
            is_apart: wants_window,
            state: state.map(str::to_owned),
            is_behind: is_set(params, "background"),
            is_tool: false,
        };
        self.open_placed(text(params, "url")?, group, how)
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
        let Some(jar) = group.map(|group| Arc::clone(&group.jar)) else {
            return fail("Browser context not found");
        };
        drop(state);
        crate::cookies::run(&jar, name, params)
            .unwrap_or_else(|| unknown(&format!("Storage.{name}")))
    }

    /// Adds a group of pages.
    fn add_group(&self, params: &Json) -> Answer {
        let mut state = lock(&self.state);
        let mut settings = state.groups[0].settings.clone();
        if let Some(server) = params.get("proxyServer").as_str() {
            let hosts = params.get("proxyBypassList").as_str().unwrap_or("");
            settings.proxy = net::Proxy::parse_rules(server).map(|mut proxy| {
                proxy.bypass = split_hosts(hosts);
                Arc::new(proxy)
            });
        }
        let group = Group::new(settings, self.is_apart);
        let name = group.name.clone();
        state.groups.push(group);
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

    /// Opens a page, in a window of its own or behind others if that is wanted.
    /// Returns the name of its target.
    ///
    /// # Errors
    ///
    /// Fails when there is no such group or the address is not valid.
    pub fn open(
        &self,
        address: &str,
        group: Option<&str>,
        is_window: bool,
        is_behind: bool,
    ) -> Result<String, message::Failure> {
        let how = Placement {
            is_apart: is_window,
            is_behind,
            ..Placement::default()
        };
        self.open_placed(address, group, how)
    }

    /// Opens a page and puts it where it is wanted. Returns the name of its
    /// target.
    ///
    /// # Errors
    ///
    /// Fails as [`Browser::open`] does.
    fn open_placed(
        &self,
        address: &str,
        group: Option<&str>,
        how: Placement,
    ) -> Result<String, message::Failure> {
        let address = if address.is_empty() {
            "about:blank"
        } else {
            address
        };
        let Some(url) = Url::parse(address, None) else {
            return fail("Failed to open a new tab");
        };
        let (engine, settings, jar, shared, cache, bank, is_whole, group) = {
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
                Arc::clone(&found.cache),
                found.bank.clone(),
                state.is_whole,
                found.name.clone(),
            )
        };
        let start = (address != "about:blank").then_some(url);
        let (link, receiver) = if let Some(bank) = bank {
            let Ok(process) = self.process(&settings) else {
                return fail("There are too many pages");
            };
            let start = start.map(|url| url.to_string());
            let receiver = process.open(&settings, &bank, is_whole, engine, start);
            (Arc::new(Link::far(process, engine)), receiver)
        } else {
            let link = Arc::<Link>::default();
            let host: Arc<dyn Host> = self.this.upgrade().expect("the browser is there");
            let (sender, receiver) = channel();
            let (client, own) = (Arc::clone(&self.client), Arc::clone(&link));
            let work = move || {
                let page = Page::with(settings, client, jar, shared);
                let agent = Agent::new(page, engine, own, host, None, false);
                *agent.start.borrow_mut() = start;
                agent.loader().overrides.borrow_mut().cache = Some(cache);
                let place = agent.kept.frames.borrow()[0].place;
                let _ = sender.send(place);
                follow(&agent);
            };
            if self.crew.run(work).is_err() {
                return fail("There are too many pages");
            }
            (link, receiver)
        };
        let Ok(place) = receiver.recv() else {
            return fail("The page did not start");
        };
        let name = frame_name(engine, place);
        let mut state = lock(&self.state);
        let made = Target {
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
            tab: None,
            window: 0,
            look: (true, true),
        };
        if how.is_tool {
            state.targets.push(Target {
                kind: "other",
                url: address.to_owned(),
                title: "DevTools".to_owned(),
                ..made
            });
            let made = state.target(&name).expect("just added");
            state.announce("Target.targetCreated", made);
            if !state.attach_all(&name, None) {
                link.put(Note::Release(place));
            }
            return Ok(name);
        }
        let is_first = !state
            .targets
            .iter()
            .any(|known| known.window != 0 && known.group == made.group);
        let usual = state.usual_shape(&made.group);
        let window = how
            .window
            .or_else(|| (is_first || how.is_apart).then_some(usual));
        let waits = state.add_page(made, window);
        if let Some(shape) = how.window.filter(|_| how.is_sized) {
            link.put(Note::Resize {
                shape,
                content: Some((shape.width, shape.height)),
            });
        }
        let number = state.target(&name).expect("just added").window;
        if let Some(wanted) = &how.state {
            let params = object! { "bounds": object! { "windowState": wanted.clone() } };
            state.resize("setWindowBounds", f64::from(number), &params)?;
        }
        match how.is_behind {
            true => state.tell_looks(),
            false => state.activate(&name),
        }
        if !waits {
            link.put(Note::Release(place));
        }
        let opens_tools = state.opens_tools;
        drop(state);
        if opens_tools {
            self.open_tools(&name)?;
        }
        Ok(name)
    }
}

impl Browser {
    /// Returns the target of the developer tools of a page, which is made if
    /// there is none. It has an empty document: there is no interface.
    ///
    /// # Errors
    ///
    /// Fails when there is no such page.
    fn open_tools(&self, wanted: &str) -> Result<String, message::Failure> {
        let page = {
            let state = lock(&self.state);
            let Some(page) = state.page(wanted) else {
                return fail("No target with given id found");
            };
            let mut tools = state.tools.iter();
            if let Some((_, tool)) = tools.find(|(own, _)| *own == page.name) {
                return Ok(tool.clone());
            }
            page.name.clone()
        };
        let how = Placement {
            is_tool: true,
            ..Placement::default()
        };
        let tool = self.open_placed("devtools://devtools/bundled/devtools_app.html", None, how)?;
        lock(&self.state).tools.push((page, tool.clone()));
        Ok(tool)
    }

    /// Gives every page that is opened from now on developer tools.
    pub fn open_tools_for_tabs(&self) {
        lock(&self.state).opens_tools = true;
    }

    /// Runs a command of the domain `Extensions`.
    ///
    /// # Errors
    ///
    /// Fails when an extension cannot be read or is not there.
    fn extensions(&self, name: &str, params: &Json) -> Answer {
        if name == "triggerAction" {
            let id = text(params, "id")?;
            let wanted = text(params, "targetId")?;
            let popup = {
                let state = lock(&self.state);
                if state.page(wanted).is_none() {
                    return fail("No target with given id found");
                }
                match state.extensions.iter().find(|own| own.id == id) {
                    Some(own) => own.popup(),
                    None => return fail("No extension with the given id."),
                }
            };
            if let Some(popup) = popup {
                self.open(&popup.to_string(), None, false, false)?;
            }
            return Ok(nothing());
        }
        let answer = {
            let mut state = lock(&self.state);
            let answer = crate::extensions::run(&mut state.extensions, name, params)?;
            let id = match name {
                "loadUnpacked" => text(&answer, "id")?,
                "uninstall" => text(params, "id")?,
                _ => return Ok(answer),
            };
            let own = state.extensions.iter().find(|own| own.id == id);
            for process in state.processes() {
                process.package(id, own.map(|own| &own.path[..]));
            }
            answer
        };
        match name {
            "loadUnpacked" => {
                let id = text(&answer, "id")?;
                self.unload(id);
                self.start_background(id);
            }
            "uninstall" => self.unload(text(params, "id")?),
            _ => {}
        }
        Ok(answer)
    }

    /// Adds the extension in a folder, as the flag `--load-extension` does.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be read.
    pub fn load_extension(&self, folder: &str) -> Result<(), message::Failure> {
        self.extensions("loadUnpacked", &object! { "path": folder })?;
        Ok(())
    }

    /// Ends the pages and the worker of an extension.
    fn unload(&self, id: &str) {
        let own = format!("chrome-extension://{id}/");
        let mut state = lock(&self.state);
        let targets = state.targets.iter();
        let targets = targets.filter(|target| target.url.starts_with(&own) && target.kind != "tab");
        let targets: Vec<String> = targets.map(|target| target.name.clone()).collect();
        for target in targets {
            if let Some(target) = state.target(&target) {
                target.link.put(Note::Quit);
            }
            state.remove(&target);
        }
    }

    /// Starts the service worker of an extension that has one.
    fn start_background(&self, id: &str) {
        let mut state = lock(&self.state);
        let background = state.extensions.iter().find(|own| own.id == id);
        let Some((url, is_module, prelude)) = background.and_then(Extension::background) else {
            return;
        };
        state.last += 1;
        let engine = state.last;
        let group = &state.groups[0];
        let (settings, jar) = (group.settings.clone(), Arc::clone(&group.jar));
        let (shared, bank) = (Arc::clone(&group.shared), group.bank.clone());
        let group = group.name.clone();
        let name = frame_name(engine, 0);
        let process = match bank.is_some() {
            true => match self.process(&settings) {
                Ok(process) => Some(process),
                Err(_) => return,
            },
            false => None,
        };
        let link = Arc::new(match &process {
            Some(process) => Link::far(Arc::clone(process), engine),
            None => Link::default(),
        });
        if let Some((process, bank)) = process.zip(bank) {
            let what = (url.clone(), is_module, prelude.clone());
            process.hatch(&settings, &bank, engine, what);
        }
        state.targets.push(Target {
            kind: "service_worker",
            parent: None,
            frame: None,
            name: name.clone(),
            engine,
            place: 0,
            link: Arc::clone(&link),
            group,
            opener: None,
            url: url.to_string(),
            title: format!("Service Worker {url}"),
            tab: None,
            window: 0,
            look: (true, true),
        });
        let made = state.target(&name).expect("just added");
        state.announce("Target.targetCreated", made);
        if !state.attach_all(&name, None) {
            link.put(Note::Release(0));
        }
        drop(state);
        if link.process().is_some() {
            return;
        }
        let host: Arc<dyn Host> = self.this.upgrade().expect("the browser is there");
        let client = Arc::clone(&self.client);
        let start = web::worker::Start::extension(url, is_module, shared, prelude);
        let work = move || {
            let page = Page::worker(Loader::with(settings, client, jar), start);
            follow(&Agent::new(
                page,
                engine,
                link,
                host,
                Some(String::new()),
                false,
            ));
        };
        if self.crew.run(work).is_err() {
            lock(&self.state).remove(&name);
        }
    }
}

/// Where and how a new page is shown.
#[derive(Default)]
struct Placement {
    /// The window of its own it gets, if somebody placed it.
    window: Option<Shape>,
    /// Whether it gets a window of its own wherever that is.
    is_apart: bool,
    /// Whether the size of that window was chosen.
    is_sized: bool,
    /// How the window is shown, if a client said.
    state: Option<String>,
    /// Whether it opens behind the page in front.
    is_behind: bool,
    /// Whether it shows developer tools, which have no tab and no window.
    is_tool: bool,
}

/// Describes where a window is.
fn show_bounds(bounds: &Shape) -> Json {
    object! {
        "left": bounds.left,
        "top": bounds.top,
        "width": bounds.width,
        "height": bounds.height,
        "windowState": bounds.state,
    }
}

impl State {
    /// Returns all screens, the first one first.
    fn all_screens(&self) -> Vec<Screen> {
        let first = Screen {
            id: 1,
            area: (0.0, 0.0, 800.0, 600.0),
            insets: (0.0, 0.0, 0.0, 0.0),
            depth: 24,
            ratio: 1.0,
            label: String::new(),
            is_internal: false,
        };
        let mut all = vec![first];
        all.extend(self.screens.iter().cloned());
        all
    }

    /// Moves, sizes or changes how a window is shown, as `setWindowBounds` or
    /// `setContentsSize` say.
    fn resize(&mut self, command: &str, number: f64, params: &Json) -> Answer {
        let screens = self.all_screens();
        let mut windows = self.windows.iter_mut();
        let Some(window) = windows.find(|window| f64::from(window.number) == number) else {
            return fail("Browser window not found");
        };
        let mut content = None;
        if command == "setContentsSize" {
            if window.shown.state != "normal" {
                return fail("Restore window to normal state before setting content size");
            }
            let width = params.get("width").as_f64().unwrap_or(window.shown.width);
            let height = params.get("height").as_f64().unwrap_or(window.shown.height);
            (window.bounds.width, window.bounds.height) = (width, height);
            window.shown = window.bounds;
            content = Some((width, height));
        } else {
            let given = params.get("bounds");
            let state = match given.get("windowState").as_str().unwrap_or("normal") {
                "normal" => "normal",
                "minimized" => "minimized",
                "maximized" => "maximized",
                "fullscreen" => "fullscreen",
                _ => return invalid("Invalid window state"),
            };
            let mut sizes = ["left", "top", "width", "height"].iter();
            if state != "normal" && sizes.any(|name| !given.get(name).is_null()) {
                let why = "The 'minimized', 'maximized' and 'fullscreen' states cannot be \
                           combined with 'left', 'top', 'width' or 'height'";
                return invalid(why);
            }
            if state != "normal" && ![state, "normal"].contains(&window.shown.state) {
                let why = "To make a window minimized, maximized or fullscreen, restore it to \
                           normal state first.";
                return fail(why);
            }
            if state == "normal" {
                let was_sized = window.shown.state == "normal";
                let read = |name: &str| given.get(name).as_f64();
                let bounds = &mut window.bounds;
                bounds.left = read("left").unwrap_or(bounds.left);
                bounds.top = read("top").unwrap_or(bounds.top);
                bounds.width = read("width").unwrap_or(bounds.width);
                bounds.height = read("height").unwrap_or(bounds.height);
                window.shown = *bounds;
                let is_new = read("width").is_some() || read("height").is_some();
                if is_new || !was_sized {
                    content = Some((window.shown.width, window.shown.height));
                }
            } else {
                let (left, top) = (window.bounds.left, window.bounds.top);
                let holds = |screen: &&Screen| {
                    let (x, y, width, height) = screen.area;
                    (x..x + width).contains(&left) && (y..y + height).contains(&top)
                };
                let screen = screens.iter().find(holds).unwrap_or(&screens[0]);
                let (x, y, width, height) = screen.area;
                if state != "minimized" {
                    window.shown = Shape {
                        left: x,
                        top: y,
                        width,
                        height,
                        state,
                    };
                    content = Some((width, height));
                }
                window.shown.state = state;
            }
        }
        let (shape, number) = (window.shown, window.number);
        let mut told = Vec::new();
        for page in self.pages_in(number) {
            if !told.contains(&page.engine) {
                told.push(page.engine);
                page.link.put(Note::Resize { shape, content });
            }
        }
        Ok(nothing())
    }

    /// Describes where the tab of a target is among those of its window.
    fn place_in_strip(&self, tab: &Target) -> Json {
        let index = self
            .pages_in(tab.window)
            .position(|page| page.tab.as_deref() == Some(tab.name.as_str()));
        let mut windows = self.windows.iter();
        let window = windows.find(|window| window.number == tab.window);
        let is_active = window.is_some_and(|window| format!("T{}", window.active) == tab.name);
        object! {
            "tabStripIndex": index.unwrap_or(0),
            "tabActive": is_active,
            "tabPinned": false,
        }
    }

    /// Runs a command sent to a tab, which only has to let its page go on.
    fn run_on_tab(&self, connection: u32, session: &str, tab: &str, method: &str) -> Answer {
        if method != "Runtime.runIfWaitingForDebugger" {
            return unknown(method);
        }
        let mut sessions = self.sessions.iter();
        let own = sessions.find(|known| known.connection == connection && known.name == session);
        if own.is_some_and(|own| own.auto.is_none())
            && let Some(tab) = self.target(tab)
        {
            tab.link.put(Note::Release(tab.place));
        }
        Ok(nothing())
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

/// Runs an agent that is told what its page does.
pub fn follow(agent: &Rc<Agent>) {
    let eyes = Rc::new(Eyes(Rc::downgrade(agent)));
    agent.web().watch(Some(eyes.clone()));
    *agent.loader().tap.borrow_mut() = Some(eyes);
    agent.run();
    agent.web().watch(None);
    *agent.loader().tap.borrow_mut() = None;
}

impl Browser {
    /// Adds a worker that a page in a process starts there. Returns its number.
    pub fn hatched(&self, hatch: &Hatch, process: &Process) -> Option<u32> {
        let process = {
            let state = lock(&self.state);
            let mut processes = state.targets.iter().filter_map(|own| own.link.process());
            Arc::clone(processes.find(|own| std::ptr::eq(&raw const ***own, process))?)
        };
        self.add_worker(hatch, |engine| Arc::new(Link::far(process, engine)))
    }

    /// Adds the target of a worker. Returns its number, unless its page is gone.
    fn add_worker(&self, hatch: &Hatch, link: impl FnOnce(u32) -> Arc<Link>) -> Option<u32> {
        let above = frame_name(hatch.engine, hatch.place);
        let mut state = lock(&self.state);
        state.last += 1;
        let engine = state.last;
        let group = state.target(&above).map(|above| above.group.clone())?;
        let is_service = hatch.is_service;
        let maker = is_service.then(|| above.clone());
        let (is_apart, name) = (hatch.is_shared || is_service, frame_name(engine, 0));
        let link = link(engine);
        state.targets.push(Target {
            kind: match (is_service, is_apart) {
                (true, _) => "service_worker",
                (_, true) => "shared_worker",
                _ => "worker",
            },
            parent: (!is_apart).then_some(above),
            frame: (!is_apart).then(|| hatch.owner.clone()),
            name: name.clone(),
            engine,
            place: 0,
            link: Arc::clone(&link),
            group,
            opener: None,
            url: hatch.url.clone(),
            title: match is_service {
                true => format!("Service Worker {}", hatch.url),
                false => hatch.name.clone(),
            },
            tab: None,
            window: 0,
            look: (true, true),
        });
        state.share_all_holds(&name);
        let made = state.target(&name).expect("just added");
        state.announce("Target.targetCreated", made);
        if !state.attach_all(&name, maker.as_deref()) {
            link.put(Note::Release(0));
        }
        Some(engine)
    }
}

impl Host for Browser {
    fn spawned(&self, agent: &Agent, start: web::worker::Start) {
        let hatch = Hatch::new(agent, &start);
        let link = Arc::<Link>::default();
        let Some(engine) = self.add_worker(&hatch, |_| Arc::clone(&link)) else {
            return;
        };
        let host: Arc<dyn Host> = self.this.upgrade().expect("the browser is there");
        agent.adopt(&link, engine, hatch.is_shared || hatch.is_service);
        let twin = agent.loader().twin();
        let work = move || {
            let page = Page::worker(twin(), start);
            let is_apart = hatch.is_shared || hatch.is_service;
            let owner = Some(hatch.owner);
            follow(&Agent::new(page, engine, link, host, owner, is_apart));
        };
        if self.crew.run(work).is_err() {
            lock(&self.state).remove(&frame_name(engine, 0));
        }
    }

    fn opened(&self, engine: u32, place: u32, opener: Option<u32>, url: &str) -> bool {
        let mut state = lock(&self.state);
        let opener = opener.map(|opener| frame_name(engine, opener));
        let mut targets = state.targets.iter();
        let Some(from) = targets.find(|target| target.engine == engine) else {
            return false;
        };
        let url = if url.is_empty() { "about:blank" } else { url };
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
            tab: None,
            window: from.window,
            look: (true, true),
        };
        let waits = state.add_page(made, None);
        state.activate(&name);
        waits
    }

    fn changed(&self, engine: u32, place: u32, title: &str, url: &str) {
        let mut state = lock(&self.state);
        let name = frame_name(engine, place);
        let Some(target) = state.targets.iter_mut().find(|target| target.name == name) else {
            return;
        };
        let title = if title.is_empty() { url } else { title };
        let is_same = target.title == title && target.url == url;
        title.clone_into(&mut target.title);
        url.clone_into(&mut target.url);
        let tab = target.tab.clone();
        let around = tab
            .as_ref()
            .and_then(|tab| state.targets.iter_mut().find(|known| known.name == *tab));
        let is_shown = around.as_ref().is_none_or(|around| around.url == url);
        if is_same && is_shown {
            return;
        }
        if let Some(around) = around {
            title.clone_into(&mut around.title);
            url.clone_into(&mut around.url);
        }
        for name in [&name].into_iter().chain(tab.iter()) {
            if let Some(changed) = state.target(name) {
                state.announce("Target.targetInfoChanged", changed);
            }
        }
    }

    fn activated(&self, engine: u32, place: u32) {
        lock(&self.state).activate(&frame_name(engine, place));
    }

    fn programs(&self, engine: u32, address: &Url, is_top: bool) -> Vec<Program> {
        let state = lock(&self.state);
        let mut targets = state.targets.iter();
        let found = targets.find(|target| target.engine == engine);
        let is_first = found.is_some_and(|target| target.group == state.groups[0].name);
        let all = state.extensions.iter();
        all.filter(|own| is_first || own.is_incognito)
            .flat_map(|own| own.programs(address, is_top))
            .collect()
    }

    fn download_failed(&self, engine: u32, place: u32, url: &str, name: &str) {
        self.download_begins(engine, place, url, name);
        let mut state = lock(&self.state);
        if let Some(at) = state.coming.iter().position(|(_, from)| from == url) {
            let (guid, _) = state.coming.remove(at);
            let params = progress(&guid, "canceled", 0, 0);
            state.tell_browser("Browser.downloadProgress", &params);
        }
    }

    fn download_begins(&self, engine: u32, place: u32, url: &str, name: &str) {
        let mut state = lock(&self.state);
        let Some(saving) = state.saving_of(engine).filter(|saving| saving.is_told) else {
            return;
        };
        let guid = random::uuid();
        state.coming.push((guid.clone(), url.to_owned()));
        state.tell_download(
            &saving.asker,
            "Browser.downloadWillBegin",
            &object! {
                "frameId": frame_name(engine, place),
                "guid": guid.clone(),
                "url": url,
                "suggestedFilename": name,
            },
        );
        state.tell_download(
            &saving.asker,
            "Browser.downloadProgress",
            &progress(&guid, "inProgress", 0, 0),
        );
    }

    fn downloaded(&self, engine: u32, place: u32, url: &str, name: &str, body: &[u8]) {
        let (saving, guid) = {
            let mut state = lock(&self.state);
            let Some(saving) = state.saving_of(engine) else {
                return;
            };
            let announced = state.coming.iter().position(|(_, from)| from == url);
            let guid = announced.map(|at| state.coming.remove(at).0);
            if guid.is_none()
                && let Some(at) = state.canceled.iter().position(|from| from == url)
            {
                state.canceled.remove(at);
                return;
            }
            if guid.is_some() {
                (saving, guid)
            } else {
                let guid = random::uuid();
                if saving.is_told {
                    let params = object! {
                        "frameId": frame_name(engine, place),
                        "guid": guid.clone(),
                        "url": url,
                        "suggestedFilename": name,
                    };
                    state.tell_download(&saving.asker, "Browser.downloadWillBegin", &params);
                    let params = progress(&guid, "inProgress", 0, body.len());
                    state.tell_download(&saving.asker, "Browser.downloadProgress", &params);
                }
                (saving, Some(guid))
            }
        };
        let guid = guid.unwrap_or_default();
        let path = saving.store(&guid, name, body);
        if saving.is_told {
            let params = match path {
                Some(path) => {
                    let mut params = progress(&guid, "completed", body.len(), body.len());
                    params.set("filePath", path.to_string_lossy().into_owned());
                    params
                }
                None => progress(&guid, "canceled", 0, body.len()),
            };
            lock(&self.state).tell_download(&saving.asker, "Browser.downloadProgress", &params);
        }
    }

    fn splits_frames(&self) -> bool {
        !lock(&self.state).is_whole
    }

    fn isolated(&self, engine: u32, place: u32, parent: u32, around: u32, url: &str) -> bool {
        let mut state = lock(&self.state);
        let above = frame_name(engine, around);
        let Some(from) = state.target(&above) else {
            return false;
        };
        let name = frame_name(engine, place);
        let made = Target {
            kind: "iframe",
            frame: Some(frame_name(engine, parent)),
            parent: Some(above),
            name: name.clone(),
            engine,
            place,
            link: Arc::clone(&from.link),
            group: from.group.clone(),
            opener: None,
            url: url.to_owned(),
            title: url.to_owned(),
            tab: None,
            window: 0,
            look: (true, true),
        };
        state.targets.push(made);
        let made = state.target(&name).expect("just added");
        state.announce("Target.targetCreated", made);
        state.attach_all(&name, None)
    }

    fn joined(&self, engine: u32, place: u32) {
        lock(&self.state).remove(&frame_name(engine, place));
    }

    fn closed(&self, engine: u32, place: u32) {
        lock(&self.state).remove(&frame_name(engine, place));
    }

    fn crashed(&self, engine: u32, place: u32) {
        lock(&self.state).crashed.push(frame_name(engine, place));
    }

    fn dismissed(&self, engine: u32) {
        self.ended(engine);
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
