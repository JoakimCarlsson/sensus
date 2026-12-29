//! Runs a program and tells what it took: the time and the processor time in
//! milliseconds, the most memory in MiB and its exit code.
//!
//! Usage: `gauge <program> [argument]...`. The memory a process is said to have
//! used at most is never less than that of the one that started it, so this
//! program is as small as it can be.

use std::process::{Command, Stdio};
use std::time::Instant;

/// What the system tells about a process that ended.
#[repr(C)]
#[derive(Default)]
struct Usage {
    /// Seconds and microseconds spent in the program.
    user: [i64; 2],
    /// Seconds and microseconds spent in the system for it.
    system: [i64; 2],
    /// The most memory it had, in KiB.
    most: i64,
    /// Numbers that are not used here.
    rest: [i64; 13],
}

unsafe extern "C" {
    /// Waits for a process and tells what it took.
    fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut Usage) -> i32;
}

/// Runs the program.
fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let start = Instant::now();
    let child = Command::new(&words[0])
        .args(&words[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .expect("the program starts");
    let (mut status, mut usage) = (0, Usage::default());
    unsafe { wait4(child.id() as i32, &mut status, 0, &mut usage) };
    let wall = start.elapsed().as_secs_f64() * 1000.0;
    let spent = |time: [i64; 2]| time[0] as f64 * 1000.0 + time[1] as f64 / 1000.0;
    let cpu = spent(usage.user) + spent(usage.system);
    println!("{wall} {cpu} {} {status}", usage.most as f64 / 1024.0);
}
