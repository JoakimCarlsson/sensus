//! Writes key frames of VP8. Every block of 16 by 16 pixels is predicted as a
//! whole, and what differs is kept as exactly as the quality asks for.

use crate::Bitmap;
use video::vp8::blocks::{self, BANDS, DC, HE, LARGE, ORDER, Steps, TM, VE, spread};
use video::vp8::tables::{CHANCES, STEPS, UPDATES};

/// The most pixels on a side.
const MOST_SIDE: u32 = 16383;
/// The size from which the first part of a frame cannot be told.
const MOST_HEAD: usize = 1 << 19;

/// Writes bits that have chances.
struct Writer {
    /// What is written.
    out: Vec<u8>,
    /// How wide the range is.
    range: u32,
    /// Where the range starts.
    bottom: u32,
    /// How many bits are left until a byte is whole.
    left: u32,
}

impl Writer {
    /// Makes an empty one.
    fn new() -> Writer {
        Writer {
            out: Vec::new(),
            range: 255,
            bottom: 0,
            left: 24,
        }
    }

    /// Adds one to the number that the written bytes are.
    fn carry(&mut self) {
        for byte in self.out.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    /// Puts a bit that is 0 with a chance out of 256.
    #[inline]
    fn put(&mut self, bit: bool, chance: u8) {
        let split = 1 + ((self.range - 1) * u32::from(chance) >> 8);
        if bit {
            self.bottom += split;
            self.range -= split;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.range <<= 1;
            if self.bottom >> 31 == 1 {
                self.carry();
            }
            self.bottom <<= 1;
            self.left -= 1;
            if self.left == 0 {
                self.out.push((self.bottom >> 24) as u8);
                self.bottom &= 0xff_ffff;
                self.left = 8;
            }
        }
    }

    /// Puts a number whose bits are as likely 0 as 1.
    fn number(&mut self, value: u32, count: u32) {
        for at in (0..count).rev() {
            self.put(value >> at & 1 == 1, 128);
        }
    }

    /// Puts what is held back and returns all bytes.
    fn finish(mut self) -> Vec<u8> {
        self.number(0, 40);
        self.out
    }

    /// Puts a coefficient that is larger than one.
    fn large(&mut self, value: i32, own: &[u8; 11]) {
        self.put(value > 4, own[3]);
        if value <= 4 {
            self.put(value > 2, own[4]);
            if value > 2 {
                self.put(value > 3, own[5]);
            }
            return;
        }
        let kind = LARGE.iter().rposition(|(least, _)| *least <= value);
        let kind = kind.unwrap_or_default();
        self.put(kind > 1, own[6]);
        match kind {
            0 | 1 => self.put(kind == 1, own[7]),
            2 | 3 => {
                self.put(false, own[8]);
                self.put(kind == 3, own[9]);
            }
            _ => {
                self.put(true, own[8]);
                self.put(kind == 5, own[10]);
            }
        }
        let (least, chances) = LARGE[kind];
        for (at, chance) in chances.iter().rev().enumerate().rev() {
            self.put((value - least) >> at & 1 == 1, *chance);
        }
    }

    /// Puts the coefficients of a block from one on, which are in the order they
    /// are written. Returns whether there are any.
    fn block(
        &mut self,
        chances: &[[[u8; 11]; 3]; 8],
        before: usize,
        first: usize,
        own: &[i32; 16],
    ) -> bool {
        let end = own.iter().rposition(|value| *value != 0);
        let end = end.map_or(0, |last| last + 1);
        let mut chance = &chances[usize::from(BANDS[first])][before];
        self.put(end > first, chance[0]);
        if end <= first {
            return false;
        }
        for at in first..end {
            let value = own[at];
            let next = &chances[usize::from(BANDS[at + 1])];
            self.put(value != 0, chance[1]);
            if value == 0 {
                chance = &next[0];
                continue;
            }
            let size = value.abs();
            self.put(size > 1, chance[2]);
            if size > 1 {
                self.large(size, chance);
            }
            self.put(value < 0, 128);
            chance = &next[if size > 1 { 2 } else { 1 }];
            if at + 1 < 16 {
                self.put(at + 1 < end, chance[0]);
            }
        }
        true
    }
}

/// Samples of a color, filled up to whole blocks.
struct Source {
    /// Samples in a row.
    width: usize,
    /// The samples.
    samples: Vec<u8>,
}

impl Source {
    /// Makes an empty one.
    fn new(width: usize, height: usize) -> Source {
        Source {
            width,
            samples: vec![0; width * height],
        }
    }

