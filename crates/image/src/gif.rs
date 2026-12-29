//! GIF.

use crate::reel::{Cell, Film, Leaves};
use crate::{Bitmap, Broken, MOST_PIXELS, Picture, Pixel, Reel};

/// Reads bytes in order.
struct Bytes<'d> {
    /// All bytes.
    data: &'d [u8],
    /// Where to go on.
    at: usize,
}

impl<'d> Bytes<'d> {
    /// Takes a byte.
    fn byte(&mut self) -> Option<u8> {
        let byte = self.data.get(self.at).copied()?;
        self.at += 1;
        Some(byte)
    }

    /// Takes a number of two bytes.
    fn short(&mut self) -> Option<u32> {
        Some(u32::from(self.byte()?) | u32::from(self.byte()?) << 8)
    }

    /// Takes some bytes, or fewer at the end.
    fn take(&mut self, count: usize) -> &'d [u8] {
        let from = self.at.min(self.data.len());
        let end = (from + count).min(self.data.len());
        self.at = end;
        &self.data[from..end]
    }

    /// Takes blocks up to the empty one at their end.
    fn blocks(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(size) = self.byte().filter(|size| *size > 0) {
            out.extend_from_slice(self.take(usize::from(size)));
        }
        out
    }

    /// Leaves out blocks up to the empty one at their end. Returns whether that
    /// was found.
    fn skip_blocks(&mut self) -> bool {
        while let Some(size) = self.byte() {
            if size == 0 {
                return true;
            }
            self.take(usize::from(size));
        }
        false
    }

    /// Takes a table of colors.
    fn colors(&mut self, flags: u8) -> Vec<Pixel> {
        let count = 2usize << (flags & 7);
        let colors = self.take(count * 3).as_chunks::<3>().0.iter();
        colors.map(|&[r, g, b]| [r, g, b, 255]).collect()
    }
}

/// Unpacks the numbers of colors.
fn unpack(data: &[u8], least: u8, count: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(count);
    let least = least.clamp(1, 11);
    let (clear, end) = (1u16 << least, (1u16 << least) + 1);
    let mut places: Vec<(u32, u32)> = Vec::with_capacity(4096);
    let mut width = u32::from(least) + 1;
    let (mut bits, mut held) = (0u32, 0);
    let mut before: Option<(u32, u32)> = None;
    for byte in data {
        bits |= u32::from(*byte) << held;
        held += 8;
        while held >= width {
            let code = (bits & ((1 << width) - 1)) as u16;
            bits >>= width;
            held -= width;
            if code == clear {
                places.clear();
                width = u32::from(least) + 1;
                before = None;
                continue;
            }
            if code == end || out.len() >= count {
                return out;
            }
            let start = out.len() as u32;
            if code < clear {
                out.push(code as u8);
            } else if let Some(&(from, length)) = places.get(usize::from(code - end) - 1) {
                for at in from..from + length {
                    out.push(out[at as usize]);
                }
            } else if let Some((from, length)) = before {
                for at in from..from + length {
                    out.push(out[at as usize]);
                }
                out.push(out[from as usize]);
            } else {
                return out;
            }
            if let Some((from, length)) = before
                && places.len() + usize::from(end) + 1 < 4096
            {
                places.push((from, length + 1));
                if places.len() + usize::from(end) + 1 == 1 << width && width < 12 {
                    width += 1;
                }
            }
            before = Some((start, out.len() as u32 - start));
        }
    }
    out
}

/// What a file says about the next frame.
#[derive(Clone, Copy, Default)]
struct Control {
    /// How long it is shown, in milliseconds.
    duration: u32,
    /// What happens before the next one.
    dispose: u8,
    /// The color that is transparent.
    clear: Option<u8>,
}

/// Where the passes of a frame whose rows are mixed start, how far their rows
/// are apart and how many rows one stands for until later ones come.
const PASSES: [(u32, u32, u32); 4] = [(0, 8, 8), (4, 8, 4), (2, 4, 2), (1, 2, 1)];

/// What is in a file.
struct Strip {
    /// The colors of frames without their own.
    shared: Vec<Pixel>,
    /// Where the frames start and what color of them is transparent.
    starts: Vec<(usize, Option<u8>)>,
    /// What else is said about the frames.
    cells: Vec<Cell>,
    /// The width and height, large enough for the first frame.
    size: (u32, u32),
    /// How often the frames are shown.
    loops: u32,
    /// Whether the end of the file was found.
    has_end: bool,
    /// Whether the last frame ends.
    is_whole: bool,
}

