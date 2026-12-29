//! The calls of the system for a terminal whose input comes key by key.

use crate::signals::TERMINATE;
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use std::sync::OnceLock;

/// The terminal settings of the system, which only it looks into. There is more
/// room than any needs.
type Termios = [u64; 16];

/// What `poll` watches.
#[repr(C)]
struct PollFile {
    /// The file.
    file: i32,
    /// What is waited for.
    events: i16,
    /// What happened.
    seen: i16,
}

/// The type of a number of files.
#[cfg(target_os = "linux")]
type Count = u64;
#[cfg(target_os = "macos")]
type Count = u32;

/// What asks for the size of a terminal.
#[cfg(target_os = "linux")]
const GET_SIZE: u64 = 0x5413;
#[cfg(target_os = "macos")]
const GET_SIZE: u64 = 0x4008_7468;

unsafe extern "C" {
    /// Gets the settings of a terminal.
    fn tcgetattr(file: i32, settings: *mut Termios) -> i32;
    /// Changes them; `1` waits for output and keeps input.
    fn tcsetattr(file: i32, when: i32, settings: *const Termios) -> i32;
    /// Turns settings into those of raw input.
    fn cfmakeraw(settings: *mut Termios);
    /// Sets what a signal does.
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
    /// Ends the process without any cleanup.
    safe fn _exit(code: i32) -> !;
    /// Waits for input on files.
    fn poll(files: *mut PollFile, count: Count, milliseconds: i32) -> i32;
    /// Controls a device.
    fn ioctl(file: i32, request: u64, ...) -> i32;
}

/// The settings of the terminal before it was made raw.
static COOKED: OnceLock<Termios> = OnceLock::new();

/// Puts the terminal back and ends.
extern "C" fn restore_and_end(_: i32) {
    restore();
    _exit(0);
}

/// Reports whether the terminal understands more than plain text.
pub fn is_capable() -> bool {
    std::env::var("TERM").is_ok_and(|term| term != "dumb")
}

/// Puts the terminal back as it was.
fn restore() {
    if let Some(cooked) = COOKED.get() {
        unsafe { tcsetattr(0, 1, cooked) };
    }
    if is_capable() {
        let _ = std::io::stderr().write_all(b"\x1b[?2004l");
    }
}

/// Keeps the terminal raw while it lives.
pub struct Raw;

impl Raw {
    /// Makes the terminal of standard input raw. The buffer for its settings is
    /// larger than the structure of the system, and the handler set for the
    /// time only restores them, writes and exits.
    pub fn enter() -> Option<Raw> {
        let mut settings: Termios = [0; 16];
        if unsafe { tcgetattr(0, &mut settings) } != 0 {
            return None;
        }
        let cooked = COOKED.get_or_init(|| settings);
        let mut raw = *cooked;
        unsafe {
            cfmakeraw(&mut raw);
            signal(TERMINATE, restore_and_end);
            tcsetattr(0, 1, &raw);
        }
        if is_capable() {
            let _ = std::io::stderr().write_all(b"\x1b[?2004h");
        }
        Some(Raw)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        restore();
    }
}

/// Reports whether input is there within some time.
pub fn has_input(milliseconds: i32) -> bool {
    let mut file = PollFile {
        file: 0,
        events: 1,
        seen: 0,
    };
    unsafe { poll(&mut file, 1, milliseconds) > 0 }
}

/// Reads the next byte of input, around the buffer of the standard library.
/// Standard input stays open, as the file is never closed.
pub fn next_byte() -> Option<u8> {
    let mut input = ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
    let mut byte = [0];
    input.read_exact(&mut byte).ok()?;
    Some(byte[0])
}

/// Returns the width of the terminal in columns.
pub fn columns() -> usize {
    let mut size = [0u16; 4];
    let done = unsafe { ioctl(2, GET_SIZE, &mut size) };
    match done == 0 && size[1] > 0 {
        true => usize::from(size[1]),
        false => 80,
    }
}
