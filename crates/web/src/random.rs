//! Randomness nobody can guess.

unsafe extern "C" {
    /// Fills memory with random bytes of the kernel.
    fn getrandom(start: *mut u8, count: usize, flags: u32) -> isize;
}

/// Fills a slice with random bytes.
///
/// # Panics
///
/// Panics when the kernel has none, which would make every secret known.
pub fn fill(bytes: &mut [u8]) {
    let mut done = 0;
    while done < bytes.len() {
        let rest = &mut bytes[done..];
        let count = unsafe { getrandom(rest.as_mut_ptr(), rest.len(), 0) };
        if count < 0 {
            let error = std::io::Error::last_os_error();
            assert_eq!(error.kind(), std::io::ErrorKind::Interrupted, "{error}");
            continue;
        }
        done += count.unsigned_abs();
    }
}

/// Returns a random identifier such as `crypto.randomUUID` gives.
pub fn uuid() -> String {
    let mut bytes = [0; 16];
    fill(&mut bytes);
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let mut out = String::with_capacity(36);
    for (at, byte) in bytes.iter().enumerate() {
        if [4, 6, 8, 10].contains(&at) {
            out.push('-');
        }
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
