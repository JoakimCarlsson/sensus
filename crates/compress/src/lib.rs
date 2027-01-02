//! Compression formats of the web: deflate, gzip, Brotli and Zstandard.

mod bits;
mod brotli;
mod checksum;
mod deflate;
mod gzip;
mod huffman;
mod inflate;
mod stream;
mod zstd;

pub use brotli::decompress as brotli;
pub use checksum::{adler32, crc32};
pub use deflate::{Packer, deflate, zlib};
pub use gzip::{gunzip, gzip, unzlib, unzlib_some};
pub use huffman::{codes as prefix_codes, lengths as prefix_lengths};
pub use inflate::inflate;
pub use stream::{Unpacker, Wrapper};
pub use zstd::decompress as zstd;

use std::fmt;

/// Why data cannot be decompressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The data ends too early.
    Truncated,
    /// The data breaks the rules of its format.
    Invalid,
    /// The result would be larger than allowed.
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Truncated => "compressed data ends too early",
            Error::Invalid => "compressed data is not valid",
            Error::TooLarge => "decompressed data is too large",
        })
    }
}

impl std::error::Error for Error {}

/// Appends `length` bytes that start `distance` bytes before the end.
///
/// # Errors
///
/// Fails when the distance reaches before the start or the result would be
/// larger than `limit`.
#[inline]
fn copy_match(
    out: &mut Vec<u8>,
    distance: usize,
    length: usize,
    limit: usize,
) -> Result<(), Error> {
    let end = out.len();
    if distance == 0 || distance > end {
        return Err(Error::Invalid);
    }
    if end + length > limit {
        return Err(Error::TooLarge);
    }
    let start = end - distance;
    if distance >= length {
        out.extend_from_within(start..start + length);
        return Ok(());
    }
    out.reserve(length);
    if distance == 1 {
        let byte = out[start];
        out.resize(end + length, byte);
        return Ok(());
    }
    let mut left = length;
    while left > 0 {
        let run = left.min(out.len() - start);
        out.extend_from_within(start..start + run);
        left -= run;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
