//! Windows bitmaps and icons.

use crate::{Bitmap, Broken, Kind, Picture, Pixel};

/// Reads a number of four bytes, or 0 past the end.
fn long(data: &[u8], at: usize) -> u32 {
    match data.get(at..at + 4) {
        Some(&[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]),
        _ => 0,
    }
}

/// Reads a number of two bytes, or 0 past the end.
fn short(data: &[u8], at: usize) -> u16 {
    match data.get(at..at + 2) {
        Some(&[a, b]) => u16::from_le_bytes([a, b]),
        _ => 0,
    }
}

/// Reads a bitmap file.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let start = long(data, 10) as usize;
    let body = data.get(14..).unwrap_or_default();
    read_body(body, start.checked_sub(14), false).map(Picture::still)
}

/// Reads the largest picture of an icon.
pub fn read_icon(data: &[u8]) -> Result<Picture, Broken> {
    let count = usize::from(short(data, 4));
    let entries = (0..count)
        .map(|at| 6 + at * 16)
        .filter(|at| at + 16 <= data.len());
    let side = |byte: u8| if byte == 0 { 256 } else { u32::from(byte) };
    let best = entries.max_by_key(|at| {
        let size = side(data[*at]) * side(data[at + 1]);
        (size, short(data, at + 6))
    });
    let at = best.ok_or(Broken("the icon is empty"))?;
    let (size, from) = (long(data, at + 8) as usize, long(data, at + 12) as usize);
    let end = from.saturating_add(size).min(data.len());
    let body = data.get(from..end).ok_or(Broken("the icon is damaged"))?;
    if Kind::of(body) == Some(Kind::Png) {
        return crate::png::read(body);
    }
    read_body(body, None, true).map(Picture::still)
}

/// Takes the bits of a color out of a number and widens them to eight.
fn channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let most = u64::from(mask >> mask.trailing_zeros());
    let own = u64::from((value & mask) >> mask.trailing_zeros());
    ((own * 255 + most / 2) / most) as u8
}

