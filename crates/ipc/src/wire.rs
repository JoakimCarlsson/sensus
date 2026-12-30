//! Values one after another over a pipe, each after its length.

use crate::{Pack, from_bytes};
use std::io::{Read, Write};
use std::sync::mpsc::{Sender, channel};

/// The largest value.
const MOST: usize = 1 << 30;

/// Something for the thread that writes.
enum Item {
    /// Bytes.
    Bytes(Vec<u8>),
    /// Somebody who waits until all before this was written.
    Mark(Sender<()>),
}

/// The writing end of a pipe. Writing never waits for the other side, which may
/// be stuck.
#[derive(Clone)]
pub struct Wire {
    /// Leads to the thread that writes.
    sender: Sender<Item>,
}

impl Wire {
    /// Writes to a pipe from now on, in a thread of its own.
    ///
    /// # Errors
    ///
    /// Fails when there are too many threads.
    pub fn new(mut pipe: impl Write + Send + 'static) -> std::io::Result<Wire> {
        let (sender, receiver) = channel::<Item>();
        let work = move || {
            for item in receiver {
                let written = match item {
                    Item::Bytes(bytes) => pipe.write_all(&bytes),
                    Item::Mark(waiting) => {
                        let _ = waiting.send(());
                        Ok(())
                    }
                };
                if written.is_err() {
                    return;
                }
            }
        };
        let thread = std::thread::Builder::new().name("wire".to_owned());
        thread.stack_size(128 * 1024).spawn(work)?;
        Ok(Wire { sender })
    }

    /// Waits until all that was sent is written or the other side is gone.
    pub fn flush(&self) {
        let (sender, receiver) = channel();
        let _ = self.sender.send(Item::Mark(sender));
        let _ = receiver.recv();
    }

    /// Sends a value. It is lost if the other side is gone.
    pub fn send(&self, value: &impl Pack) {
        let mut bytes = vec![0; 4];
        value.pack(&mut bytes);
        let count = bytes.len() - 4;
        if count <= MOST {
            bytes[..4].copy_from_slice(&(count as u32).to_le_bytes());
            let _ = self.sender.send(Item::Bytes(bytes));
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
