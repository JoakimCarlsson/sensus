//! Runs a program and tells what it took: the time and the processor time in
//! milliseconds, the most memory in MiB and its exit code.
//!
//! Usage: `gauge <program> [argument]...`. The memory a process is said to have
//! used at most is never less than that of the one that started it, so this
//! program is as small as it can be.

use std::process::{Child, Command, Stdio};
use std::time::Instant;

/// What a process took.
struct Taken {
    /// Processor time in milliseconds.
    cpu: f64,
    /// The most memory in MiB.
    most: f64,
    /// What it ended with.
    status: i32,
}

/// What the system tells about a process that ended.
#[cfg(unix)]
#[repr(C)]
#[derive(Default)]
struct Usage {
    /// Seconds and microseconds spent in the program.
    user: [i64; 2],
    /// Seconds and microseconds spent in the system for it.
    system: [i64; 2],
    /// The most memory it had, in KiB, or in bytes on macOS.
    most: i64,
    /// Numbers that are not used here.
    rest: [i64; 13],
}

#[cfg(unix)]
unsafe extern "C" {
    /// Waits for a process and tells what it took.
    fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut Usage) -> i32;
}

/// Waits for a process and returns what it took.
#[cfg(unix)]
fn finish(child: Child) -> Taken {
    let (mut status, mut usage) = (0, Usage::default());
    unsafe { wait4(child.id() as i32, &mut status, 0, &mut usage) };
    let micros = |time: i64| (time & 0xffff_ffff) as f64;
    let spent = |time: [i64; 2]| time[0] as f64 * 1000.0 + micros(time[1]) / 1000.0;
    let unit = if cfg!(target_os = "macos") {
        1024.0
    } else {
        1.0
    };
    Taken {
        cpu: spent(usage.user) + spent(usage.system),
        most: usage.most as f64 / unit / 1024.0,
        status,
    }
}

#[cfg(windows)]
unsafe extern "system" {
    /// Tells when a process began and ended, and its time in the system and in
    /// the program, in units of 100 nanoseconds.
    fn GetProcessTimes(
        process: *mut std::ffi::c_void,
        began: *mut u64,
        ended: *mut u64,
        system: *mut u64,
        user: *mut u64,
    ) -> i32;
    /// Tells how much memory a process has. The second number is the most.
    fn K32GetProcessMemoryInfo(
        process: *mut std::ffi::c_void,
        out: *mut [usize; 9],
        size: u32,
    ) -> i32;
}

/// Waits for a process and returns what it took.
#[cfg(windows)]
fn finish(mut child: Child) -> Taken {
    let status = child.wait().expect("the program ends");
    let process = std::os::windows::io::AsRawHandle::as_raw_handle(&child);
    let (mut times, mut memory) = ([0; 4], [0; 9]);
    unsafe {
        let [began, ended, system, user] = &mut times;
        GetProcessTimes(process, began, ended, system, user);
        K32GetProcessMemoryInfo(process, &mut memory, size_of_val(&memory) as u32);
    }
    Taken {
        cpu: (times[2] + times[3]) as f64 / 10_000.0,
        most: memory[1] as f64 / 1_048_576.0,
        status: status.code().unwrap_or(-1),
    }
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
    let Taken { cpu, most, status } = finish(child);
    let wall = start.elapsed().as_secs_f64() * 1000.0;
    println!("{wall} {cpu} {most} {status}");
}
