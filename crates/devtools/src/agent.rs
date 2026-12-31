//! The part of the protocol that runs next to a page: it takes commands of
//! clients between the tasks of the page and tells them what happens.

use crate::apart::Process;
use crate::extensions::Program;
use crate::message::{self, Answer, Line, fail, frame_name, invalid, loader_name, unknown};
use crate::remote::Handles;
use dom::NodeRef;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::Value;
use js::vm::Realm;
use json::{Json, object};
use page::{Loader, Page};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};
use web::Web;
use web::shared::{Waker, lock};

/// How long to wait for something that may never come.
const LONGEST: Duration = Duration::from_secs(3600);
/// How long a document may take to come before those who asked for it are told
/// that it does.
const SLOW: Duration = Duration::from_millis(200);
/// How long nothing is loaded before the network counts as idle.
const IDLE: Duration = Duration::from_millis(500);
/// How long a picture of a page waits for those its styles name.
const LOOKS_WAIT: Duration = Duration::from_secs(1);

/// A command of a client.
#[derive(Clone, Debug)]
pub struct Command {
    /// The number the client gave it.
    pub id: i64,
    /// The name of the session.
    pub session: String,
    /// What to do.
    pub method: String,
    /// More about it.
    pub params: Json,
}

/// The size, place and state of a window on the desktop.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shape {
    /// How far it is from the left.
    pub left: f64,
    /// How far it is from the top.
    pub top: f64,
    /// The width.
    pub width: f64,
    /// The height.
    pub height: f64,
    /// The word for its state.
    pub state: &'static str,
}

/// Something for a page to take care of.
pub enum Note {
    /// A client follows the window at a place.
    Attach {
        /// The name of the session.
        session: String,
        /// The place.
        place: u32,
        /// Where its messages go.
        line: Line,
        /// Whether it follows the page around a worker and only holds
        /// requests.
        is_shadow: bool,
    },
    /// A client does not follow it anymore.
    Detach(String),
    /// A client wants something.
    Command(Command),
    /// A window that waits can go on.
    Release(u32),
    /// A window is to be closed.
    Close(u32),
    /// What pages may do changed.
    Granted,
    /// Whether any certificate is accepted.
    Trust(bool),
    /// The page is shown in a window of an installed web app's own.
    Standalone,
    /// The time zone and language of the page that began a worker.
    Settle(String, String),
    /// The window of the page got another size or place, and its content
    /// another size if a client chose that.
    Resize {
        /// Where the window is and how it is shown.
        shape: Shape,
        /// The size of the content.
        content: Option<(f64, f64)>,
    },
    /// A page came to the front of its window or is not there anymore.
    Shown {
        /// The place of the page.
        place: u32,
        /// Whether it is in front.
        is_shown: bool,
        /// Whether its window is the one that is used.
        is_used: bool,
    },
    /// The page is to end.
    Quit,
}

ipc::pack_struct!(Command {
    id,
    session,
    method,
    params
});

/// The words for how a window is shown.
const SHOWN: [&str; 4] = ["normal", "minimized", "maximized", "fullscreen"];

impl ipc::Pack for Shape {
    fn pack(&self, out: &mut Vec<u8>) {
        let place = SHOWN.iter().position(|own| *own == self.state);
        let sides = (self.left, self.top, self.width, self.height);
        (sides, place.unwrap_or(0)).pack(out);
    }

    fn unpack(input: &mut ipc::Input) -> Option<Self> {
        let ((left, top, width, height), place) = ipc::Pack::unpack(input)?;
        Some(Shape {
            left,
            top,
            width,
            height,
            state: SHOWN.get::<usize>(place)?,
        })
    }
}

ipc::pack_enum!(Note {
    0 => Attach { session, place, line, is_shadow },
    1 => Detach(session),
    2 => Command(command),
    3 => Release(place),
    4 => Close(place),
    5 => Granted,
    6 => Trust(is_insecure),
    7 => Standalone,
    8 => Settle(zone, locale),
    9 => Resize { shape, content },
    10 => Shown { place, is_shown, is_used },
    11 => Quit,
});

/// The number of a command nobody waits for an answer to.
pub const SILENT: i64 = i64::MIN;
/// How long clients of a new window have to say something.
const PATIENCE: Duration = Duration::from_secs(2);

/// Leads from other threads to the one of a page.
#[derive(Default)]
pub struct Link {
    /// What the page did not see yet.
    notes: Mutex<VecDeque<Note>>,
    /// Told about new notes, for a page that waits for the user.
    news: Condvar,
    /// Ends the wait of the page for the network.
    waker: Mutex<Option<Waker>>,
    /// The process the page is in and its number, if it is not this one.
    far: Option<(Arc<Process>, u32)>,
}

impl Link {
    /// Leads to a page in another process.
    pub fn far(process: Arc<Process>, engine: u32) -> Link {
        Link {
            far: Some((process, engine)),
            ..Link::default()
        }
    }

    /// Reports whether it leads into a process.
    pub fn is_in(&self, process: &Process) -> bool {
        let mut far = self.far.iter();
        far.any(|(own, _)| std::ptr::eq(&raw const **own, process))
    }

    /// Reports whether the process it leads to is gone.
    pub fn is_dead(&self) -> bool {
        self.far.as_ref().is_some_and(|(own, _)| own.is_gone())
    }

