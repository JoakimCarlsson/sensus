//! Waiting for sockets with `WSAPoll`.

use super::{Interest, Readiness, milliseconds};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
use std::ptr::null;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// A socket as the system reads it, and what happened there.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawPoll {
    /// The socket.
    socket: usize,
    /// What is waited for.
    wanted: i16,
    /// What happened.
    seen: i16,
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAPoll(sockets: *mut RawPoll, count: u32, timeout: i32) -> i32;
    fn WSASocketW(
        family: i32,
        kind: i32,
        protocol: i32,
        information: *const u8,
        group: u32,
        flags: u32,
    ) -> usize;
    fn connect(socket: usize, address: *const u8, length: i32) -> i32;
}

const IN: i16 = 0x100;
const OUT: i16 = 0x10;
const ERR: i16 = 1;
const HUP: i16 = 2;
const GONE: i16 = 4;
const FAMILY_4: u16 = 2;
const FAMILY_6: u16 = 23;
const OVERLAPPED_NOT_INHERITED: u32 = 0x81;
const WOULD_BLOCK: i32 = 10035;

/// Returns what the system is to wait for.
fn wanted(interest: Interest) -> i16 {
    let read = if interest.read { IN } else { 0 };
    let write = if interest.write { OUT } else { 0 };
    read | write
}

/// Waits for many sockets at once.
pub struct Poller {
    /// The sockets with their numbers.
    sockets: Mutex<(Vec<RawPoll>, Vec<u64>)>,
}

impl Poller {
    /// Creates a poller without sockets.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn new() -> io::Result<Self> {
        Ok(Poller {
            sockets: Mutex::default(),
        })
    }

    /// Starts to watch a socket.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn add(&self, source: &impl AsRawSocket, token: u64, interest: Interest) -> io::Result<()> {
        self.forget(token);
        let mut sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        sockets.0.push(RawPoll {
            socket: source.as_raw_socket() as usize,
            wanted: wanted(interest),
            seen: 0,
        });
        sockets.1.push(token);
        Ok(())
    }

    /// Changes what to wait for on a socket.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn change(&self, _: &impl AsRawSocket, token: u64, interest: Interest) -> io::Result<()> {
        let mut sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = sockets.1.iter().position(|own| *own == token) {
            sockets.0[at].wanted = wanted(interest);
        }
        Ok(())
    }

    /// Ends the watch of the socket with a number, which must be told when it is
    /// closed.
    pub fn forget(&self, token: u64) {
        let mut sockets = self.sockets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = sockets.1.iter().position(|own| *own == token) {
            sockets.0.swap_remove(at);
            sockets.1.swap_remove(at);
        }
    }

    /// Waits until a socket is ready or the time is over, and adds what is
    /// ready to `out`.
    ///
    /// # Errors
    ///
    /// Fails when the system does.
    pub fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<Readiness>) -> io::Result<()> {
        let timeout = milliseconds(timeout);
        let sockets = self.sockets.get_mut();
        let (sockets, tokens) = sockets.unwrap_or_else(PoisonError::into_inner);
        let count = sockets.len() as u32;
        if unsafe { WSAPoll(sockets.as_mut_ptr(), count, timeout) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut gone = Vec::new();
        for (own, token) in sockets.iter().zip(&*tokens) {
            if own.seen & GONE != 0 {
                gone.push(*token);
            } else if own.seen != 0 {
                out.push(Readiness {
                    token: *token,
                    read: own.seen & (IN | HUP | ERR) != 0,
                    write: own.seen & (OUT | HUP | ERR) != 0,
                });
            }
        }
        gone.into_iter().for_each(|token| self.forget(token));
        Ok(())
    }
}

/// Ends the wait of a [`Poller`] from another thread.
#[derive(Clone)]
pub struct Waker(Arc<(TcpStream, TcpStream)>);

impl Waker {
    /// Creates a waker; watch it like a socket. It is a connection of the
    /// program with itself, as only sockets can be waited for.
    ///
    /// # Errors
    ///
    /// Fails when the process has too many open sockets.
    pub fn new() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let writer = TcpStream::connect(listener.local_addr()?)?;
        let own = writer.local_addr()?;
        let reader = loop {
            let (reader, from) = listener.accept()?;
            if from == own {
                break reader;
            }
        };
        reader.set_nonblocking(true)?;
        writer.set_nonblocking(true)?;
        writer.set_nodelay(true)?;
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

impl AsRawSocket for Waker {
    fn as_raw_socket(&self) -> RawSocket {
        self.0.0.as_raw_socket()
    }
}

/// Begins to connect without waiting for the result. The standard library must
/// have used a socket before, which a [`Waker`] sees to.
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
            (FAMILY_4, 16)
        }
        SocketAddr::V6(address) => {
            raw[8..24].copy_from_slice(&address.ip().octets());
            raw[24..28].copy_from_slice(&address.scope_id().to_ne_bytes());
            (FAMILY_6, 28)
        }
    };
    raw[..2].copy_from_slice(&family.to_ne_bytes());
    let flags = OVERLAPPED_NOT_INHERITED;
    let socket = unsafe { WSASocketW(family.into(), 1, 6, null(), 0, flags) };
    if socket == usize::MAX {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { TcpStream::from_raw_socket(socket as RawSocket) };
    stream.set_nonblocking(true)?;
    if unsafe { connect(socket, raw.as_ptr(), length) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(WOULD_BLOCK) {
            return Err(error);
        }
    }
    Ok(stream)
}
