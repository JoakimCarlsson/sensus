//! What is done later: tasks and timers.

use crate::web::Web;
use gc::{AnyGc, Marker, Trace};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};
use time::clock;

/// The number of the timer for the next picture.
pub const FRAME: u32 = u32::MAX;

/// What a task does. It is given what it holds on to.
type Work = Box<dyn FnOnce(&Web, &[AnyGc])>;

/// Something to be done later. The function must not hold on to cells of the
/// heap itself.
pub struct Task {
    /// Cells that must stay alive.
    held: Vec<AnyGc>,
    /// What to do.
    work: Work,
    /// When it was asked for.
    since: Instant,
}

/// A task that waits for a time.
struct Timer {
    /// What to do.
    task: Task,
    /// The number the program knows it by.
    number: u32,
}

/// Tasks in the order in which they run.
#[derive(Default)]
pub struct Tasks {
    /// Those that can run.
    ready: RefCell<VecDeque<Task>>,
    /// Those that wait, by their time and number.
    timers: RefCell<BTreeMap<(Instant, u64), Timer>>,
    /// The number of the next timer.
    next: Cell<u64>,
}

impl Tasks {
    /// Returns the task that has waited longest, timers from when they are due.
    fn next(&self) -> Option<Task> {
        let mut ready = self.ready.borrow_mut();
        let mut timers = self.timers.borrow_mut();
        let since = ready.front().map(|task| task.since);
        if let Some(first) = timers.first_entry()
            && first.key().0 <= since.unwrap_or_else(clock::now)
        {
            return Some(first.remove().task);
        }
        ready.pop_front()
    }

    /// Forgets what belongs to a window: all that holds on to it first.
    pub fn drop_for(&self, global: js::object::Obj) {
        let is_other = |task: &Task| task.held.first() != Some(&global.erase());
        self.ready.borrow_mut().retain(is_other);
        self.timers
            .borrow_mut()
            .retain(|_, timer| is_other(&timer.task));
    }
}

unsafe impl Trace for Tasks {
    fn trace(&self, marker: &mut Marker) {
        for task in &*self.ready.borrow() {
            task.held.trace(marker);
        }
        for timer in self.timers.borrow().values() {
            timer.task.held.trace(marker);
        }
    }
}

impl Web {
    /// Runs a function in a task of its own. It must not hold on to cells of
    /// the heap other than those given.
    pub fn queue_task(&self, held: Vec<AnyGc>, work: impl FnOnce(&Web, &[AnyGc]) + 'static) {
        let work = Box::new(work);
        self.roots.tasks.ready.borrow_mut().push_back(Task {
            held,
            work,
            since: clock::now(),
        });
    }

    /// Runs a function after some time. Returns the number that stops it if
    /// `number` is 0, or uses that number.
    pub fn queue_timer(
        &self,
        delay: Duration,
        number: u32,
        held: Vec<AnyGc>,
        work: impl FnOnce(&Web, &[AnyGc]) + 'static,
    ) -> u32 {
        let tasks = &self.roots.tasks;
        let order = tasks.next.get() + 1;
        tasks.next.set(order);
        let number = if number == 0 { order as u32 } else { number };
        let timer = Timer {
            task: Task {
                held,
                work: Box::new(work),
                since: clock::now(),
            },
            number,
        };
        let mut timers = tasks.timers.borrow_mut();
        timers.insert((clock::now() + delay, order), timer);
        number
    }

    /// Forgets a timer.
    pub fn stop_timer(&self, number: u32) {
        let mut timers = self.roots.tasks.timers.borrow_mut();
        timers.retain(|_, timer| timer.number != number);
    }

    /// Runs the next task. Returns whether there was one.
    pub fn run_task(&self) -> bool {
        self.read_notes();
        let tasks = &self.roots.tasks;
        let Some(task) = tasks.next() else {
            return false;
        };
        self.turn.set(self.turn.get() + 1);
        let held = gc::List::from_vec(&self.heap, task.held);
        (task.work)(self, &held);
        self.checkpoint();
        self.notice_motion();
        self.notice_sights();
        self.notice_plays();
        true
    }

    /// Returns how long to wait for the next task that is more than another
    /// picture of a page whose programs do not ask for one, or nothing if there
    /// is none.
    pub fn next_work(&self) -> Option<Duration> {
        if self.wants_frames() {
            return self.next_task();
        }
        let tasks = &self.roots.tasks;
        if !tasks.ready.borrow().is_empty() {
            return Some(Duration::ZERO);
        }
        let timers = tasks.timers.borrow();
        let next = timers.iter().find(|(_, timer)| timer.number != FRAME);
        Some(next?.0.0.saturating_duration_since(clock::now()))
    }

    /// Returns how long to wait for the next task, or nothing if there is none.
    pub fn next_task(&self) -> Option<Duration> {
        let tasks = &self.roots.tasks;
        if !tasks.ready.borrow().is_empty() {
            return Some(Duration::ZERO);
        }
        let timers = tasks.timers.borrow();
        let (time, _) = timers.first_key_value()?.0;
        Some(time.saturating_duration_since(clock::now()))
    }
}
