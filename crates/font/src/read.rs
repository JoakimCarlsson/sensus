//! Numbers in font files. What lies outside of the data reads as zero.

/// Returns the byte at an offset.
#[inline]
pub fn u8_at(data: &[u8], at: usize) -> u8 {
    data.get(at).copied().unwrap_or(0)
}

/// Returns the 16-bit number at an offset.
#[inline]
pub fn u16_at(data: &[u8], at: usize) -> u16 {
    match data.get(at..at.wrapping_add(2)) {
        Some(bytes) => u16::from_be_bytes([bytes[0], bytes[1]]),
        None => 0,
    }
}

/// Returns the 16-bit number at an offset as a place or count.
#[inline]
pub fn index_at(data: &[u8], at: usize) -> usize {
    usize::from(u16_at(data, at))
}

/// Returns the signed 16-bit number at an offset.
#[inline]
pub fn i16_at(data: &[u8], at: usize) -> i16 {
    u16_at(data, at) as i16
}

/// Returns the 32-bit number at an offset.
#[inline]
pub fn u32_at(data: &[u8], at: usize) -> u32 {
    match data.get(at..at.wrapping_add(4)) {
        Some(bytes) => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        None => 0,
    }
}

/// Returns the 32-bit number at an offset as an offset.
#[inline]
pub fn offset_at(data: &[u8], at: usize) -> usize {
    u32_at(data, at) as usize
}

/// Returns the number with 16 bits after the point at an offset.
#[inline]
pub fn fixed_at(data: &[u8], at: usize) -> f32 {
    u32_at(data, at) as i32 as f32 / 65536.0
}

/// Returns the number with 14 bits after the point at an offset.
#[inline]
pub fn f2dot14_at(data: &[u8], at: usize) -> f32 {
    f32::from(i16_at(data, at)) / 16384.0
}

/// Returns the data from an offset on.
#[inline]
pub fn from(data: &[u8], at: usize) -> &[u8] {
    data.get(at..).unwrap_or(&[])
}

/// Returns the data from an offset that is written at `at`, or nothing if the
/// offset is zero.
#[inline]
pub fn linked(data: &[u8], at: usize) -> Option<&[u8]> {
    let offset = index_at(data, at);
    (offset != 0).then(|| from(data, offset))
}

/// Returns the data from a 32-bit offset that is written at `at`, or nothing if
/// the offset is zero.
#[inline]
pub fn linked_far(data: &[u8], at: usize) -> Option<&[u8]> {
    let offset = offset_at(data, at);
    (offset != 0).then(|| from(data, offset))
}
