//! Which service workers there are, whom they serve and what is to be done with
//! them. All threads of a browser context share it.

use crate::clone::Message;
use crate::fetching::{Piece, Request, Response};
use crate::shared::{Mailbox, Note, lock, show_service};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use url::Url;

/// How far a service worker is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    /// Its script was read.
    Parsed,
    /// It prepares itself.
    Installing,
    /// It waits until the one before is not used anymore.
    Installed,
    /// It takes over.
    Activating,
    /// It serves.
    Activated,
    /// It is not used anymore.
    Redundant,
}

impl State {
    /// All in order.
    const ALL: [State; 6] = [
        State::Parsed,
        State::Installing,
        State::Installed,
        State::Activating,
        State::Activated,
        State::Redundant,
    ];

    /// Returns the name.
    pub fn name(self) -> &'static str {
        match self {
            State::Parsed => "parsed",
            State::Installing => "installing",
            State::Installed => "installed",
            State::Activating => "activating",
            State::Activated => "activated",
            State::Redundant => "redundant",
        }
    }
}

/// A service worker as all threads see it.
pub struct Version {
    /// Its number.
    pub id: u32,
    /// The number of its registration.
    pub registration: u32,
    /// The address of its script.
    pub url: Url,
    /// Whether that is a module.
    pub is_module: bool,
    /// Its mailbox.
    pub mailbox: Arc<Mailbox>,
    /// How far it is.
    state: AtomicU8,
    /// Whether it wants to take over at once.
    pub skips: AtomicBool,
    /// Whether it listens to requests.
    pub handles_fetch: AtomicBool,
    /// How many events it has to handle.
    busy: AtomicU32,
    /// Its scripts by address.
    pub scripts: Mutex<HashMap<String, Response>>,
    /// Whether it serves in another process and was not started here yet.
    pub is_idle: AtomicBool,
}

impl Version {
    /// Makes the service worker of an extension, which no registration holds,
    /// with what others see of it.
    pub fn detached(url: Url, is_module: bool) -> (Arc<Version>, Shown) {
        let shown = Shown {
            id: 0,
            scope: url.clone(),
            via: "imports".to_owned(),
            stamp: 0,
            slots: [None, None, None],
        };
        let version = Version {
            id: 0,
            registration: 0,
            url,
            is_module,
            mailbox: Arc::default(),
            state: AtomicU8::new(State::Parsed as u8),
            skips: AtomicBool::new(false),
            handles_fetch: AtomicBool::new(false),
            busy: AtomicU32::new(0),
            scripts: Mutex::default(),
            is_idle: AtomicBool::new(false),
        };
        (Arc::new(version), shown)
    }

    /// Returns how far it is.
    pub fn state(&self) -> State {
        State::ALL[usize::from(self.state.load(Ordering::Acquire))]
    }

    /// Reports whether it has events to handle.
    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire) > 0
    }

    /// Gives it something to do. Returns that if it does nothing anymore.
    pub fn give(&self, news: News) -> Result<(), News> {
        self.busy.fetch_add(1, Ordering::AcqRel);
        self.mailbox.offer(Note::Service(news)).map_err(|note| {
            self.busy.fetch_sub(1, Ordering::AcqRel);
            match note {
                Note::Service(news) => news,
                _ => News::Install,
            }
        })
    }
}

/// Whom an engine tells the result of something: its mailbox and a number.
pub type Reply = (Arc<Mailbox>, u32);

/// A registration as it was at one time.
#[derive(Clone)]
pub struct Shown {
    /// Its number.
    pub id: u32,
    /// The start of the addresses it is for.
    pub scope: Url,
    /// When caches are used for its scripts.
    pub via: String,
    /// Tells older ones from newer ones.
    pub stamp: u64,
    /// The workers that install, wait and serve.
    pub slots: [Option<(Arc<Version>, State)>; 3],
}

/// A window or worker as a service worker sees it.
#[derive(Clone, Debug)]
pub struct Seen {
    /// Its number.
    pub number: u32,
    /// What programs know it by.
    pub id: String,
    /// Its address.
    pub url: Url,
    /// What it is.
    pub kind: &'static str,
    /// What kind of window it is.
    pub frame: &'static str,
    /// Whether the user is there.
    pub is_focused: bool,
    /// Tells which of them the user went to last.
    pub focused_at: u64,
    /// The origins of the windows around it.
    pub around: Vec<String>,
}

