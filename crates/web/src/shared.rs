//! What a page shares with its workers, which run in threads of their own.

use crate::clone::Message;
use crate::fetching::Credentials;
use crate::files::Blob;
use crate::port::{self, End};
use crate::web::Web;
use crate::worker::{self, Failure};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// Interrupts the wait of a thread.
pub type Waker = Box<dyn Fn() + Send + Sync>;

/// Locks something. A thread that panicked leaves it as it is.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
}

impl Mailbox {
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
    pub grants: Mutex<crate::grants::Grants>,
    /// The databases of pages.
    pub bases: Mutex<crate::database::base::Bases>,
    /// The responses programs keep.
    pub caches: Mutex<crate::service::cache::Caches>,
    /// The service workers.
    pub services: Mutex<crate::service::registry::Registry>,
    /// Whether there were any.
    has_services: AtomicBool,
}

impl Shared {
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
