//! PNG, also with several frames.

use crate::{Bitmap, Broken, Budget, Frame, MOST_PIXELS, Picture, Pixel, over, wide};
use std::sync::Arc;

/// The first bytes of a file.
const MARK: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
/// Where the passes of an interlaced picture start and how far their pixels are
/// apart.
const PASSES: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// Reads a number of four bytes.
fn long(data: &[u8], at: usize) -> u32 {
    match data.get(at..at + 4) {
        Some(&[a, b, c, d]) => u32::from_be_bytes([a, b, c, d]),
        _ => 0,
    }
}

/// Reads a number of two bytes.
fn short(data: &[u8], at: usize) -> u16 {
    match data.get(at..at + 2) {
        Some(&[a, b]) => u16::from_be_bytes([a, b]),
        _ => 0,
    }
}

/// What the start of a file says.
struct Header {
    /// Pixels in a row.
    width: u32,
    /// Rows.
    height: u32,
    /// Bits of a sample.
    depth: u8,
    /// What the samples stand for.
    color: u8,
    /// Whether the pixels come in passes.
    is_interlaced: bool,
    /// The colors that numbers stand for.
    palette: Vec<Pixel>,
    /// The color that is transparent.
    clear: Option<[u16; 3]>,
}

impl Header {
    /// Returns how many samples a pixel has.
    fn samples(&self) -> usize {
        match self.color {
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 1,
        }
    }

    /// Returns the bytes of a row with some pixels.
    fn stride(&self, width: u32) -> usize {
        (width as usize * self.samples() * usize::from(self.depth)).div_ceil(8)
    }

    /// Returns a pixel of a row.
    fn pixel(&self, row: &[u8], x: usize) -> Pixel {
        let count = self.samples();
        let sample = |at: usize| -> u16 {
            match self.depth {
                16 => short(row, (x * count + at) * 2),
                8 => u16::from(row[x * count + at]),
                depth => {
                    let depth = usize::from(depth);
                    let bit = (x * count + at) * depth;
                    let byte = row[bit / 8] >> (8 - depth - bit % 8);
                    u16::from(byte & ((1 << depth) - 1))
                }
            }
        };
        let byte = |value: u16| match self.depth {
            16 => ((u32::from(value) * 255 + 32895) >> 16) as u8,
            8 => value as u8,
            depth => (value * 255 / ((1 << depth) - 1)) as u8,
        };
        match self.color {
            3 => {
                let number = usize::from(sample(0));
                self.palette.get(number).copied().unwrap_or([0, 0, 0, 255])
            }
            0 | 4 => {
                let gray = sample(0);
                let alpha = if self.color == 4 {
                    byte(sample(1))
                } else if self.clear.is_some_and(|clear| clear[0] == gray) {
                    0
                } else {
                    255
                };
                [byte(gray), byte(gray), byte(gray), alpha]
            }
            _ => {
                let own = [sample(0), sample(1), sample(2)];
                let alpha = if self.color == 6 {
                    byte(sample(3))
                } else if self.clear == Some(own) {
                    0
                } else {
                    255
                };
                [byte(own[0]), byte(own[1]), byte(own[2]), alpha]
            }
        }
    }

