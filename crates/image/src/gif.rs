//! GIF.

use crate::{Bitmap, Broken, Budget, Frame, Picture, Pixel};
use std::sync::Arc;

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
    /// How long it is shown.
    duration: u32,
    /// What happens before the next one.
    dispose: u8,
    /// The color that is transparent.
    clear: Option<u8>,
}

/// Reads a file. A damaged one is shown up to where it breaks.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let mut bytes = Bytes { data, at: 6 };
    let start = (bytes.short(), bytes.short(), bytes.byte());
    let (Some(width), Some(height), Some(flags)) = start else {
        return Err(Broken("the header is damaged"));
    };
    bytes.take(2);
    let shared = if flags & 0x80 != 0 {
        bytes.colors(flags)
    } else {
        Vec::new()
    };
    let mut canvas = Bitmap::new(width.max(1), height.max(1), [0; 4])?;
    let mut budget = Budget(0);
    let mut picture = Picture {
        frames: Vec::new(),
        loops: 1,
        orientation: 1,
    };
    let mut control = Control::default();
    while let Some(kind) = bytes.byte() {
        match kind {
            0x21 => match bytes.byte() {
                Some(0xf9) => {
                    let body = bytes.blocks();
                    if let [flags, low, high, clear, ..] = body[..] {
                        let hundredths = u32::from(low) | u32::from(high) << 8;
                        control = Control {
                            duration: if hundredths <= 1 {
                                100
                            } else {
                                hundredths * 10
                            },
                            dispose: flags >> 2 & 7,
                            clear: (flags & 1 != 0).then_some(clear),
                        };
                    }
                }
                Some(0xff) => {
                    let body = bytes.blocks();
                    if let Some([1, low, high, ..]) = body.strip_prefix(b"NETSCAPE2.0") {
                        let again = u32::from(*low) | u32::from(*high) << 8;
                        picture.loops = if again == 0 { 0 } else { again + 1 };
                    }
                }
                _ => {
                    bytes.blocks();
                }
            },
            0x2c => {
                let budget = budget.take(canvas.width, canvas.height);
                let drawn = budget.ok().and_then(|()| {
                    let control = std::mem::take(&mut control);
                    draw(&mut bytes, &mut canvas, &shared, control)
                });
                match drawn {
                    Some(frame) => picture.frames.push(frame),
                    None => break,
                }
            }
            0x3b => break,
            _ => {}
        }
    }
    if picture.frames.is_empty() {
        return Err(Broken("there are no frames"));
    }
    Ok(picture)
}

/// Reads a frame and draws it.
fn draw(
    bytes: &mut Bytes<'_>,
    canvas: &mut Bitmap,
    shared: &[Pixel],
    control: Control,
) -> Option<Frame> {
    let (left, top) = (bytes.short()?, bytes.short()?);
    let (width, height) = (bytes.short()?, bytes.short()?);
    let flags = bytes.byte()?;
    let own = (flags & 0x80 != 0).then(|| bytes.colors(flags));
    let colors = own.as_deref().unwrap_or(shared);
    let least = bytes.byte()?;
    let packed = bytes.blocks();
    let numbers = unpack(&packed, least, width as usize * height as usize);
    let before = (control.dispose == 3).then(|| canvas.clone());
    let rows: Vec<u32> = if flags & 0x40 != 0 {
        let passes = [(0, 8), (4, 8), (2, 4), (1, 2)];
        let rows = passes.map(|(from, step)| (from..height).step_by(step));
        rows.into_iter().flatten().collect()
    } else {
        (0..height).collect()
    };
    for (row, y) in numbers.chunks(width.max(1) as usize).zip(rows) {
        let y = top + y;
        if y >= canvas.height {
            continue;
        }
        let from = y as usize * canvas.width as usize;
        let line = &mut canvas.pixels[from..from + canvas.width as usize];
        for (place, number) in line.iter_mut().skip(left as usize).zip(row) {
            if control.clear != Some(*number) {
                let color = colors.get(usize::from(*number));
                *place = color.copied().unwrap_or([0, 0, 0, 255]);
            }
        }
    }
    let frame = Frame {
        bitmap: Arc::new(canvas.clone()),
        duration: control.duration,
    };
    if let Some(before) = before {
        *canvas = before;
    } else if control.dispose == 2 {
        for y in top..(top + height).min(canvas.height) {
            let from = y as usize * canvas.width as usize;
            let line = &mut canvas.pixels[from..from + canvas.width as usize];
            let places = line.iter_mut().skip(left as usize);
            places
                .take(width as usize)
                .for_each(|place| *place = [0; 4]);
        }
    }
    Some(frame)
}
