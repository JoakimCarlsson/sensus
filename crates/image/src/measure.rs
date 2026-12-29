//! Finds out how large a picture is without reading its pixels.

use crate::{Broken, Kind};

/// The width and height of a picture, and how it is turned.
pub type Measured = ((u32, u32), u8);
/// Returns two bytes, the first of which counts more.
fn big16(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 2)?;
    Some(u32::from(bytes[0]) << 8 | u32::from(bytes[1]))
}

/// Returns two bytes, the last of which counts more.
fn little16(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 2)?;
    Some(u32::from(bytes[1]) << 8 | u32::from(bytes[0]))
}

/// Returns three bytes, the last of which counts most.
fn little24(data: &[u8], at: usize) -> Option<u32> {
    Some(little16(data, at)? | u32::from(*data.get(at + 2)?) << 16)
}

/// Returns four bytes, the last of which counts most.
fn little32(data: &[u8], at: usize) -> Option<u32> {
    Some(little16(data, at)? | little16(data, at + 2)? << 16)
}

/// Measures a JPEG whose first pass is begun. Returns the size before it is
/// turned, and how it is.
fn jpeg(data: &[u8]) -> Option<Measured> {
    let mut at = 2;
    let mut turn = 1;
    let mut size = None;
    loop {
        while *data.get(at)? != 0xff {
            at += 1;
        }
        while *data.get(at)? == 0xff {
            at += 1;
        }
        let marker = data[at];
        at += 1;
        if matches!(marker, 0 | 1 | 0xd0..=0xd8) {
            continue;
        }
        let length = big16(data, at)? as usize;
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            size = size.or(Some((big16(data, at + 5)?, big16(data, at + 3)?)));
        }
        if marker == 0xe1 {
            let body = data.get(at + 2..at + length)?;
            let exif = body.strip_prefix(b"Exif\0\0");
            if let Some(how) = exif.and_then(crate::jpeg::orientation) {
                turn = how;
            }
        }
        if marker == 0xda {
            let size = size.filter(|_| data.len() >= at + length)?;
            return Some((size, turn));
        }
        if marker == 0xd9 {
            return None;
        }
        at += length;
    }
}

/// Measures a WebP. The first frame of one that moves has to be there. Returns
/// the size before it is turned, and how it is.
fn webp(data: &[u8]) -> Option<Measured> {
    let mut at = 12;
    let mut size: Option<(u32, u32)> = None;
    let mut is_moving = false;
    loop {
        let Some(name) = data.get(at..at + 4) else {
            return Some((size?, 1));
        };
        let length = little32(data, at + 4)? as usize;
        let body = at + 8;
        match name {
            b"VP8X" => {
                let has_exif = data.get(body)? & 8 != 0;
                is_moving = data[body] & 2 != 0;
                let own = (little24(data, body + 4)? + 1, little24(data, body + 7)? + 1);
                size = Some(own);
                if !has_exif && !is_moving {
                    return Some((size?, 1));
                }
            }
            b"ANMF" if is_moving => {
                data.get(body..body + length)?;
                is_moving = false;
            }
            b"EXIF" => {
                let own = data.get(body..body + length)?;
                let own = own.strip_prefix(b"Exif\0\0").unwrap_or(own);
                return Some((size?, crate::jpeg::orientation(own).unwrap_or(1)));
            }
            b"VP8 " if size.is_none() => {
                let (width, height) = (little16(data, body + 6)?, little16(data, body + 8)?);
                return Some(((width & 0x3fff, height & 0x3fff), 1));
            }
            b"VP8L" if size.is_none() => {
                let bits = little32(data, body + 1)?;
                return Some((((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1), 1));
            }
            _ => {}
        }
        at = body + length + (length & 1);
    }
}

/// Returns the size of a picture before it is turned, and how it is, as EXIF
/// numbers it. Turns that belong to the format itself are already in the size.
///
/// # Errors
///
/// Fails when the format is not known or the size cannot be read.
pub fn measure(data: &[u8]) -> Result<Measured, Broken> {
    let still = |size: (u32, u32)| (size, 1);
    let found = match Kind::of(data) {
        Some(Kind::Png) => return crate::png::measure(data),
        Some(Kind::Jpeg) => jpeg(data),
        Some(Kind::Gif) => crate::gif::measure(data).map(still),
        Some(Kind::Webp) => webp(data),
        Some(Kind::Avif) => crate::avif::measure(data).map(still),
        Some(Kind::Bmp | Kind::Ico) => return Ok(still(crate::read(data)?.size())),
        None => return Err(Broken("the format is not known")),
    };
    found
        .filter(|((width, height), _)| *width > 0 && *height > 0)
        .ok_or(Broken("the size is missing"))
}
