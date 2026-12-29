//! The bytes of fonts, mapped from files or kept in memory.

use std::fmt;
use std::fs::File;
use std::ops::Deref;
use std::path::Path;

/// Mapping files with the calls of Unix.
#[cfg(unix)]
mod sys {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            off: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }

    const PROT_READ: i32 = 1;
    const MAP_PRIVATE: i32 = 2;

    /// Maps a file of a length that is not 0.
    ///
    /// # Errors
    ///
    /// Fails if the system refuses.
    pub fn map(file: &File, length: usize) -> io::Result<*const u8> {
        let (fd, start) = (file.as_raw_fd(), std::ptr::null_mut());
        let addr = unsafe { mmap(start, length, PROT_READ, MAP_PRIVATE, fd, 0) };
        if addr as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(addr.cast())
    }

    /// Ends a mapping.
    ///
    /// # Safety
    ///
    /// Nothing may use it afterwards.
    pub unsafe fn unmap(start: *const u8, length: usize) {
        unsafe { munmap(start.cast_mut().cast(), length) };
    }
}

/// Mapping files with the calls of Windows.
#[cfg(windows)]
mod sys {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null;

    unsafe extern "system" {
        fn CreateFileMappingW(
            file: *mut c_void,
            security: *const c_void,
            protect: u32,
            high: u32,
            low: u32,
            name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            mapping: *mut c_void,
            access: u32,
            high: u32,
            low: u32,
            len: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(addr: *const c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const PAGE_READONLY: u32 = 2;
    const FILE_MAP_READ: u32 = 4;

    /// Maps a file of a length that is not 0.
    ///
    /// # Errors
    ///
    /// Fails if the system refuses.
    pub fn map(file: &File, length: usize) -> io::Result<*const u8> {
        let file = file.as_raw_handle();
        let mapping = unsafe { CreateFileMappingW(file, null(), PAGE_READONLY, 0, 0, null()) };
        if mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        let addr = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, length) };
        let error = io::Error::last_os_error();
        unsafe { CloseHandle(mapping) };
        if addr.is_null() {
            return Err(error);
        }
        Ok(addr.cast_const().cast())
    }

    /// Ends a mapping.
    ///
    /// # Safety
    ///
    /// Nothing may use it afterwards.
    pub unsafe fn unmap(start: *const u8, _: usize) {
        unsafe { UnmapViewOfFile(start.cast()) };
    }
}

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
        Ok(Data::Mapped(sys::map(&file, length)?, length))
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
            unsafe { sys::unmap(*start, *length) };
        }
    }
}

impl fmt::Debug for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Data({} bytes)", self.len())
    }
}
