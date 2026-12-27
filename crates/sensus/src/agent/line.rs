//! The terminal: editing a line, history, completion, pasting and showing that
//! something is being waited for.

use crate::signals::{self, TERMINATE};
use std::cell::Cell;
use std::io::{IsTerminal, Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use std::sync::OnceLock;
use std::time::Instant;

/// The terminal settings of the system, which only it looks into.
type Termios = [u32; 16];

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
    fn poll(files: *mut PollFile, count: u64, milliseconds: i32) -> i32;
    /// Controls a device.
    fn ioctl(file: i32, request: u64, argument: *mut [u16; 4]) -> i32;
}

/// The settings of the terminal before it was made raw.
static COOKED: OnceLock<Termios> = OnceLock::new();

/// Puts the terminal back and ends.
extern "C" fn restore_and_end(_: i32) {
    restore();
    _exit(0);
}

/// Reports whether the terminal understands more than plain text.
fn is_capable() -> bool {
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
struct Raw;

impl Raw {
    /// Makes the terminal of standard input raw. The buffer for its settings is
    /// larger than the structure of the system, and the handler set for the
    /// time only restores them, writes and exits.
    fn enter() -> Option<Raw> {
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
fn has_input(milliseconds: i32) -> bool {
    let mut file = PollFile {
        file: 0,
        events: 1,
        seen: 0,
    };
    unsafe { poll(&mut file, 1, milliseconds) > 0 }
}

/// Reads the next byte of input, around the buffer of the standard library.
/// Standard input stays open, as the file is never closed.
fn next_byte() -> Option<u8> {
    let mut input = ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
    let mut byte = [0];
    input.read_exact(&mut byte).ok()?;
    Some(byte[0])
}

/// Returns the width of the terminal in columns.
fn columns() -> usize {
    let mut size = [0u16; 4];
    let done = unsafe { ioctl(2, 0x5413, &mut size) };
    match done == 0 && size[1] > 0 {
        true => usize::from(size[1]),
        false => 80,
    }
}

/// Returns how many columns a character takes.
fn width(c: char) -> usize {
    match u32::from(c) {
        0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f => 0,
        0x1100..=0x115f
        | 0x2e80..=0xa4cf
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe4f
        | 0xff00..=0xff60
        | 0xffe0..=0xffe6
        | 0x1f300..=0x1f64f
        | 0x1f900..=0x1f9ff
        | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

/// Returns what is shown dimmed after a line: how to get help on an empty one,
/// and the rest of a command that is being typed. Without `words` there is none.
fn hint(line: &[char], at: usize, words: &[String]) -> Option<String> {
    if words.is_empty() {
        return None;
    }
    if line.is_empty() {
        return Some("/help, Tab completes".to_owned());
    }
    if at < line.len() || line[0] != '/' || line.contains(&' ') {
        return None;
    }
    let typed: String = line.iter().collect();
    let fitting = words.iter().find(|word| word.starts_with(&typed));
    let rest = &fitting?[typed.len()..];
    Some(rest.to_owned()).filter(|rest| !rest.is_empty())
}

/// Draws the line on one row, scrolled so the cursor is in view, with the hint
/// `words` give.
fn draw(prompt: &str, line: &[char], at: usize, words: &[String]) {
    let shown: Vec<char> = line
        .iter()
        .map(|c| match c {
            '\n' => '⏎',
            c if c.is_control() => '·',
            c => *c,
        })
        .collect();
    let across = columns();
    let prompt = if across > prompt.len() + 4 {
        prompt
    } else {
        ""
    };
    let room = across.saturating_sub(prompt.len() + 1).max(2);
    let wide = |part: &[char]| part.iter().map(|c| width(*c)).sum::<usize>();
    let mut start = 0;
    while start < at && wide(&shown[start..at]) + usize::from(start > 0) >= room {
        start += 1;
    }
    let mut end = start;
    let mut used = usize::from(start > 0);
    while end < shown.len() && used + width(shown[end]) <= room {
        used += width(shown[end]);
        end += 1;
    }
    let mut out = format!("\r\x1b[K{prompt}");
    if start > 0 {
        out.push('‹');
    }
    out.extend(&shown[start..end]);
    let hint = hint(line, at, words).filter(|hint| is_capable() && used + hint.len() < room);
    if let Some(hint) = &hint {
        out.push_str(&format!("\x1b[2m{hint}\x1b[m"));
    }
    if hint.is_some() || at < end {
        let column = prompt.len() + usize::from(start > 0) + wide(&shown[start..at.min(end)]);
        out.push('\r');
        if column > 0 {
            out.push_str(&format!("\x1b[{column}C"));
        }
    }
    let _ = std::io::stderr().write_all(out.as_bytes());
}

/// What was typed.
pub enum Typed {
    /// A line, which may have several.
    Line(String),
    /// The line was given up; with whether it was empty.
    Dropped(bool),
    /// There is no more.
    End,
}

/// Returns the beginning all words share.
fn common<'w>(words: &[&'w str]) -> &'w str {
    let Some((first, rest)) = words.split_first() else {
        return "";
    };
    let mut length = first.len();
    for word in rest {
        let same = first.bytes().zip(word.bytes()).take_while(|(a, b)| a == b);
        length = length.min(same.count());
    }
    &first[..first.floor_char_boundary(length)]
}

/// Returns the sequence that follows an escape, if it is one.
fn sequence() -> Option<String> {
    let mut code = String::new();
    loop {
        if !has_input(50) {
            return None;
        }
        let next = next_byte()?;
        code.push(char::from(next));
        let is_start = code.len() == 1;
        if is_start && next != b'[' && next != b'O' {
            return Some(code);
        }
        if !is_start && (0x40..=0x7e).contains(&next) {
            return Some(code);
        }
    }
}

/// Reads a line with a prompt. `words` are what Tab completes.
pub fn read(prompt: &str, history: &[String], words: &[String]) -> Typed {
    let Some(_raw) = Raw::enter() else {
        return Typed::End;
    };
    let mut line: Vec<char> = Vec::new();
    let mut at = 0;
    let mut recalled = history.len();
    let mut draft = Vec::new();
    let mut is_pasting = false;
    let mut was_return = false;
    let mut pending = Vec::new();
    loop {
        if !is_pasting && !has_input(0) {
            draw(prompt, &line, at, words);
            let across = columns();
            while !has_input(100) {
                if columns() != across {
                    draw(prompt, &line, at, words);
                }
            }
        }
        let Some(byte) = next_byte() else {
            return Typed::End;
        };
        let mut recall = None;
        let is_after_return = std::mem::replace(&mut was_return, byte == b'\r');
        match byte {
            b'\n' if is_pasting && is_after_return => {}
            b'\r' | b'\n' if !is_pasting => {
                draw(prompt, &line, line.len(), &[]);
                let _ = std::io::stderr().write_all(b"\r\n");
                return Typed::Line(line.into_iter().collect());
            }
            b'\r' | b'\n' => {
                line.insert(at, '\n');
                at += 1;
            }
            27 => match sequence().as_deref() {
                Some("\r") => {
                    line.insert(at, '\n');
                    at += 1;
                }
                Some("[200~") => is_pasting = true,
                Some("[201~") => is_pasting = false,
                Some("[A") => recall = recalled.checked_sub(1),
                Some("[B") => recall = Some(recalled + 1).filter(|next| *next <= history.len()),
                Some("[C") => at = (at + 1).min(line.len()),
                Some("[D") => at = at.saturating_sub(1),
                Some("[H" | "OH") => at = 0,
                Some("[F" | "OF") => at = line.len(),
                Some("[3~") if at < line.len() => {
                    line.remove(at);
                }
                _ => {}
            },
            byte if byte >= 32 && byte != 127 || is_pasting => {
                pending.push(byte);
                match std::str::from_utf8(&pending) {
                    Ok(text) => {
                        for c in text.chars() {
                            line.insert(at, c);
                            at += 1;
                        }
                        pending.clear();
                    }
                    Err(error) if error.error_len().is_some() => pending.clear(),
                    Err(_) => {}
                }
            }
            3 => {
                draw(prompt, &line, line.len(), &[]);
                let _ = std::io::stderr().write_all(b"^C\r\n");
                return Typed::Dropped(line.is_empty());
            }
            4 if line.is_empty() => {
                let _ = std::io::stderr().write_all(b"\r\n");
                return Typed::End;
            }
            4 if at < line.len() => {
                line.remove(at);
            }
            1 => at = 0,
            5 => at = line.len(),
            2 => at = at.saturating_sub(1),
            6 => at = (at + 1).min(line.len()),
            21 => {
                line.drain(..at);
                at = 0;
            }
            11 => line.truncate(at),
            23 => {
                let mut start = at;
                while start > 0 && line[start - 1] == ' ' {
                    start -= 1;
                }
                while start > 0 && line[start - 1] != ' ' {
                    start -= 1;
                }
                line.drain(start..at);
                at = start;
            }
            8 | 127 if at > 0 => {
                at -= 1;
                line.remove(at);
            }
            b'\t' => {
                let typed: String = line[..at].iter().collect();
                let start = typed.rfind(' ').map_or(0, |space| space + 1);
                let word = &typed[start..];
                let fitting: Vec<&str> = words
                    .iter()
                    .filter(|known| {
                        known.starts_with(word) && known.starts_with('/') == (start == 0)
                    })
                    .map(String::as_str)
                    .collect();
                let shared = common(&fitting);
                let more = &shared[word.len().min(shared.len())..];
                for c in more.chars() {
                    line.insert(at, c);
                    at += 1;
                }
                if more.is_empty() && fitting.len() > 1 {
                    let list = format!("\r\n{}\r\n", fitting.join("  "));
                    let _ = std::io::stderr().write_all(list.as_bytes());
                }
            }
            _ => {}
        }
        if let Some(recall) = recall {
            if recalled == history.len() {
                draft.clone_from(&line);
            }
            recalled = recall;
            line = match history.get(recall) {
                Some(old) => old.chars().collect(),
                None => draft.clone(),
            };
            at = line.len();
        }
    }
}

/// Shows on the terminal that something is waited for, once that takes a while.
pub struct Waiting {
    /// What is waited for.
    label: String,
    /// Since when.
    start: Instant,
    /// The seconds last shown.
    shown: Cell<u64>,
}

impl Waiting {
    /// Starts to wait. An empty label shows nothing.
    pub fn new(label: impl Into<String>) -> Waiting {
        Waiting {
            label: match std::io::stderr().is_terminal() && std::io::stdin().is_terminal() {
                true => label.into(),
                false => String::new(),
            },
            start: Instant::now(),
            shown: Cell::new(0),
        }
    }

    /// Shows how long it took so far and reports whether to give up.
    pub fn is_interrupted(&self) -> bool {
        let seconds = self.start.elapsed().as_secs();
        if !self.label.is_empty() && seconds > self.shown.get() {
            self.shown.set(seconds);
            eprint!("\r\x1b[K{} {seconds}s, Ctrl+C stops", self.label);
        }
        signals::is_interrupted()
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if self.shown.get() > 0 {
            eprint!("\r\x1b[K");
        }
    }
}
