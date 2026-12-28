//! What codecs that work beside the page share: the thread and where it meets
//! the page, the states of a codec, the news it tells and the promises of
//! `flush()`.

use super::Note;
use super::audio_encoder::Made;
use super::frame::Shot;
use super::sound::Piece;
use super::video_encoder::Output;
use crate::event;
use crate::object::data;
use crate::shared::{Mailbox, lock};
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// How many results may wait for the page.
const MOST_WAITING: usize = 8;

/// What a codec tells.
pub enum News {
    /// It begins with a chunk or picture.
    Taken,
    /// There is a picture.
    Picture(Box<Shot>),
    /// There is sound.
    Sound(Piece),
    /// There is an encoded picture.
    Chunk(Box<Output>),
    /// There is encoded sound.
    Made(Box<Made>),
    /// It handed over all that was left.
    Flushed(u32),
    /// It cannot go on, with the name and message of an error.
    Failed(&'static str, Cow<'static, str>),
    /// It is done with something it was to do.
    Done,
}

/// What a thread does for a codec.
pub trait Job: Send + 'static {
    /// Something it is to do.
    type Work: Send + 'static;

    /// Does something.
    fn follow(&mut self, work: Self::Work, out: &Outbox<Self::Work>);

    /// Forgets all, because the codec was reset.
    fn forget(&mut self);
}

/// What the page and the thread know both.
struct Shared<W> {
    /// What is to be done, with how often the codec had been reset by then.
    queue: VecDeque<(u32, W)>,
    /// How often it was reset.
    epoch: u32,
    /// How many results the page did not look at yet.
    waiting: usize,
    /// Whether nobody needs it anymore.
    is_over: bool,
}

/// Where the page and the thread meet.
struct Meeting<W> {
    /// What both know.
    state: Mutex<Shared<W>>,
    /// Wakes the thread.
    wake: Condvar,
}

/// A thread that works beside the page.
pub struct Engine<W>(Arc<Meeting<W>>);

impl<W> Drop for Engine<W> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.is_over = true;
        state.queue.clear();
        drop(state);
        self.0.wake.notify_all();
    }
}

impl<W: Send + 'static> Engine<W> {
    /// Starts one that does a job and tells what happens under a number.
    /// Returns nothing if the system refuses.
    pub fn start<J: Job<Work = W>>(
        mailbox: Arc<Mailbox>,
        number: u32,
        epoch: u32,
        mut job: J,
    ) -> Option<Engine<W>> {
        let meeting = Arc::new(Meeting {
            state: Mutex::new(Shared {
                queue: VecDeque::new(),
                epoch,
                waiting: 0,
                is_over: false,
            }),
            wake: Condvar::new(),
        });
        let mut out = Outbox {
            meeting: Arc::clone(&meeting),
            mailbox,
            number,
            epoch,
        };
        let thread = std::thread::Builder::new().name("codec".to_owned());
        thread
            .spawn(move || {
                while let Some((epoch, work)) = out.next() {
                    let is_old = lock(&out.meeting.state).epoch != epoch;
                    if epoch != out.epoch {
                        out.epoch = epoch;
                        job.forget();
                    }
                    if !is_old {
                        job.follow(work, &out);
                    }
                    out.tell(News::Done);
                }
            })
            .ok()?;
        Some(Engine(meeting))
    }

    /// Gives it something to do.
    fn send(&self, epoch: u32, work: W) {
        lock(&self.0.state).queue.push_back((epoch, work));
        self.0.wake.notify_all();
    }

    /// Lets it forget what it was to do.
    fn reset(&self, epoch: u32) {
        lock(&self.0.state).epoch = epoch;
        self.0.wake.notify_all();
    }

    /// Notes that the page looked at a result.
    fn release(&self) {
        let mut state = lock(&self.0.state);
        state.waiting = state.waiting.saturating_sub(1);
        drop(state);
        self.0.wake.notify_all();
    }
}

/// Where a thread leaves what it tells.
pub struct Outbox<W> {
    /// Where it meets the page.
    meeting: Arc<Meeting<W>>,
    /// Where it leaves notes.
    mailbox: Arc<Mailbox>,
    /// The number of the codec.
    number: u32,
    /// How often the codec had been reset when the thread was told what it does
    /// now.
    epoch: u32,
}