/// Reads a bitmap from its second header on. Those of icons are followed by
/// what hides pixels.
fn read_body(data: &[u8], start: Option<usize>, is_icon: bool) -> Result<Bitmap, Broken> {
    let size = long(data, 0) as usize;
    let is_old = size == 12;
    if !is_old && size < 40 {
        return Err(Broken("the header is damaged"));
    }
    let (width, height, depth) = if is_old {
        let (width, height) = (short(data, 4), short(data, 6));
        (u32::from(width), i32::from(height), short(data, 10))
    } else {
        (long(data, 4), long(data, 8) as i32, short(data, 14))
    };
    if !matches!(depth, 1 | 4 | 8 | 16 | 24 | 32) {
        return Err(Broken("the depth is not known"));
    }
    if data.len() < size {
        return Err(Broken("the header is cut"));
    }
    let is_flipped = height > 0;
    let height = if is_icon {
        height.unsigned_abs() / 2
    } else {
        height.unsigned_abs()
    };
    let packing = if is_old { 0 } else { long(data, 16) };
    let mut masks = match depth {
        16 => [0x7c00, 0x3e0, 0x1f, 0],
        _ => [0xff_0000, 0xff00, 0xff, 0],
    };
    let mut from = size;
    if packing == 3 || packing == 6 {
        for (at, mask) in masks.iter_mut().enumerate() {
            if at < 3 || size >= 56 || packing == 6 {
                *mask = long(data, 40 + at * 4);
            }
        }
        if size == 40 {
            from += if packing == 6 { 16 } else { 12 };
        }
    }
    let mut colors: Vec<Pixel> = Vec::new();
    if depth <= 8 {
        let used = if is_old { 0 } else { long(data, 32) as usize };
        let count = if used == 0 { 1 << depth } else { used.min(256) };
        let unit = if is_old { 3 } else { 4 };
        for at in (from..).step_by(unit).take(count) {
            let part = data.get(at..at + 3).ok_or(Broken("colors are missing"))?;
            colors.push([part[2], part[1], part[0], 255]);
        }
        from += count * unit;
    }
    let from = start.filter(|_| !is_icon).unwrap_or(from);
    let mut out = Bitmap::new(width, height, [0, 0, 0, 0])?;
    let body = data.get(from..).unwrap_or_default();
    let numbers;
    let (body, depth) = if packing == 1 || packing == 2 {
        numbers = unpack(body, width as usize, height as usize, packing == 2);
        (&numbers[..], 8)
    } else {
        (body, depth)
    };
    let stride = if packing == 1 || packing == 2 {
        width as usize
    } else {
        (width as usize * usize::from(depth)).div_ceil(32) * 4
    };
    let mut has_alpha = false;
    for (row, y) in body.chunks_exact(stride).zip(0..height) {
        let y = if is_flipped { height - 1 - y } else { y };
        let to = y as usize * width as usize;
        for (x, place) in out.pixels[to..to + width as usize].iter_mut().enumerate() {
            *place = match depth {
                1 | 4 | 8 => {
                    let depth = usize::from(depth);
                    let bit = x * depth;
                    let byte = row.get(bit / 8).copied().unwrap_or(0);
                    let number = byte >> (8 - depth - bit % 8) & ((1u16 << depth) - 1) as u8;
                    let color = colors.get(usize::from(number));
                    color.copied().unwrap_or([0, 0, 0, 255])
                }
                24 => match row.get(x * 3..x * 3 + 3) {
                    Some(&[blue, green, red]) => [red, green, blue, 255],
                    _ => [0, 0, 0, 0],
                },
                16 | 32 => {
                    let value = if depth == 16 {
                        u32::from(short(row, x * 2))
                    } else {
                        long(row, x * 4)
                    };
                    let [red, green, blue] = [0, 1, 2].map(|at| channel(value, masks[at]));
                    let alpha = if masks[3] != 0 {
                        channel(value, masks[3])
                    } else if is_icon && depth == 32 {
                        has_alpha |= value >> 24 != 0;
                        (value >> 24) as u8
                    } else {
                        255
                    };
                    [red, green, blue, alpha]
                }
                _ => return Err(Broken("the depth is not known")),
            };
        }
    }
    if is_icon && !has_alpha {
        let mask = body.get(stride * height as usize..).unwrap_or_default();
        let stride = (width as usize).div_ceil(32) * 4;
        for y in 0..height as usize {
            let to = (height as usize - 1 - y) * width as usize;
            for (x, place) in out.pixels[to..to + width as usize].iter_mut().enumerate() {
                let byte = mask.get(y * stride + x / 8).copied().unwrap_or(0);
                place[3] = if byte >> (7 - x % 8) & 1 == 1 { 0 } else { 255 };
            }
        }
    }
    Ok(out)
}

/// Unpacks the numbers of colors that are written as runs.
fn unpack(data: &[u8], width: usize, height: usize, is_small: bool) -> Vec<u8> {
    let mut out = vec![0; width * height];
    let (mut x, mut y, mut at) = (0, 0, 0);
    let mut put = |x: usize, y: usize, number: u8| {
        if x < width && y < height {
            out[y * width + x] = number;
        }
    };
    let part = |byte: u8, at: usize| match (is_small, at % 2) {
        (false, _) => byte,
        (true, 0) => byte >> 4,
        (true, _) => byte & 15,
    };
    while let Some(&[count, value]) = data.get(at..at + 2) {
        at += 2;
        match (count, value) {
            (0, 0) => (x, y) = (0, y + 1),
            (0, 1) => break,
            (0, 2) => {
                let Some(&[right, down]) = data.get(at..at + 2) else {
                    break;
                };
                (x, y) = (x + usize::from(right), y + usize::from(down));
                at += 2;
            }
            (0, count) => {
                let count = usize::from(count);
                for index in 0..count {
                    let byte = data.get(at + if is_small { index / 2 } else { index });
                    put(x + index, y, part(byte.copied().unwrap_or(0), index));
                }
                x += count;
                let bytes = if is_small { count.div_ceil(2) } else { count };
                at += bytes.next_multiple_of(2);
            }
            (count, value) => {
                for index in 0..usize::from(count) {
                    put(x + index, y, part(value, index));
                }
                x += usize::from(count);
            }
        }
        if y >= height {
            break;
        }
    }
    out
}
