//! Limits on Windows: no child processes, and the low integrity level, which
//! can write nearly nothing.

use std::ffi::c_void;
use std::io;

/// A security identifier with its attributes, as a label of a process.
#[repr(C)]
struct Label {
    /// The identifier.
    id: *const c_void,
    /// The attributes.
    attributes: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn SetProcessMitigationPolicy(policy: i32, value: *const c_void, size: usize) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
    fn SetTokenInformation(token: *mut c_void, kind: i32, value: *const c_void, size: u32) -> i32;
}

const PROCESS_CHILD_PROCESS_POLICY: i32 = 13;
const NO_CHILD_PROCESSES: u32 = 1;
const TOKEN_QUERY: u32 = 0x8;
const TOKEN_ADJUST_DEFAULT: u32 = 0x80;
const TOKEN_INTEGRITY_LEVEL: i32 = 25;
const SE_GROUP_INTEGRITY: u32 = 0x20;
/// The identifier of the low level, S-1-16-4096.
const LOW: [u32; 3] = [0x0000_0101, 0x1000_0000, 4096];

/// Returns the last error of the system if a call failed.
fn check(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Gives up what pages have no use for.
pub fn enter() -> io::Result<()> {
    let policy = NO_CHILD_PROCESSES;
    let size = size_of_val(&policy);
    let value = (&raw const policy).cast();
    check(unsafe { SetProcessMitigationPolicy(PROCESS_CHILD_PROCESS_POLICY, value, size) })?;
    let mut token = std::ptr::null_mut();
    let access = TOKEN_QUERY | TOKEN_ADJUST_DEFAULT;
    check(unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) })?;
    let label = Label {
        id: LOW.as_ptr().cast(),
        attributes: SE_GROUP_INTEGRITY,
    };
    let size = (size_of::<Label>() + size_of_val(&LOW)) as u32;
    let value = (&raw const label).cast();
    let done = check(unsafe { SetTokenInformation(token, TOKEN_INTEGRITY_LEVEL, value, size) });
    unsafe { CloseHandle(token) };
    done
}
