//! The calls of Windows for a console whose input comes key by key.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::Write;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Something that came from the console.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Event {
    /// What it is.
    kind: u16,
    /// Whether a key went down.
    is_down: i32,
    /// How often it was repeated.
    count: u16,
    /// Which key it is, and which on the keyboard.
    key: [u16; 2],
    /// The unit of UTF-16 it stands for.
    unit: u16,
    /// Which other keys are down.
    others: u32,
}

/// What the system tells of the output of the console.
#[repr(C)]
#[derive(Default)]
struct Screen {
    /// The size, the place of the cursor and the colours.
    rest: [i16; 5],
    /// The left, upper, right and lower end of what is seen.
    window: [i16; 4],
    /// The largest size.
    most: [i16; 2],
}

unsafe extern "system" {
    fn GetStdHandle(which: u32) -> *mut c_void;
    fn GetConsoleMode(file: *mut c_void, mode: *mut u32) -> i32;
    fn SetConsoleMode(file: *mut c_void, mode: u32) -> i32;
    fn WaitForSingleObject(file: *mut c_void, milliseconds: u32) -> u32;
    fn GetNumberOfConsoleInputEvents(file: *mut c_void, count: *mut u32) -> i32;
    fn ReadConsoleInputW(file: *mut c_void, out: *mut Event, room: u32, count: *mut u32) -> i32;
    fn GetConsoleScreenBufferInfo(file: *mut c_void, out: *mut Screen) -> i32;
}

const INPUT: u32 = -10i32 as u32;
const ERRORS: u32 = -12i32 as u32;
const KEY: u16 = 1;
/// Input as sequences, and nothing else: no lines, no echo, no interrupts.
const RAW_INPUT: u32 = 0x200;
const PROCESSED_OUTPUT: u32 = 1;
const SEQUENCES: u32 = 4;

/// The bytes of keys that were not taken yet, and the first half of a pair.
static WAITING: Mutex<(VecDeque<u8>, Option<u16>)> = Mutex::new((VecDeque::new(), None));

/// Reports whether the console understands more than plain text.
pub fn is_capable() -> bool {
    let mut mode = 0;
    let is_there = unsafe { GetConsoleMode(GetStdHandle(ERRORS), &mut mode) } != 0;
    is_there && mode & SEQUENCES != 0
}

/// Keeps the console raw while it lives: the modes of input and output before.
pub struct Raw(u32, Option<u32>);

impl Raw {
    /// Makes the console of standard input raw.
    pub fn enter() -> Option<Raw> {
        let (mut input, mut output) = (0, 0);
        unsafe {
            let (from, to) = (GetStdHandle(INPUT), GetStdHandle(ERRORS));
            if GetConsoleMode(from, &mut input) == 0 || SetConsoleMode(from, RAW_INPUT) == 0 {
                return None;
            }
            let has_output = GetConsoleMode(to, &mut output) != 0;
            SetConsoleMode(to, output | PROCESSED_OUTPUT | SEQUENCES);
            let own = Raw(input, has_output.then_some(output));
            if is_capable() {
                let _ = std::io::stderr().write_all(b"\x1b[?2004h");
            }
            Some(own)
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if is_capable() {
            let _ = std::io::stderr().write_all(b"\x1b[?2004l");
        }
        unsafe {
            SetConsoleMode(GetStdHandle(INPUT), self.0);
            if let Some(output) = self.1 {
                SetConsoleMode(GetStdHandle(ERRORS), output);
            }
        }
    }
}

/// Takes what came from the console and keeps the bytes of keys. Returns nothing
/// if the console is gone.
fn take_events() -> Option<()> {
    let input = unsafe { GetStdHandle(INPUT) };
    let mut count = 0;
    if unsafe { GetNumberOfConsoleInputEvents(input, &mut count) } == 0 {
        return None;
    }
    let mut events = [Event::default(); 64];
    let room = count.min(64);
    if room > 0 && unsafe { ReadConsoleInputW(input, events.as_mut_ptr(), room, &mut count) } == 0 {
        return None;
    }
    let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
    let (bytes, half) = &mut *waiting;
    for event in &events[..room.min(count) as usize] {
        if event.kind != KEY || event.is_down == 0 || event.unit == 0 {
            continue;
        }
        let units: Vec<u16> = half.take().into_iter().chain([event.unit]).collect();
        if units.len() == 1 && (0xd800..0xdc00).contains(&event.unit) {
            *half = Some(event.unit);
            continue;
        }
        let text = String::from_utf16_lossy(&units);
        for _ in 0..event.count.max(1) {
            bytes.extend(text.as_bytes());
        }
    }
    Some(())
}

/// Reports whether a key was pressed within some time. A console that is gone
/// counts as one, so that reading it tells.
pub fn has_input(milliseconds: i32) -> bool {
    let end = Instant::now() + Duration::from_millis(milliseconds.max(0) as u64);
    loop {
        let is_gone = take_events().is_none();
        let waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
        if is_gone || !waiting.0.is_empty() {
            return true;
        }
        drop(waiting);
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        unsafe { WaitForSingleObject(GetStdHandle(INPUT), left.as_millis() as u32 + 1) };
    }
}

/// Returns the next byte of what is typed, in UTF-8.
pub fn next_byte() -> Option<u8> {
    loop {
        let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
        let next = waiting.0.pop_front();
        drop(waiting);
        if next.is_some() {
            return next;
        }
        take_events()?;
        has_input(1000);
    }
}

/// Returns the width of the console in columns.
pub fn columns() -> usize {
    let mut screen = Screen::default();
    let done = unsafe { GetConsoleScreenBufferInfo(GetStdHandle(ERRORS), &mut screen) };
    let [left, _, right, _] = screen.window;
    match done != 0 && right > left {
        true => (right - left) as usize + 1,
        false => 80,
    }
}
