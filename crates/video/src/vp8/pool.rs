//! Room for pictures that is used again, and threads that share their work.

use super::motion::SLACK;
use super::sample::Sample;
use crate::{Frame, Plane};
use std::sync::{Arc, Mutex};
use std::thread;

/// How many pictures nobody looks at are kept.
const MOST_FREE: usize = 3;

/// Pictures whose room is used again when nobody looks at them anymore.
#[derive(Default)]
pub(crate) struct Pool(Vec<Arc<Frame>>);

impl Pool {
    /// Returns a picture with room for one of the size of `like`, filled up to
    /// squares of 64 by 64 pixels. `halves` tells whether there are half as
    /// many samples of colour to the right and downwards. The samples may be
    /// any.
    pub fn take<P: Sample>(&mut self, like: Frame, halves: (bool, bool)) -> Frame {
        let is_free = |own: &Arc<Frame>| Arc::strong_count(own) == 1;
        let (width, height) = (like.width as usize, like.height as usize);
        let (width, height) = (width.next_multiple_of(64), height.next_multiple_of(64));
        let sizes = [(false, false), halves, halves].map(|(right, below)| {
            let stride = (width >> u32::from(right)) + 32;
            (stride, stride * (height >> u32::from(below)) + SLACK)
        });
        let is_alike = |own: &Arc<Frame>| {
            let planes = own.planes.iter().zip(sizes);
            own.planes.len() == 3
                && planes.into_iter().all(|(own, (stride, count))| {
                    own.stride == stride && P::of(&own.samples).len() == count
                })
        };
        let mut left = MOST_FREE;
        self.0.retain(|own| {
            if !is_free(own) {
                return true;
            }
            let is_kept = left > 0 && is_alike(own);
            left -= usize::from(is_kept);
            is_kept
        });
        let found = self.0.iter().position(is_free);
        if let Some(Ok(own)) = found.map(|at| Arc::try_unwrap(self.0.swap_remove(at))) {
            return Frame {
                planes: own.planes,
                ..like
            };
        }
        let planes = sizes.map(|(stride, count)| Plane {
            samples: P::pack(vec![P::default(); count]),
            stride,
        });
        Frame {
            planes: planes.into(),
            ..like
        }
    }

    /// Shares a picture and remembers its room.
    pub fn share(&mut self, frame: Frame) -> Arc<Frame> {
        let frame = Arc::new(frame);
        self.0.push(frame.clone());
        frame
    }
}

/// Does jobs on so many threads, of which the own one is the first. They are
/// begun in their order. `make` returns what does the jobs of a thread.
pub(crate) fn share_out<T, W: FnMut(T)>(
    threads: usize,
    jobs: impl Iterator<Item = T> + Send,
    make: impl Fn() -> W + Sync,
) {
    let jobs = Mutex::new(jobs);
    let next = || jobs.lock().ok()?.next();
    let run = || std::iter::from_fn(next).for_each(make());
    thread::scope(|scope| {
        for _ in 1..threads {
            drop(thread::Builder::new().spawn_scoped(scope, run));
        }
        run();
    });
}