impl<W> Outbox<W> {
    /// Waits for something to do. Returns nothing at the end.
    fn next(&self) -> Option<(u32, W)> {
        let mut state = lock(&self.meeting.state);
        loop {
            if state.is_over {
                return None;
            }
            if let Some(next) = state.queue.pop_front() {
                return Some(next);
            }
            let waited = self.meeting.wake.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Tells the page something.
    pub fn tell(&self, news: News) {
        let note = Note {
            number: self.number,
            epoch: self.epoch,
            news,
        };
        self.mailbox.put(crate::shared::Note::Codec(Box::new(note)));
    }

    /// Hands a result to the page once there is room, unless nobody wants it.
    pub fn hand(&self, news: News) {
        let mut state = lock(&self.meeting.state);
        while state.waiting >= MOST_WAITING && !state.is_over && state.epoch == self.epoch {
            let waited = self.meeting.wake.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        }
        if state.is_over || state.epoch != self.epoch {
            return;
        }
        state.waiting += 1;
        drop(state);
        self.tell(news);
    }
}

/// What a codec can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// It does not know what it is going to get.
    Unconfigured,
    /// It works.
    Configured,
    /// It is over.
    Closed,
}

/// What the page knows of every codec.
pub struct Line<W> {
    /// The function that gets what was made.
    pub output: Value,
    /// The function that gets errors.
    error: Value,
    /// The window or worker.
    pub global: Obj,
    /// What it can do.
    pub state: Cell<State>,
    /// How many chunks or pictures wait.
    pub waiting: Cell<u32>,
    /// The promises for all that was given before, by number.
    flushes: RefCell<Vec<(u32, Obj)>>,
    /// The number other threads know it by.
    number: u32,
    /// How often it was reset.
    epoch: Cell<u32>,
    /// How much it was given to do that it is not done with.
    owed: Cell<u32>,
    /// What works.
    engine: RefCell<Option<Engine<W>>>,
}

impl<W: Send + 'static> Line<W> {
    /// Makes one for the dictionary with the functions of a program.
    pub fn new(web: &Web, init: Value) -> Line<W> {
        Line {
            output: web.field(init, "output"),
            error: web.field(init, "error"),
            global: web.realm().global,
            state: Cell::new(State::Unconfigured),
            waiting: Cell::new(0),
            flushes: RefCell::default(),
            number: web.next_number(),
            epoch: Cell::new(0),
            owed: Cell::new(0),
            engine: RefCell::new(None),
        }
    }

    /// Marks what it holds.
    pub fn trace(&self, marker: &mut Marker) {
        self.output.trace(marker);
        self.error.trace(marker);
        self.global.trace(marker);
        for (_, promise) in &*self.flushes.borrow() {
            promise.trace(marker);
        }
    }

    /// Fails unless it can do something with a name.
    ///
    /// # Errors
    ///
    /// Fails if it is closed, or not configured though it must be.
    pub fn check(&self, web: &Web, what: &str, must_be_ready: bool) -> Result<()> {
        let state = match self.state.get() {
            State::Closed => "a closed",
            State::Unconfigured if must_be_ready => "an unconfigured",
            _ => return Ok(()),
        };
        let message = format!("Cannot call '{what}' on {state} codec.");
        Err(web.fail_dom("InvalidStateError", &message))
    }

    /// Forgets all that was given to it. Returns the promises nobody will keep.
    fn forget(&self) -> Vec<(u32, Obj)> {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        self.waiting.set(0);
        if let Some(engine) = &*self.engine.borrow() {
            engine.reset(self.epoch.get());
        }
        self.flushes.take()
    }

    /// Ends it because its window is gone.
    pub fn end(&self) {
        self.state.set(State::Closed);
        self.forget();
        self.engine.take();
    }
}

/// The data of an object that is a codec.
pub trait Member: Trace + 'static {
    /// What its thread does.
    type Job: Job;

    /// Returns what the page knows of it.
    fn line(&self) -> &Line<<Self::Job as Job>::Work>;

    /// Makes what its thread does.
    fn job() -> Self::Job;

    /// Hands a result to the program.
    fn take(&self, web: &Web, news: News);
}

/// Returns the data of a codec.
pub fn of<M: Member>(object: &Obj) -> &M {
    data::<M>(object).expect("the interface was checked")
}

