//! Values one after another over a pipe, each after its length.

use crate::{Pack, from_bytes};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

/// The largest value.
const MOST: usize = 1 << 30;
/// How many bytes a pipe takes at once if it takes any.
const AT_ONCE: usize = if cfg!(target_os = "linux") { 4096 } else { 512 };

/// Something for the thread that writes.
enum Item {
    /// Bytes.
    Bytes(Vec<u8>),
    /// Somebody who waits until all before this was written.
    Mark(Sender<()>),
}

/// What a [`Wire`] writes to.
pub trait Pipe: Write + Send + 'static {
    /// Reports whether [`AT_ONCE`] bytes can be written without waiting.
    fn has_room(&self) -> bool;
}

#[cfg(unix)]
impl<T: Write + Send + std::os::fd::AsFd + 'static> Pipe for T {
    fn has_room(&self) -> bool {
        use std::ffi::{c_int, c_short, c_ulong};
        use std::os::fd::AsRawFd;

        /// What the system is asked about a file.
        #[repr(C)]
        struct Question {
            /// The file.
            file: c_int,
            /// What is wanted.
            wanted: c_short,
            /// What holds.
            found: c_short,
        }

        unsafe extern "C" {
            fn poll(questions: *mut Question, count: c_ulong, timeout: c_int) -> c_int;
        }

        const WRITABLE: c_short = 4;
        let mut question = Question {
            file: self.as_fd().as_raw_fd(),
            wanted: WRITABLE,
            found: 0,
        };
        unsafe { poll(&raw mut question, 1, 0) == 1 && question.found == WRITABLE }
    }
}

#[cfg(not(unix))]
impl<T: Write + Send + 'static> Pipe for T {
    fn has_room(&self) -> bool {
        false
    }
}

/// A pipe with what still has to be written to it.
struct End {
    /// The pipe.
    pipe: Mutex<Box<dyn Pipe>>,
    /// How many items the thread that writes did not finish yet.
    waiting: AtomicUsize,
}

/// The writing end of a pipe. Writing never waits for the other side, which may
/// be stuck.
#[derive(Clone)]
pub struct Wire {
    /// Leads to the thread that writes.
    sender: Sender<Item>,
    /// The pipe, for what needs no waiting.
    end: Arc<End>,
}

impl Wire {
    /// Writes to a pipe from now on, in a thread of its own where it may have to
    /// wait.
    ///
    /// # Errors
    ///
    /// Fails when there are too many threads.
    pub fn new(pipe: impl Pipe) -> std::io::Result<Wire> {
        let (sender, receiver) = channel::<Item>();
        let end = Arc::new(End {
            pipe: Mutex::new(Box::new(pipe)),
            waiting: AtomicUsize::new(0),
        });
        let own = Arc::clone(&end);
        let work = move || {
            for item in receiver {
                match item {
                    Item::Bytes(bytes) => {
                        let mut pipe = own.pipe.lock().unwrap_or_else(PoisonError::into_inner);
                        if pipe.write_all(&bytes).is_err() {
                            return;
                        }
                    }
                    Item::Mark(waiting) => {
                        let _ = waiting.send(());
                    }
                }
                own.waiting.fetch_sub(1, Ordering::Release);
            }
        };
        let thread = std::thread::Builder::new().name("wire".to_owned());
        thread.stack_size(128 * 1024).spawn(work)?;
        Ok(Wire { sender, end })
    }

    /// Leaves something for the thread that writes.
    fn leave(&self, item: Item) {
        self.end.waiting.fetch_add(1, Ordering::Relaxed);
        let _ = self.sender.send(item);
    }

    /// Writes bytes here, if nothing waits before them and the pipe has room.
    /// Returns whether it did.
    fn write_now(&self, bytes: &[u8]) -> bool {
        if bytes.len() > AT_ONCE {
            return false;
        }
        let Ok(mut pipe) = self.end.pipe.try_lock() else {
            return false;
        };
        self.end.waiting.load(Ordering::Acquire) == 0
            && pipe.has_room()
            && pipe.write_all(bytes).is_ok()
    }

    /// Waits until all that was sent is written or the other side is gone.
    pub fn flush(&self) {
        let (sender, receiver) = channel();
        self.leave(Item::Mark(sender));
        let _ = receiver.recv();
    }

    /// Sends a value. It is lost if the other side is gone.
    pub fn send(&self, value: &impl Pack) {
        let mut bytes = vec![0; 4];
        value.pack(&mut bytes);
        let count = bytes.len() - 4;
        if count <= MOST {
            bytes[..4].copy_from_slice(&(count as u32).to_le_bytes());
            if !self.write_now(&bytes) {
                self.leave(Item::Bytes(bytes));
            }
        }
    }
}

/// Reads the next value. Returns nothing at the end and for bytes that make no
/// sense.
pub fn read<T: Pack>(pipe: &mut impl Read) -> Option<T> {
    let mut head = [0; 4];
    pipe.read_exact(&mut head).ok()?;
    let count = u32::from_le_bytes(head) as usize;
    if count > MOST {
        return None;
    }
    let mut bytes = Vec::new();
    pipe.take(count as u64).read_to_end(&mut bytes).ok()?;
    from_bytes(&bytes)
}