    /// Turns the packed data of a frame into pixels. What is missing stays
    /// transparent.
    fn unpack(&self, data: &[u8], width: u32, height: u32) -> Result<Bitmap, Broken> {
        let mut out = Bitmap::new(width, height, [0; 4])?;
        let passes: &[(u32, u32, u32, u32)] = if self.is_interlaced {
            &PASSES
        } else {
            &[(0, 0, 1, 1)]
        };
        let size = |pass: &(u32, u32, u32, u32)| {
            let across = (width + pass.2 - 1).saturating_sub(pass.0) / pass.2;
            let down = (height + pass.3 - 1).saturating_sub(pass.1) / pass.3;
            (across, down)
        };
        let total: usize = passes
            .iter()
            .map(|pass| {
                let (across, down) = size(pass);
                (self.stride(across) + 1) * down as usize
            })
            .sum();
        let mut raw = compress::unzlib(data, total + 65536)
            .or_else(|_| {
                let inner = data.get(2..).unwrap_or_default();
                compress::inflate(inner, total + 65536).map(|(raw, _)| raw)
            })
            .map_err(|_| Broken("the pixels are damaged"))?;
        raw.resize(total.max(raw.len()), 0);
        let unit = (self.samples() * usize::from(self.depth)).div_ceil(8);
        let mut at = 0;
        for pass in passes {
            let (across, down) = size(pass);
            if across == 0 {
                continue;
            }
            let stride = self.stride(across);
            let mut before = vec![0; stride];
            for y in 0..down {
                let filter = raw[at];
                let row = &mut raw[at + 1..at + 1 + stride];
                unfilter(filter, row, &before, unit);
                let to = (pass.1 + y * pass.3) as usize * width as usize + pass.0 as usize;
                let places = out.pixels[to..].iter_mut().step_by(pass.2 as usize);
                self.unpack_row(row, places.take(across as usize));
                before.copy_from_slice(row);
                at += 1 + stride;
            }
        }
        Ok(out)
    }

    /// Turns a row into pixels.
    fn unpack_row<'p>(&self, row: &[u8], places: impl Iterator<Item = &'p mut Pixel>) {
        match (self.color, self.depth) {
            (6, 8) => {
                for (place, pixel) in places.zip(row.as_chunks::<4>().0) {
                    *place = *pixel;
                }
            }
            (2, 8) if self.clear.is_none() => {
                for (place, &[red, green, blue]) in places.zip(row.as_chunks::<3>().0) {
                    *place = [red, green, blue, 255];
                }
            }
            _ => {
                for (x, place) in places.enumerate() {
                    *place = self.pixel(row, x);
                }
            }
        }
    }
}

/// Undoes the filter of a row.
fn unfilter(filter: u8, row: &mut [u8], before: &[u8], unit: usize) {
    match filter {
        1 => {
            for at in unit..row.len() {
                row[at] = row[at].wrapping_add(row[at - unit]);
            }
        }
        2 => {
            for (byte, above) in row.iter_mut().zip(before) {
                *byte = byte.wrapping_add(*above);
            }
        }
        3 => {
            for at in 0..row.len() {
                let left = if at >= unit { row[at - unit] } else { 0 };
                row[at] = row[at].wrapping_add(u8::midpoint(left, before[at]));
            }
        }
        4 => {
            for at in 0..row.len() {
                let (left, corner) = if at >= unit {
                    (row[at - unit], before[at - unit])
                } else {
                    (0, 0)
                };
                row[at] = row[at].wrapping_add(paeth(left, before[at], corner));
            }
        }
        _ => {}
    }
}

/// Returns the neighbor that is nearest to what the three suggest.
#[inline(always)]
fn paeth(left: u8, above: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(above), i16::from(corner));
    let (to_left, to_above) = ((b - c).abs(), (a - c).abs());
    let to_corner = (a + b - 2 * c).abs();
    let other = if to_above <= to_corner { above } else { corner };
    if to_left <= to_above.min(to_corner) {
        left
    } else {
        other
    }
}

/// Where a frame goes and what happens to it later.
#[derive(Clone, Copy)]
struct Place {
    /// Pixels in a row.
    width: u32,
    /// Rows.
    height: u32,
    /// How far right it goes.
    x: u32,
    /// How far down it goes.
    y: u32,
    /// How long it is shown.
    duration: u32,
    /// What happens before the next one.
    dispose: u8,
    /// Whether it goes over what is there.
    blends: bool,
}

