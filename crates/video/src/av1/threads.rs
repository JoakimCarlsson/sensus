//! Work on several processors at once.

use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, PoisonError};
use std::thread::LocalKey;

/// Runs jobs on up to some number of threads, the first ones first. Each
/// thread has a state of its own.
pub(super) fn each<J: Send, S>(
    jobs: Vec<J>,
    threads: usize,
    start: impl Fn() -> S + Sync,
    run: impl Fn(&mut S, J) + Sync,
) {
    let threads = threads.min(jobs.len());
    if threads <= 1 {
        let mut state = start();
        jobs.into_iter().for_each(|job| run(&mut state, job));
        return;
    }
    let jobs = Mutex::new(jobs.into_iter());
    let next = || {
        let mut jobs = jobs.lock().unwrap_or_else(PoisonError::into_inner);
        jobs.next()
    };
    crate::help::share(threads - 1, &|| {
        let Some(first) = next() else {
            return;
        };
        let mut state = start();
        run(&mut state, first);
        std::iter::from_fn(next).for_each(|job| run(&mut state, job));
    });
}

/// Where a thread keeps its room.
pub(super) type Home<S> = Cell<Option<S>>;

/// Room a thread works in, which it keeps for the next time.
pub(super) struct Kept<S: 'static> {
    /// The room, until it is given back.
    room: Option<S>,
    /// Where the thread keeps it.
    home: &'static LocalKey<Cell<Option<S>>>,
}

/// Returns the room a thread kept if it is of use, or makes some.
pub(super) fn kept<S>(
    home: &'static LocalKey<Cell<Option<S>>>,
    is_fit: impl Fn(&S) -> bool,
    make: impl Fn() -> S,
) -> Kept<S> {
    let old = home.take().filter(is_fit);
    Kept {
        room: Some(old.unwrap_or_else(make)),
        home,
    }
}

impl<S> Deref for Kept<S> {
    type Target = S;

    fn deref(&self) -> &S {
        self.room.as_ref().expect("it was not given back")
    }
}

impl<S> DerefMut for Kept<S> {
    fn deref_mut(&mut self) -> &mut S {
        self.room.as_mut().expect("it was not given back")
    }
}

impl<S> Drop for Kept<S> {
    /// Gives the room back, unless work in it was cut short.
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let room = self.room.take();
            let _ = self.home.try_with(|home| home.set(room));
        }
    }
}

/// Returns how many threads are worth it for a frame of some pixels.
pub(super) fn count(pixels: usize) -> usize {
    let most = std::thread::available_parallelism().map_or(1, usize::from);
    (pixels / 100_000 + 1).min(most).min(16)
}
