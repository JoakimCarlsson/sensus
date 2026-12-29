//! Threads that work ahead of what is asked for, and what they make.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

/// Something that is made later, or turns out to be impossible.
#[derive(Debug)]
pub(crate) struct Later<T>(OnceLock<Option<T>>);

impl<T> Later<T> {
    /// Waits until it is made. Returns nothing if it cannot be.
    #[inline]
    pub fn wait(&self) -> Option<&T> {
        self.0.wait().as_ref()
    }

    /// Reports whether nobody has to wait for it anymore.
    pub fn is_settled(&self) -> bool {
        self.0.get().is_some()
    }
}

/// The duty to make something. Those who wait for it are told that it is
/// impossible if this goes away.
#[derive(Debug)]
pub(crate) struct Promise<T>(Arc<Later<T>>);

impl<T> Promise<T> {
    /// Makes a promise and what others can wait for.
    pub fn new() -> (Promise<T>, Arc<Later<T>>) {
        let later = Arc::new(Later(OnceLock::new()));
        (Promise(later.clone()), later)
    }

    /// Hands out what was made.
    pub fn keep(self, made: T) {
        let _ = self.0.0.set(Some(made));
    }
}

impl<T> Drop for Promise<T> {
    /// Says that it is impossible, unless it was made.
    fn drop(&mut self) {
        let _ = self.0.0.set(None);
    }
}

/// Something to do.
type Job = Box<dyn FnOnce() + Send>;

/// What threads have to do.
#[derive(Default)]
struct Queue {
    /// The jobs, which are begun in this order.
    jobs: VecDeque<Job>,
    /// Whether there will be no more.
    is_over: bool,
}

/// What a crew and its threads share.
#[derive(Default)]
struct Shared {
    /// The jobs.
    queue: Mutex<Queue>,
    /// Told when there is something new in the queue.
    news: Condvar,
}

impl Shared {
    /// Returns the queue.
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does jobs until there will be no more.
    fn work(&self) {
        loop {
            let queue = self
                .news
                .wait_while(self.lock(), |queue| queue.jobs.is_empty() && !queue.is_over);
            let job = queue
                .unwrap_or_else(PoisonError::into_inner)
                .jobs
                .pop_front();
            let Some(job) = job else {
                return;
            };
            job();
        }
    }
}

/// Threads that do jobs beside others. They end when this goes away, without
/// the jobs that were not begun.
///
/// A job may wait for what jobs added before it make, but not for others.
pub(crate) struct Crew {
    /// What the threads know.
    shared: Arc<Shared>,
    /// Whether there are any threads.
    has_threads: bool,
}

impl Crew {
    /// Starts some threads. If that is impossible, jobs are done where they are
    /// added.
    pub fn new(count: usize) -> Crew {
        let shared = Arc::new(Shared::default());
        let start = |_| {
            let shared = shared.clone();
            let thread = thread::Builder::new().name("video".to_owned());
            thread.spawn(move || shared.work()).is_ok()
        };
        let started = (0..count).map(start).filter(|is_there| *is_there).count();
        Crew {
            has_threads: started > 0,
            shared,
        }
    }

    /// Adds a job.
    pub fn add(&self, job: impl FnOnce() + Send + 'static) {
        if !self.has_threads {
            job();
            return;
        }
        self.shared.lock().jobs.push_back(Box::new(job));
        self.shared.news.notify_one();
    }

    /// Forgets the jobs that were not begun.
    pub fn clear(&self) {
        let jobs = std::mem::take(&mut self.shared.lock().jobs);
        drop(jobs);
    }
}

impl Drop for Crew {
    /// Lets the threads end.
    fn drop(&mut self) {
        let mut queue = self.shared.lock();
        queue.is_over = true;
        let jobs = std::mem::take(&mut queue.jobs);
        drop(queue);
        self.shared.news.notify_all();
        drop(jobs);
    }
}

/// Room that is used again.
#[derive(Debug)]
pub(crate) struct Shelf<T> {
    /// What nobody uses.
    free: Mutex<Vec<T>>,
    /// How much is kept.
    most: usize,
}

impl<T> Shelf<T> {
    /// Makes one that keeps up to `most` things.
    pub fn new(most: usize) -> Shelf<T> {
        Shelf {
            free: Mutex::new(Vec::new()),
            most,
        }
    }

    /// Takes something that fits. If nothing does, all is thrown away, since it
    /// is likely that nothing will.
    pub fn take(&self, fits: impl Fn(&T) -> bool) -> Option<T> {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        let found = free.iter().position(fits);
        if found.is_none() {
            let old = std::mem::take(&mut *free);
            drop(free);
            drop(old);
            return None;
        }
        found.map(|at| free.swap_remove(at))
    }

    /// Puts something back.
    pub fn put(&self, own: T) {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        if free.len() < self.most {
            free.push(own);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Jobs may wait for those before them, with any number of threads.
    #[test]
    fn does_jobs_that_need_others() {
        for count in 0..4 {
            let crew = Crew::new(count);
            let (promise, mut last) = Promise::new();
            promise.keep(0);
            for _ in 0..100 {
                let (promise, later) = Promise::new();
                let before = std::mem::replace(&mut last, later);
                crew.add(move || {
                    if let Some(own) = before.wait() {
                        promise.keep(own + 1);
                    }
                });
            }
            assert_eq!(last.wait(), Some(&100));
        }
    }

    /// Nobody waits for what will not be made.
    #[test]
    fn breaks_promises_that_go_away() {
        let (promise, later) = Promise::<u32>::new();
        drop(promise);
        assert!(later.is_settled());
        assert_eq!(later.wait(), None);
    }
}
