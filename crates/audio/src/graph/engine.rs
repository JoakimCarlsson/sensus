//! What lets a graph compute: a thread at the pace of a clock, a thread as fast
//! as it can, or a guest who runs processors of programs and computes between
//! other things.

use super::bus::QUANTUM;
use super::{Graph, Host, News, NoHost};
use crate::sink::Sink;
use std::collections::{BTreeSet, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How many samples are computed before others have a look.
const BATCH: usize = 32 * QUANTUM;

/// Who computes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Driver {
    /// Nobody.
    None,
    /// A thread that does nothing else.
    Thread,
    /// Whoever calls [`Engine::step`].
    Guest,
}

/// What is to be done.
struct Control {
    /// Whether time passes.
    is_running: bool,
    /// Whether the page must be told that time passes.
    is_new: bool,
    /// Whether nothing is computed ever again.
    is_closed: bool,
    /// Who computes.
    driver: Driver,
    /// How many answers of scripts are waited for.
    due: u32,
    /// The pieces an engine without a clock is to compute.
    goals: VecDeque<Goal>,
    /// Whether time stands still because there were none left.
    is_starved: bool,
}

/// A piece an engine without a clock is to compute.
struct Goal {
    /// The first frame after it.
    until: u64,
    /// The samples of each channel so far.
    lists: Vec<Vec<f32>>,
}

/// Where the samples go.
enum Out {
    /// To a sink that plays them, which is made when it is needed first. The
    /// number is how many samples it should have waiting.
    Sink(Option<Box<dyn Sink>>, MakeOwn, usize),
    /// To the lists of the piece that is computed, if there is one.
    Lists(Option<Goal>),
}

/// Makes the sink of an engine.
type MakeOwn = Box<dyn Fn() -> Box<dyn Sink> + Send>;

/// What is known about when samples are heard.
#[derive(Clone, Copy)]
struct Heard {
    /// How many samples were heard at a time.
    frames: f64,
    /// How many wait since then.
    waiting: usize,
    /// The time.
    at: Instant,
}

/// What was counted since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    /// How many quanta were computed.
    pub quanta: u64,
    /// How often there was nothing to play in time.
    pub gaps: u32,
    /// For how many seconds there was not.
    pub missed: f64,
    /// How many quanta the latencies are about.
    counted: u64,
    /// The sum of the latencies in seconds.
    sum: f64,
    /// The lowest latency in seconds.
    pub least: f64,
    /// The highest latency in seconds.
    pub most: f64,
}

impl Tally {
    /// Notes a latency in seconds.
    fn note(&mut self, latency: f64) {
        self.least = if self.counted == 0 {
            latency
        } else {
            self.least.min(latency)
        };
        self.most = self.most.max(latency);
        self.sum += latency;
        self.counted += 1;
    }

    /// Returns the usual latency in seconds.
    pub fn latency(&self) -> f64 {
        if self.counted == 0 {
            return 0.0;
        }
        (self.sum / self.counted as f64).clamp(self.least, self.most)
    }
}

/// A graph and what lets it compute.
pub struct Engine {
    /// The graph.
    graph: Mutex<Graph>,
    /// How many threads want to change the graph.
    waiting: AtomicU32,
    /// What is to be done.
    control: Mutex<Control>,
    /// Rings when that changes.
    bell: Condvar,
    /// Where the samples go.
    out: Mutex<Out>,
    /// Frames before which an engine without a clock stops.
    stops: Mutex<BTreeSet<u64>>,
    /// The first frame that was not computed yet.
    frame: AtomicU64,
    /// Samples in a second.
    rate: f64,
    /// How many samples a quantum has.
    size: usize,
    /// Nodes no program can use anymore.
    dropped: Mutex<Vec<u32>>,
    /// Whether there are any.
    has_dropped: AtomicBool,
    /// Tells the page something.
    tell: Box<dyn Fn(News) + Send + Sync>,
    /// Wakes the guest.
    wake: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// What is known about when samples are heard.
    heard: Mutex<Option<Heard>>,
    /// What was counted.
    tally: Mutex<Tally>,
}

/// Locks something. A thread that panicked leaves it as it is.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The graph, while nobody else uses it.
pub struct Held<'a>(MutexGuard<'a, Graph>);

impl Deref for Held<'_> {
    type Target = Graph;

    fn deref(&self) -> &Graph {
        &self.0
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Graph {
        &mut self.0
    }
}