    /// Returns the process it leads to.
    pub fn process(&self) -> Option<&Arc<Process>> {
        self.far.as_ref().map(|(own, _)| own)
    }

    /// Reports whether the page did not notice yet that it is to end.
    pub fn is_stuck(&self) -> bool {
        let notes = lock(&self.notes);
        let mut notes = notes.iter();
        notes.any(|note| matches!(note, Note::Close(_) | Note::Quit))
    }

    /// Leaves something for the page.
    pub fn put(&self, note: Note) {
        if let Some((process, engine)) = &self.far {
            return process.put(*engine, note);
        }
        lock(&self.notes).push_back(note);
        self.news.notify_all();
        if let Some(wake) = &*lock(&self.waker) {
            wake();
        }
    }

    /// Returns the next thing.
    fn take(&self) -> Option<Note> {
        lock(&self.notes).pop_front()
    }

    /// Waits some time for something that fits and returns it. The rest stays.
    fn wait_briefly(&self, time: Duration, fits: impl Fn(&Note) -> bool) -> Option<Note> {
        let end = Instant::now() + time;
        let mut notes = lock(&self.notes);
        loop {
            if let Some(at) = notes.iter().position(&fits) {
                return notes.remove(at);
            }
            let rest = end.checked_duration_since(Instant::now())?;
            let waited = self.news.wait_timeout(notes, rest);
            notes = waited.unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
    }

    /// Waits for something that fits and returns it. The rest stays.
    fn wait_for(&self, fits: impl Fn(&Note) -> bool) -> Note {
        let mut notes = lock(&self.notes);
        loop {
            if let Some(at) = notes.iter().position(&fits) {
                return notes.remove(at).expect("it was found");
            }
            notes = self
                .news
                .wait(notes)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// What a page tells the browser around it.
pub trait Host: Send + Sync {
    /// A window was opened by another one. Returns whether it has to wait until
    /// clients are ready.
    fn opened(&self, engine: u32, place: u32, opener: Option<u32>, url: &str) -> bool;
    /// A window shows something else.
    fn changed(&self, engine: u32, place: u32, title: &str, url: &str);
    /// A response a window is to store began to come.
    fn download_begins(&self, engine: u32, place: u32, url: &str, name: &str);
    /// What a window was to store could not be loaded.
    fn download_failed(&self, engine: u32, place: u32, url: &str, name: &str);
    /// A window got something to be stored under a name.
    fn downloaded(&self, engine: u32, place: u32, url: &str, name: &str, body: &[u8]);
    /// A page or worker starts a worker.
    fn spawned(&self, agent: &Agent, start: web::worker::Start);
    /// A frame is shown apart from the one around it from now on, as sites
    /// that are isolated are. `parent` is the place of the frame around it and
    /// `around` that of the frame clients follow which that is in. Returns
    /// whether it has to wait until clients are ready.
    fn isolated(&self, engine: u32, place: u32, parent: u32, around: u32, url: &str) -> bool;
    /// Reports whether frames of other sites than what is around them are
    /// targets of their own.
    fn splits_frames(&self) -> bool;
    /// A frame that was shown apart is not anymore, or is gone.
    fn joined(&self, engine: u32, place: u32);
    /// A window was closed.
    fn closed(&self, engine: u32, place: u32);
    /// Returns what extensions add to a document of a page.
    fn programs(&self, engine: u32, address: &url::Url, is_top: bool) -> Vec<Program>;
    /// A window crashed. It stays, but is not offered to new clients.
    fn crashed(&self, engine: u32, place: u32);
    /// The page ended.
    fn ended(&self, engine: u32);
    /// A worker ends because its window is gone. Clients are told at once,
    /// before they hear of what the window shows next.
    fn dismissed(&self, engine: u32);
    /// A client brought a window to the front.
    fn activated(&self, engine: u32, place: u32);
}

/// A worker that an agent began.
pub struct Offspring {
    /// Leads to it.
    link: Weak<Link>,
    /// Its number.
    engine: u32,
    /// The place of the window it ends with, or nothing for one that others use
    /// as well.
    place: Option<u32>,
}

/// A command that asked for a document and waits for it.
pub struct Visit {
    /// The number of the request.
    pub ticket: u32,
    /// The number of the command.
    pub command: i64,
    /// Who sent it.
    pub session: Rc<Session>,
    /// The place of the window.
    pub place: u32,
    /// When a server began to answer.
    pub since: Option<Instant>,
}

/// What a session wants to be told about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topic {
    /// Frames and their documents.
    Page,
    /// How far documents are.
    Lifecycle,
    /// Contexts, the console and errors.
    Runtime,
    /// Requests.
    Network,
    /// Messages of the browser.
    Log,
    /// Nodes.
    Dom,
    /// Questions about accounts of other sites.
    Accounts,
    /// Measurements.
    Performance,
    /// What the browser finds wrong.
    Audits,
    /// The tools documents offer to agents.
    WebMcp,
    /// The choices of devices pages wait for.
    DeviceAccess,
}

/// A client that follows a window.
pub struct Session {
    /// Its name.
    pub name: String,
    /// Tells it from others in this page.
    pub number: u32,
    /// The place of the window.
    pub place: u32,
    /// Where messages go.
    line: Line,
    /// What it is told about.
    topics: RefCell<HashSet<Topic>>,
    /// Functions of the client by name, with the world they are for.
    pub bindings: RefCell<Vec<(String, Option<String>)>>,
    /// Programs for new documents.
    pub scripts: RefCell<Vec<Rc<Preload>>>,
    /// Whether it takes care of elements that are dragged.
    pub intercepts_drags: Cell<bool>,
    /// Whether it takes care of controls that want files.
    pub intercepts_files: Cell<bool>,
    /// Whether it turns down controls that want files.
    pub cancels_files: Cell<bool>,
    /// Whether it is told about them in any case.
    pub follows_files: Cell<bool>,
    /// Whether what programs log comes with copies for WebDriver.
    pub copies: Cell<bool>,
    /// The stream of pictures it asked for.
    pub cast: RefCell<Option<crate::capture::Cast>>,
    /// Whether it follows the page around this worker.
    pub is_shadow: bool,
    /// The numbers of the nodes whose children it was sent.
    pub listed: RefCell<HashSet<u32>>,
    /// What its searches of the DOM found.
    pub searches: RefCell<Vec<Vec<u32>>>,
}

impl Session {
    /// Sends an event.
    pub fn send(&self, method: &str, params: Json) {
        (self.line.send)(message::write_event(method, params, &self.name));
    }

    /// Reports whether it wants to be told about something.
    pub fn wants(&self, topic: Topic) -> bool {
        self.topics.borrow().contains(&topic)
    }

    /// Begins or ends to tell it about something. Returns whether that is new.
    pub fn follow(&self, topic: Topic, is_on: bool) -> bool {
        match is_on {
            true => self.topics.borrow_mut().insert(topic),
            false => self.topics.borrow_mut().remove(&topic),
        }
    }
}

/// A program that runs in every new document before its own.
pub struct Preload {
    /// Its name.
    pub name: String,
    /// The source.
    pub source: String,
    /// The world it runs in, if not that of the page.
    pub world: Option<String>,
    /// The channels the function in the source gets, if it is one.
    pub channels: Option<Json>,
}

/// Where programs of clients run: a window or a world in it.
pub struct Context {
    /// The number.
    pub id: u32,
    /// The place of the window.
    pub place: u32,
    /// The global object of the window.
    pub window: Obj,
    /// The realm.
    pub realm: Gc<Realm>,
    /// The name of the world; none for that of the page.
    pub world: Option<String>,
}

/// What clients know about a frame.
pub struct Frame {
    /// The place.
    pub place: u32,
    /// The place around it.
    pub parent: Option<u32>,
    /// The global object.
    pub window: Obj,
    /// The number of the request its document came from.
    pub ticket: u32,
    /// How far the document is and when it got there.
    pub states: Vec<(&'static str, f64)>,
    /// How many requests are under way.
    pub loads: u32,
    /// When the last request ended.
    pub quiet_since: Instant,
    /// The type of the document.
    pub mime: String,
    /// Whether it shows nothing yet, not even an empty page.
    pub is_blank: bool,
    /// The site its document belongs to.
    pub site: String,
    /// Whether it is kept apart from that site by a sandbox.
    pub is_apart: bool,
    /// Whether clients follow it apart from the frame around it.
    pub is_remote: bool,
}

/// An answer that comes once a promise is settled.
pub struct Awaited {
    /// The promise.
    pub promise: Obj,
    /// The number of the context.
    pub context: u32,
    /// The session.
    pub session: Rc<Session>,
    /// The number of the command.
    pub id: i64,
    /// Whether the value is copied.
    pub by_value: bool,
    /// Whether the first members are shown.
    pub has_preview: bool,
    /// The group of the value.
    pub group: String,
    /// How it is copied for WebDriver.
    pub copied: Json,
}

/// Something a program wrote to the console.
pub struct Logged {
    /// The number of the context.
    pub context: u32,
    /// The place of the window.
    pub place: u32,
    /// How important it is.
    pub level: String,
    /// What was written.
    pub args: Vec<Value>,
    /// When, in milliseconds since 1970.
    pub time: f64,
    /// Where.
    pub spots: Vec<js::Spot>,
}

/// Values the heap keeps for clients.
#[derive(Default)]
pub struct Kept {
    /// The contexts.
    pub contexts: RefCell<Vec<Context>>,
    /// The frames.
    pub frames: RefCell<Vec<Frame>>,
    /// Promises somebody waits for.
    pub awaited: RefCell<Vec<Awaited>>,
    /// What programs wrote, for clients that come later.
    pub logs: RefCell<VecDeque<Logged>>,
    /// Nodes by number.
    pub nodes: RefCell<Vec<Option<NodeRef>>>,
    /// The numbers of nodes by address.
    pub numbers: RefCell<HashMap<usize, u32>>,
}

impl Kept {
    /// Marks everything.
    fn trace(&self, marker: &mut Marker) {
        for context in &*self.contexts.borrow() {
            context.window.trace(marker);
            context.realm.trace(marker);
        }
        for frame in &*self.frames.borrow() {
            frame.window.trace(marker);
        }
        for awaited in &*self.awaited.borrow() {
            awaited.promise.trace(marker);
        }
        for logged in &*self.logs.borrow() {
            logged.args.trace(marker);
        }
        for node in &*self.nodes.borrow() {
            node.trace(marker);
        }
    }
}

/// Runs next to a page.
pub struct Agent {
    /// The page.
    pub page: Page,
    /// The number of the page in the browser.
    pub engine: u32,
    /// Where other threads leave notes.
    link: Arc<Link>,
    /// The browser.
    pub host: Arc<dyn Host>,
    /// The clients.
    pub sessions: RefCell<Vec<Rc<Session>>>,
    /// The values clients hold on to.
    pub handles: Rc<Handles>,
    /// What the heap keeps.
    pub kept: Rc<Kept>,
    /// The number of the last context, session, script or error.
    last: Cell<u32>,
    /// Where the first window goes once clients are ready.
    pub start: RefCell<Option<url::Url>>,
    /// Commands for a worker whose script did not come yet.
    late: RefCell<Vec<Command>>,
    /// Pictures to take once what styles name is there, or some time passed.
    shots: RefCell<Vec<(Command, Instant)>>,
    /// Commands to go to an address, by the number of the request.
    pub visits: RefCell<Vec<Visit>>,
    /// What is known about requests.
    pub traffic: crate::traffic::Traffic,
    /// What clients have not read yet.
    pub streams: crate::print::Streams,
    /// What is followed for clients that ask what was used.
    pub coverage: crate::coverage::Coverage,
    /// The trace that records.
    pub tracing: crate::tracing::Tracing,
    /// What clients know about the tools of documents.
    pub tools: crate::webmcp::Tools,
    /// Whether a window got something to be stored just now.
    pub is_download: Cell<bool>,
    /// Whether a client goes to an address right now.
    pub is_going: Cell<bool>,
    /// What clients pretend.
    pub pretence: RefCell<crate::emulation::Pretence>,
    /// The files clients chose last, by the number of the control.
    pub chosen: RefCell<HashMap<u32, Vec<String>>>,
    /// Whether the page is to end.
    is_over: Cell<bool>,
    /// The name of the frame a worker was made in; none for pages.
    pub owner: Option<String>,
    /// Whether it is a worker several pages use.
    pub is_apart: bool,
    /// The workers it began.
    pub workers: RefCell<Vec<Offspring>>,
}

impl Agent {
    /// Makes an agent for a page, or for a worker if it has an owner. The flag
    /// tells whether several pages use that.
    pub fn new(
        page: Page,
        engine: u32,
        link: Arc<Link>,
        host: Arc<dyn Host>,
        owner: Option<String>,
        is_apart: bool,
    ) -> Rc<Agent> {
        let kept = Rc::new(Kept::default());
        let roots = Rc::clone(&kept);
        page.web.heap.add_root(move |marker| roots.trace(marker));
        *lock(&link.waker) = Some(web::Client::waker(&*page.loader));
        let agent = Rc::new(Agent {
            handles: Handles::new(&page.web),
            page,
            engine,
            link,
            host,
            sessions: RefCell::default(),
            kept,
            last: Cell::new(0),
            start: RefCell::default(),
            visits: RefCell::default(),
            late: RefCell::default(),
            shots: RefCell::default(),
            traffic: crate::traffic::Traffic::default(),
            streams: crate::print::Streams::default(),
            coverage: crate::coverage::Coverage::default(),
            tracing: crate::tracing::Tracing::default(),
            tools: crate::webmcp::Tools::default(),
            is_download: Cell::new(false),
            is_going: Cell::new(false),
            pretence: RefCell::default(),
            chosen: RefCell::default(),
            is_over: Cell::new(false),
            owner,
            is_apart,
            workers: RefCell::default(),
        });
        agent.web().is_controlled.set(true);
        let main = match agent.owner {
            Some(_) => Some(agent.web().realm().global),
            None => agent.web().main_window(),
        };
        if let Some(main) = main {
            agent.add_frame(main);
            agent.add_context(main, None);
        }
        agent
    }

    /// Takes the network away or gives it back.
    pub fn set_offline(&self, is_offline: bool) {
        let mut overrides = self.loader().overrides.borrow_mut();
        let was_offline = std::mem::replace(&mut overrides.is_offline, is_offline);
        drop(overrides);
        if was_offline != is_offline {
            self.web().tell_online(!is_offline);
        }
    }

    /// Changes the time zone and language programs see, also in the workers it
    /// began. Returns whether there is such a time zone, and changes nothing
    /// otherwise.
    pub fn relocate(&self, zone: String, locale: String) -> bool {
        let mut overrides = self.loader().overrides.borrow_mut();
        let old_zone = std::mem::replace(&mut overrides.zone, zone.clone());
        let old_locale = std::mem::replace(&mut overrides.locale, locale.clone());
        drop(overrides);
        if !self.page.settle() {
            let mut overrides = self.loader().overrides.borrow_mut();
            (overrides.zone, overrides.locale) = (old_zone, old_locale);
            return false;
        }
        self.workers.borrow_mut().retain(|worker| {
            let link = worker.link.upgrade();
            if let Some(link) = &link {
                link.put(Note::Settle(zone.clone(), locale.clone()));
            }
            link.is_some()
        });
        true
    }

    /// Notes a worker that the current window or worker began. `is_apart` says
    /// that others use it as well.
    pub fn adopt(&self, link: &Arc<Link>, engine: u32, is_apart: bool) {
        let web = self.web();
        let place = (!is_apart).then(|| web.place_number(web.realm().global));
        self.workers.borrow_mut().push(Offspring {
            link: Arc::downgrade(link),
            engine,
            place,
        });
    }

    /// Tells that the workers of a window that is gone end with it.
    pub fn dismiss(&self, place: u32) {
        self.workers.borrow_mut().retain(|worker| {
            let is_gone = worker.place == Some(place);
            if is_gone {
                self.host.dismissed(worker.engine);
            }
            !is_gone
        });
    }

    /// Returns the engine.
    pub fn web(&self) -> &Web {
        &self.page.web
    }

    /// Returns the network.
    pub fn loader(&self) -> &Loader {
        &self.page.loader
    }

    /// Returns a number that was not used before.
    pub fn next(&self) -> u32 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }

    /// Returns the name of the frame at a place.
    pub fn frame_id(&self, place: u32) -> String {
        if let Some(owner) = &self.owner {
            return owner.clone();
        }
        frame_name(self.engine, place)
    }

    /// Returns the name of what a request for a document loads.
    pub fn loader_id(&self, ticket: u32) -> String {
        loader_name(self.engine, ticket)
    }

    /// Returns the place of the outermost window around a frame.
    pub fn top_of(&self, place: u32) -> u32 {
        let frames = self.kept.frames.borrow();
        let mut at = place;
        while let Some(parent) = frames
            .iter()
            .find(|frame| frame.place == at)
            .and_then(|frame| frame.parent)
        {
            at = parent;
        }
        at
    }

    /// Returns the place of the nearest frame around a place, or the place
    /// itself, that clients follow on its own.
    pub fn root_of(&self, place: u32) -> u32 {
        let frames = self.kept.frames.borrow();
        let mut at = place;
        while let Some(parent) = frames
            .iter()
            .find(|frame| frame.place == at)
            .filter(|frame| !frame.is_remote)
            .and_then(|frame| frame.parent)
        {
            at = parent;
        }
        at
    }

    /// Looks at a frame.
    pub fn frame<R>(&self, place: u32, look: impl FnOnce(&mut Frame) -> R) -> Option<R> {
        let mut frames = self.kept.frames.borrow_mut();
        frames
            .iter_mut()
            .find(|frame| frame.place == place)
            .map(look)
    }

    /// Returns the window at a place.
    pub fn window_at(&self, place: u32) -> Option<Obj> {
        self.frame(place, |frame| frame.window)
    }

    /// Returns the sessions that follow the frame tree a place is in and want
    /// to be told about something.
    pub fn listeners(&self, place: u32, topic: Topic) -> Vec<Rc<Session>> {
        let sessions = self.sessions.borrow();
        if sessions.is_empty() {
            return Vec::new();
        }
        let root = self.root_of(place);
        let fits = |session: &&Rc<Session>| session.place == root && session.wants(topic);
        sessions.iter().filter(fits).cloned().collect()
    }

    /// Tells sessions about something, which is described only if there are
    /// any.
    pub fn emit(&self, place: u32, topic: Topic, method: &str, params: impl Fn() -> Json) {
        for session in self.listeners(place, topic) {
            session.send(method, params());
        }
    }

    /// Tells all sessions of the window around a place about something.
    pub fn emit_all(&self, place: u32, method: &str, params: impl Fn() -> Json) {
        let top = self.top_of(place);
        for session in &*self.sessions.borrow() {
            if session.place == top && !session.is_shadow {
                session.send(method, params());
            }
        }
    }

    /// Answers a command later than right away.
    pub fn answer(&self, session: &Session, id: i64, answer: Answer) {
        if id == SILENT {
            return;
        }
        (session.line.send)(message::write_answer(id, answer, &session.name));
    }

    /// Returns the session with a name.
    pub fn session(&self, name: &str) -> Option<Rc<Session>> {
        let sessions = self.sessions.borrow();
        sessions.iter().find(|known| known.name == name).cloned()
    }

    /// Reports whether a page waits for pictures its styles name.
    fn lacks_looks(&self, command: &Command) -> bool {
        let session = self.session(&command.session);
        let document = session.and_then(|session| self.document_of(&session).ok());
        document.is_some_and(|document| {
            let _ = self.web().view_of(document);
            web::document::info(document).is_some_and(|info| info.album.is_waiting())
        })
    }

    /// Takes the pictures of pages that waited long enough. Returns how long to
    /// wait until the next look, at most `wait`.
    fn settle_shots(self: &Rc<Self>, wait: Duration) -> Duration {
        let mut wait = wait;
        for (command, until) in self.shots.take() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.lacks_looks(&command) {
                self.command(&command);
            } else {
                wait = wait.min(left);
                self.shots.borrow_mut().push((command, until));
            }
        }
        wait
    }

    /// Runs the page and commands until it is to end.
    pub fn run(self: &Rc<Self>) {
        while !self.is_over.get() {
            while let Some(note) = self.link.take() {
                self.take(note);
                self.settle();
            }
            if self.is_over.get() {
                break;
            }
            if !self.late.borrow().is_empty() && !self.web().is_worker_loading() {
                for command in self.late.take() {
                    self.command(&command);
                }
            }
            let wait = self.settle_network();
            let wait = crate::capture::cast(self, wait);
            let wait = self.settle_tools(wait);
            let wait = self.settle_shots(wait);
            self.settle_prompts();
            if !self.page.step(wait) {
                if self.owner.is_some() {
                    self.web().rest();
                }
                self.loader().deliver(self.web(), wait);
            }
            self.settle();
        }
        match self.owner {
            Some(_) => self.web().end_worker(),
            None => self.web().stop_workers(None),
        }
        self.host.ended(self.engine);
    }

    /// Takes care of a note.
    fn take(self: &Rc<Self>, note: Note) {
        match note {
            Note::Attach {
                session,
                place,
                line,
                is_shadow,
            } => {
                let session = Rc::new(Session {
                    name: session,
                    number: self.next(),
                    place,
                    line,
                    topics: RefCell::default(),
                    bindings: RefCell::default(),
                    scripts: RefCell::default(),
                    intercepts_drags: Cell::new(false),
                    intercepts_files: Cell::new(false),
                    cancels_files: Cell::new(false),
                    follows_files: Cell::new(false),
                    copies: Cell::new(false),
                    cast: RefCell::default(),
                    is_shadow,
                    listed: RefCell::default(),
                    searches: RefCell::default(),
                });
                if self.owner.is_some() && !is_shadow && self.web().is_worker_ready() {
                    session.send("Inspector.workerScriptLoaded", message::nothing());
                }
                self.sessions.borrow_mut().push(session);
            }
            Note::Detach(name) => {
                if let Some(session) = self.session(&name) {
                    let number = session.number;
                    self.handles.release_all(|held| held.session == number);
                    self.let_go(&session);
                    self.sessions
                        .borrow_mut()
                        .retain(|known| known.name != name);
                    if self.owner.is_some() && !session.is_shadow {
                        self.release(session.place);
                    }
                }
            }
            Note::Command(command) => {
                let is_run = matches!(
                    command.method.as_str(),
                    "Runtime.evaluate" | "Runtime.callFunctionOn"
                );
                if is_run && self.owner.is_some() && self.web().is_worker_loading() {
                    self.late.borrow_mut().push(command);
                } else if command.method == "Page.captureScreenshot" && self.lacks_looks(&command) {
                    let until = Instant::now() + LOOKS_WAIT;
                    self.shots.borrow_mut().push((command, until));
                } else {
                    self.command(&command);
                }
            }
            Note::Release(place) => self.release(place),
            Note::Close(_) if self.owner.is_some() => self.web().stop_worker(),
            Note::Close(place) => {
                if let Some(window) = self.window_at(place) {
                    let outer = self.web().outer_of(window).as_object();
                    self.web().close_top(outer.expect("windows have one"));
                }
            }
            Note::Granted => self.web().grants_changed(),
            Note::Standalone => {
                let mut device = self.web().device.get();
                device.is_standalone = true;
                self.web().set_device(device);
            }
            Note::Resize { shape, content } => {
                let mut device = self.web().device.get();
                (device.left, device.top) = (shape.left, shape.top);
                device.outer = Some((shape.width, shape.height));
                device.is_hidden = shape.state == "minimized";
                let is_emulated = self.pretence.borrow().is_emulated;
                if let Some((width, height)) = content.filter(|_| !is_emulated) {
                    (device.width, device.height) = (width, height);
                    device.screen_width = device.screen_width.max(shape.width);
                    device.screen_height = device.screen_height.max(shape.height);
                    self.pretence.borrow_mut().size = content;
                }
                self.web().set_device(device);
            }
            Note::Shown {
                place,
                is_shown,
                is_used,
            } => {
                if let Some(window) = self.window_at(place) {
                    self.web().set_front(window, is_shown, is_used);
                }
            }
            Note::Trust(is_insecure) => {
                self.loader().overrides.borrow_mut().is_insecure = is_insecure;
            }
            Note::Settle(zone, locale) => {
                self.relocate(zone, locale);
            }
            Note::Quit => self.is_over.set(true),
        }
    }

    /// Lets a new window go on.
    pub fn release(&self, place: u32) {
        if self.owner.is_some() {
            return self.web().begin_worker();
        }
        let Some(window) = self.window_at(place) else {
            return;
        };
        if self.web().is_held(window) {
            self.web().release_window(window);
        } else if let Some(url) = self.start.borrow_mut().take() {
            self.page.navigate(url);
        } else if self.top_of(place) == place
            && self.frame(place, |f| f.is_blank) == Some(true)
            && !self.web().is_heading(window)
        {
            self.show_blank(window, true, true);
        }
    }

    /// Runs a command and answers it unless the answer comes later.
    fn command(self: &Rc<Self>, command: &Command) {
        let Some(session) = self.session(&command.session) else {
            return;
        };
        if let Some(answer) = self.dispatch(&session, command) {
            self.answer(&session, command.id, answer);
        }
    }

    /// Runs a command. Returns nothing if the answer comes later.
    fn dispatch(self: &Rc<Self>, session: &Rc<Session>, command: &Command) -> Option<Answer> {
        let (domain, name) = command.method.split_once('.').unwrap_or_default();
        self.flush_tools();
        match domain {
            "Sensus" => Some(crate::read::run(self, session, name, &command.params)),
            "Runtime" => crate::runtime::run(self, session, name, command),
            "Page" => crate::frames::run(self, session, name, command),
            "Network" => Some(crate::traffic::run(self, session, name, &command.params)),
            "Fetch" => crate::traffic::run_fetch(self, session, name, command),
            "DOM" => Some(crate::nodes::run(self, session, name, &command.params)),
            "Input" => Some(crate::hands::run(self, session, name, &command.params)),
            "Emulation" => {
                let answer = crate::emulation::run(self, session, name, &command.params);
                Some(answer)
            }
            "IO" => Some(crate::print::run(self, name, &command.params)),
            "Accessibility" => Some(crate::accessibility::run(
                self,
                session,
                name,
                &command.params,
            )),
            "Autofill" if name == "trigger" => Some(crate::nodes::autofill(self, &command.params)),
            "Autofill" if matches!(name, "enable" | "disable") => Some(Ok(message::nothing())),
            "DeviceAccess" => Some(crate::devices::run(self, session, name, &command.params)),
            "BluetoothEmulation" if web::devices::emulate(name, &command.params) => {
                Some(Ok(message::nothing()))
            }
            "HeapProfiler" if name == "takeHeapSnapshot" => Some(crate::heap::take(self, session)),
            "HeapProfiler" if name == "collectGarbage" => {
                self.forget_gone_nodes();
                self.web().heap.collect();
                Some(Ok(message::nothing()))
            }
            "WebMCP" => Some(crate::webmcp::run(self, session, name, &command.params)),
            "Performance" => Some(crate::measure::run(self, session, name)),
            "Audits" if matches!(name, "enable" | "disable") => {
                session.follow(Topic::Audits, name == "enable");
                Some(Ok(message::nothing()))
            }
            "Security" if name == "setIgnoreCertificateErrors" => {
                let is_insecure = message::is_set(&command.params, "ignore");
                self.loader().overrides.borrow_mut().is_insecure = is_insecure;
                Some(Ok(message::nothing()))
            }
            "CSS" => Some(crate::coverage::run_css(
                self,
                session,
                name,
                &command.params,
            )),
            "Debugger" => Some(crate::coverage::run_debugger(
                self,
                session,
                name,
                &command.params,
            )),
            "Profiler" => Some(crate::coverage::run_profiler(self, name)),
            "Tracing" => Some(crate::tracing::run(self, session, name, &command.params)),
            "Security" | "HeapProfiler" | "Inspector" | "ServiceWorker" | "Overlay"
                if matches!(name, "enable" | "disable") =>
            {
                Some(Ok(message::nothing()))
            }
            "WebAuthn" => Some(crate::passkeys::run(self, name, &command.params)),
            "FedCm" => {
                if matches!(name, "enable" | "disable") {
                    session.follow(Topic::Accounts, name == "enable");
                }
                Some(crate::passkeys::run_accounts(self, name, &command.params))
            }
            "Log" => Some(match name {
                "enable" | "disable" => {
                    session.follow(Topic::Log, name == "enable");
                    Ok(message::nothing())
                }
                "clear" | "startViolationsReport" | "stopViolationsReport" => {
                    Ok(message::nothing())
                }
                _ => unknown(&command.method),
            }),
            _ => Some(unknown(&command.method)),
        }
    }

    /// Runs commands about requests while the page waits for one.
    pub fn run_network(self: &Rc<Self>) {
        let is_about = |note: &Note| match note {
            Note::Command(command) => {
                command.method.starts_with("Fetch.") || command.method.starts_with("Network.")
            }
            _ => false,
        };
        while let Some(note) = self.link.wait_briefly(Duration::ZERO, is_about) {
            self.take(note);
        }
    }

    /// Takes care of clients of a new window as long as it waits for them.
    pub fn greet(self: &Rc<Self>, place: u32) {
        let is_held = || {
            self.window_at(place)
                .is_some_and(|window| self.web().is_held(window))
        };
        while is_held() {
            let note = self.link.wait_briefly(PATIENCE, |note| match note {
                Note::Attach { place: other, .. } | Note::Release(other) => *other == place,
                Note::Command(command) => self
                    .session(&command.session)
                    .is_some_and(|session| session.place == place),
                _ => false,
            });
            let Some(note) = note else { return };
            self.take(note);
        }
    }

    /// Takes care of clients of a frame that is now shown apart, until they
    /// let it go on.
    pub fn hold_apart(self: &Rc<Self>, place: u32) {
        let is_about = |note: &Note| match note {
            Note::Attach { place: other, .. } => *other == place,
            Note::Detach(_) => true,
            Note::Command(command) => self
                .session(&command.session)
                .is_some_and(|session| session.place == place),
            _ => false,
        };
        while let Some(note) = self.link.wait_briefly(PATIENCE, is_about) {
            if let Note::Command(command) = &note
                && command.method == "Runtime.runIfWaitingForDebugger"
            {
                if let Some(session) = self.session(&command.session) {
                    self.answer(&session, command.id, Ok(message::nothing()));
                }
                return;
            }
            self.take(note);
        }
    }

    /// Waits for a command to answer a question of the page.
    pub fn wait_for_command(&self, place: u32, method: &str) -> Option<Command> {
        let note = self.link.wait_for(|note| match note {
            Note::Command(command) => {
                command.method == method
                    && self
                        .session(&command.session)
                        .is_some_and(|session| session.place == place)
            }
            Note::Close(closed) => *closed == place,
            Note::Quit => true,
            _ => false,
        });
        match note {
            Note::Command(command) => Some(command),
            Note::Close(_) | Note::Quit => {
                self.link.put(note);
                None
            }
            _ => None,
        }
    }

    /// Answers commands whose promises are settled.
    fn settle(&self) {
        let is_over = match self.owner {
            Some(_) => self.web().is_over(),
            None => self.web().main_window().is_none(),
        };
        if is_over {
            self.is_over.set(true);
        }
        let is_done = |awaited: &Awaited| {
            let data = awaited.promise.data::<js::PromiseData>();
            data.is_none_or(|data| data.state() != js::PromiseState::Pending)
        };
        loop {
            let found = {
                let mut awaited = self.kept.awaited.borrow_mut();
                let at = awaited.iter().position(is_done);
                at.map(|at| awaited.remove(at))
            };
            let Some(found) = found else { return };
            crate::runtime::settled(self, &found);
        }
    }

    /// Notes which documents have a quiet network. Returns how long it takes
    /// until that can be for another one.
    fn settle_network(&self) -> Duration {
        let now = Instant::now();
        let mut wait = LONGEST;
        let mut quiet = Vec::new();
        for frame in &*self.kept.frames.borrow() {
            let has = |name: &str| frame.states.iter().any(|(known, _)| *known == name);
            if !has("load") || has("networkIdle") || frame.loads > 0 {
                continue;
            }
            let left = (frame.quiet_since + IDLE).saturating_duration_since(now);
            if left.is_zero() {
                quiet.push(frame.place);
            } else {
                wait = wait.min(left);
            }
        }
        let mut slow = Vec::new();
        for visit in &*self.visits.borrow() {
            let Some(since) = visit.since else { continue };
            let left = (since + SLOW).saturating_duration_since(now);
            if left.is_zero() {
                slow.push((visit.place, visit.ticket));
            } else {
                wait = wait.min(left);
            }
        }
        for (place, ticket) in slow {
            self.visited(place, ticket, None);
        }
        for place in quiet {
            self.reach(place, "networkAlmostIdle");
            self.reach(place, "networkIdle");
        }
        wait
    }

    /// Notes that a document got further.
    pub fn reach(&self, place: u32, state: &'static str) {
        let now = message::timestamp();
        if state == "load" {
            self.follow_sheets(place, true);
        }
        let ticket = self.frame(place, |frame| {
            frame.states.push((state, now));
            frame.ticket
        });
        let Some(ticket) = ticket else { return };
        self.emit(place, Topic::Lifecycle, "Page.lifecycleEvent", || {
            self.lifecycle(place, ticket, state, now)
        });
    }

    /// Describes how far a document is.
    pub fn lifecycle(&self, place: u32, ticket: u32, state: &str, time: f64) -> Json {
        object! {
            "frameId": self.frame_id(place),
            "loaderId": self.loader_id(ticket),
            "name": state,
            "timestamp": time,
        }
    }

    /// Returns the place a parameter names, or that of the session's window.
    ///
    /// # Errors
    ///
    /// Fails when there is no such frame.
    pub fn place_in(&self, session: &Session, params: &Json) -> Result<u32, message::Failure> {
        let Some(name) = params.get("frameId").as_str() else {
            return Ok(session.place);
        };
        let place = message::place_named(self.engine, name);
        match place.filter(|place| self.window_at(*place).is_some()) {
            Some(place) => Ok(place),
            None => invalid("No frame for given id found"),
        }
    }

    /// Returns the context with a number.
    ///
    /// # Errors
    ///
    /// Fails when it is gone.
    pub fn context(&self, id: u32) -> Result<(Obj, Gc<Realm>), message::Failure> {
        let contexts = self.kept.contexts.borrow();
        match contexts.iter().find(|context| context.id == id) {
            Some(context) => Ok((context.window, context.realm)),
            None => fail("Cannot find context with specified id"),
        }
    }

    /// Returns the number of the context of a window or of a world in it.
    pub fn context_of(&self, place: u32, world: Option<&str>) -> Option<u32> {
        let contexts = self.kept.contexts.borrow();
        let fits = |context: &&Context| context.place == place && context.world.as_deref() == world;
        contexts.iter().find(fits).map(|context| context.id)
    }

    /// Returns the number of the context whose programs run.
    pub fn running_context(&self) -> Option<u32> {
        let global = self.web().realm().global;
        let contexts = self.kept.contexts.borrow();
        let found = contexts
            .iter()
            .find(|context| context.realm.global == global);
        found.map(|context| context.id)
    }

    /// Shows a value of a context to a client.
    pub fn show(&self, session: &Session, context: u32, value: Value, has_preview: bool) -> Json {
        let look = crate::remote::Look {
            by_value: false,
            has_preview,
            group: "console",
            context,
            session: session.number,
            copied: None,
        };
        crate::remote::show(self.web(), &self.handles, value, look)
            .unwrap_or_else(|_| object! { "type": "undefined" })
    }
}
