//! Threads for pages. They are used again, since what a thread learns about
//! style sheets, names and letters serves the next page as well.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use web::shared::lock;

/// The size of the stack of a page.
const STACK_SIZE: usize = 16 * 1024 * 1024;
/// How many threads wait for more work.
const MOST_IDLE: usize = 4;

/// What a thread does until a page is gone.
type Work = Box<dyn FnOnce() + Send>;

/// The threads of a browser.
#[derive(Default)]
pub struct Crew {
    /// Leads to those that have nothing to do.
    idle: Arc<Mutex<Vec<Sender<Work>>>>,
}

impl Crew {
    /// Runs something in a thread of its own.
    ///
    /// # Errors
    ///
    /// Fails when there are too many threads.
    pub fn run(&self, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let mut work: Work = Box::new(work);
        while let Some(thread) = lock(&self.idle).pop() {
            match thread.send(work) {
                Ok(()) => return Ok(()),
                Err(back) => work = back.0,
            }
        }
        let idle = Arc::downgrade(&self.idle);
        let (sender, receiver) = channel::<Work>();
        let follow = move || {
            work();
            loop {
                time::clock::reset();
                let Some(idle) = idle.upgrade() else { return };
                {
                    let mut idle = lock(&idle);
                    if idle.len() >= MOST_IDLE {
                        return;
                    }
                    idle.push(sender.clone());
                }
                drop(idle);
                let Ok(work) = receiver.recv() else { return };
                work();
            }
        };
        let thread = std::thread::Builder::new().name("page".to_owned());
        thread.stack_size(STACK_SIZE).spawn(follow).map(drop)
    }
}
