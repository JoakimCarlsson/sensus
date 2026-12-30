//! What a page shares with its workers, which run in threads of their own.

use crate::clone::Message;
use crate::database::base::{Address, Names, Nudge};
use crate::database::key::Units;
use crate::fetching::Credentials;
use crate::files::Blob;
use crate::port::{self, End};
use crate::service::cache::Cabinet;
use crate::service::registry::Kept;
use crate::web::Web;
use crate::worker::{self, Failure};
use ipc::{Lender, Store, from_bytes, pack_enum, to_bytes};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

/// Interrupts the wait of a thread.
pub type Waker = Box<dyn Fn() + Send + Sync>;

/// Locks something. A thread that panicked leaves it as it is.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something for the engines of other processes.
enum Word {
    /// Something happened to a database.
    Nudge(Address, Nudge),
    /// A message for channels: the key and name of these, the message and the
    /// origin it comes from.
    Cast(String, String, Message, String),
}

pack_enum!(Word {
    0 => Nudge(address, nudge),
    1 => Cast(key, name, message, origin),
});

/// Where something for other processes goes.
pub enum Whither {
    /// To the process with a number.
    One(u32),
    /// To all others.
    All,
    /// To all others, also those that start later, in place of what had the same
    /// name.
    Board(String),
}

/// Takes bytes for other processes. Without any, what had the name is gone.
pub type Far = Box<dyn Fn(Whither, Option<Vec<u8>>) + Send + Sync>;

/// Mailboxes by their numbers, after the last of these.
type Mailboxes = (u32, dom::FastMap<u64, Weak<Mailbox>>);

/// The mailboxes other processes may know.
static MAILBOXES: Mutex<Option<Mailboxes>> = Mutex::new(None);
/// The number of this process among those that share something.
static OWN: AtomicU32 = AtomicU32::new(0);
/// Leads to the other ones.
static FAR: OnceLock<Far> = OnceLock::new();
/// The numbers of all, if there are others.
static LIVE: Mutex<Option<Vec<u32>>> = Mutex::new(None);

/// Notes that there are other processes: the number of this one and what leads
/// to them.
pub fn join(number: u32, far: Far) {
    OWN.store(number, Ordering::Release);
    let _ = FAR.set(far);
}

/// Notes which processes there are. Returns whether one is gone.
pub fn set_live(numbers: Vec<u32>) -> bool {
    let mut live = lock(&LIVE);
    let is_there = |known: &u32| numbers.contains(known);
    let is_less = live.as_ref().is_some_and(|live| !live.iter().all(is_there));
    *live = Some(numbers);
    is_less
}

/// Returns the number of the process an engine is in.
fn process_of(engine: u64) -> u32 {
    (engine >> 32) as u32
}

/// Reports whether the process of an engine is there.
pub fn is_live(engine: u64) -> bool {
    let live = lock(&LIVE);
    let own = process_of(engine);
    live.as_ref().is_none_or(|live| live.contains(&own))
}

/// Lets other processes know about the service worker of a registration, or that
/// it is gone.
pub fn show_service(name: &str, service: Option<&Kept>) {
    if let Some(far) = FAR.get() {
        far(Whither::Board(name.to_owned()), service.map(to_bytes));
    }
}

/// Returns the mailbox with a number if it is in this process.
pub fn find_mailbox(number: u64) -> Option<Arc<Mailbox>> {
    let all = lock(&MAILBOXES);
    all.as_ref()?.1.get(&number)?.upgrade()
}

/// Tells an engine of another process something about a database.
pub fn tell_far(address: &Address, nudge: Nudge) {
    let process = process_of(address.engine);
    if process != OWN.load(Ordering::Acquire)
        && let Some(far) = FAR.get()
    {
        let word = to_bytes(&Word::Nudge(*address, nudge));
        far(Whither::One(process), Some(word));
    }
}

/// Something another thread tells an engine.
pub enum Note {
    /// There is something for a port.
    Port(u32),
    /// A message for a channel, with the origin it comes from.
    Channel(u32, Arc<Message>, Arc<str>),
    /// Somebody wants to use a shared worker.
    Connect(End),
    /// The script of a worker cannot run.
    Failed(u32),
    /// The script of a worker came, and how.
    Asked(u32, Box<crate::resource::Record>),
    /// The program of a worker did not handle an error.
    Thrown(u32, Failure),
    /// A worker ended.
    Ended(u32),
    /// Something happened to a database.
    Database(u32, crate::database::base::Nudge),
    /// Something happened to a service worker.
    Service(crate::service::registry::News),
    /// Something happened to sound.
    Sound(crate::audio::Note),
    /// Something happened to what a media element plays.
    Media(crate::media::Note),
    /// Something happened to what a decoder of a program does.
    Codec(Box<crate::codecs::Note>),
}

