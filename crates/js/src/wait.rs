//! Threads that wait for others at an address of shared memory.

use crate::object::Obj;
use crate::vm::Vm;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Something that waits.
struct Waiter {
    /// The address.
    place: usize,
    /// Set once it was woken.
    signal: Arc<Signal>,
}

/// How a waiter learns that it was woken.
#[derive(Default)]
struct Signal {
    /// Whether it was.
    is_woken: Mutex<bool>,
    /// Wakes its thread.
    changed: Condvar,
}

/// Everything that waits, the first one first.
static WAITERS: Mutex<VecDeque<Waiter>> = Mutex::new(VecDeque::new());

/// Locks something. A thread that panicked does not matter.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns the number at an address, which has 4 or 8 bytes.
pub(crate) fn load(place: *mut u8, size: usize) -> i64 {
    unsafe {
        if size == 4 {
            (*place.cast::<AtomicI32>()).load(Ordering::SeqCst).into()
        } else {
            (*place.cast::<AtomicI64>()).load(Ordering::SeqCst)
        }
    }
}

/// Waits while the number at an address is the wanted one, for at most some
/// milliseconds. Returns what programs are told.
pub(crate) fn wait(place: *mut u8, size: usize, wanted: i64, limit: f64) -> &'static str {
    let signal = Arc::new(Signal::default());
    let mut waiters = lock(&WAITERS);
    if load(place, size) != wanted {
        return "not-equal";
    }
    waiters.push_back(Waiter {
        place: place as usize,
        signal: signal.clone(),
    });
    drop(waiters);
    let limit = Duration::from_secs_f64((limit / 1000.0).min(1e9));
    let guard = lock(&signal.is_woken);
    let waited = signal
        .changed
        .wait_timeout_while(guard, limit, |is_woken| !*is_woken);
    let (guard, _) = waited.unwrap_or_else(PoisonError::into_inner);
    drop(guard);
    lock(&WAITERS).retain(|waiter| !Arc::ptr_eq(&waiter.signal, &signal));
    if *lock(&signal.is_woken) {
        "ok"
    } else {
        "timed-out"
    }
}

/// Wakes at most `count` of those that wait at an address. Returns how many
/// were woken.
pub(crate) fn wake(place: usize, count: f64) -> usize {
    let mut waiters = lock(&WAITERS);
    let mut woken = 0;
    waiters.retain(|waiter| {
        if waiter.place != place || woken as f64 >= count {
            return true;
        }
        *lock(&waiter.signal.is_woken) = true;
        waiter.signal.changed.notify_all();
        woken += 1;
        false
    });
    woken
}

/// A promise that waits at an address.
pub struct AsyncWait {
    /// The promise.
    pub promise: Obj,
    /// How it learns that it was woken.
    signal: Arc<Signal>,
    /// When it stops waiting.
    until: Option<Instant>,
}

/// Lets a promise wait at an address.
pub(crate) fn add_async(vm: &Vm, place: usize, promise: Obj, limit: f64) {
    let signal = Arc::new(Signal::default());
    lock(&WAITERS).push_back(Waiter {
        place,
        signal: signal.clone(),
    });
    let until = (limit < 1e12).then(|| Instant::now() + Duration::from_secs_f64(limit / 1000.0));
    vm.state.waits.borrow_mut().push(AsyncWait {
        promise,
        signal,
        until,
    });
}

impl Vm {
    /// Resolves the promises of `Atomics.waitAsync` that were woken or waited
    /// long enough. Returns whether others still wait. The host calls this
    /// between tasks.
    pub fn poll_waits(&self) -> bool {
        let waits = self.state.waits.take();
        for wait in waits {
            let is_woken = *lock(&wait.signal.is_woken);
            let is_late = wait.until.is_some_and(|until| Instant::now() >= until);
            if !is_woken && !is_late {
                self.state.waits.borrow_mut().push(wait);
                continue;
            }
            lock(&WAITERS).retain(|waiter| !Arc::ptr_eq(&waiter.signal, &wait.signal));
            let how = if is_woken { "ok" } else { "timed-out" };
            self.resolve_promise(wait.promise, self.text(how));
        }
        !self.state.waits.borrow().is_empty()
    }
}
