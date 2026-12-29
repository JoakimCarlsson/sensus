//! WebP, also with several frames.

use crate::reel::{Cell, Film, Leaves};
use crate::{Bitmap, Broken, Picture, Reel, vp8, vp8_write, vp8l};
use std::ops::Range;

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

/// Reports whether a file ends before it says. Chrome shows nothing of such a
/// file.
pub fn is_cut(data: &[u8]) -> bool {
    let size = data.get(4..8).and_then(|own| own.first_chunk());
    size.is_none_or(|own| (data.len() as u64) < u64::from(u32::from_le_bytes(*own)) + 8)
}

/// Reads how a picture is turned, if something says so.
fn orientation(parts: &[u8]) -> u8 {
    let exif = Parts(parts).find(|(kind, _)| kind == b"EXIF");
    let own = exif.map(|(_, body)| body.strip_prefix(b"Exif\0\0").unwrap_or(body));
    own.and_then(crate::jpeg::orientation).unwrap_or(1)
}

/// Reads a file, of one with several frames the first.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let parts = data.get(12..).unwrap_or_default();
    if is_cut(data) {
        let ((width, height), _) = crate::measure(data)?;
        return Bitmap::new(width, height, [0; 4]).map(Picture::still);
    }
    if let Some(mut reel) = reel(data) {
        return reel.frame(data, 0);
    }
    Ok(Picture {
        bitmap: pixels(parts)?,
        orientation: orientation(parts),
    })
}

/// Finds the frames of a file, unless it has a single picture or is cut.
pub fn reel(data: &[u8]) -> Option<Reel> {
    let parts = data.get(12..)?;
    let head = match Parts(parts).next()? {
        (kind, body) if &kind == b"VP8X" && body.len() >= 10 && body[0] & 2 != 0 => body,
        _ => return None,
    };
    if is_cut(data) {
        return None;
    }
    let mut loops = 1;
    let (mut cells, mut places) = (Vec::new(), Vec::new());
    for (kind, body) in Parts(parts) {
        match &kind {
            b"ANIM" if body.len() >= 6 => {
                loops = u32::from(u16::from_le_bytes([body[4], body[5]]));
            }
            b"ANMF" if body.len() > 16 => {
                let [left, top, width, height] = [0, 3, 6, 9].map(|at| triple(body, at));
                let flags = body[15];
                let blends = flags & 2 == 0;
                let is_opaque = body[16..].starts_with(b"VP8 ");
                cells.push(Cell {
                    area: [left * 2, top * 2, width + 1, height + 1],
                    duration: triple(body, 12),
                    leaves: if flags & 1 != 0 {
                        Leaves::Nothing
                    } else {
                        Leaves::All
                    },
                    blends,
                    is_solid: !blends || is_opaque,
                });
                let start = body.as_ptr() as usize - data.as_ptr() as usize;
                places.push(start + 16..start + body.len());
            }
            _ => {}
        }
    }
    let size = (triple(head, 4) + 1, triple(head, 7) + 1);
    let is_empty = cells.is_empty();
    let film = Box::new(Frames(places));
    (!is_empty).then(|| Reel::new(film, cells, size, loops, orientation(parts)))
}

/// Reads the pixels of frames, given where the parts of each are.
struct Frames(Vec<Range<usize>>);

impl Film for Frames {
    fn part(&mut self, data: &[u8], at: usize) -> Result<Bitmap, Broken> {
        pixels(data.get(self.0[at].clone()).unwrap_or_default())
    }
}

/// Returns the samples of a file with a single picture that lost detail and
/// through which nothing is seen.
pub fn samples(data: &[u8]) -> Option<video::Frame> {
    let mut found = None;
    for (kind, body) in Parts(data.get(12..)?) {
        match &kind {
            b"ALPH" | b"ANMF" | b"VP8L" => return None,
            b"VP8 " => found = found.or(Some(body)),
            _ => {}
        }
    }
    vp8::samples(found?)
}

/// Makes a file of some parts.
fn join(parts: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let sizes = parts
        .iter()
        .map(|(_, body)| 8 + body.len().next_multiple_of(2));
    let size = 4 + sizes.sum::<usize>();
    let mut out = Vec::with_capacity(8 + size);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    for (kind, body) in parts {
        out.extend_from_slice(*kind);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        out.resize(out.len().next_multiple_of(2), 0);
    }
    out
}

/// Writes a bitmap as a WebP file with a quality from 0 to 100, or so that it
/// keeps every pixel. What is too large to lose detail keeps it.
pub fn write_webp(bitmap: &Bitmap, quality: Option<u8>) -> Vec<u8> {
    let Some(frame) = quality.and_then(|quality| vp8_write::write(bitmap, quality)) else {
        return join(&[(b"VP8L", &vp8l::write(bitmap))]);
    };
    if bitmap.pixels.iter().all(|pixel| pixel[3] == 255) {
        return join(&[(b"VP8 ", &frame)]);
    }
    let alpha = Bitmap {
        width: bitmap.width,
        height: bitmap.height,
        pixels: bitmap
            .pixels
            .iter()
            .map(|pixel| [0, pixel[3], 0, 255])
            .collect(),
    };
    let mut hidden = vp8l::write(&alpha).split_off(4);
    hidden[0] = 1;
    let mut head = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    head[4..7].copy_from_slice(&(bitmap.width - 1).to_le_bytes()[..3]);
    head[7..].copy_from_slice(&(bitmap.height - 1).to_le_bytes()[..3]);
    join(&[(b"VP8X", &head), (b"ALPH", &hidden), (b"VP8 ", &frame)])
}
