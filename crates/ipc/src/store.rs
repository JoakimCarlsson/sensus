//! Values several processes use in turns. One process has the value at a time;
//! the others ask for it when they need it.

use crate::{Pack, from_bytes, to_bytes};
use std::collections::{HashMap, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long to wait for a value before going on with what is known of it.
const PATIENCE: Duration = Duration::from_secs(5);

/// Locks something. A thread that panicked leaves it as it is.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Gets values from the process that has them, and takes them back.
pub trait Lender: Send + Sync {
    /// Asks for a value, which [`Store::receive`] gets later.
    fn ask(&self, name: &str);
    /// Takes a value back.
    fn give(&self, name: &str, value: Vec<u8>);
    /// Takes a copy of a value that stays here.
    fn copy(&self, name: &str, value: Vec<u8>);
    /// Hears that a value changed that [`Store::save`] can copy.
    fn changed(&self) {}
}

/// Where a value is and who wants it.
struct State<T> {
    /// The value, or what was known of it last.
    value: Option<T>,
    /// Whether it is here.
    is_here: bool,
    /// Whether it was asked for.
    is_asked: bool,
    /// Whether another process wants it.
    is_wanted: bool,
    /// Whether it changed since others saw it.
    is_changed: bool,
    /// How many threads wait for it.
    waiting: usize,
}

/// A value several processes use in turns, or the threads of one if there is
/// nobody to get it from.
pub struct Store<T> {
    /// The value.
    state: Mutex<State<T>>,
    /// Told when the value came or is free.
    news: Condvar,
    /// Where it comes from, and its name there.
    lender: Option<(Arc<dyn Lender>, String)>,
}

/// The right to use the value of a store.
pub struct Guard<'s, T: Pack + Default> {
    /// The store.
    store: &'s Store<T>,
    /// The value, until this is dropped.
    value: Option<T>,
    /// Whether it may have changed.
    is_changed: bool,
}

impl<T> Default for Store<T>
where
    T: Default,
{
    fn default() -> Self {
        Store::new(T::default())
    }
}

impl<T> Store<T> {
    /// Makes a store only threads of this process use.
    pub fn new(value: T) -> Store<T> {
        Store {
            state: Mutex::new(State {
                value: Some(value),
                is_here: true,
                is_asked: false,
                is_wanted: false,
                is_changed: false,
                waiting: 0,
            }),
            news: Condvar::new(),
            lender: None,
        }
    }
}

impl<T: Pack + Default> Store<T> {
    /// Makes a store whose value others have, too.
    pub fn lent(lender: Arc<dyn Lender>, name: &str) -> Store<T> {
        let store = Store::new(T::default());
        lock(&store.state).is_here = false;
        Store {
            lender: Some((lender, name.to_owned())),
            ..store
        }
    }

    /// Waits for the value and returns it.
    pub fn lock(&self) -> Guard<'_, T> {
        let mut state = lock(&self.state);
        state.waiting += 1;
        loop {
            if state.is_here
                && let Some(value) = state.value.take()
            {
                state.waiting -= 1;
                return Guard {
                    store: self,
                    value: Some(value),
                    is_changed: false,
                };
            }
            if let Some((lender, name)) = self.lender.as_ref().filter(|_| !state.is_here)
                && !std::mem::replace(&mut state.is_asked, true)
            {
                lender.ask(name);
            }
            let is_away = !state.is_here;
            let waited = self.news.wait_timeout(state, PATIENCE);
            let (next, end) = waited.unwrap_or_else(PoisonError::into_inner);
            state = next;
            if is_away && end.timed_out() && !state.is_here {
                state.is_here = true;
                state.value.get_or_insert_with(T::default);
            }
        }
    }

    /// Takes the value that was asked for, or gives it back if there is none.
    pub fn settle(&self, value: Option<&[u8]>) {
        match value {
            Some(value) => self.receive(value),
            None => self.release(),
        }
    }

    /// Takes the value that was asked for.
    fn receive(&self, bytes: &[u8]) {
        let mut state = lock(&self.state);
        state.is_asked = false;
        state.is_here = true;
        state.is_changed = false;
        state.value = Some(from_bytes(bytes).unwrap_or_default());
        self.news.notify_all();
    }

    /// Gives the value back as soon as nobody here uses it or waits for it.
    fn release(&self) {
        let mut state = lock(&self.state);
        state.is_wanted = true;
        self.hand_over(&mut state);
    }

    /// Lets others have a copy of the value if it changed, so that it is not
    /// lost with this process.
    pub fn save(&self) {
        let mut state = lock(&self.state);
        if state.is_here
            && state.is_changed
            && let Some((lender, name)) = &self.lender
            && let Some(value) = &state.value
        {
            lender.copy(name, to_bytes(value));
            state.is_changed = false;
        }
    }

    /// Gives the value back if it is wanted and free.
    fn hand_over(&self, state: &mut State<T>) {
        if !state.is_wanted || !state.is_here || state.waiting > 0 {
            return;
        }
        if let Some((lender, name)) = &self.lender
            && let Some(value) = &state.value
        {
            lender.give(name, to_bytes(value));
            (state.is_here, state.is_wanted, state.is_changed) = (false, false, false);
        }
    }
}

