//! How the C library looks up hosts and users when it is part of the program.
//!
//! What a system configures for that can be in libraries, which only work with
//! the C library of that system, and break the program otherwise.

use std::ffi::{CStr, c_char};

unsafe extern "C" {
    /// Sets where the C library looks up one kind of names.
    fn __nss_configure_lookup(kind: *const c_char, places: *const c_char) -> i32;
}

/// Where each kind of names is looked up, all of it without other libraries.
const PLACES: [(&CStr, &CStr); 2] = [(c"hosts", c"files dns"), (c"passwd", c"files")];

/// Keeps the C library from loading others. Has to be called before anything is
/// looked up.
pub fn look_up_alone() {
    for (kind, places) in PLACES {
        unsafe { __nss_configure_lookup(kind.as_ptr(), places.as_ptr()) };
    }
}
