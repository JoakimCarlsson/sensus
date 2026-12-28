//! Finds out how large a picture is without reading its pixels.

use crate::{Broken, Kind};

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

/// Measures a JPEG. The size is that after it was turned.
fn jpeg(data: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    let mut is_turned = false;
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
            let (height, width) = (big16(data, at + 3)?, big16(data, at + 5)?);
            return Some(if is_turned {
                (height, width)
            } else {
                (width, height)
            });
        }
        if marker == 0xe1 {
            let body = data.get(at + 2..at + length)?;
            let exif = body.strip_prefix(b"Exif\0\0");
            if let Some(how) = exif.and_then(crate::jpeg::orientation) {
                is_turned = how >= 5;
            }
        }
        if marker == 0xda || marker == 0xd9 {
            return None;
        }
        at += length;
    }
}

/// Measures a WebP.
fn webp(data: &[u8]) -> Option<(u32, u32)> {
    let mut at = 12;
    let mut size = None;
    loop {
        let Some(name) = data.get(at..at + 4) else {
            return size;
        };
        let length = little32(data, at + 4)? as usize;
        let body = at + 8;
        match name {
            b"VP8X" => {
                let has_exif = data.get(body)? & 8 != 0;
                let own = (little24(data, body + 4)? + 1, little24(data, body + 7)? + 1);
                size = Some(own);
                if !has_exif {
                    return size;
                }
            }
            b"EXIF" => {
                let own = data.get(body..body + length)?;
                let own = own.strip_prefix(b"Exif\0\0").unwrap_or(own);
                let is_turned = crate::jpeg::orientation(own).is_some_and(|how| how >= 5);
                return size.map(|(width, height)| {
                    if is_turned {
                        (height, width)
                    } else {
                        (width, height)
                    }
                });
            }
            b"VP8 " if size.is_none() => {
                let (width, height) = (little16(data, body + 6)?, little16(data, body + 8)?);
                return Some((width & 0x3fff, height & 0x3fff));
            }
            b"VP8L" if size.is_none() => {
                let bits = little32(data, body + 1)?;
                return Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1));
            }
            _ => {}
        }
        at = body + length + (length & 1);
    }
}

/// Returns the size of a picture as it is shown.
///
/// # Errors
///
/// Fails when the format is not known or the size cannot be read.
pub fn measure(data: &[u8]) -> Result<(u32, u32), Broken> {
    let size = match Kind::of(data) {
        Some(Kind::Png) => data
            .get(12..16)
            .filter(|name| *name == b"IHDR")
            .and_then(|_| {
                let part = |at: usize| Some(big16(data, at)? << 16 | big16(data, at + 2)?);
                Some((part(16)?, part(20)?))
            }),
        Some(Kind::Jpeg) => jpeg(data),
        Some(Kind::Gif) => little16(data, 6).zip(little16(data, 8)),
        Some(Kind::Webp) => webp(data),
        Some(Kind::Avif) => crate::avif::measure(data),
        Some(Kind::Bmp | Kind::Ico) => return Ok(crate::read(data)?.size()),
        None => return Err(Broken("the format is not known")),
    };
    size.filter(|(width, height)| *width > 0 && *height > 0)
        .ok_or(Broken("the size is missing"))
}