    /// Adds what a small block differs from its prediction.
    fn add(&mut self, x: usize, y: usize, own: &[i32; 16]) {
        let at = y * self.width + x;
        let own = own.map(|value| value as i16);
        blocks::add(&mut self.samples, self.width, at, &own);
    }

    /// Returns how far a square is from what was predicted.
    fn distance(&self, plane: &Source, x: usize, y: usize, size: usize) -> u32 {
        let rows = (0..size).map(|row| {
            let own = &self.samples[(y + row) * self.width + x..][..size];
            let guess = &plane.samples[(y + row) * plane.width + x..][..size];
            let pairs = own.iter().zip(guess);
            pairs
                .map(|(own, guess)| u32::from(own.abs_diff(*guess)).pow(2))
                .sum::<u32>()
        });
        rows.sum()
    }

    /// Returns the frequencies of what a small block differs from its
    /// prediction.
    fn difference(&self, plane: &Source, x: usize, y: usize) -> [i32; 16] {
        let mut middle = [0; 16];
        for row in 0..4 {
            let own = &self.samples[(y + row) * self.width + x..][..4];
            let guess = &plane.samples[(y + row) * plane.width + x..][..4];
            let [a, b, c, d]: [i32; 4] =
                std::array::from_fn(|at| i32::from(own[at]) - i32::from(guess[at]));
            let (outer, inner) = (a + d, b + c);
            let (near, far) = (b - c, a - d);
            middle[row * 4] = (outer + inner) * 8;
            middle[row * 4 + 1] = (near * 2217 + far * 5352 + 1812) >> 9;
            middle[row * 4 + 2] = (outer - inner) * 8;
            middle[row * 4 + 3] = (far * 2217 - near * 5352 + 937) >> 9;
        }
        let mut out = [0; 16];
        for x in 0..4 {
            let (outer, inner) = (middle[x] + middle[x + 12], middle[x + 4] + middle[x + 8]);
            let (near, far) = (middle[x + 4] - middle[x + 8], middle[x] - middle[x + 12]);
            out[x] = (outer + inner + 7) >> 4;
            out[x + 4] = ((near * 2217 + far * 5352 + 12000) >> 16) + i32::from(far != 0);
            out[x + 8] = (outer - inner + 7) >> 4;
            out[x + 12] = (far * 2217 - near * 5352 + 51000) >> 16;
        }
        out
    }
}

/// Splits a bitmap into its brightness and two differences of color, which have
/// half the size.
fn split(bitmap: &Bitmap, across: usize, down: usize) -> [Source; 3] {
    let (width, height) = (bitmap.width as usize, bitmap.height as usize);
    let plane = |size: usize| Source::new(across * size, down * size);
    let [mut bright, mut blue, mut red] = [plane(16), plane(8), plane(8)];
    let mut sums = vec![[0i32; 3]; across * 8];
    for y in 0..down * 16 {
        let row = &bitmap.pixels[y.min(height - 1) * width..][..width];
        let place = &mut bright.samples[y * across * 16..][..across * 16];
        for (x, place) in place.iter_mut().enumerate() {
            let [r, g, b, _] = row[x.min(width - 1)].map(i32::from);
            *place = ((16839 * r + 33059 * g + 6420 * b + (16 << 16) + (1 << 15)) >> 16) as u8;
            let sum = &mut sums[x / 2];
            *sum = [sum[0] + r, sum[1] + g, sum[2] + b];
        }
        if y % 2 == 0 {
            continue;
        }
        let from = y / 2 * across * 8;
        for (x, sum) in sums.iter_mut().enumerate() {
            let [r, g, b] = std::mem::take(sum);
            let cut = |value: i32| ((value + (128 << 18) + (1 << 17)) >> 18).clamp(0, 255) as u8;
            blue.samples[from + x] = cut(-9719 * r - 19081 * g + 28800 * b);
            red.samples[from + x] = cut(28800 * r - 24116 * g - 4684 * b);
        }
    }
    [bright, blue, red]
}

/// Returns the frequencies of the means of small blocks.
fn gather(own: &[[i32; 16]; 16]) -> [i32; 16] {
    let mut middle = [0; 16];
    for row in 0..4 {
        let [a, b, c, d]: [i32; 4] = std::array::from_fn(|at| own[row * 4 + at][0]);
        let (even, odd) = (a + c, b + d);
        let (near, far) = (b - d, a - c);
        middle[row * 4] = even + odd;
        middle[row * 4 + 1] = far + near;
        middle[row * 4 + 2] = far - near;
        middle[row * 4 + 3] = even - odd;
    }
    let mut out = [0; 16];
    for x in 0..4 {
        let (even, odd) = (middle[x] + middle[x + 8], middle[x + 4] + middle[x + 12]);
        let (near, far) = (middle[x + 4] - middle[x + 12], middle[x] - middle[x + 8]);
        out[x] = (even + odd) >> 1;
        out[x + 4] = (far + near) >> 1;
        out[x + 8] = (far - near) >> 1;
        out[x + 12] = (even - odd) >> 1;
    }
    out
}

/// Makes coefficients multiples of the steps from one on. Returns them in the
/// order they are written and leaves what a reader gets.
fn round(own: &mut [i32], first: usize, steps: [i32; 2]) -> [i32; 16] {
    let mut out = [0; 16];
    for (at, place) in ORDER.iter().enumerate().skip(first) {
        let step = steps[usize::from(at > 0)];
        let value = &mut own[usize::from(*place)];
        let more = if at > 0 { step * 7 / 16 } else { step / 2 };
        let count = ((value.abs() + more) / step).min(2047) * value.signum();
        out[at] = count;
        *value = count * step;
    }
    out
}

/// Predicts a square of some planes in the way that is closest to them all and
/// returns how.
fn guess(sources: &[Source], planes: &mut [Source], (x, y): (usize, usize), size: usize) -> u8 {
    let mut best = (u32::MAX, DC);
    for mode in [DC, TM, VE, HE] {
        let mut far = 0;
        for (source, plane) in sources.iter().zip(&mut *planes) {
            blocks::predict(&mut plane.samples, plane.width, (x, y), size, mode);
            far += source.distance(plane, x, y, size);
        }
        best = best.min((far, mode));
    }
    for plane in planes {
        blocks::predict(&mut plane.samples, plane.width, (x, y), size, best.1);
    }
    best.1
}

/// Puts the head of a frame up to its blocks.
fn write_head(bits: &mut Writer, base: usize) {
    bits.number(0, 2);
    bits.number(0, 2);
    bits.number((u32::from(STEPS[base]) / 4).min(63), 6);
    bits.number(0, 3);
    bits.number(0, 1);
    bits.number(0, 2);
    bits.number(base as u32, 7);
    bits.number(0, 5);
    bits.number(0, 1);
    for update in UPDATES.iter().flatten().flatten().flatten() {
        bits.put(false, *update);
    }
    bits.number(0, 1);
}

/// Writes the colors of a bitmap with a quality from 0 to 100, or nothing if it
/// is too large for the format.
pub fn write(bitmap: &Bitmap, quality: u8) -> Option<Vec<u8>> {
    if bitmap.width.max(bitmap.height) > MOST_SIDE {
        return None;
    }
    let share = f64::from(quality.min(100)) / 100.0;
    let share = if share < 0.75 {
        share * 2.0 / 3.0
    } else {
        share * 2.0 - 1.0
    };
    let base = (127.0 * (1.0 - share.cbrt())) as usize;
    let steps = Steps::at(base as i32, [0; 5]);
    let (across, down) = (
        (bitmap.width as usize).div_ceil(16),
        (bitmap.height as usize).div_ceil(16),
    );
    let sources = split(bitmap, across, down);
    let mut planes = [16, 8, 8].map(|size| Source::new(across * size, down * size));
    let (mut head, mut body) = (Writer::new(), Writer::new());
    write_head(&mut head, base);
    let mut used_above = vec![[0u8; 9]; across];
    for y in 0..down {
        let mut used_left = [0u8; 9];
        for (x, above) in used_above.iter_mut().enumerate() {
            let place = (x * 16, y * 16);
            let mode = guess(&sources[..1], &mut planes[..1], place, 16);
            let tint = guess(&sources[1..], &mut planes[1..], (x * 8, y * 8), 8);
            head.put(true, 145);
            head.put(matches!(mode, TM | HE), 156);
            match mode {
                TM | HE => head.put(mode == TM, 128),
                _ => head.put(mode == VE, 163),
            }
            head.put(tint != DC, 142);
            if tint != DC {
                head.put(tint != VE, 114);
                if tint != VE {
                    head.put(tint == TM, 183);
                }
            }
            write_bright(
                &mut body,
                (&sources[0], &mut planes[0]),
                place,
                &steps,
                (above, &mut used_left),
            );
            for (number, plane) in planes[1..].iter_mut().enumerate() {
                let source = &sources[number + 1];
                for at in 0..4 {
                    let (row, column) = (at / 2, at % 2);
                    let (left, top) = (x * 8 + column * 4, y * 8 + row * 4);
                    let mut own = source.difference(plane, left, top);
                    let levels = round(&mut own, 0, steps.tint);
                    let (up, side) = (4 + number * 2 + column, 4 + number * 2 + row);
                    let before = usize::from(above[up] + used_left[side]);
                    let has = body.block(&CHANCES[2], before, 0, &levels);
                    (above[up], used_left[side]) = (u8::from(has), u8::from(has));
                    plane.add(left, top, &own);
                }
            }
        }
    }
    let (head, body) = (head.finish(), body.finish());
    if head.len() >= MOST_HEAD {
        return None;
    }
    let size = head.len();
    let mut out = Vec::with_capacity(10 + size + body.len());
    out.extend_from_slice(&[0x10 | (size as u8 & 7) << 5, (size >> 3) as u8]);
    out.extend_from_slice(&[(size >> 11) as u8, 0x9d, 1, 0x2a]);
    out.extend_from_slice(&(bitmap.width as u16).to_le_bytes());
    out.extend_from_slice(&(bitmap.height as u16).to_le_bytes());
    out.extend_from_slice(&head);
    out.extend_from_slice(&body);
    Some(out)
}

/// Puts what the brightness of a block of 16 by 16 pixels differs from its
/// prediction, and adds that to it. `used` tells which blocks above and to the
/// left have coefficients.
fn write_bright(
    bits: &mut Writer,
    (source, plane): (&Source, &mut Source),
    (x, y): (usize, usize),
    steps: &Steps,
    (above, left): (&mut [u8; 9], &mut [u8; 9]),
) {
    let mut parts: [[i32; 16]; 16] =
        std::array::from_fn(|at| source.difference(plane, x + at % 4 * 4, y + at / 4 * 4));
    let mut means = gather(&parts);
    let levels = round(&mut means, 0, steps.means);
    let before = usize::from(above[8] + left[8]);
    let has = bits.block(&CHANCES[1], before, 0, &levels);
    (above[8], left[8]) = (u8::from(has), u8::from(has));
    for (at, own) in parts.iter_mut().enumerate() {
        let levels = round(own, 1, steps.bright);
        let (row, column) = (at / 4, at % 4);
        let before = usize::from(above[column] + left[row]);
        let has = bits.block(&CHANCES[0], before, 1, &levels);
        (above[column], left[row]) = (u8::from(has), u8::from(has));
    }
    let means = spread(&means.map(|value| value as i16));
    for (at, (own, mean)) in parts.iter_mut().zip(means).enumerate() {
        own[0] = mean.into();
        plane.add(x + at % 4 * 4, y + at / 4 * 4, own);
    }
}
