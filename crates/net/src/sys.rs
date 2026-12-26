//! Waiting for sockets with epoll.

use std::ffi::c_void;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::time::Duration;

/// An event as the kernel writes it.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct RawEvent {
    /// What happened.
    events: u32,
    /// The value given at registration.
    data: u64,
}

unsafe extern "C" {
    fn epoll_create1(flags: i32) -> i32;
    fn epoll_ctl(epoll: i32, operation: i32, fd: i32, event: *mut RawEvent) -> i32;
    fn epoll_wait(epoll: i32, events: *mut RawEvent, count: i32, timeout: i32) -> i32;
    fn eventfd(value: u32, flags: i32) -> i32;
    fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
    fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn connect(fd: i32, address: *const u8, length: u32) -> i32;
}

const CLOEXEC: i32 = 0o2_000_000;
const NONBLOCK: i32 = 0o4000;
const IN: u32 = 1;
const OUT: u32 = 4;
const ERR: u32 = 8;
const HUP: u32 = 0x10;
const RDHUP: u32 = 0x2000;
const EINPROGRESS: i32 = 115;

/// Turns a negative result into the last error.
fn check(result: i32) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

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

/// Waits for many sockets at once.
pub struct Poller {
    /// The epoll instance.
    fd: OwnedFd,
    /// Room for events.
    events: Vec<RawEvent>,
}

impl Poller {
    /// Creates a poller without sockets.
    ///
    /// # Errors
    ///
    /// Fails when the process has too many open files.
    pub fn new() -> io::Result<Self> {
        let fd = check(unsafe { epoll_create1(CLOEXEC) })?;
        Ok(Poller {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            events: vec![RawEvent { events: 0, data: 0 }; 256],
        })
    }

    /// Runs one registration call.
    fn control(&self, operation: i32, fd: RawFd, token: u64, interest: Interest) -> io::Result<()> {
        let mut event = RawEvent {
            events: if interest.read { IN | RDHUP } else { 0 }
                | if interest.write { OUT } else { 0 },
            data: token,
        };
        check(unsafe { epoll_ctl(self.fd.as_raw_fd(), operation, fd, &raw mut event) }).map(drop)
    }

    /// Starts to watch a socket. Closing it ends that.
    ///
    /// # Errors
    ///
    /// Fails when the socket is watched already.
    pub fn add(&self, source: &impl AsRawFd, token: u64, interest: Interest) -> io::Result<()> {
        self.control(1, source.as_raw_fd(), token, interest)
    }

    /// Changes what to wait for on a socket.
    ///
    /// # Errors
    ///
    /// Fails when the socket is not watched.
    pub fn change(&self, source: &impl AsRawFd, token: u64, interest: Interest) -> io::Result<()> {
        self.control(3, source.as_raw_fd(), token, interest)
    }

    /// Waits until a socket is ready or the time is over, and adds what is
    /// ready to `out`.
    ///
    /// # Errors
    ///
    /// Fails when the system does; signals only end the wait.
    pub fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<Readiness>) -> io::Result<()> {
        let timeout = timeout.map_or(-1, |timeout| {
            timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32
        });
        let (events, room) = (self.events.as_mut_ptr(), self.events.len() as i32);
        let count = unsafe { epoll_wait(self.fd.as_raw_fd(), events, room, timeout) };
        let count = match check(count) {
            Ok(count) => count as usize,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => 0,
            Err(error) => return Err(error),
        };
        out.extend(self.events[..count].iter().map(|event| Readiness {
            token: event.data,
            read: event.events & (IN | RDHUP | HUP | ERR) != 0,
            write: event.events & (OUT | HUP | ERR) != 0,
        }));
        Ok(())
    }
}

/// Ends the wait of a [`Poller`] from another thread.
#[derive(Clone)]
pub struct Waker(Arc<OwnedFd>);

impl Waker {
    /// Creates a waker; watch it like a socket.
    ///
    /// # Errors
    ///
    /// Fails when the process has too many open files.
    pub fn new() -> io::Result<Self> {
        let fd = check(unsafe { eventfd(0, CLOEXEC | NONBLOCK) })?;
        Ok(Waker(Arc::new(unsafe { OwnedFd::from_raw_fd(fd) })))
    }

    /// Ends the current or next wait.
    pub fn wake(&self) {
        let one = 1u64.to_ne_bytes();
        unsafe { write(self.0.as_raw_fd(), one.as_ptr().cast(), 8) };
    }

    /// Makes the waker ready for the next use.
    pub fn reset(&self) {
        let mut value = [0; 8];
        unsafe { read(self.0.as_raw_fd(), value.as_mut_ptr().cast(), 8) };
    }
}

impl AsRawFd for Waker {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// Begins to connect without waiting for the result.
///
/// # Errors
///
/// Fails when the address cannot be reached at all.
pub(crate) fn start_connect(address: SocketAddr) -> io::Result<TcpStream> {
    let mut raw = [0u8; 28];
    raw[2..4].copy_from_slice(&address.port().to_be_bytes());
    let (family, length) = match address {
        SocketAddr::V4(address) => {
            raw[4..8].copy_from_slice(&address.ip().octets());
            (2u16, 16)
        }
        SocketAddr::V6(address) => {
            raw[8..24].copy_from_slice(&address.ip().octets());
            raw[24..28].copy_from_slice(&address.scope_id().to_ne_bytes());
            (10u16, 28)
        }
    };
    raw[..2].copy_from_slice(&family.to_ne_bytes());
    let fd = check(unsafe { socket(family.into(), 1 | CLOEXEC | NONBLOCK, 0) })?;
    let stream = unsafe { TcpStream::from_raw_fd(fd) };
    match check(unsafe { connect(fd, raw.as_ptr(), length) }) {
        Err(error) if error.raw_os_error() != Some(EINPROGRESS) => Err(error),
        _ => Ok(stream),
    }
}
