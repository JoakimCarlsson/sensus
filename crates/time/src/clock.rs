//! The clock pages see. It can be moved ahead when nothing outside of a page
//! could tell the difference, so that nobody has to wait for timers.

use std::cell::Cell;
use std::time::{Duration, Instant, SystemTime};

thread_local! {
    /// How far the clock of this thread is ahead.
    static AHEAD: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    /// The date it began with and when, if that was chosen.
    static CHOSEN: Cell<Option<(Duration, Instant)>> = const { Cell::new(None) };
}

/// Returns the current moment.
#[inline]
pub fn now() -> Instant {
    Instant::now() + AHEAD.get()
}

/// Returns the moment this clock shows at one of the clock of the system.
#[inline]
pub fn shown(moment: Instant) -> Instant {
    moment + AHEAD.get()
}

/// Returns the time since a moment.
#[inline]
pub fn since(start: Instant) -> Duration {
    now().saturating_duration_since(start)
}

/// Returns the time since 1970.
pub fn date() -> Duration {
    if let Some((date, start)) = CHOSEN.get() {
        return date + since(start);
    }
    let real = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    real.unwrap_or_default() + AHEAD.get()
}

/// Moves the clock of this thread ahead.
pub fn skip(time: Duration) {
    AHEAD.set(AHEAD.get() + time);
}

/// Sets the date of this thread, as the time since 1970.
pub fn set_date(date: Duration) {
    CHOSEN.set(Some((date, now())));
}

/// Lets the clock of this thread show the real time again.
pub fn reset() {
    AHEAD.set(Duration::ZERO);
    CHOSEN.set(None);
}