/// A request a service worker may answer.
pub struct Asked {
    /// Who asks.
    pub reply: Reply,
    /// The request.
    pub request: Request,
    /// What programs know the window or worker by that asks.
    pub client: String,
    /// What they will know the one by that it is for.
    pub resulting: String,
    /// The header of a request sent at the same time, if one is wanted.
    pub preload: Option<String>,
}

/// What a service worker answers.
pub enum Answer {
    /// The network is to be asked.
    Pass,
    /// This.
    Give(Box<Response>),
    /// Nothing, for a reason.
    Fail(String),
}

/// Who sent a message to a service worker.
pub enum Sender {
    /// A window or worker.
    Client(Seen),
    /// Another service worker.
    Version(Arc<Version>),
}

/// What engines are told about service workers.
pub enum News {
    /// The workers of a registration changed.
    Slots(Shown),
    /// A registration has a new worker.
    Found(u32),
    /// A worker got further.
    State(u32, State),
    /// A window or worker is served by another worker.
    Control(u32, Option<Arc<Version>>),
    /// The registration somebody asked for.
    Registered(u32, Shown),
    /// All registrations somebody asked for.
    Listed(u32, Vec<Shown>),
    /// Something was done, perhaps with success.
    Done(u32, Option<bool>),
    /// Something cannot be done: the name of the error and a message.
    Refused(u32, &'static str, String),
    /// A message for a window or worker.
    Message(u32, Message, Arc<Version>),
    /// A window is to go somewhere.
    Navigate(u32, Url, Reply),
    /// It went there, or not.
    Went(u32, Result<Option<Seen>, String>),
    /// The answer to a request.
    Answer(u32, Answer),
    /// A part of the body of an answer.
    Piece(u32, Piece),
    /// Prepare yourself.
    Install,
    /// Take over.
    Activate,
    /// Answer a request.
    Ask(Box<Asked>),
    /// Somebody gave up on a request.
    GiveUp(Reply),
    /// A message for the worker, with the origin it comes from.
    Say(Message, Sender, String),
}

/// A script for addresses with the same start.
pub struct Registration {
    /// Its number.
    pub id: u32,
    /// Whom it belongs to.
    pub key: String,
    /// The start of the addresses.
    pub scope: Url,
    /// When caches are used for its scripts.
    pub via: String,
    /// The workers that install, wait and serve.
    slots: [Option<Arc<Version>>; 3],
    /// Whether a request is sent while a worker starts, and its header.
    pub preload: (bool, String),
    /// Whether it was removed but is still used.
    is_gone: bool,
}

impl Registration {
    /// Returns the last worker.
    pub fn newest(&self) -> Option<&Arc<Version>> {
        self.slots.iter().flatten().next()
    }

    /// Returns its name among those of all processes.
    fn name(&self) -> String {
        format!("{} {}", self.key, self.scope)
    }

    /// Describes it for other processes if its worker serves.
    fn describe(&self) -> Option<Kept> {
        let active = self.active()?;
        let scripts = lock(&active.scripts);
        let scripts = scripts.iter();
        Some(Kept {
            key: self.key.clone(),
            scope: self.scope.to_string(),
            via: self.via.clone(),
            url: active.url.to_string(),
            is_module: active.is_module,
            handles_fetch: active.handles_fetch.load(Ordering::Acquire),
            preload: self.preload.clone(),
            scripts: scripts
                .map(|(url, own)| (url.clone(), own.clone()))
                .collect(),
        })
    }

    /// Returns the worker that serves.
    pub fn active(&self) -> Option<&Arc<Version>> {
        self.slots[2].as_ref()
    }
}

/// A registration whose worker serves, for other processes. Each runs a worker
/// of its own for what it shows.
pub struct Kept {
    /// Whom it belongs to.
    pub key: String,
    /// The start of the addresses.
    scope: String,
    /// When caches are used for its scripts.
    via: String,
    /// The address of the script.
    url: String,
    /// Whether that is a module.
    is_module: bool,
    /// Whether it listens to requests.
    handles_fetch: bool,
    /// Whether a request is sent while a worker starts, and its header.
    preload: (bool, String),
    /// The scripts by address.
    scripts: Vec<(String, Response)>,
}

ipc::pack_struct!(Kept {
    key,
    scope,
    via,
    url,
    is_module,
    handles_fetch,
    preload,
    scripts
});

/// A window or worker that can be served.
struct Visitor {
    /// What service workers see.
    seen: Seen,
    /// Whom it belongs to.
    key: String,
    /// The mailbox of its engine.
    mailbox: Arc<Mailbox>,
    /// The worker that serves it.
    controller: Option<Arc<Version>>,
}

/// What somebody wants of a registration.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// Make it, with a script, whether that is a module and when caches are
    /// used.
    Register(Url, bool, String),
    /// Look for a new script.
    Update,
    /// Remove it.
    Unregister,
}