/// Where other threads leave notes for an engine.
#[derive(Default)]
pub struct Mailbox {
    /// The notes.
    notes: Mutex<VecDeque<Note>>,
    /// Whether there are any.
    has_notes: AtomicBool,
    /// Whether the engine waits for one and has nothing else to do.
    is_resting: AtomicBool,
    /// Whether the engine is to end.
    is_stopped: AtomicBool,
    /// Whether nobody reads notes anymore.
    is_closed: AtomicBool,
    /// Wakes the thread of the engine, once it runs.
    waker: OnceLock<Waker>,
    /// Stops the program that runs in the engine.
    interrupt: OnceLock<Arc<AtomicBool>>,
    /// Its number among those of all processes, once somebody asked for it.
    number: OnceLock<u64>,
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        if let Some(number) = self.number.get()
            && let Some((_, all)) = &mut *lock(&MAILBOXES)
        {
            all.remove(number);
        }
    }
}

impl Mailbox {
    /// Returns its number among those of all processes.
    pub fn number(self: &Arc<Self>) -> u64 {
        *self.number.get_or_init(|| {
            let mut all = lock(&MAILBOXES);
            let (last, all) = all.get_or_insert_default();
            *last += 1;
            let number = u64::from(OWN.load(Ordering::Acquire)) << 32 | u64::from(*last);
            all.insert(number, Arc::downgrade(self));
            number
        })
    }

    /// Sets what wakes the thread of the engine.
    pub fn set_waker(&self, waker: Waker) {
        let _ = self.waker.set(waker);
    }

    /// Sets what stops the program that runs in the engine.
    pub fn set_interrupt(&self, interrupt: Arc<AtomicBool>) {
        if self.is_stopped() {
            interrupt.store(true, Ordering::Relaxed);
        }
        let _ = self.interrupt.set(interrupt);
    }

    /// Wakes the thread of the engine.
    pub fn wake(&self) {
        if let Some(wake) = self.waker.get() {
            wake();
        }
    }

    /// Leaves a note.
    pub fn put(&self, note: Note) {
        let mut notes = lock(&self.notes);
        notes.push_back(note);
        self.has_notes.store(true, Ordering::Release);
        self.is_resting.store(false, Ordering::Release);
        drop(notes);
        self.wake();
    }

    /// Leaves a note unless nobody reads it, in which case it is returned.
    pub fn offer(&self, note: Note) -> Result<(), Note> {
        {
            let mut notes = lock(&self.notes);
            if self.is_closed.load(Ordering::Acquire) {
                return Err(note);
            }
            notes.push_back(note);
            self.has_notes.store(true, Ordering::Release);
            self.is_resting.store(false, Ordering::Release);
        }
        self.wake();
        Ok(())
    }

    /// Notes that nobody reads notes anymore. Returns those that are there.
    pub fn close(&self) -> VecDeque<Note> {
        let mut notes = lock(&self.notes);
        self.is_closed.store(true, Ordering::Release);
        std::mem::take(&mut notes)
    }

    /// Returns the next part of what a service worker answers to a request, if
    /// it came.
    pub fn take_answer(&self, ticket: u32) -> Option<crate::service::registry::News> {
        use crate::service::registry::News;
        let mut notes = lock(&self.notes);
        let is_it = |note: &Note| matches!(note, Note::Service(News::Answer(own, _) | News::Piece(own, _)) if *own == ticket);
        let place = notes.iter().position(is_it)?;
        match notes.remove(place) {
            Some(Note::Service(news)) => Some(news),
            _ => None,
        }
    }

    /// Returns all notes.
    fn take(&self) -> VecDeque<Note> {
        if self.has_notes.swap(false, Ordering::Acquire) {
            return std::mem::take(&mut lock(&self.notes));
        }
        VecDeque::new()
    }

    /// Notes that the engine has nothing to do. Returns whether that is new
    /// and there is no note.
    pub fn rest(&self) -> bool {
        let notes = lock(&self.notes);
        notes.is_empty() && !self.is_resting.swap(true, Ordering::AcqRel)
    }

    /// Reports whether the engine has nothing to do.
    pub fn is_resting(&self) -> bool {
        self.is_resting.load(Ordering::Acquire)
    }

    /// Ends the engine soon.
    pub fn stop(&self) {
        self.is_stopped.store(true, Ordering::Release);
        if let Some(interrupt) = self.interrupt.get() {
            interrupt.store(true, Ordering::Relaxed);
        }
        self.wake();
    }

    /// Reports whether the engine is to end.
    pub fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::Acquire)
    }
}

/// A channel somebody listens to.
pub struct Listener {
    /// The origin and name.
    pub key: (Arc<str>, String),
    /// The mailbox of the engine it is in.
    pub mailbox: Arc<Mailbox>,
    /// Its number there.
    pub number: u32,
}

