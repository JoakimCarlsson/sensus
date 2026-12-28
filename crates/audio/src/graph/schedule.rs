//! When sources begin and end.

use super::bus::QUANTUM;
use super::{Env, News};

/// Fractions of a sample smaller than one of so many do not count.
const FINENESS: f64 = 1024.0;

/// Returns the first frame that is not before a time.
pub fn frame_at(time: f64, rate: f64) -> f64 {
    ((time * rate * FINENESS).round() / FINENESS).ceil()
}

/// The part of a quantum in which a source plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// The first sample.
    pub from: usize,
    /// The first sample after it.
    pub to: usize,
}

/// When a source plays.
#[derive(Clone, Copy, Debug, Default)]
pub struct Schedule {
    /// When it begins, in seconds.
    pub start: Option<f64>,
    /// When it ends.
    pub stop: Option<f64>,
    /// Whether it ended.
    is_over: bool,
}

impl Schedule {
    /// Reports whether it was started and did not end.
    pub fn is_playing(&self) -> bool {
        self.start.is_some() && !self.is_over
    }

    /// Ends it and tells the page.
    pub fn finish(&mut self, env: &mut Env<'_>) {
        if !std::mem::replace(&mut self.is_over, true) {
            env.news.push(News::Ended(env.node));
        }
    }

    /// Returns the part of the quantum it plays in, or nothing if it does not.
    /// It ends once the time to stop has come.
    pub fn window(&mut self, env: &mut Env<'_>) -> Option<Window> {
        let start = self.start.filter(|_| !self.is_over)?;
        let begin = env.frame as f64;
        let from = frame_at(start.max(0.0), env.rate) - begin;
        let mut to = QUANTUM as f64;
        if let Some(stop) = self.stop {
            to = to.min(frame_at(stop, env.rate) - begin);
            if to <= 0.0 {
                self.finish(env);
                return None;
            }
            if frame_at(stop, env.rate) <= begin + QUANTUM as f64 {
                self.finish(env);
            }
        }
        let from = from.max(0.0);
        (from < to).then_some(Window {
            from: from as usize,
            to: to as usize,
        })
    }

    /// Reports whether the time to stop has passed, and ends it then.
    pub fn expire(&mut self, env: &Env<'_>) -> bool {
        let is_due = self
            .stop
            .is_some_and(|stop| frame_at(stop, env.rate) <= env.frame as f64);
        if !is_due || !self.is_playing() {
            return false;
        }
        self.is_over = true;
        true
    }

    /// Ends it without telling anybody, because the caller does.
    pub fn close(&mut self) {
        self.is_over = true;
    }
}
