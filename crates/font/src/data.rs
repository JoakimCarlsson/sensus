//! The bytes of fonts, mapped from files or kept in memory.

use std::ffi::c_void;
use std::fmt;
use std::fs::File;
use std::ops::Deref;
use std::os::fd::AsRawFd;
use std::path::Path;

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64)
    -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

const PROT_READ: i32 = 1;
const MAP_PRIVATE: i32 = 2;

/// The bytes of a font.
pub enum Data {
    /// Bytes that were loaded.
    Owned(Vec<u8>),
    /// A file: where it is mapped and its length.
    Mapped(*const u8, usize),
}

unsafe impl Send for Data {}
unsafe impl Sync for Data {}

impl Data {
    /// Maps a file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened or mapped.
    pub fn open(path: &Path) -> std::io::Result<Data> {
        let file = File::open(path)?;
        let length = usize::try_from(file.metadata()?.len()).unwrap_or(0);
        if length == 0 {
            return Ok(Data::Owned(Vec::new()));
        }
        let addr = unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                PROT_READ,
                MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if addr as isize == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Data::Mapped(addr.cast(), length))
    }
}

impl Deref for Data {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Data::Owned(bytes) => bytes,
            Data::Mapped(start, length) => unsafe { std::slice::from_raw_parts(*start, *length) },
        }
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        if let Data::Mapped(start, length) = self {
            unsafe { munmap(start.cast_mut().cast(), *length) };
        }
    }
}

impl fmt::Debug for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Data({} bytes)", self.len())
    }
}