/// Something to be done with a registration.
pub struct Job {
    /// Whom the registration belongs to.
    pub key: String,
    /// The start of the addresses.
    pub scope: Url,
    /// What is to be done.
    pub what: What,
    /// Who wants to know the result.
    pub replies: Vec<Reply>,
    /// Whether it began.
    is_running: bool,
}

impl Job {
    /// Makes a job.
    pub fn new(key: String, scope: Url, what: What, reply: Reply) -> Job {
        Job {
            key,
            scope,
            what,
            replies: vec![reply],
            is_running: false,
        }
    }
}

/// All service workers of a browser context.
#[derive(Default)]
pub struct Registry {
    /// The last number.
    last: u32,
    /// The last stamp.
    stamp: u64,
    /// The registrations.
    registrations: Vec<Registration>,
    /// Who can be served.
    visitors: Vec<Visitor>,
    /// What is to be done.
    jobs: Vec<Job>,
}

/// Leaves news for an engine.
pub fn tell(mailbox: &Mailbox, news: News) {
    mailbox.put(Note::Service(news));
}

impl Registry {
    /// Returns a new number.
    fn next(&mut self) -> u32 {
        self.last += 1;
        self.last
    }

    /// Tells all engines of an owner something.
    fn tell_all(&self, key: &str, news: impl Fn() -> News) {
        let mut told: Vec<&Arc<Mailbox>> = Vec::new();
        let own = self.registrations.iter().filter(|own| own.key == key);
        let versions = own.flat_map(|own| own.slots.iter().flatten().map(|own| &own.mailbox));
        let visitors = self.visitors.iter().filter(|own| own.key == key);
        for mailbox in visitors.map(|own| &own.mailbox).chain(versions) {
            if !told.iter().any(|known| Arc::ptr_eq(known, mailbox)) {
                told.push(mailbox);
                tell(mailbox, news());
            }
        }
    }

    /// Returns the registration with a number.
    pub fn registration(&self, id: u32) -> Option<&Registration> {
        self.registrations.iter().find(|own| own.id == id)
    }

    /// Returns the registration with a number, to be changed.
    pub fn registration_mut(&mut self, id: u32) -> Option<&mut Registration> {
        self.registrations.iter_mut().find(|own| own.id == id)
    }

    /// Returns the registration with a scope.
    fn with_scope(&self, key: &str, scope: &Url) -> Option<&Registration> {
        let mut all = self.registrations.iter();
        all.find(|own| !own.is_gone && own.key == key && own.scope == *scope)
    }

    /// Returns the registration for an address: that with the longest scope.
    pub fn find(&self, key: &str, url: &Url) -> Option<&Registration> {
        let address = url.without_fragment().to_string();
        let own = self.registrations.iter().filter(|own| {
            !own.is_gone && own.key == key && address.starts_with(&own.scope.to_string())
        });
        own.max_by_key(|own| own.scope.to_string().len())
    }

    /// Makes the registration another process showed, unless there is one.
    /// Its worker is started once there is something to do.
    pub fn adopt(&mut self, kept: Kept) -> Option<()> {
        let scope = Url::parse(&kept.scope, None)?;
        let url = Url::parse(&kept.url, None)?;
        if self.with_scope(&kept.key, &scope).is_some() {
            return None;
        }
        let id = self.next();
        let version = Arc::new(Version {
            id: self.next(),
            registration: id,
            url,
            is_module: kept.is_module,
            mailbox: Arc::default(),
            state: AtomicU8::new(State::Activated as u8),
            skips: AtomicBool::new(false),
            handles_fetch: AtomicBool::new(kept.handles_fetch),
            busy: AtomicU32::new(0),
            scripts: Mutex::new(kept.scripts.into_iter().collect()),
            is_idle: AtomicBool::new(true),
        });
        self.registrations.push(Registration {
            id,
            key: kept.key,
            scope,
            via: kept.via,
            slots: [None, None, Some(version)],
            preload: kept.preload,
            is_gone: false,
        });
        Some(())
    }