/// Gives the thread of a codec something to do, which keeps the codec alive.
pub fn send<M: Member>(web: &Web, this: Obj, work: <M::Job as Job>::Work) {
    let line = of::<M>(&this).line();
    let mut engine = line.engine.borrow_mut();
    if engine.is_none() {
        let mailbox = Arc::clone(&web.mailbox);
        *engine = Engine::start(mailbox, line.number, line.epoch.get(), M::job());
    }
    match &*engine {
        Some(engine) => {
            line.owed.set(line.owed.get() + 1);
            web.roots.codecs.borrow_mut().insert(line.number, this);
            engine.send(line.epoch.get(), work);
        }
        None => {
            let failure = News::Failed("OperationError", "Out of resources.".into());
            queue_news::<M>(web, this, line.epoch.get(), failure);
        }
    }
}

/// Follows in a task what a codec told.
pub fn queue_news<M: Member>(web: &Web, this: Obj, epoch: u32, news: News) {
    let global = of::<M>(&this).line().global;
    web.queue_in(global, this, move |web, this| {
        let line = of::<M>(&this).line();
        if matches!(
            news,
            News::Picture(_) | News::Sound(_) | News::Chunk(_) | News::Made(_)
        ) && let Some(engine) = &*line.engine.borrow()
        {
            engine.release();
        }
        if let News::Done = news {
            line.owed.set(line.owed.get().saturating_sub(1));
            if line.owed.get() == 0 {
                web.roots.codecs.borrow_mut().remove(&line.number);
            }
        } else if epoch == line.epoch.get() {
            take_news::<M>(web, this, news);
        }
    });
}

/// Hands what a codec told to the program.
fn take_news<M: Member>(web: &Web, this: Obj, news: News) {
    let own = of::<M>(&this);
    let line = own.line();
    match news {
        News::Taken => {
            line.waiting.set(line.waiting.get().saturating_sub(1));
            event::fire(web, this, "dequeue", 0);
        }
        News::Flushed(number) => {
            let place = line.flushes.borrow().iter().position(|own| own.0 == number);
            if let Some(place) = place {
                let (_, promise) = line.flushes.borrow_mut().remove(place);
                web.resolve_promise(promise, Value::UNDEFINED);
            }
        }
        News::Failed(name, message) => {
            let had_some = line.waiting.get() > 0;
            line.state.set(State::Closed);
            let promises = line.forget();
            let error: Value = crate::error::new_exception(web, name, &message).into();
            for (_, promise) in promises {
                web.reject_promise(promise, error);
            }
            web.invoke(line.error, Value::UNDEFINED, &[error]);
            if had_some {
                event::fire(web, this, "dequeue", 0);
            }
        }
        News::Done => {}
        result => own.take(web, result),
    }
}

/// Lets a codec hand over all it was given, with the work that says so, and
/// returns a promise for that.
pub fn flush<M: Member>(web: &Web, this: Obj, work: fn(u32) -> <M::Job as Job>::Work) -> Value {
    let promise = web.new_promise();
    let number = web.next_number();
    let line = of::<M>(&this).line();
    line.flushes.borrow_mut().push((number, promise));
    send::<M>(web, this, work(number));
    promise.into()
}

/// Makes a codec forget all it was given, rejects its promises and puts it into
/// a state.
fn abort<M: Member>(web: &Web, this: Obj, state: State, message: &str) {
    let line = of::<M>(&this).line();
    let had_some = line.waiting.get() > 0;
    line.state.set(state);
    for (_, promise) in line.forget() {
        let error = crate::error::new_exception(web, "AbortError", message);
        web.reject_promise(promise, error.into());
    }
    if had_some {
        web.queue_in(line.global, this, |web, this| {
            event::fire(web, this, "dequeue", 0);
        });
    }
}

/// `reset()`: lets a codec forget what it was given and what it was told about
/// that.
pub fn reset<M: Member>(web: &Web, this: Obj, _: &[Value]) -> Result {
    of::<M>(&this).line().check(web, "reset", false)?;
    abort::<M>(web, this, State::Unconfigured, "Aborted due to reset()");
    Ok(Value::UNDEFINED)
}

/// `close()`: ends a codec.
pub fn close<M: Member>(web: &Web, this: Obj, _: &[Value]) -> Result {
    of::<M>(&this).line().check(web, "close", false)?;
    abort::<M>(web, this, State::Closed, "Aborted due to close()");
    Ok(Value::UNDEFINED)
}

/// `state`: returns the name of the state.
pub fn state<M: Member>(web: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(web.text(match of::<M>(&this).line().state.get() {
        State::Unconfigured => "unconfigured",
        State::Configured => "configured",
        State::Closed => "closed",
    }))
}

/// Returns how much waits.
pub fn queue_size<M: Member>(_: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(of::<M>(&this).line().waiting.get().into())
}
