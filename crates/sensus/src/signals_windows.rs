//! What ends the program or what it is doing, on Windows.

use std::sync::atomic::{AtomicBool, Ordering};

/// Set when an interrupt came and was not taken yet.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
/// Whether interrupts are noted.
static CATCHES: AtomicBool = AtomicBool::new(false);

/// The keys for an interrupt, the last of them.
const LAST_INTERRUPT: u32 = 1;

unsafe extern "system" {
    /// Adds a function that is told what comes from the console.
    fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, adds: i32) -> i32;
}

/// Notes an interrupt if that is wanted, and ends the process with success when
/// the console goes away. Returns whether that is all.
extern "system" fn follow(what: u32) -> i32 {
    if what > LAST_INTERRUPT {
        std::process::exit(0);
    }
    let catches = CATCHES.load(Ordering::Relaxed);
    if catches {
        INTERRUPTED.store(true, Ordering::Relaxed);
    }
    i32::from(catches)
}

/// Ends the program with success when it is asked to end.
pub fn end_on_terminate() {
    unsafe { SetConsoleCtrlHandler(follow, 1) };
}

/// Notes interrupts instead of ending for them, once [`end_on_terminate`] was
/// called.
pub fn catch_interrupts() {
    CATCHES.store(true, Ordering::Relaxed);
}

/// Reports whether an interrupt came since the last [`take_interrupt`].
pub fn is_interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Forgets an interrupt. Returns whether there was one.
pub fn take_interrupt() -> bool {
    INTERRUPTED.swap(false, Ordering::Relaxed)
}
