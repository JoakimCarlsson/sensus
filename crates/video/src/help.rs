//! Threads that help others with their work. All decoders share them, so that
//! many of them at once do not ask for more than the processors can do.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

/// How long a thread waits for work before it ends.
const PATIENCE: Duration = Duration::from_millis(500);

/// Work that threads may take part in. It lives as long as its [`Call`].
type Work = &'static (dyn Fn() + Sync);

/// Someone who asks for help.
struct Request {
    /// Tells requests apart.
    number: u64,
    /// What every thread does.
    work: Work,
    /// How many more threads may begin.
    left: usize,
    /// How many are at it.
    active: usize,
    /// Whether one of them panicked.
    is_broken: bool,
}

/// All helpers and those who ask for them.
struct Helpers {
    /// The requests, the oldest first.
    requests: Vec<Request>,
    /// How many threads there are.
    count: usize,
    /// How many of them wait for work.
    idle: usize,
    /// The number of the next request.
    next: u64,
}

/// The helpers of this process.
static HELPERS: Mutex<Helpers> = Mutex::new(Helpers {
    requests: Vec::new(),
    count: 0,
    idle: 0,
    next: 0,
});

/// Told when there is a request.
static NEWS: Condvar = Condvar::new();

/// Told when a helper is done with a request.
static DONE: Condvar = Condvar::new();

/// Returns the helpers.
fn lock() -> MutexGuard<'static, Helpers> {
    HELPERS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Helpers {
    /// Returns a request that is not over.
    fn find(&mut self, number: u64) -> Option<&mut Request> {
        self.requests.iter_mut().find(|own| own.number == number)
    }
}

/// Helps with requests until there are none for a while.
fn help() {
    let mut own = lock();
    loop {
        if let Some(request) = own.requests.iter_mut().find(|own| own.left > 0) {
            request.left -= 1;
            request.active += 1;
            let (number, work) = (request.number, request.work);
            drop(own);
            let is_broken = catch_unwind(AssertUnwindSafe(work)).is_err();
            own = lock();
            if let Some(request) = own.find(number) {
                request.active -= 1;
                request.is_broken |= is_broken;
                if request.active == 0 {
                    DONE.notify_all();
                }
            }
            continue;
        }
        own.idle += 1;
        let (woken, waited) = NEWS
            .wait_timeout(own, PATIENCE)
            .unwrap_or_else(PoisonError::into_inner);
        own = woken;
        own.idle -= 1;
        if waited.timed_out() && own.requests.iter().all(|own| own.left == 0) {
            own.count -= 1;
            return;
        }
    }
}

/// A request that is over when this goes away.
struct Call(u64);

impl Drop for Call {
    /// Lets no more threads begin and waits for those that did.
    fn drop(&mut self) {
        let mut own = lock();
        while let Some(request) = own.find(self.0) {
            request.left = 0;
            if request.active == 0 {
                let is_broken = request.is_broken;
                own.requests.retain(|own| own.number != self.0);
                drop(own);
                assert!(
                    !is_broken || thread::panicking(),
                    "a thread that helped panicked"
                );
                return;
            }
            own = DONE.wait(own).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Does work on this thread and on up to `helpers` others that have nothing
/// else to do. Returns when all of them are done with it.
///
/// # Panics
///
/// Panics if the work does on any thread.
pub(crate) fn share(helpers: usize, work: &(dyn Fn() + Sync)) {
    if helpers == 0 {
        work();
        return;
    }
    // SAFETY: `Call` removes the request and waits for all who began before
    // this function is left.
    let lasting = unsafe { std::mem::transmute::<&(dyn Fn() + Sync), Work>(work) };
    let most = thread::available_parallelism().map_or(0, |own| own.get() - 1);
    let mut own = lock();
    let number = own.next;
    own.next += 1;
    own.requests.push(Request {
        number,
        work: lasting,
        left: helpers,
        active: 0,
        is_broken: false,
    });
    let call = Call(number);
    let woken = own.idle.min(helpers);
    let started = (helpers - woken).min(most.saturating_sub(own.count));
    own.count += started;
    drop(own);
    for _ in 0..woken {
        NEWS.notify_one();
    }
    for _ in 0..started {
        if thread::Builder::new().spawn(help).is_err() {
            lock().count -= 1;
        }
    }
    work();
    drop(call);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// All who ask at once get their work done, whoever helps.
    #[test]
    fn shares_work() {
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..200 {
                        let (next, sum) = (AtomicUsize::new(0), AtomicUsize::new(0));
                        share(3, &|| {
                            loop {
                                let own = next.fetch_add(1, Ordering::Relaxed);
                                if own >= 100 {
                                    break;
                                }
                                sum.fetch_add(own, Ordering::Relaxed);
                            }
                        });
                        assert_eq!(sum.into_inner(), 4950);
                    }
                });
            }
        });
    }

    /// Whoever asked learns that a helper panicked.
    #[test]
    fn passes_panics_on() {
        let own = thread::current().id();
        let has_helped = AtomicUsize::new(0);
        let tried = catch_unwind(AssertUnwindSafe(|| {
            share(1, &|| {
                if thread::current().id() != own {
                    has_helped.store(1, Ordering::Release);
                    panic!("on purpose");
                }
                while has_helped.load(Ordering::Acquire) == 0 {
                    thread::yield_now();
                }
            });
        }));
        assert_eq!(
            tried.is_err(),
            thread::available_parallelism().is_ok_and(|own| own.get() > 1)
        );
    }
}
