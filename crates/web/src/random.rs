//! Randomness nobody can guess.

use ring::rand::{SecureRandom, SystemRandom};

/// Fills a slice with random bytes.
///
/// # Panics
///
/// Panics when the system has none, which would make every secret known.
pub fn fill(bytes: &mut [u8]) {
    let done = SystemRandom::new().fill(bytes);
    done.expect("the system gives random bytes");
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