    /// Forgets a registration another process removed or changed once nobody
    /// uses it here.
    pub fn disown(&mut self, name: &str) {
        let mut all = self.registrations.iter_mut();
        let own = all.find(|own| !own.is_gone && own.name() == name);
        if let Some(own) = own {
            own.is_gone = true;
            let id = own.id;
            self.try_clear(id);
        }
    }

    /// Returns a registration as it is now.
    pub fn show(&mut self, id: u32) -> Option<Shown> {
        self.stamp += 1;
        let stamp = self.stamp;
        let own = self.registration(id)?;
        let slot = |own: &Option<Arc<Version>>| {
            let own = own.as_ref()?;
            Some((Arc::clone(own), own.state()))
        };
        Some(Shown {
            id,
            scope: own.scope.clone(),
            via: own.via.clone(),
            stamp,
            slots: [
                slot(&own.slots[0]),
                slot(&own.slots[1]),
                slot(&own.slots[2]),
            ],
        })
    }

    /// Returns all registrations of an owner.
    pub fn show_all(&mut self, key: &str) -> Vec<Shown> {
        let own = self.registrations.iter();
        let own = own.filter(|own| own.key == key && !own.is_gone);
        let all: Vec<u32> = own.map(|own| own.id).collect();
        all.into_iter().filter_map(|id| self.show(id)).collect()
    }

    /// Tells everybody that the workers of a registration changed.
    fn publish(&mut self, id: u32) {
        let shown = self.show(id);
        let key = self.registration(id).map(|own| own.key.clone());
        if let (Some(shown), Some(key)) = (shown, key) {
            self.tell_all(&key, || News::Slots(shown.clone()));
        }
    }

    /// Notes how far a worker is and tells everybody.
    fn advance(&mut self, version: &Arc<Version>, state: State) {
        version.state.store(state as u8, Ordering::Release);
        let key = self.registration(version.registration);
        if let Some(key) = key.map(|own| own.key.clone()) {
            self.tell_all(&key, || News::State(version.id, state));
        }
        if state == State::Redundant && !version.is_busy() {
            version.mailbox.stop();
        }
    }

    /// Adds a job. Returns whether it has to be begun.
    pub fn add_job(&mut self, mut job: Job) -> bool {
        let is_same = |known: &&mut Job| known.key == job.key && known.scope == job.scope;
        let last = self.jobs.iter_mut().rfind(is_same);
        match last {
            Some(last) if last.what == job.what && !last.replies.is_empty() => {
                last.replies.append(&mut job.replies);
                false
            }
            last => {
                let is_first = last.is_none();
                self.jobs.push(job);
                is_first
            }
        }
    }

    /// Tells those who wait for the running job of a scope the result.
    fn settle(&mut self, key: &str, scope: &Url, news: impl Fn(u32) -> News) {
        let mut jobs = self.jobs.iter_mut();
        let job = jobs.find(|job| job.key == key && job.scope == *scope);
        for (mailbox, ticket) in job.map(|job| job.replies.split_off(0)).unwrap_or_default() {
            tell(&mailbox, news(ticket));
        }
    }

    /// Forgets the running job of a scope.
    fn end_job(&mut self, key: &str, scope: &Url) {
        let mut jobs = self.jobs.iter();
        if let Some(at) = jobs.position(|job| job.key == key && job.scope == *scope) {
            self.jobs.remove(at);
        }
    }

