//! What systems like Unix have in common.

use std::io;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::FromRawFd;

unsafe extern "C" {
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn connect(fd: i32, address: *const u8, length: u32) -> i32;
    #[cfg(target_os = "macos")]
    fn fcntl(fd: i32, command: i32, ...) -> i32;
}

/// The number of IPv6, that a connection is on its way, and what a socket is
/// made with besides its kind so that other programs do not get it.
#[cfg(target_os = "linux")]
const FAMILY_6: u8 = 10;
#[cfg(target_os = "linux")]
const EINPROGRESS: i32 = 115;
#[cfg(target_os = "linux")]
const CLOEXEC: i32 = 0o2_000_000;
#[cfg(target_os = "macos")]
const FAMILY_6: u8 = 30;
#[cfg(target_os = "macos")]
const EINPROGRESS: i32 = 36;
#[cfg(target_os = "macos")]
const CLOEXEC: i32 = 0;

/// Turns a negative result into the last error.
pub(super) fn check(result: i32) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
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
            (2, 16)
        }
        SocketAddr::V6(address) => {
            raw[8..24].copy_from_slice(&address.ip().octets());
            raw[24..28].copy_from_slice(&address.scope_id().to_ne_bytes());
            (FAMILY_6, 28)
        }
    };
    let head = match cfg!(target_os = "macos") {
        true => [length, family],
        false => u16::from(family).to_ne_bytes(),
    };
    raw[..2].copy_from_slice(&head);
    let fd = check(unsafe { socket(family.into(), 1 | CLOEXEC, 0) })?;
    let stream = unsafe { TcpStream::from_raw_fd(fd) };
    #[cfg(target_os = "macos")]
    check(unsafe { fcntl(fd, 2, 1) })?;
    stream.set_nonblocking(true)?;
    match check(unsafe { connect(fd, raw.as_ptr(), length.into()) }) {
        Err(error) if error.raw_os_error() != Some(EINPROGRESS) => Err(error),
        _ => Ok(stream),
    }
}
