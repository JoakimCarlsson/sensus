//! Limits on macOS: a profile of Seatbelt.

use crate::Limits;
use std::ffi::{CStr, CString, c_char, c_int};
use std::fmt::Write;
use std::io;

unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

/// What every process gives up.
const PROFILE: &str = "(version 1)(allow default)(deny process-exec*)(deny process-fork)\
    (deny file-write*)(allow file-write* (literal \"/dev/null\"))(deny network-inbound)\
    (deny signal (target others))";

/// Gives up what the limits do not leave. Files are only kept from it that are
/// in folders of users, since the libraries of the system need many others.
pub fn enter(limits: &Limits) -> io::Result<()> {
    let mut profile = PROFILE.to_owned();
    if let Some(places) = &limits.reads {
        profile.push_str("(deny file-read-data (subpath \"/Users\") (subpath \"/Volumes\"))");
        for place in places {
            let place = place.to_string_lossy();
            let place = place.replace('\\', "\\\\").replace('"', "\\\"");
            let _ = write!(profile, "(allow file-read-data (subpath \"{place}\"))");
        }
    }
    let profile = CString::new(profile)?;
    let mut error = std::ptr::null_mut();
    if unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) } == 0 {
        return Ok(());
    }
    if error.is_null() {
        return Err(io::Error::last_os_error());
    }
    let why = unsafe { CStr::from_ptr(error) }
        .to_string_lossy()
        .into_owned();
    unsafe { sandbox_free_error(error) };
    Err(io::Error::other(why))
}
