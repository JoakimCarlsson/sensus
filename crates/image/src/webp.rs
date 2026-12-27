//! WebP, also with several frames.

use crate::{Bitmap, Broken, Budget, Frame, Picture, over, vp8, vp8l};
use std::sync::Arc;

/// Goes through the parts of a file.
struct Parts<'d>(&'d [u8]);

impl<'d> Iterator for Parts<'d> {
    type Item = ([u8; 4], &'d [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (head, rest) = self.0.split_at_checked(8)?;
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        let (body, _) = rest.split_at(size.min(rest.len()));
        self.0 = rest.get(size.next_multiple_of(2)..).unwrap_or_default();
        Some(([head[0], head[1], head[2], head[3]], body))
    }
}

/// Reads a number of three bytes.
fn triple(data: &[u8], at: usize) -> u32 {
    u32::from(data[at]) | u32::from(data[at + 1]) << 8 | u32::from(data[at + 2]) << 16
}

/// Reads the pixels of a frame from its parts.
fn pixels(parts: &[u8]) -> Result<Bitmap, Broken> {
    let mut alpha = None;
    for (kind, body) in Parts(parts) {
        match &kind {
            b"ALPH" => alpha = Some(body),
            b"VP8L" => return vp8l::read(body),
            b"VP8 " => {
                let mut bitmap = vp8::read(body)?;
                if let Some(alpha) = alpha {
                    add_alpha(&mut bitmap, alpha);
                }
                return Ok(bitmap);
            }
            _ => {}
        }
    }
    Err(Broken("there are no pixels"))
}

/// Gives a bitmap the transparency that is stored beside it. Damaged data
/// leaves it as it is.
fn add_alpha(bitmap: &mut Bitmap, data: &[u8]) {
    let [flags, body @ ..] = data else {
        return;
    };
    let count = bitmap.pixels.len();
    let mut values: Vec<u8> = match flags & 3 {
        0 => body.to_vec(),
        _ => match vp8l::read_body(body, bitmap.width, bitmap.height) {
            Ok(pixels) => pixels.iter().map(|pixel| (pixel >> 8) as u8).collect(),
            Err(_) => return,
        },
    };
    if values.len() < count {
        return;
    }
    let width = bitmap.width as usize;
    let filter = flags >> 2 & 3;
    if filter > 0 {
        for at in 0..count {
            let (x, y) = (at % width, at / width);
            let guess = match (x, y) {
                (0, 0) => 0,
                (_, 0) => values[at - 1],
                (0, _) => values[at - width],
                _ => match filter {
                    1 => values[at - 1],
                    2 => values[at - width],
                    _ => {
                        let sum = i32::from(values[at - 1]) + i32::from(values[at - width]);
                        (sum - i32::from(values[at - width - 1])).clamp(0, 255) as u8
                    }
                },
            };
            values[at] = values[at].wrapping_add(guess);
        }
    }
    for (pixel, alpha) in bitmap.pixels.iter_mut().zip(values) {
        pixel[3] = alpha;
    }
}

/// Reads a file.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let parts = data.get(12..).unwrap_or_default();
    let mut size = None;
    let mut loops = 1;
    let mut orientation = 1;
    let mut frames = Vec::new();
    for (kind, body) in Parts(parts) {
        match &kind {
            b"VP8X" if body.len() >= 10 && body[0] & 2 != 0 => {
                size = Some((triple(body, 4) + 1, triple(body, 7) + 1));
            }
            b"ANIM" if body.len() >= 6 => {
                loops = u32::from(u16::from_le_bytes([body[4], body[5]]));
            }
            b"ANMF" if body.len() > 16 => frames.push(body),
            b"EXIF" => {
                let own = body.strip_prefix(b"Exif\0\0").unwrap_or(body);
                orientation = crate::jpeg::orientation(own).unwrap_or(1);
            }
            _ => {}
        }
    }
    let Some((width, height)) = size.filter(|_| !frames.is_empty()) else {
        let mut picture = Picture::still(pixels(parts)?);
        picture.orientation = orientation;
        return Ok(picture);
    };
    let mut canvas = Bitmap::new(width, height, [0; 4])?;
    let mut budget = Budget(0);
    let mut out = Vec::new();
    for frame in frames {
        budget.take(width, height)?;
        let Ok(part) = pixels(&frame[16..]) else {
            break;
        };
        let (left, top) = (triple(frame, 0) * 2, triple(frame, 3) * 2);
        let flags = frame[15];
        let rows = top.min(height)..(top + part.height).min(height);
        let place = |y: u32| {
            let from = y as usize * width as usize;
            let end = (left + part.width).min(width) as usize;
            from + (left.min(width)) as usize..from + end.max(left.min(width) as usize)
        };
        for y in rows.clone() {
            for (below, top) in canvas.pixels[place(y)].iter_mut().zip(part.row(y - top)) {
                *below = if flags & 2 == 0 {
                    over(*top, *below)
                } else {
                    *top
                };
            }
        }
        out.push(Frame {
            bitmap: Arc::new(canvas.clone()),
            duration: triple(frame, 12),
        });
        if flags & 1 != 0 {
            rows.for_each(|y| canvas.pixels[place(y)].fill([0; 4]));
        }
    }
    if out.is_empty() {
        return Err(Broken("there are no frames"));
    }
    Ok(Picture {
        frames: out,
        loops,
        orientation,
    })
}

/// Writes a bitmap as a WebP file that keeps every pixel.
pub fn write_webp(bitmap: &Bitmap) -> Vec<u8> {
    let body = vp8l::write(bitmap);
    let mut out = b"RIFF".to_vec();
    let size = body.len().next_multiple_of(2);
    out.extend_from_slice(&(size as u32 + 12).to_le_bytes());
    out.extend_from_slice(b"WEBPVP8L");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out.resize(20 + size, 0);
    out
}