/// Reads where a frame goes: its place, width and height.
fn read_area(bytes: &mut Bytes) -> Option<[u32; 4]> {
    Some([
        bytes.short()?,
        bytes.short()?,
        bytes.short()?,
        bytes.short()?,
    ])
}

/// Finds the frames of a file, or only the first if `is_short`.
fn walk(data: &[u8], is_short: bool) -> Result<Strip, Broken> {
    let mut bytes = Bytes { data, at: 6 };
    let start = (bytes.short(), bytes.short(), bytes.byte());
    let (Some(width), Some(height), Some(flags)) = start else {
        return Err(Broken("the header is damaged"));
    };
    bytes.take(2);
    let has_colors = flags & 0x80 != 0;
    let mut strip = Strip {
        shared: if has_colors {
            bytes.colors(flags)
        } else {
            Vec::new()
        },
        starts: Vec::new(),
        cells: Vec::new(),
        size: (width, height),
        loops: 1,
        has_end: false,
        is_whole: false,
    };
    let mut control = Control::default();
    while let Some(kind) = bytes.byte() {
        match (kind, strip.cells.is_empty()) {
            (0x21, _) => match bytes.byte() {
                Some(0xf9) => {
                    if let [flags, low, high, clear, ..] = bytes.blocks()[..] {
                        control = Control {
                            duration: (u32::from(low) | u32::from(high) << 8) * 10,
                            dispose: flags >> 2 & 7,
                            clear: (flags & 1 != 0).then_some(clear),
                        };
                    }
                }
                Some(0xff) => {
                    let body = bytes.blocks();
                    let names: [&[u8]; 2] = [b"NETSCAPE2.0", b"ANIMEXTS1.0"];
                    let own = names.iter().find_map(|name| body.strip_prefix(*name));
                    if let Some([1, low, high, ..]) = own {
                        let again = u32::from(*low) | u32::from(*high) << 8;
                        strip.loops = if again == 0 { 0 } else { again + 1 };
                    }
                }
                _ => {
                    bytes.skip_blocks();
                }
            },
            (0x2c, is_first) => {
                let start = bytes.at;
                let Some((area, flags)) = read_area(&mut bytes).zip(bytes.byte()) else {
                    break;
                };
                if is_first {
                    let (right, bottom) = (area[0] + area[2], area[1] + area[3]);
                    strip.size = (width.max(right), height.max(bottom));
                }
                let control = std::mem::take(&mut control);
                strip.starts.push((start, control.clear));
                strip.cells.push(Cell {
                    area,
                    duration: control.duration,
                    leaves: match control.dispose {
                        2 => Leaves::Nothing,
                        3 => Leaves::Before,
                        _ => Leaves::All,
                    },
                    blends: true,
                    is_solid: control.clear.is_none(),
                });
                if is_short {
                    break;
                }
                if flags & 0x80 != 0 {
                    bytes.take(6 << (flags & 7));
                }
                bytes.byte();
                strip.is_whole = bytes.skip_blocks();
            }
            (0x3b, _) => {
                strip.has_end = true;
                break;
            }
            _ => break,
        }
    }
    Ok(strip)
}

/// Returns the size of the picture of a file. Its first frame has to be begun.
pub fn measure(data: &[u8]) -> Option<(u32, u32)> {
    let strip = walk(data, true).ok()?;
    (strip.has_end || !strip.cells.is_empty()).then_some(strip.size)
}

/// Finds the frames of a file.
pub fn reel(data: &[u8]) -> Option<Reel> {
    let strip = walk(data, false).ok()?;
    let film = Frames {
        shared: strip.shared,
        starts: strip.starts,
    };
    let own = Reel::new(Box::new(film), strip.cells, strip.size, strip.loops, 1);
    Some(own.cut(strip.is_whole))
}

/// Reads the first frame of a file. A damaged one is shown up to where it
/// breaks.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let strip = walk(data, true)?;
    if strip.cells.is_empty() {
        return Bitmap::new(strip.size.0, strip.size.1, [0; 4]).map(Picture::still);
    }
    let film = Frames {
        shared: strip.shared,
        starts: strip.starts,
    };
    Reel::new(Box::new(film), strip.cells, strip.size, 1, 1).frame(data, 0)
}

/// Reads the pixels of frames.
struct Frames {
    /// The colors of frames without their own.
    shared: Vec<Pixel>,
    /// Where the frames start and what color of them is transparent.
    starts: Vec<(usize, Option<u8>)>,
}