impl Engine {
    /// Makes an engine from its parts.
    fn new(graph: Graph, out: Out, tell: Box<dyn Fn(News) + Send + Sync>) -> Arc<Engine> {
        Arc::new(Engine {
            rate: graph.rate(),
            size: graph.size(),
            graph: Mutex::new(graph),
            waiting: AtomicU32::new(0),
            control: Mutex::new(Control {
                is_running: false,
                is_new: false,
                is_closed: false,
                driver: Driver::None,
                due: 0,
                goals: VecDeque::new(),
                is_starved: false,
            }),
            bell: Condvar::new(),
            out: Mutex::new(out),
            stops: Mutex::default(),
            frame: AtomicU64::new(0),
            dropped: Mutex::default(),
            has_dropped: AtomicBool::new(false),
            tell,
            wake: Mutex::new(None),
            heard: Mutex::new(None),
            tally: Mutex::default(),
        })
    }

    /// Makes an engine that computes at the pace of a sink and keeps some
    /// samples waiting in it.
    pub fn paced(
        graph: Graph,
        ahead: usize,
        make: impl Fn() -> Box<dyn Sink> + Send + 'static,
        tell: impl Fn(News) + Send + Sync + 'static,
    ) -> Arc<Engine> {
        let ahead = ahead.max(graph.size());
        Engine::new(
            graph,
            Out::Sink(None, Box::new(make), ahead),
            Box::new(tell),
        )
    }

    /// Makes an engine that computes the pieces it is asked for as fast as it
    /// can.
    pub fn hasty(graph: Graph, tell: impl Fn(News) + Send + Sync + 'static) -> Arc<Engine> {
        Engine::new(graph, Out::Lists(None), Box::new(tell))
    }