    /// Does what can be done for a scope. Returns the worker that has to be
    /// started to go on.
    pub fn run_jobs(&mut self, key: &str, scope: &Url) -> Option<Arc<Version>> {
        loop {
            let mut jobs = self.jobs.iter_mut();
            let job = jobs.find(|job| job.key == key && job.scope == *scope)?;
            if job.is_running {
                return None;
            }
            job.is_running = true;
            let what = job.what.clone();
            let known = self.with_scope(key, scope);
            let newest = known.and_then(|own| own.newest()).map(Arc::clone);
            let known = known.map(|own| (own.id, own.via.clone()));
            let (id, url, is_module) = match (what, known, newest) {
                (What::Unregister, known, _) => {
                    let is_there = known.is_some();
                    self.settle(key, scope, |ticket| News::Done(ticket, Some(is_there)));
                    if let Some((id, _)) = known {
                        if let Some(own) = self.registration_mut(id) {
                            own.is_gone = true;
                            show_service(&own.name(), None);
                        }
                        self.try_clear(id);
                    }
                    self.end_job(key, scope);
                    continue;
                }
                (What::Update, Some((id, _)), Some(newest)) => {
                    (id, newest.url.clone(), newest.is_module)
                }
                (What::Update, ..) => {
                    let message = "Failed to update a ServiceWorker: it has no registration.";
                    self.settle(key, scope, |ticket| {
                        News::Refused(ticket, "TypeError", message.to_owned())
                    });
                    self.end_job(key, scope);
                    continue;
                }
                (What::Register(url, is_module, via), Some((id, old)), newest) => {
                    let is_same = newest.is_some_and(|newest| {
                        newest.url == url && newest.is_module == is_module && old == via
                    });
                    if is_same && let Some(shown) = self.show(id) {
                        self.settle(key, scope, |ticket| News::Registered(ticket, shown.clone()));
                        self.end_job(key, scope);
                        continue;
                    }
                    if let Some(own) = self.registration_mut(id) {
                        own.via = via;
                    }
                    (id, url, is_module)
                }
                (What::Register(url, is_module, via), None, _) => {
                    let id = self.next();
                    self.registrations.push(Registration {
                        id,
                        key: key.to_owned(),
                        scope: scope.clone(),
                        via,
                        slots: [None, None, None],
                        preload: (false, "true".to_owned()),
                        is_gone: false,
                    });
                    (id, url, is_module)
                }
            };
            return Some(Arc::new(Version {
                id: self.next(),
                registration: id,
                url,
                is_module,
                mailbox: Arc::default(),
                state: AtomicU8::new(State::Parsed as u8),
                skips: AtomicBool::new(false),
                handles_fetch: AtomicBool::new(false),
                busy: AtomicU32::new(0),
                scripts: Mutex::default(),
                is_idle: AtomicBool::new(false),
            }));
        }
    }

    /// Reports whether a worker was made to look for a new script.
    pub fn is_update(&self, version: &Version) -> bool {
        let Some((key, scope)) = self.owner(version) else {
            return false;
        };
        let mut jobs = self.jobs.iter();
        let job = jobs.find(|job| job.key == key && job.scope == scope);
        job.is_some_and(|job| job.what == What::Update)
    }

    /// Notes which windows of an engine the user is in.
    pub fn focus(&mut self, all: &[(u32, bool)]) {
        for own in &mut self.visitors {
            let Some((_, is_focused)) = all.iter().find(|(id, _)| *id == own.seen.number) else {
                continue;
            };
            if *is_focused && !own.seen.is_focused {
                self.stamp += 1;
                own.seen.focused_at = self.stamp;
            }
            own.seen.is_focused = *is_focused;
        }
    }

    /// Returns the owner and scope of the registration of a worker.
    pub fn owner(&self, version: &Version) -> Option<(String, Url)> {
        let own = self.registration(version.registration)?;
        Some((own.key.clone(), own.scope.clone()))
    }

