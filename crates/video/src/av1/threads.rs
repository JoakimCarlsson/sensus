//! Work on several processors at once.

use std::sync::{Mutex, PoisonError};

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
    let work = || {
        let mut state = start();
        loop {
            let next = jobs.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some(job) = next else {
                break;
            };
            run(&mut state, job);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(work);
        }
        work();
    });
}

/// Returns how many threads are worth it for a frame of some pixels.
pub(super) fn count(pixels: usize) -> usize {
    let most = std::thread::available_parallelism().map_or(1, usize::from);
    (pixels / 100_000 + 1).min(most).min(16)
}
