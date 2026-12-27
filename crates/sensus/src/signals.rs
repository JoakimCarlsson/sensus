//! The signals that end the program or what it is doing.

use std::sync::atomic::{AtomicBool, Ordering};

/// Interrupt from the keyboard.
pub const INTERRUPT: i32 = 2;
/// Request to end.
pub const TERMINATE: i32 = 15;

/// Set when an interrupt came and was not taken yet.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    /// Sets what a signal does.
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
    /// Ends the process without any cleanup.
    safe fn _exit(code: i32) -> !;
}

/// Ends the process when asked to.
extern "C" fn end(_: i32) {
    _exit(0);
}

/// Notes an interrupt.
extern "C" fn interrupt(_: i32) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// Ends the program with success when it is asked to end. The handler only
/// calls `_exit`, which a handler may do.
pub fn end_on_terminate() {
    unsafe { signal(TERMINATE, end) };
}

/// Notes interrupts instead of ending for them. The handler only stores to an
/// atomic, which a handler may do.
pub fn catch_interrupts() {
    unsafe { signal(INTERRUPT, interrupt) };
}

/// Reports whether an interrupt came since the last [`take_interrupt`].
pub fn is_interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Forgets an interrupt. Returns whether there was one.
pub fn take_interrupt() -> bool {
    INTERRUPTED.swap(false, Ordering::Relaxed)
}