/// Reads a file.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let mut header: Option<Header> = None;
    let mut loops = None;
    let mut packed: Vec<u8> = Vec::new();
    let mut frames: Vec<(Place, Vec<u8>)> = Vec::new();
    let mut first_is_frame = false;
    let mut at = MARK.len();
    while at + 8 <= data.len() {
        let length = long(data, at) as usize;
        let kind = &data[at + 4..at + 8];
        let end = (at + 8).saturating_add(length).min(data.len());
        let body = &data[at + 8..end];
        match (kind, &mut header) {
            (b"IHDR", None) if body.len() >= 13 => {
                let made = Header {
                    width: long(body, 0),
                    height: long(body, 4),
                    depth: body[8],
                    color: body[9],
                    is_interlaced: body[12] == 1,
                    palette: Vec::new(),
                    clear: None,
                };
                let fits = match made.color {
                    0 => [1, 2, 4, 8, 16].contains(&made.depth),
                    3 => [1, 2, 4, 8].contains(&made.depth),
                    2 | 4 | 6 => [8, 16].contains(&made.depth),
                    _ => false,
                };
                let count = u64::from(made.width) * u64::from(made.height);
                if !fits || count == 0 || count > MOST_PIXELS {
                    return Err(Broken("the header is damaged"));
                }
                header = Some(made);
            }
            (b"PLTE", Some(header)) => {
                let colors = body.as_chunks::<3>().0.iter();
                header.palette = colors.map(|&[r, g, b]| [r, g, b, 255]).collect();
            }
            (b"tRNS", Some(header)) => match header.color {
                3 => {
                    for (color, alpha) in header.palette.iter_mut().zip(body) {
                        color[3] = *alpha;
                    }
                }
                0 => header.clear = Some([short(body, 0); 3]),
                2 => header.clear = Some([0, 2, 4].map(|at| short(body, at))),
                _ => {}
            },
            (b"acTL", _) => loops = Some(long(body, 4)),
            (b"fcTL", _) if body.len() >= 26 => {
                first_is_frame |= packed.is_empty() && frames.is_empty();
                let (over, under) = (short(body, 20), short(body, 22));
                let under = if under == 0 { 100 } else { under };
                frames.push((
                    Place {
                        width: long(body, 4),
                        height: long(body, 8),
                        x: long(body, 12),
                        y: long(body, 16),
                        duration: u32::from(over) * 1000 / u32::from(under),
                        dispose: body[24],
                        blends: body[25] == 1,
                    },
                    Vec::new(),
                ));
            }
            (b"IDAT", _) => packed.extend_from_slice(body),
            (b"fdAT", _) => {
                if let Some((_, packed)) = frames.last_mut() {
                    packed.extend_from_slice(body.get(4..).unwrap_or_default());
                }
            }
            (b"IEND", _) => break,
            _ => {}
        }
        at = end + 4;
    }
    let header = header.ok_or(Broken("there is no header"))?;
    if packed.is_empty() {
        return Err(Broken("there are no pixels"));
    }
    if loops.is_none() || frames.is_empty() {
        let bitmap = header.unpack(&packed, header.width, header.height)?;
        return Ok(Picture::still(bitmap));
    }
    if first_is_frame {
        frames[0].1 = packed;
    }
    animate(&header, &frames, loops.unwrap_or(0))
}

/// Puts frames onto each other.
fn animate(header: &Header, frames: &[(Place, Vec<u8>)], loops: u32) -> Result<Picture, Broken> {
    let mut canvas = Bitmap::new(header.width, header.height, [0; 4])?;
    let mut budget = Budget(0);
    let mut out = Vec::new();
    for (place, packed) in frames {
        let fits = place.x.saturating_add(place.width) <= header.width
            && place.y.saturating_add(place.height) <= header.height;
        if !fits {
            break;
        }
        budget.take(header.width, header.height)?;
        let Ok(part) = header.unpack(packed, place.width, place.height) else {
            break;
        };
        let before = (place.dispose == 2).then(|| canvas.clone());
        for y in 0..place.height {
            let to = (place.y + y) as usize * canvas.width as usize + place.x as usize;
            let row = &mut canvas.pixels[to..to + place.width as usize];
            if place.blends {
                for (below, top) in row.iter_mut().zip(part.row(y)) {
                    *below = over(*top, *below);
                }
            } else {
                row.copy_from_slice(part.row(y));
            }
        }
        out.push(Frame {
            bitmap: Arc::new(canvas.clone()),
            duration: place.duration,
        });
        if let Some(before) = before {
            canvas = before;
        } else if place.dispose == 1 {
            for y in place.y..place.y + place.height {
                let to = y as usize * canvas.width as usize + place.x as usize;
                canvas.pixels[to..to + place.width as usize].fill([0; 4]);
            }
        }
    }
    if out.is_empty() {
        return Err(Broken("there are no frames"));
    }
    Ok(Picture {
        frames: out,
        loops,
        orientation: 1,
    })
}