    /// Returns the graph once nobody else uses it.
    pub fn graph(&self) -> Held<'_> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let mut graph = lock(&self.graph);
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        if self.has_dropped.load(Ordering::Acquire) {
            self.release_dropped(&mut graph);
        }
        Held(graph)
    }

    /// Tells the graph about nodes nobody can use anymore.
    fn release_dropped(&self, graph: &mut Graph) {
        self.has_dropped.store(false, Ordering::Release);
        for number in std::mem::take(&mut *lock(&self.dropped)) {
            graph.release(number);
        }
    }

    /// Notes that no program can use a node anymore. Does not wait.
    pub fn drop_node(&self, number: u32) {
        lock(&self.dropped).push(number);
        self.has_dropped.store(true, Ordering::Release);
    }

    /// Forgets nodes nobody needs while nothing is computed.
    pub fn tidy(&self) {
        if !lock(&self.control).is_running {
            self.graph().sweep(&mut NoHost);
        }
    }

    /// Returns how many samples a second has.
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Returns how many samples a quantum has.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Returns the time of the next quantum in seconds.
    pub fn time(&self) -> f64 {
        self.frame.load(Ordering::Acquire) as f64 / self.rate
    }

    /// Returns the time of the samples that are heard now, or nothing before
    /// any was.
    pub fn heard(&self) -> Option<f64> {
        let heard = (*lock(&self.heard))?;
        let is_running = lock(&self.control).is_running;
        let passed = if is_running {
            heard.at.elapsed().as_secs_f64()
        } else {
            0.0
        };
        Some((heard.frames / self.rate + passed).clamp(0.0, self.time()))
    }

    /// Returns what was counted.
    pub fn tally(&self) -> Tally {
        *lock(&self.tally)
    }

    /// Forgets the latencies of the past; the last average stands for them.
    pub fn reset_latency(&self) {
        let mut tally = lock(&self.tally);
        let usual = tally.latency();
        let quanta = tally.quanta;
        *tally = Tally {
            quanta,
            gaps: tally.gaps,
            missed: tally.missed,
            ..Tally::default()
        };
        if quanta > 0 {
            tally.note(usual);
        }
    }

    /// Notes what is heard now, before time stops or passes again.
    fn mark(&self) {
        if let Some(time) = self.heard() {
            *lock(&self.heard) = Some(Heard {
                frames: time * self.rate,
                waiting: 0,
                at: Instant::now(),
            });
        }
    }

    /// Lets time pass. Says so to the page after the first quantum.
    pub fn start(self: &Arc<Self>) {
        self.mark();
        let mut control = lock(&self.control);
        if control.is_closed {
            return;
        }
        (control.is_running, control.is_new) = (true, true);
        self.spawn(&mut control);
        drop(control);
        self.ring();
    }

    /// Starts a thread that computes if nobody does.
    fn spawn(self: &Arc<Self>, control: &mut Control) {
        if control.driver != Driver::None {
            return;
        }
        let own = Arc::clone(self);
        let made = std::thread::Builder::new()
            .name("audio".to_owned())
            .spawn(move || own.drive());
        if made.is_ok() {
            control.driver = Driver::Thread;
        }
    }

    /// Lets an engine without a clock compute the samples of some channels up to
    /// a frame, once it did all it was asked for before. Returns whether there is
    /// enough memory for `count` samples of each.
    pub fn render(self: &Arc<Self>, until: u64, channels: usize, count: usize) -> bool {
        let mut lists: Vec<Vec<f32>> = vec![Vec::new(); channels];
        let has_room = lists
            .iter_mut()
            .all(|list| list.try_reserve_exact(count).is_ok());
        if !has_room {
            return false;
        }
        let mut control = lock(&self.control);
        control.goals.push_back(Goal { until, lists });
        if std::mem::take(&mut control.is_starved) && !control.is_closed {
            control.is_running = true;
            self.spawn(&mut control);
        }
        drop(control);
        self.ring();
        true
    }

    /// Lets time stand still.
    pub fn stop(&self) {
        self.mark();
        lock(&self.control).is_running = false;
        self.ring();
    }

    /// Computes nothing anymore.
    pub fn close(&self) {
        let mut control = lock(&self.control);
        (control.is_running, control.is_closed) = (false, true);
        drop(control);
        self.ring();
    }

    /// Reports whether nothing is computed anymore.
    pub fn is_closed(&self) -> bool {
        lock(&self.control).is_closed
    }

    /// Wakes whoever computes.
    fn ring(&self) {
        self.bell.notify_all();
        if let Some(wake) = &*lock(&self.wake) {
            wake();
        }
    }

    /// Leaves computing to a guest who calls [`Engine::step`] from now on.
    /// `wake` tells the guest that there may be something to do.
    pub fn hand_over(&self, wake: impl Fn() + Send + 'static) {
        lock(&self.control).driver = Driver::Guest;
        *lock(&self.wake) = Some(Box::new(wake));
        self.ring();
    }

    /// Changes the sink. The next one is made when it is needed.
    pub fn change_sink(&self, make: impl Fn() -> Box<dyn Sink> + Send + 'static) {
        if let Out::Sink(sink, known, _) = &mut *lock(&self.out) {
            *sink = None;
            *known = Box::new(make);
        }
    }

    /// Lets an engine without a clock stop before a frame. Returns whether that
    /// was not asked for before.
    pub fn stop_at(&self, frame: u64) -> bool {
        lock(&self.stops).insert(frame)
    }

    /// Notes that a script answered.
    pub fn answered(&self) {
        let mut control = lock(&self.control);
        control.due = control.due.saturating_sub(1);
        drop(control);
        self.bell.notify_all();
    }

    /// Computes in a thread of its own until time stands still.
    fn drive(&self) {
        loop {
            let wait = self.step(&mut NoHost);
            let mut control = lock(&self.control);
            if control.driver != Driver::Thread {
                return;
            }
            if !control.is_running {
                control.driver = Driver::None;
                return;
            }
            if let Some(wait) = wait.filter(|wait| !wait.is_zero()) {
                let _ = self.bell.wait_timeout(control, wait);
            }
        }
    }

    /// Computes what is due, but not for long. Returns after how much time more
    /// is due, or nothing while time stands still.
    pub fn step(&self, host: &mut dyn Host) -> Option<Duration> {
        if !lock(&self.control).is_running {
            return None;
        }
        let mut out = lock(&self.out);
        match &mut *out {
            Out::Sink(sink, make, ahead) => {
                let sink = sink.get_or_insert_with(|| make());
                Some(self.step_paced(sink.as_mut(), *ahead, host))
            }
            Out::Lists(goal) => self.step_hasty(goal, host),
        }
    }

    /// Computes a quantum and hands its samples to a function.
    fn quantum(&self, graph: &mut Graph, host: &mut dyn Host, take: impl FnOnce(&mut Graph)) {
        if self.has_dropped.load(Ordering::Acquire) {
            self.release_dropped(graph);
        }
        graph.render(host);
        take(graph);
    }

    /// Tells the page what happened. Those who compute without a clock wait for
    /// scripts.
    fn report(&self, news: Vec<News>, waits: bool) {
        for news in news {
            if waits && matches!(news, News::Script(..)) {
                lock(&self.control).due += 1;
            }
            (self.tell)(news);
        }
        let mut control = lock(&self.control);
        if std::mem::replace(&mut control.is_new, false) {
            drop(control);
            (self.tell)(News::Started);
            control = lock(&self.control);
        }
        while waits && control.due > 0 && !control.is_closed {
            control = self
                .bell
                .wait(control)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Computes so much that a sink has enough samples waiting. Goes on when half
    /// of them were played.
    fn step_paced(&self, sink: &mut dyn Sink, ahead: usize, host: &mut dyn Host) -> Duration {
        let mut buffered = sink.buffered();
        if buffered == 0 {
            self.note_gap();
        }
        for _ in 0..(BATCH.max(ahead) / self.size).max(1) {
            if buffered >= ahead {
                break;
            }
            let mut graph = lock(&self.graph);
            if !lock(&self.control).is_running {
                break;
            }
            self.quantum(&mut graph, host, |graph| {
                graph.mend();
                let channels = graph.heard().channels();
                let blocks: Vec<&[f32]> = channels.iter().map(|own| &own[..]).collect();
                sink.write(&blocks);
            });
            let frame = graph.frame();
            self.frame.store(frame, Ordering::Release);
            let news = std::mem::take(&mut graph.news);
            drop(graph);
            buffered = sink.buffered();
            *lock(&self.heard) = Some(Heard {
                frames: frame as f64 - buffered as f64,
                waiting: buffered,
                at: Instant::now(),
            });
            let mut tally = lock(&self.tally);
            tally.quanta += 1;
            tally.note(buffered as f64 / self.rate);
            drop(tally);
            self.report(news, false);
        }
        let spare = buffered.saturating_sub(ahead / 2).max(1);
        Duration::from_secs_f64(spare as f64 / self.rate)
    }

    /// Counts for how long there was nothing to play, unless time stood still.
    fn note_gap(&self) {
        let Some(heard) = *lock(&self.heard) else {
            return;
        };
        let missed = heard.at.elapsed().as_secs_f64() - heard.waiting as f64 / self.rate;
        if missed > 0.0 && !lock(&self.control).is_new {
            let mut tally = lock(&self.tally);
            tally.gaps += 1;
            tally.missed += missed;
        }
    }

    /// Computes some samples of a piece as fast as it can. Time stands still when
    /// there is none left.
    fn step_hasty(&self, goal: &mut Option<Goal>, host: &mut dyn Host) -> Option<Duration> {
        if goal.is_none() {
            let mut control = lock(&self.control);
            *goal = control.goals.pop_front();
            if goal.is_none() {
                (control.is_running, control.is_starved) = (false, true);
            }
        }
        let Goal { until, lists } = goal.as_mut()?;
        let mut graph = lock(&self.graph);
        for _ in 0..(BATCH / self.size).max(1) {
            let start = graph.frame();
            if start >= *until {
                break;
            }
            if lock(&self.stops).remove(&start) {
                let news = std::mem::take(&mut graph.news);
                drop(graph);
                lock(&self.control).is_running = false;
                self.report(news, true);
                (self.tell)(News::Suspended(start));
                return None;
            }
            self.quantum(&mut graph, host, |graph| {
                let bus = graph.heard();
                let count = ((*until - start) as usize).min(self.size);
                for (at, list) in lists.iter_mut().enumerate() {
                    match bus.channels().get(at) {
                        Some(block) => list.extend_from_slice(&block[..count]),
                        None => list.resize(list.len() + count, 0.0),
                    }
                }
            });
            self.frame.store(graph.frame(), Ordering::Release);
            if !graph.news.is_empty() || self.waiting.load(Ordering::Acquire) > 0 {
                break;
            }
        }
        let news = std::mem::take(&mut graph.news);
        let is_over = graph.frame() >= *until;
        drop(graph);
        self.report(news, true);
        if is_over && let Some(done) = goal.take() {
            (self.tell)(News::Rendered(done.lists));
        } else if self.waiting.load(Ordering::Acquire) > 0 {
            std::thread::yield_now();
        }
        Some(Duration::ZERO)
    }
}
