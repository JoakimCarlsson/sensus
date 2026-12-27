//! The few operating system calls the heap needs.

use std::ffi::c_void;
use std::ptr;

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64)
    -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn madvise(addr: *mut c_void, len: usize, advice: i32) -> i32;
    fn pthread_self() -> usize;
    fn pthread_getattr_np(thread: usize, attr: *mut ThreadAttributes) -> i32;
    fn pthread_attr_getstack(
        attr: *const ThreadAttributes,
        addr: *mut *mut c_void,
        size: *mut usize,
    ) -> i32;
    fn pthread_attr_destroy(attr: *mut ThreadAttributes) -> i32;
}

/// Storage for a `pthread_attr_t`, at least as large as any Linux libc needs.
#[repr(C, align(16))]
struct ThreadAttributes([u8; 128]);

const PROT_READ_WRITE: i32 = 3;
const MAP_PRIVATE_ANONYMOUS_NORESERVE: i32 = 0x2 | 0x20 | 0x4000;
const MADV_DONTNEED: i32 = 4;

/// Reserves `len` bytes of zeroed address space that takes no memory until it
/// is touched.
///
/// # Panics
///
/// Panics when the system refuses the reservation.
pub(crate) fn reserve(len: usize) -> *mut u8 {
    map(len).expect("cannot reserve heap address space")
}

/// Reserves zeroed address space like [`reserve`]. Returns nothing when the
/// system refuses.
pub fn map(len: usize) -> Option<*mut u8> {
    let addr = unsafe {
        mmap(
            ptr::null_mut(),
            len,
            PROT_READ_WRITE,
            MAP_PRIVATE_ANONYMOUS_NORESERVE,
            -1,
            0,
        )
    };
    (addr as isize != -1).then_some(addr.cast())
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
pub(crate) unsafe fn discard(addr: *mut u8, len: usize) {
    unsafe { madvise(addr.cast(), len, MADV_DONTNEED) };
}

/// Returns the highest address of the current thread's stack.
///
/// # Panics
///
/// Panics when the thread library cannot describe the thread.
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