impl Film for Frames {
    fn part(&mut self, data: &[u8], at: usize) -> Result<Bitmap, Broken> {
        const ENDS: Broken = Broken("a frame ends early");
        let (start, clear) = self.starts[at];
        let mut bytes = Bytes { data, at: start };
        let [_, _, width, height] = read_area(&mut bytes).ok_or(ENDS)?;
        let flags = bytes.byte().ok_or(ENDS)?;
        let own = (flags & 0x80 != 0).then(|| bytes.colors(flags));
        let colors = own.as_deref().unwrap_or(&self.shared);
        let least = bytes.byte().unwrap_or(2);
        let count = width as usize * height as usize;
        if count as u64 > MOST_PIXELS {
            return Err(Broken("a frame is too large"));
        }
        let numbers = unpack(&bytes.blocks(), least, count);
        let mut palette = [[0, 0, 0, 255]; 256];
        palette[..colors.len()].copy_from_slice(colors);
        if let Some(clear) = clear {
            palette[usize::from(clear)] = [0; 4];
        }
        let across = width.max(1) as usize;
        let is_mixed = flags & 0x40 != 0;
        let rows = if is_mixed {
            height
        } else {
            numbers.len().div_ceil(across) as u32
        };
        let mut part = Bitmap::new(width.max(1), rows.max(1), [0; 4])?;
        let mut fill = |numbers: &[u8], y: u32| {
            let places = &mut part.pixels[y as usize * across..];
            for (place, number) in places.iter_mut().zip(numbers) {
                *place = palette[usize::from(*number)];
            }
        };
        if !is_mixed {
            fill(&numbers, 0);
            return Ok(part);
        }
        let rows = PASSES.iter().flat_map(|&(from, step, share)| {
            (from..height)
                .step_by(step as usize)
                .map(move |y| (y, share))
        });
        for ((y, share), row) in rows.zip(numbers.chunks(across)) {
            let is_whole = numbers.len() < count && row.len() == across;
            let end = if is_whole {
                height.min(y + share)
            } else {
                y + 1
            };
            (y..end).for_each(|y| fill(row, y));
        }
        Ok(part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a file of 8 by 8 pixels with frames, each with its place, the
    /// number of its color, how it is disposed of and whether color 0 is
    /// transparent.
    fn file(frames: &[([u8; 4], u8, u8, bool)]) -> Vec<u8> {
        let mut out = b"GIF89a\x08\0\x08\0\x81\0\0".to_vec();
        out.extend([0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]);
        out.extend(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x02\0\0");
        for ([left, top, width, height], color, dispose, has_clear) in frames {
            let flags = dispose << 2 | u8::from(*has_clear);
            out.extend([0x21, 0xf9, 4, flags, 5, 0, 0, 0]);
            out.extend([0x2c, *left, 0, *top, 0, *width, 0, *height, 0, 0, 2]);
            let mut bits = 0u128;
            let codes = (0..width * height).flat_map(|_| [4, *color]);
            let mut data = Vec::new();
            let mut held = 0;
            for code in codes.chain([5]) {
                bits |= u128::from(code) << held;
                held += 3;
                while held >= 8 {
                    data.push(bits as u8);
                    bits >>= 8;
                    held -= 8;
                }
            }
            data.push(bits as u8);
            out.push(data.len() as u8);
            out.extend(data);
            out.push(0);
        }
        out.push(0x3b);
        out
    }

    /// Frames are put onto each other as they are disposed of, in any order.
    #[test]
    fn reads_frames() {
        let data = file(&[
            ([0, 0, 8, 8], 1, 1, false),
            ([0, 0, 4, 4], 2, 3, false),
            ([4, 4, 4, 4], 3, 2, false),
            ([0, 4, 4, 4], 0, 1, true),
        ]);
        let mut reel = reel(&data).unwrap();
        assert_eq!((reel.count(), reel.loops()), (4, 3));
        assert!(reel.durations().all(|own| own == 50));
        let (red, green, blue) = ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]);
        let seen = [
            [red, red, red],
            [green, red, red],
            [red, blue, red],
            [red, [0; 4], red],
        ];
        for at in [0, 1, 2, 3, 0, 2, 1, 3, 3] {
            let own = reel.frame(&data, at).unwrap().bitmap;
            let corners = [(0, 0), (7, 7), (0, 7)].map(|(x, y)| own.row(y)[x]);
            assert_eq!(corners, seen[at], "frame {at}");
        }
    }

    /// The first frame makes room for itself, and a cut one shows what is there.
    #[test]
    fn reads_odd_files() {
        let data = file(&[([4, 4, 8, 8], 1, 0, false)]);
        assert_eq!(measure(&data), Some((12, 12)));
        let short = &data[..data.len() - 10];
        let own = read(short).unwrap().bitmap;
        assert_eq!((own.row(4)[4], own.row(11)[11]), ([255, 0, 0, 255], [0; 4]));
        assert_eq!(measure(&data[..50]), None);
    }
}
