//! The few operating system calls the heap needs, on Windows.

use std::ffi::c_void;
use std::ptr;

unsafe extern "system" {
    fn VirtualAlloc(addr: *mut c_void, len: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(addr: *mut c_void, len: usize, kind: u32) -> i32;
    fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
}

/// Whether a range can be touched after [`discard`] without asking again.
pub(crate) const KEEPS_DISCARDED: bool = false;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_READWRITE: u32 = 4;

/// Reserves `len` bytes of address space, which must be asked for with
/// [`commit`] before they are touched.
///
/// # Panics
///
/// Panics when the system refuses the reservation.
pub(crate) fn reserve(len: usize) -> *mut u8 {
    map(len).expect("cannot reserve heap address space")
}

/// Reserves address space like [`reserve`]. Returns nothing when the system
/// refuses.
pub fn map(len: usize) -> Option<*mut u8> {
    let addr = unsafe { VirtualAlloc(ptr::null_mut(), len, MEM_RESERVE, PAGE_READWRITE) };
    (!addr.is_null()).then_some(addr.cast())
}

/// Asks for the memory behind a range obtained from [`reserve`] or [`map`].
/// What was not asked for before reads as zero. Returns whether there is
/// enough.
///
/// # Safety
///
/// The range must lie in a reservation.
pub unsafe fn commit(addr: *mut u8, len: usize) -> bool {
    len == 0 || !unsafe { VirtualAlloc(addr.cast(), len, MEM_COMMIT, PAGE_READWRITE) }.is_null()
}

/// Gives back a whole range obtained from [`reserve`] or [`map`].
///
/// # Safety
///
/// Nothing may use the range afterwards.
pub unsafe fn release(addr: *mut u8, _: usize) {
    unsafe { VirtualFree(addr.cast(), 0, MEM_RELEASE) };
}

/// Returns the memory behind a page-aligned range, which must be asked for
/// again before it is touched.
///
/// # Safety
///
/// The range must lie in a reservation and hold nothing still in use.
pub(crate) unsafe fn discard(addr: *mut u8, len: usize) {
    unsafe { VirtualFree(addr.cast(), len, MEM_DECOMMIT) };
}

/// Returns the highest address of the current thread's stack.
pub(crate) fn stack_top() -> usize {
    let (mut low, mut high) = (0, 0);
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    high
}