impl<T: Pack + Default> Deref for Guard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value.as_ref().expect("it is there until the end")
    }
}

impl<T: Pack + Default> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.is_changed = true;
        self.value.as_mut().expect("it is there until the end")
    }
}

impl<T: Pack + Default> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        let mut state = lock(&self.store.state);
        state.value = self.value.take();
        state.is_changed |= self.is_changed;
        self.store.hand_over(&mut state);
        self.store.news.notify_one();
        drop(state);
        if let Some((lender, _)) = self.store.lender.as_ref().filter(|_| self.is_changed) {
            lender.changed();
        }
    }
}

/// A value processes use in turns, as the process between them sees it.
#[derive(Default)]
struct Loan {
    /// What is known of the value.
    value: Vec<u8>,
    /// Who has it.
    holder: Option<u32>,
    /// Whether that one was asked to give it back.
    is_called: bool,
    /// Who wants it, in the order they asked.
    queue: VecDeque<u32>,
}

/// What a process is told about a value.
pub enum Lending {
    /// The value is its to use.
    Take(Vec<u8>),
    /// Others want the value.
    Return,
}

/// Who has which values.
#[derive(Default)]
pub struct Ledger {
    /// The values by name.
    loans: HashMap<String, Loan>,
}

impl Ledger {
    /// Notes that a process wants a value. Returns who is to be told what.
    pub fn ask(&mut self, name: &str, who: u32) -> Vec<(u32, Lending)> {
        let loan = self.loans.entry(name.to_owned()).or_default();
        if loan.holder != Some(who) && !loan.queue.contains(&who) {
            loan.queue.push_back(who);
        }
        loan.advance()
    }

    /// Takes a value back from a process.
    pub fn give(&mut self, name: &str, who: u32, value: Vec<u8>) -> Vec<(u32, Lending)> {
        let Some(loan) = self.loans.get_mut(name) else {
            return Vec::new();
        };
        if loan.holder != Some(who) {
            return Vec::new();
        }
        (loan.value, loan.holder, loan.is_called) = (value, None, false);
        loan.advance()
    }

    /// Takes a copy of a value from the process that has it.
    pub fn copy(&mut self, name: &str, who: u32, value: Vec<u8>) {
        if let Some(loan) = self.loans.get_mut(name)
            && loan.holder == Some(who)
        {
            loan.value = value;
        }
    }

    /// Notes that a process is gone. What it had goes on as it was known last.
    pub fn leave(&mut self, who: u32) -> Vec<(String, u32, Lending)> {
        let mut told = Vec::new();
        for (name, loan) in &mut self.loans {
            loan.queue.retain(|other| *other != who);
            if loan.holder == Some(who) {
                (loan.holder, loan.is_called) = (None, false);
            }
            let next = loan.advance().into_iter();
            told.extend(next.map(|(who, what)| (name.clone(), who, what)));
        }
        told
    }

    /// Forgets the values whose names begin with a text.
    pub fn forget(&mut self, start: &str) {
        self.loans.retain(|name, _| !name.starts_with(start));
    }

    /// Returns the names of the values that begin with a text.
    pub fn names(&self, start: &str) -> Vec<String> {
        let names = self.loans.keys().filter(|name| name.starts_with(start));
        names.cloned().collect()
    }
}

impl Loan {
    /// Lets the next process have the value if it is here, and asks for it back
    /// if somebody waits.
    fn advance(&mut self) -> Vec<(u32, Lending)> {
        let mut told = Vec::new();
        if self.holder.is_none()
            && let Some(next) = self.queue.pop_front()
        {
            self.holder = Some(next);
            told.push((next, Lending::Take(self.value.clone())));
        }
        if let Some(holder) = self.holder.filter(|_| !self.queue.is_empty())
            && !std::mem::replace(&mut self.is_called, true)
        {
            told.push((holder, Lending::Return));
        }
        told
    }
}