    /// Ends the job of a worker whose script is not used, because it is broken
    /// or did not change.
    pub fn give_up(&mut self, version: &Version, why: Option<(&'static str, String)>) {
        let Some((key, scope)) = self.owner(version) else {
            return;
        };
        let id = version.registration;
        match (why, self.show(id)) {
            (None, Some(shown)) => {
                self.settle(&key, &scope, |ticket| {
                    News::Registered(ticket, shown.clone())
                });
            }
            (why, _) => {
                let (name, message) = why.unwrap_or(("TypeError", String::new()));
                self.settle(&key, &scope, |ticket| {
                    News::Refused(ticket, name, message.clone())
                });
            }
        }
        if self
            .registration(id)
            .is_some_and(|own| own.newest().is_none())
        {
            self.registrations.retain(|own| own.id != id);
        }
        version.mailbox.stop();
    }

    /// Lets a worker whose script ran prepare itself.
    pub fn install(&mut self, version: &Arc<Version>) {
        let Some((key, scope)) = self.owner(version) else {
            return;
        };
        let id = version.registration;
        if let Some(own) = self.registration_mut(id) {
            own.slots[0] = Some(Arc::clone(version));
        }
        version
            .state
            .store(State::Installing as u8, Ordering::Release);
        self.publish(id);
        if let Some(shown) = self.show(id) {
            self.settle(&key, &scope, |ticket| {
                News::Registered(ticket, shown.clone())
            });
        }
        self.tell_all(&key, || News::Found(id));
        let _ = version.give(News::Install);
    }

    /// Notes that a worker prepared itself, or failed to.
    pub fn installed(&mut self, version: &Arc<Version>, is_fine: bool) {
        let id = version.registration;
        let Some(own) = self.registration_mut(id) else {
            return;
        };
        own.slots[0] = None;
        let old = match is_fine {
            true => own.slots[1].replace(Arc::clone(version)),
            false => None,
        };
        let is_empty = own.newest().is_none();
        if let Some(old) = old {
            self.advance(&old, State::Redundant);
        }
        self.publish(id);
        let state = match is_fine {
            true => State::Installed,
            false => State::Redundant,
        };
        self.advance(version, state);
        if is_empty {
            self.registrations.retain(|own| own.id != id);
        }
    }

    /// Notes that the job a worker was made for is over.
    pub fn end_job_of(&mut self, key: &str, scope: &Url) {
        self.end_job(key, scope);
    }

    /// Notes that a worker took over.
    pub fn activated(&mut self, version: &Arc<Version>) {
        if version.state() == State::Activating {
            self.advance(version, State::Activated);
            if let Some(own) = self.registration(version.registration)
                && let Some(kept) = own.describe()
            {
                show_service(&own.name(), Some(&kept));
            }
        }
    }

    /// Notes that a worker handled an event.
    pub fn end_event(&mut self, version: &Arc<Version>) {
        version.busy.fetch_sub(1, Ordering::AcqRel);
        if version.state() == State::Redundant && !version.is_busy() {
            version.mailbox.stop();
        }
        self.try_activate(version.registration);
        self.try_clear(version.registration);
    }

    /// Reports whether a registration serves anybody.
    fn is_used(&self, id: u32) -> bool {
        let mut controllers = self
            .visitors
            .iter()
            .filter_map(|own| own.controller.as_ref());
        controllers.any(|own| own.registration == id)
    }

    /// Lets the waiting worker of a registration take over if that is
    /// possible.
    pub fn try_activate(&mut self, id: u32) {
        let is_used = self.is_used(id);
        let Some(own) = self.registration_mut(id) else {
            return;
        };
        let Some(waiting) = own.slots[1].clone() else {
            return;
        };
        let old = own.slots[2].clone();
        if let Some(old) = &old {
            let is_free = !is_used && !old.is_busy();
            let is_early = old.state() == State::Activating;
            if is_early || !(is_free || waiting.skips.load(Ordering::Acquire)) {
                return;
            }
        }
        own.slots[1] = None;
        own.slots[2] = Some(Arc::clone(&waiting));
        if let Some(old) = old {
            self.advance(&old, State::Redundant);
        }
        self.publish(id);
        self.advance(&waiting, State::Activating);
        for own in &mut self.visitors {
            if let Some(controller) = &mut own.controller
                && controller.registration == id
            {
                *controller = Arc::clone(&waiting);
                let news = News::Control(own.seen.number, Some(Arc::clone(&waiting)));
                tell(&own.mailbox, news);
            }
        }
        let _ = waiting.give(News::Activate);
    }

    /// Forgets a registration that was removed once nobody uses it.
    fn try_clear(&mut self, id: u32) {
        let is_used = self.is_used(id);
        let Some(own) = self.registration_mut(id) else {
            return;
        };
        let is_busy = own.slots.iter().flatten().any(|own| own.is_busy());
        if !own.is_gone || is_used || is_busy {
            return;
        }
        let all = std::mem::take(&mut own.slots);
        self.publish(id);
        for version in all.iter().flatten() {
            self.advance(version, State::Redundant);
            version.mailbox.stop();
        }
        self.registrations.retain(|own| own.id != id);
    }

    /// Notes a window or worker, served by the worker of a registration.
    /// Returns its number.
    pub fn enter(
        &mut self,
        mut seen: Seen,
        key: String,
        mailbox: Arc<Mailbox>,
        registration: Option<u32>,
    ) -> u32 {
        seen.number = self.next();
        let number = seen.number;
        let controller = registration.and_then(|id| self.registration(id)?.active().cloned());
        self.visitors.push(Visitor {
            seen,
            key,
            mailbox,
            controller,
        });
        number
    }

    /// Forgets a window or worker.
    pub fn leave(&mut self, number: u32) {
        let Some(at) = self
            .visitors
            .iter()
            .position(|own| own.seen.number == number)
        else {
            return;
        };
        let gone = self.visitors.remove(at);
        if let Some(controller) = gone.controller {
            self.try_activate(controller.registration);
            self.try_clear(controller.registration);
        }
    }

    /// Returns a window or worker.
    fn visitor(&self, number: u32) -> Option<&Visitor> {
        self.visitors.iter().find(|own| own.seen.number == number)
    }

    /// Returns what service workers see of a window or worker.
    pub fn seen(&self, number: u32) -> Option<&Seen> {
        self.visitor(number).map(|own| &own.seen)
    }

    /// Returns the worker that serves a window or worker.
    pub fn controller(&self, number: u32) -> Option<&Arc<Version>> {
        self.visitor(number)?.controller.as_ref()
    }

    /// Lets the worker of a registration serve a new worker.
    pub fn control(&mut self, number: u32, registration: Option<u32>) {
        let active = registration.and_then(|id| self.registration(id)?.active().cloned());
        let mut visitors = self.visitors.iter_mut();
        if let Some(own) = visitors.find(|own| own.seen.number == number) {
            own.controller = active;
        }
    }

    /// Lets a worker serve all that its registration is for.
    pub fn claim(&mut self, version: &Arc<Version>) {
        let id = version.registration;
        let Some(key) = self.registration(id).map(|own| own.key.clone()) else {
            return;
        };
        let mut left = Vec::new();
        let mut taken = Vec::new();
        for (at, own) in self.visitors.iter().enumerate() {
            let old = own.controller.as_ref().map(|old| old.registration);
            let is_its = own.key == key
                && old != Some(id)
                && self
                    .find(&key, &own.seen.url)
                    .is_some_and(|own| own.id == id);
            if is_its {
                taken.push(at);
                left.extend(old);
            }
        }
        for at in taken {
            let own = &mut self.visitors[at];
            own.controller = Some(Arc::clone(version));
            let news = News::Control(own.seen.number, own.controller.clone());
            tell(&own.mailbox, news);
        }
        for id in left {
            self.try_activate(id);
            self.try_clear(id);
        }
    }

    /// Returns the windows and workers of the origin of a worker: those it
    /// serves, or all.
    pub fn clients(&self, version: &Version, all: bool) -> Vec<Seen> {
        let Some(own) = self.registration(version.registration) else {
            return Vec::new();
        };
        let visitors = self.visitors.iter().filter(|visitor| {
            let controller = visitor.controller.as_ref();
            visitor.key == own.key && (all || controller.is_some_and(|own| own.id == version.id))
        });
        let mut found: Vec<Seen> = visitors.map(|own| own.seen.clone()).collect();
        found.sort_by_key(|own| std::cmp::Reverse(own.focused_at));
        found
    }

    /// Tells the engine of a window or worker something about it. Returns
    /// whether it is there.
    pub fn tell_visitor(&self, number: u32, news: News) -> bool {
        match self.visitor(number) {
            Some(own) => {
                tell(&own.mailbox, news);
                true
            }
            None => false,
        }
    }

    /// Reports whether a worker of an owner has something to do.
    pub fn is_working(&self, key: &str) -> bool {
        let mut own = self.registrations.iter().filter(|own| own.key == key);
        let is_working = |own: &Arc<Version>| !own.mailbox.is_resting();
        own.any(|own| own.slots.iter().flatten().any(is_working))
            || self.jobs.iter().any(|job| job.key == key)
    }

    /// Stops all workers.
    pub fn close(&mut self) {
        for version in self.registrations.iter().flat_map(|own| &own.slots) {
            if let Some(version) = version {
                version.mailbox.stop();
            }
        }
        self.registrations.clear();
        self.jobs.clear();
    }
}

/// Returns the registry behind a lock, whatever became of the threads that
/// used it.
pub fn open(registry: &Mutex<Registry>) -> std::sync::MutexGuard<'_, Registry> {
    lock(registry)
}
