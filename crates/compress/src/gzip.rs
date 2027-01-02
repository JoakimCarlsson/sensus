//! The gzip and zlib wrappers around deflate data.

use crate::inflate::inflate_onto;
use crate::{Error, deflate, inflate};

/// A header without a name or a time.
pub(crate) const HEADER: [u8; 10] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];

/// Decompresses gzip data, which may have several members.
///
/// # Errors
///
/// Fails when the data is broken or the result larger than `limit`.
pub fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut rest = data;
    loop {
        let start = header_length(rest)?;
        let (part, used) = inflate(&rest[start..], limit - out.len())?;
        if out.is_empty() {
            out = part;
        } else {
            out.extend_from_slice(&part);
        }
        rest = rest.get(start + used + 8..).unwrap_or_default();
        if !rest.starts_with(&[0x1f, 0x8b]) {
            return Ok(out);
        }
    }
}

/// Returns the length of a gzip header.
fn header_length(data: &[u8]) -> Result<usize, Error> {
    let header = data.get(..10).ok_or(Error::Truncated)?;
    if header[..3] != [0x1f, 0x8b, 8] {
        return Err(Error::Invalid);
    }
    let flags = header[3];
    let mut at = 10;
    if flags & 4 != 0 {
        let size = data.get(at..at + 2).ok_or(Error::Truncated)?;
        at += 2 + usize::from(u16::from_le_bytes([size[0], size[1]]));
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            let rest = data.get(at..).ok_or(Error::Truncated)?;
            let end = rest.iter().position(|byte| *byte == 0);
            at += end.ok_or(Error::Truncated)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    if at > data.len() {
        return Err(Error::Truncated);
    }
    Ok(at)
}

/// Compresses data as gzip data.
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = HEADER.to_vec();
    out.extend(deflate(data));
    out.extend(crate::crc32(0, data).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

/// Decompresses zlib data. Raw deflate data is accepted too, because servers
/// send both as `deflate`.
///
/// # Errors
///
/// Fails when the data is broken or the result larger than `limit`.
pub fn unzlib(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    inflate(&data[header_of(data)..], limit).map(|(out, _)| out)
}

/// Decompresses as much of zlib or raw deflate data as is there and not broken,
/// up to about `limit` bytes.
pub fn unzlib_some(data: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(3).min(limit));
    let _ = inflate_onto(&data[header_of(data)..], &mut out, limit);
    out
}

/// Returns how long the header of zlib data is, which raw deflate data lacks.
fn header_of(data: &[u8]) -> usize {
    let is_wrapped = matches!(data, [first, second, ..]
        if first & 15 == 8 && (u16::from(*first) << 8 | u16::from(*second)) % 31 == 0);
    if is_wrapped { 2 } else { 0 }
}
