//! Threads that help with drawing while a caller waits for them.

use std::sync::OnceLock;
use std::thread::{Builder, available_parallelism, scope};

/// Returns how many threads could run at once when this was asked first.
pub fn processors() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| available_parallelism().map_or(1, usize::from))
}

/// Runs something on up to `helpers` other threads while the caller does its
/// own part, and returns when all are done. What the helpers run has to look
/// for its share by itself: it runs less often than asked for if the system has
/// no more threads.
pub fn share(helpers: usize, work: &(dyn Fn() + Sync), own: impl FnOnce()) {
    if helpers == 0 {
        own();
        return;
    }
    scope(|threads| {
        for _ in 0..helpers {
            let name = Builder::new().name("gl".into());
            if name.spawn_scoped(threads, work).is_err() {
                break;
            }
        }
        own();
    });
}

#[cfg(test)]
mod tests {
    use super::share;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// All of the work is done when the call ends, however often it happens.
    #[test]
    fn does_all() {
        for helpers in [0, 1, 3, 8] {
            for _ in 0..200 {
                let (next, sum) = (AtomicUsize::new(0), AtomicUsize::new(0));
                let work = || {
                    loop {
                        let own = next.fetch_add(1, Ordering::Relaxed);
                        if own >= 100 {
                            return;
                        }
                        sum.fetch_add(own, Ordering::Relaxed);
                    }
                };
                share(helpers, &work, work);
                assert_eq!(sum.load(Ordering::Relaxed), 4950);
            }
        }
    }
}
