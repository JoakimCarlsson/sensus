//! The few operating system calls the heap needs.

use std::ffi::c_void;
use std::ptr;

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64)
    -> *mut c_void;
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn pthread_self() -> usize;
    fn sysconf(name: i32) -> i64;
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn madvise(addr: *mut c_void, len: usize, advice: i32) -> i32;
    fn pthread_getattr_np(thread: usize, attr: *mut ThreadAttributes) -> i32;
    fn pthread_attr_getstack(
        attr: *const ThreadAttributes,
        addr: *mut *mut c_void,
        size: *mut usize,
    ) -> i32;
    fn pthread_attr_destroy(attr: *mut ThreadAttributes) -> i32;
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn pthread_get_stackaddr_np(thread: usize) -> *mut c_void;
}

/// Storage for a `pthread_attr_t`, at least as large as any Linux libc needs.
#[cfg(target_os = "linux")]
#[repr(C, align(16))]
struct ThreadAttributes([u8; 128]);

/// Whether a range can be touched after [`discard`] without asking again.
pub(crate) const KEEPS_DISCARDED: bool = true;

const PROT_NONE: i32 = 0;
const PROT_READ_WRITE: i32 = 3;
#[cfg(target_os = "linux")]
const SC_PAGESIZE: i32 = 30;
#[cfg(target_os = "macos")]
const SC_PAGESIZE: i32 = 29;
#[cfg(target_os = "linux")]
const MAP_PRIVATE_ANONYMOUS_NORESERVE: i32 = 0x2 | 0x20 | 0x4000;
#[cfg(target_os = "linux")]
const MADV_DONTNEED: i32 = 4;
#[cfg(target_os = "macos")]
const MAP_PRIVATE_ANONYMOUS_NORESERVE: i32 = 0x2 | 0x1000 | 0x40;
#[cfg(target_os = "macos")]
const MAP_FIXED: i32 = 0x10;

/// Reserves `len` bytes of address space, which must be asked for with
/// [`commit`] before they are touched. Until then they do not count towards
/// the limits of the process.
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
    let addr = unsafe {
        mmap(
            ptr::null_mut(),
            len,
            PROT_NONE,
            MAP_PRIVATE_ANONYMOUS_NORESERVE,
            -1,
            0,
        )
    };
    (addr as isize != -1).then_some(addr.cast())
}

/// Asks for the memory behind a range obtained from [`reserve`] or [`map`].
/// What was not asked for before reads as zero. Returns whether there is
/// enough.
///
/// # Safety
///
/// The range must lie in a reservation.
pub unsafe fn commit(addr: *mut u8, len: usize) -> bool {
    let page = unsafe { sysconf(SC_PAGESIZE) } as usize;
    let before = addr as usize % page;
    let start = addr.wrapping_sub(before);
    len == 0 || unsafe { mprotect(start.cast(), before + len, PROT_READ_WRITE) } == 0
}

/// Gives back a range obtained from [`reserve`] or [`map`].
///
/// # Safety
///
/// Nothing may use the range afterwards.
pub unsafe fn release(addr: *mut u8, len: usize) {
    unsafe { munmap(addr.cast(), len) };
}

/// Returns the memory behind a page-aligned range; it reads as zero afterwards.
///
/// # Safety
///
/// The range must lie in a reservation and hold nothing still in use.
#[cfg(target_os = "linux")]
pub(crate) unsafe fn discard(addr: *mut u8, len: usize) {
    unsafe { madvise(addr.cast(), len, MADV_DONTNEED) };
}

/// Returns the memory behind a page-aligned range; it reads as zero afterwards.
/// New memory takes its place, as advice does not clear it here.
///
/// # Safety
///
/// The range must lie in a reservation and hold nothing still in use.
#[cfg(target_os = "macos")]
pub(crate) unsafe fn discard(addr: *mut u8, len: usize) {
    let flags = MAP_PRIVATE_ANONYMOUS_NORESERVE | MAP_FIXED;
    unsafe { mmap(addr.cast(), len, PROT_READ_WRITE, flags, -1, 0) };
}

/// Returns the highest address of the current thread's stack.
///
/// # Panics
///
/// Panics when the thread library cannot describe the thread.
#[cfg(target_os = "linux")]
pub(crate) fn stack_top() -> usize {
    let mut attr = ThreadAttributes([0; 128]);
    let mut addr = ptr::null_mut();
    let mut size = 0;
    unsafe {
        assert_eq!(pthread_getattr_np(pthread_self(), &mut attr), 0);
        pthread_attr_getstack(&attr, &mut addr, &mut size);
        pthread_attr_destroy(&mut attr);
    }
    addr as usize + size
}

/// Returns the highest address of the current thread's stack.
#[cfg(target_os = "macos")]
pub(crate) fn stack_top() -> usize {
    unsafe { pthread_get_stackaddr_np(pthread_self()) as usize }
}