/// A worker several pages can use.
pub struct SharedWorker {
    /// The origin, address and name.
    pub key: (Arc<str>, String, String),
    /// Whether it is a module, whether cookies are sent and whether it goes on
    /// without users.
    pub options: (bool, Credentials, bool),
    /// Its mailbox.
    pub mailbox: Arc<Mailbox>,
    /// The engines that use it, with the number it has there.
    pub clients: Vec<(Arc<Mailbox>, u32)>,
}

/// The name of what pages may do, among what processes share.
const GRANTS: &str = "grants";
/// How the names of what origins stored begin.
pub const AREA: &str = "area ";
/// How the names of databases begin.
const BASE: &str = "base ";
/// The name of the names of databases.
const NAMES: &str = "names";
/// How the names of the caches of origins begin.
const CACHES: &str = "caches ";

/// What a page shares with its workers.
#[derive(Default)]
pub struct Shared {
    /// Blobs by the address they were given.
    pub blobs: Mutex<dom::FastMap<String, Blob>>,
    /// What programs append for elements, by the address it was given.
    pub sources: Mutex<dom::FastMap<String, Arc<crate::media::source::Link>>>,
    /// The open channels in the order in which they were made.
    pub channels: Mutex<Vec<Listener>>,
    /// The shared workers.
    pub workers: Mutex<Vec<SharedWorker>>,
    /// What pages stored for good, by origin.
    pub areas: Mutex<crate::storage::Areas>,
    /// What pages may do.
    pub grants: Store<crate::grants::Grants>,
    /// The databases of pages by what they are called among processes.
    bases: Mutex<dom::FastMap<String, crate::database::base::Shared>>,
    /// The origins and names of these.
    names: Store<Names>,
    /// The responses programs keep, by origin.
    caches: Mutex<dom::FastMap<String, Arc<Store<Cabinet>>>>,
    /// The service workers.
    pub services: Mutex<crate::service::registry::Registry>,
    /// The service workers other processes showed by the names of their
    /// registrations.
    kept: Mutex<dom::FastMap<String, Kept>>,
    /// Whether there were any.
    has_services: AtomicBool,
    /// Where what other processes have, too, comes from.
    lender: Option<Arc<dyn Lender>>,
}

impl Shared {
    /// Makes what pages share that run in several processes.
    pub fn lent(lender: Arc<dyn Lender>) -> Shared {
        Shared {
            grants: Store::lent(Arc::clone(&lender), GRANTS),
            names: Store::lent(Arc::clone(&lender), NAMES),
            lender: Some(lender),
            ..Shared::default()
        }
    }

    /// Returns the texts an origin stored for good.
    pub fn area(&self, key: &str) -> crate::storage::Area {
        let mut areas = lock(&self.areas);
        if let Some(known) = areas.get(key) {
            return Arc::clone(known);
        }
        let made = Arc::new(match &self.lender {
            Some(lender) => Store::lent(Arc::clone(lender), &format!("{AREA}{key}")),
            None => Store::default(),
        });
        areas.insert(key.to_owned(), Arc::clone(&made));
        made
    }

    /// Makes a store with a name whose value other processes have, too.
    fn store<T: ipc::Pack + Default>(&self, name: &str) -> Store<T> {
        match &self.lender {
            Some(lender) => Store::lent(Arc::clone(lender), name),
            None => Store::default(),
        }
    }

    /// Returns the database of an origin with a name.
    pub fn base(&self, origin: &str, name: &Units) -> crate::database::base::Shared {
        let units = name.iter().map(|unit| format!("{unit:04x}"));
        let called = format!(
            "{BASE}{}{origin}",
            units.chain([" ".to_owned()]).collect::<String>()
        );
        if let Some(known) = lock(&self.bases).get(&called) {
            return Arc::clone(known);
        }
        self.names.lock().insert((origin.to_owned(), name.clone()));
        let mut bases = lock(&self.bases);
        let made = bases
            .entry(called)
            .or_insert_with_key(|called| Arc::new(self.store(called)));
        Arc::clone(made)
    }

    /// Returns the names of the databases of an origin.
    pub fn names_of(&self, origin: &str) -> Vec<Units> {
        let names = self.names.lock();
        let own = names.iter().filter(|(of, _)| of == origin);
        own.map(|(_, name)| name.clone()).collect()
    }

    /// Returns the caches of an origin.
    pub fn cabinet(&self, key: &str) -> Arc<Store<Cabinet>> {
        let mut caches = lock(&self.caches);
        let made = caches.entry(key.to_owned());
        Arc::clone(made.or_insert_with_key(|key| Arc::new(self.store(&format!("{CACHES}{key}")))))
    }

