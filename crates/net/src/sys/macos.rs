//! Waiting for sockets with kqueue.

use super::{Interest, Readiness, unix::check};
use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::Duration;

/// A change or an event as the kernel reads and writes it.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawEvent {
    /// The file.
    file: usize,
    /// What is waited for.
    filter: i16,
    /// What to do, or what else happened.
    flags: u16,
    /// More flags.
    more: u32,
    /// How much there is.
    count: isize,
    /// The value given at registration.
    data: *mut c_void,
}

/// A time as the kernel reads it.
#[repr(C)]
struct Time {
    /// The seconds.
    seconds: i64,
    /// The nanoseconds that are left.
    nanoseconds: i64,
}

unsafe extern "C" {
    fn kqueue() -> i32;
    fn kevent(
        queue: i32,
        changes: *const RawEvent,
        change_count: i32,
        events: *mut RawEvent,
        event_count: i32,
        timeout: *const Time,
    ) -> i32;
}

const READ: i16 = -1;
const WRITE: i16 = -2;
const ADD: u16 = 1;
const DELETE: u16 = 2;
const END: u16 = 0x8000;
const ENOENT: i32 = 2;

/// Nothing that happened.
const NOTHING: RawEvent = RawEvent {
    file: 0,
    filter: 0,
    flags: 0,
    more: 0,
    count: 0,
    data: null_mut(),
};

/// Waits for many sockets at once.
pub struct Poller {
    /// The queue.
    fd: OwnedFd,
    /// Room for events.
    events: Vec<RawEvent>,
}

unsafe impl Send for Poller {}

impl Poller {
    /// Creates a poller without sockets.
    ///
    /// # Errors
    ///
    /// Fails when the process has too many open files.
    pub fn new() -> io::Result<Self> {
        let fd = check(unsafe { kqueue() })?;
        Ok(Poller {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            events: vec![NOTHING; 256],
        })
    }

    /// Starts to watch a socket.
    ///
    /// # Errors
    ///
    /// Fails when the system has no room for it.
    pub fn add(&self, source: &impl AsRawFd, token: u64, interest: Interest) -> io::Result<()> {
        for (filter, is_wanted) in [(READ, interest.read), (WRITE, interest.write)] {
            let change = RawEvent {
                file: source.as_raw_fd() as usize,
                filter,
                flags: if is_wanted { ADD } else { DELETE },
                data: token as usize as *mut c_void,
                ..NOTHING
            };
            let queue = self.fd.as_raw_fd();
            match check(unsafe { kevent(queue, &change, 1, null_mut(), 0, null()) }) {
                Err(error) if is_wanted || error.raw_os_error() != Some(ENOENT) => {
                    return Err(error);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Changes what to wait for on a socket.
    ///
    /// # Errors
    ///
    /// Fails when the system has no room for it.
    pub fn change(&self, source: &impl AsRawFd, token: u64, interest: Interest) -> io::Result<()> {
        self.add(source, token, interest)
    }

    /// Ends the watch of the socket with a number, which must be told when it is
    /// closed. The kernel notices that by itself.
    pub fn forget(&self, _: u64) {}

    /// Waits until a socket is ready or the time is over, and adds what is
    /// ready to `out`.
    ///
    /// # Errors
    ///
    /// Fails when the system does; signals only end the wait.
    pub fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<Readiness>) -> io::Result<()> {
        let timeout = timeout.map(|timeout| Time {
            seconds: timeout.as_secs().min(1 << 30) as i64,
            nanoseconds: timeout.subsec_nanos().into(),
        });
        let timeout = timeout.as_ref().map_or(null(), std::ptr::from_ref);
        let (events, room) = (self.events.as_mut_ptr(), self.events.len() as i32);
        let count = unsafe { kevent(self.fd.as_raw_fd(), null(), 0, events, room, timeout) };
        let count = match check(count) {
            Ok(count) => count as usize,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => 0,
            Err(error) => return Err(error),
        };
        out.extend(self.events[..count].iter().map(|event| Readiness {
            token: event.data as usize as u64,
            read: event.filter == READ || event.flags & END != 0,
            write: event.filter == WRITE,
        }));
        Ok(())
    }
}

/// Ends the wait of a [`Poller`] from another thread.
#[derive(Clone)]
pub struct Waker(Arc<(UnixStream, UnixStream)>);

impl Waker {
    /// Creates a waker; watch it like a socket.
    ///
    /// # Errors
    ///
    /// Fails when the process has too many open files.
    pub fn new() -> io::Result<Self> {
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        writer.set_nonblocking(true)?;
        Ok(Waker(Arc::new((reader, writer))))
    }

    /// Ends the current or next wait.
    pub fn wake(&self) {
        let _ = (&self.0.1).write(&[1]);
    }

    /// Makes the waker ready for the next use.
    pub fn reset(&self) {
        let mut bytes = [0; 64];
        while matches!((&self.0.0).read(&mut bytes), Ok(64)) {}
    }
}

impl AsRawFd for Waker {
    fn as_raw_fd(&self) -> RawFd {
        self.0.0.as_raw_fd()
    }
}
