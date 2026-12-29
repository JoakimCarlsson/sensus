//! Waiting for many sockets at once, and connecting without waiting, with the
//! calls of each system.

#[cfg(not(target_os = "macos"))]
use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as own;
#[cfg(target_os = "macos")]
use macos as own;
#[cfg(windows)]
use windows as own;

pub use own::{Poller, Waker};
#[cfg(unix)]
pub(crate) use unix::start_connect;
#[cfg(windows)]
pub(crate) use windows::start_connect;

/// What to wait for on a socket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Interest {
    /// Whether to wake up when there is data to read.
    pub read: bool,
    /// Whether to wake up when there is room to write.
    pub write: bool,
}

/// What a socket is ready for.
#[derive(Clone, Copy, Debug)]
pub struct Readiness {
    /// The number the socket was registered with.
    pub token: u64,
    /// Whether reading gives data, an end or an error.
    pub read: bool,
    /// Whether writing makes progress or gives an error.
    pub write: bool,
}

/// Returns a time in milliseconds, rounded up, or -1 for none.
#[cfg(not(target_os = "macos"))]
fn milliseconds(timeout: Option<Duration>) -> i32 {
    timeout.map_or(-1, |timeout| {
        timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32
    })
}