    /// Lets databases go on that somebody used in a process that is gone. This
    /// may wait for them.
    pub fn recheck(&self) {
        let bases: Vec<_> = lock(&self.bases).values().cloned().collect();
        for base in bases {
            let has_dead = base.lock().has_dead();
            if has_dead {
                base.lock().purge();
            }
        }
    }

    /// Sends a message to channels with a key and name in other processes.
    pub fn cast(&self, key: &str, name: &str, message: &Message, origin: &str) {
        if let Some(far) = FAR.get() {
            let mut bytes = vec![1];
            ipc::Pack::pack(&key.to_owned(), &mut bytes);
            ipc::Pack::pack(&name.to_owned(), &mut bytes);
            ipc::Pack::pack(message, &mut bytes);
            ipc::Pack::pack(&origin.to_owned(), &mut bytes);
            far(Whither::All, Some(bytes));
        }
    }

    /// Follows what another process shows of a service worker.
    pub fn hear_service(&self, name: String, bytes: Option<&[u8]>) {
        lock(&self.services).disown(&name);
        match bytes.and_then(from_bytes) {
            Some(service) => {
                lock(&self.kept).insert(name, service);
                self.use_services();
            }
            None => {
                lock(&self.kept).remove(&name);
            }
        }
    }

    /// Takes the service workers other processes showed of an owner.
    pub fn take_services(&self, key: &str) -> Vec<Kept> {
        let mut kept = lock(&self.kept);
        let own = kept.extract_if(|_, service| service.key == key);
        own.map(|(_, service)| service).collect()
    }

    /// Takes a word of another process.
    pub fn hear(&self, bytes: &[u8]) {
        match from_bytes(bytes) {
            Some(Word::Nudge(address, nudge)) => {
                if let Some(mailbox) = find_mailbox(address.engine) {
                    mailbox.put(Note::Database(address.number, nudge));
                }
            }
            Some(Word::Cast(key, name, message, origin)) => {
                let (message, origin) = (Arc::new(message), Arc::<str>::from(origin));
                for own in lock(&self.channels).iter() {
                    if *own.key.0 == *key && own.key.1 == name {
                        let (message, origin) = (Arc::clone(&message), Arc::clone(&origin));
                        own.mailbox.put(Note::Channel(own.number, message, origin));
                    }
                }
            }
            None => {}
        }
    }

    /// Takes a value that was asked for, or gives one back if there is none.
    pub fn lend(&self, name: &str, value: Option<&[u8]>) {
        let base = lock(&self.bases).get(name).cloned();
        if let Some(base) = base {
            base.settle(value);
        } else if name == GRANTS {
            self.grants.settle(value);
        } else if name == NAMES {
            self.names.settle(value);
        } else if let Some(key) = name.strip_prefix(CACHES) {
            self.cabinet(key).settle(value);
        } else if let Some(key) = name.strip_prefix(AREA) {
            self.area(key).settle(value);
        }
    }

    /// Lets others have copies of what changed.
    pub fn save(&self) {
        self.grants.save();
        let areas: Vec<_> = lock(&self.areas).values().cloned().collect();
        areas.iter().for_each(|area| area.save());
        self.names.save();
        let bases: Vec<_> = lock(&self.bases).values().cloned().collect();
        bases.iter().for_each(|base| base.save());
        let caches: Vec<_> = lock(&self.caches).values().cloned().collect();
        caches.iter().for_each(|own| own.save());
    }

    /// Notes that there is a service worker.
    pub fn use_services(&self) {
        self.has_services.store(true, Ordering::Release);
    }

    /// Reports whether there was ever a service worker.
    pub fn has_services(&self) -> bool {
        self.has_services.load(Ordering::Acquire)
    }

    /// Stops what runs without a page.
    pub fn close(&self) {
        lock(&self.services).close();
    }
}

impl Web {
    /// Turns the notes of other threads into tasks.
    pub fn read_notes(&self) {
        for note in self.mailbox.take() {
            match note {
                Note::Port(number) => port::notify(self, number),
                Note::Channel(number, message, origin) => {
                    port::notify_channel(self, number, message, origin);
                }
                Note::Connect(end) => self.connect(end),
                Note::Failed(number) => worker::failed(self, number),
                Note::Asked(number, record) => worker::asked(self, number, record),
                Note::Thrown(number, failure) => worker::thrown(self, number, failure),
                Note::Ended(number) => worker::ended(self, number),
                Note::Database(number, nudge) => {
                    crate::database::factory::notify(self, number, nudge);
                }
                Note::Service(news) => crate::service::container::follow(self, news),
                Note::Sound(note) => crate::audio::follow(self, note),
                Note::Media(note) => crate::media::follow(self, note),
                Note::Codec(note) => crate::codecs::follow(self, *note),
            }
        }
    }
}
