//! A process that prepares itself once and is then copied for each page, which
//! is far cheaper than to start and prepare every one of them.
//!
//! The nursery runs nothing from outside. Its copies must call
//! [`crate::enter`] before they do anything else.

use std::ffi::{c_int, c_long, c_uint, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// Bytes of a message.
#[repr(C)]
struct Part {
    /// Where they are.
    base: *mut c_void,
    /// How many there are.
    size: usize,
}

/// A message with open files.
#[repr(C)]
struct Message {
    /// Whom it is for; nobody is named.
    name: *mut c_void,
    /// The size of the name.
    name_size: c_uint,
    /// The bytes.
    parts: *mut Part,
    /// How many parts there are.
    count: usize,
    /// The files.
    control: *mut c_void,
    /// The size of what describes them.
    control_size: usize,
    /// What the system says about it.
    flags: c_int,
}

/// The open files of a message, at most two.
#[repr(C, align(8))]
#[derive(Default)]
struct Files {
    /// The size up to the last file.
    size: usize,
    /// Says that this is about sockets.
    level: c_int,
    /// Says that these are open files.
    kind: c_int,
    /// Their numbers.
    numbers: [RawFd; 2],
}

unsafe extern "C" {
    fn fork() -> c_int;
    fn dup2(from: c_int, to: c_int) -> c_int;
    fn signal(number: c_int, handler: usize) -> usize;
    fn syscall(number: c_long, ...) -> c_long;
    fn sendmsg(socket: c_int, message: *const Message, flags: c_int) -> isize;
    fn recvmsg(socket: c_int, message: *mut Message, flags: c_int) -> isize;
}

const SOL_SOCKET: c_int = 1;
const SCM_RIGHTS: c_int = 1;
const MSG_NOSIGNAL: c_int = 0x4000;
const MSG_CMSG_CLOEXEC: c_int = 0x4000_0000;
const SIGCHLD: c_int = 17;
const SIGKILL: c_int = 9;
const SIG_IGN: usize = 1;
const PIDFD_SEND_SIGNAL: c_long = 424;
const PIDFD_OPEN: c_long = 434;
/// The size of [`Files`] without the files.
const HEAD: usize = 16;
/// How long threads of the preparation may take to end, and a copy to be made.
const PATIENCE: Duration = Duration::from_secs(2);

/// Sends a byte with up to two open files.
fn send(socket: RawFd, mut byte: u8, files: &[RawFd]) -> io::Result<()> {
    let mut own = Files {
        size: HEAD + size_of_val(files),
        level: SOL_SOCKET,
        kind: SCM_RIGHTS,
        ..Files::default()
    };
    own.numbers[..files.len()].copy_from_slice(files);
    let mut part = Part {
        base: (&raw mut byte).cast(),
        size: 1,
    };
    let message = Message {
        name: std::ptr::null_mut(),
        name_size: 0,
        parts: &raw mut part,
        count: 1,
        control: (&raw mut own).cast(),
        control_size: if files.is_empty() {
            0
        } else {
            size_of::<Files>()
        },
        flags: 0,
    };
    match unsafe { sendmsg(socket, &raw const message, MSG_NOSIGNAL) } {
        1 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Receives a byte with the open files that came along. Returns nothing at the
/// end.
fn receive(socket: RawFd) -> io::Result<Option<(u8, Vec<OwnedFd>)>> {
    let mut byte = 0_u8;
    let mut own = Files::default();
    let mut part = Part {
        base: (&raw mut byte).cast(),
        size: 1,
    };
    let count = loop {
        let mut message = Message {
            name: std::ptr::null_mut(),
            name_size: 0,
            parts: &raw mut part,
            count: 1,
            control: (&raw mut own).cast(),
            control_size: size_of::<Files>(),
            flags: 0,
        };
        let count = unsafe { recvmsg(socket, &raw mut message, MSG_CMSG_CLOEXEC) };
        let error = io::Error::last_os_error();
        if count >= 0 {
            break count;
        }
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    };
    if count == 0 {
        return Ok(None);
    }
    let is_files = own.level == SOL_SOCKET && own.kind == SCM_RIGHTS;
    let count = match is_files {
        true => (own.size.saturating_sub(HEAD) / size_of::<RawFd>()).min(2),
        false => 0,
    };
    let numbers = own.numbers[..count].iter();
    let files = numbers.map(|number| unsafe { OwnedFd::from_raw_fd(*number) });
    Ok(Some((byte, files.collect())))
}

/// A copy of a nursery.
pub struct Copy {
    /// What it reads.
    pub input: File,
    /// What it writes.
    pub output: File,
    /// The process.
    pub handle: Handle,
}

/// Names a process for as long as this exists, also after it ended.
pub struct Handle(OwnedFd);

impl Handle {
    /// Ends the process, if it still runs.
    pub fn kill(&self) {
        let (own, none) = (self.0.as_raw_fd(), std::ptr::null::<c_void>());
        unsafe { syscall(PIDFD_SEND_SIGNAL, own, SIGKILL, none, 0) };
    }
}

/// The process that is copied. It ends with this, its copies do not.
pub struct Nursery {
    /// Leads to it.
    socket: UnixStream,
    /// The process.
    child: Child,
    /// Whether it is known to be prepared.
    is_ready: bool,
}

impl Drop for Nursery {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Nursery {
    /// Starts this program with words that make it call [`tend`]. Copies can be
    /// made once [`Nursery::is_ready`] says so.
    ///
    /// # Errors
    ///
    /// Fails when the system does not start it.
    pub fn start(words: &[&str]) -> io::Result<Nursery> {
        let (socket, other) = UnixStream::pair()?;
        socket.set_read_timeout(Some(PATIENCE))?;
        let mut command = crate::command(words)?;
        command.stdin(Stdio::from(OwnedFd::from(other)));
        command.stdout(Stdio::null());
        Ok(Nursery {
            socket,
            child: command.spawn()?,
            is_ready: false,
        })
    }

    /// Reports whether it is prepared, without waiting for that.
    ///
    /// # Errors
    ///
    /// Fails when the nursery is gone.
    pub fn is_ready(&mut self) -> io::Result<bool> {
        if self.is_ready {
            return Ok(true);
        }
        self.socket.set_nonblocking(true)?;
        let told = self.socket.read(&mut [0]);
        self.socket.set_nonblocking(false)?;
        match told {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) => {
                self.is_ready = true;
                Ok(true)
            }
            Err(error) => match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(false),
                _ => Err(error),
            },
        }
    }

    /// Makes a copy of a nursery that is ready. The copy is told `word`.
    ///
    /// # Errors
    ///
    /// Fails when the nursery is gone or takes too long, or when the system
    /// makes no more processes.
    pub fn copy(&self, word: u8) -> io::Result<Copy> {
        let (its_input, input) = io::pipe()?;
        let (output, its_output) = io::pipe()?;
        let socket = self.socket.as_raw_fd();
        send(
            socket,
            word,
            &[its_input.as_raw_fd(), its_output.as_raw_fd()],
        )?;
        let handle = receive(socket)?.and_then(|(_, mut files)| files.pop());
        let handle = handle.ok_or_else(|| io::Error::other("there is no copy"))?;
        Ok(Copy {
            input: OwnedFd::from(input).into(),
            output: OwnedFd::from(output).into(),
            handle: Handle(handle),
        })
    }
}

/// Waits until only the first thread and the calling one are left. Others would
/// be missing in copies, with all they hold.
fn wait_for_threads() -> io::Result<()> {
    let start = Instant::now();
    while std::fs::read_dir("/proc/self/task")?.count() > 2 {
        if start.elapsed() > PATIENCE {
            return Err(io::Error::other("threads are left"));
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    Ok(())
}

/// Makes copies of this process for a [`Nursery`], which is told that they can
/// be made from now on. Returns in each copy, with what it was told and with
/// pipes as input and output, and returns nothing in the nursery once nobody
/// wants more. Only the calling thread goes on in copies.
///
/// # Errors
///
/// Fails when threads are left or the system refuses.
pub fn tend() -> io::Result<Option<u8>> {
    wait_for_threads()?;
    unsafe { signal(SIGCHLD, SIG_IGN) };
    send(0, 1, &[])?;
    while let Some((word, files)) = receive(0)? {
        let [input, output] = &files[..] else {
            return Err(io::Error::other("there are no pipes"));
        };
        let made = unsafe { fork() };
        if made == 0 {
            for (from, to) in [(input, 0), (output, 1)] {
                if unsafe { dup2(from.as_raw_fd(), to) } < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            return Ok(Some(word));
        }
        drop(files);
        let handle = match made {
            ..0 => -1,
            _ => unsafe { syscall(PIDFD_OPEN, made, 0) },
        };
        if handle < 0 {
            send(0, 0, &[])?;
            continue;
        }
        let handle = unsafe { OwnedFd::from_raw_fd(handle as RawFd) };
        send(0, 1, &[handle.as_raw_fd()])?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Open files reach the other side and still work there.
    #[test]
    fn files_are_passed() {
        let (one, other) = UnixStream::pair().unwrap();
        let (mut reader, writer) = io::pipe().unwrap();
        send(one.as_raw_fd(), 7, &[writer.as_raw_fd()]).unwrap();
        drop(writer);
        let (byte, mut files) = receive(other.as_raw_fd()).unwrap().unwrap();
        assert_eq!((byte, files.len()), (7, 1));
        let mut file = File::from(files.pop().unwrap());
        file.write_all(b"hello").unwrap();
        drop(file);
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello");
        drop(one);
        assert!(receive(other.as_raw_fd()).unwrap().is_none());
    }
}