/// Adds a part of a file.
fn write_part(out: &mut Vec<u8>, kind: [u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let from = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(body);
    let sum = compress::crc32(0, &out[from..]);
    out.extend_from_slice(&sum.to_be_bytes());
}

/// Writes a bitmap as a PNG file.
pub fn write_png(bitmap: &Bitmap) -> Vec<u8> {
    let is_opaque = bitmap.is_opaque();
    let unit = if is_opaque { 3 } else { 4 };
    let stride = bitmap.width as usize * unit;
    let mut raw = Vec::with_capacity((stride + 1) * bitmap.height as usize);
    let (mut before, mut row) = (vec![0; stride], Vec::with_capacity(stride));
    let mut tried = vec![0; stride];
    for y in 0..bitmap.height {
        row.clear();
        for pixel in bitmap.row(y) {
            row.extend_from_slice(&pixel[..unit]);
        }
        if row == before {
            raw.push(2);
            raw.resize(raw.len() + stride, 0);
            continue;
        }
        let mut best = u32::MAX;
        let from = raw.len();
        raw.resize(from + 1 + stride, 0);
        for filter in [0u8, 1, 2, 4] {
            let cost = wide(
                #[inline(always)]
                || {
                    filter_row(filter, &row, &before, unit, &mut tried);
                    let sizes = tried
                        .iter()
                        .map(|byte| u32::from((*byte as i8).unsigned_abs()));
                    sizes.sum::<u32>()
                },
            );
            if cost < best {
                best = cost;
                raw[from] = filter;
                raw[from + 1..].copy_from_slice(&tried);
            }
        }
        std::mem::swap(&mut before, &mut row);
    }
    let mut out = MARK.to_vec();
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&bitmap.width.to_be_bytes());
    header.extend_from_slice(&bitmap.height.to_be_bytes());
    header.extend_from_slice(&[8, if is_opaque { 2 } else { 6 }, 0, 0, 0]);
    write_part(&mut out, *b"IHDR", &header);
    write_part(&mut out, *b"IDAT", &compress::zlib(&raw));
    write_part(&mut out, *b"IEND", &[]);
    out
}

/// Applies a filter to a row.
#[inline(always)]
fn filter_row(filter: u8, row: &[u8], before: &[u8], unit: usize, out: &mut [u8]) {
    match filter {
        1 => {
            out[..unit].copy_from_slice(&row[..unit]);
            for ((place, own), left) in out[unit..].iter_mut().zip(&row[unit..]).zip(row) {
                *place = own.wrapping_sub(*left);
            }
        }
        2 => {
            for ((place, own), above) in out.iter_mut().zip(row).zip(before) {
                *place = own.wrapping_sub(*above);
            }
        }
        4 => {
            for at in 0..unit {
                out[at] = row[at].wrapping_sub(before[at]);
            }
            let near = row.iter().zip(&before[unit..]).zip(before);
            let places = out[unit..].iter_mut().zip(&row[unit..]);
            for ((place, own), ((left, above), corner)) in places.zip(near) {
                *place = own.wrapping_sub(paeth(*left, *above, *corner));
            }
        }
        _ => out.copy_from_slice(row),
    }
}
