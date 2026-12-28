//! Writes JPEG files.

use crate::jpeg::ORDER;
use crate::{Bitmap, wide};

/// What brightness is divided by at quality 50.
const BRIGHT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
/// What the first rows of color differences are divided by at quality 50. All
/// others are 99.
const TINT: [(usize, u8); 14] = [
    (0, 17),
    (1, 18),
    (2, 24),
    (3, 47),
    (8, 18),
    (9, 21),
    (10, 26),
    (11, 66),
    (16, 24),
    (17, 26),
    (18, 56),
    (24, 47),
    (25, 66),
    (19, 99),
];

/// The largest number below a half, which rounds others when it is added.
const HALF: f32 = 0.499_999_97;

/// How often each symbol occurs in the parts of a picture.
type Counts = [u32; 257];

/// The codes of symbols and their lengths.
struct Codes {
    /// How many codes each length has.
    counts: [u8; 16],
    /// The symbols, by the length of their codes.
    symbols: Vec<u8>,
    /// The code and length of each symbol.
    codes: [(u16, u8); 256],
}

impl Codes {
    /// Makes the best code whose lengths are at most 16.
    fn new(counts: &Counts) -> Codes {
        let mut counts = *counts;
        counts[256] = 1;
        let mut lengths = [0usize; 257];
        let mut next = [usize::MAX; 257];
        loop {
            let least = |skip: usize, counts: &Counts| {
                let used = (0..257).filter(|at| *at != skip && counts[*at] > 0);
                used.min_by_key(|at| (counts[*at], usize::MAX - at))
            };
            let Some(one) = least(usize::MAX, &counts) else {
                break;
            };
            let Some(two) = least(one, &counts) else {
                break;
            };
            counts[one] += counts[two];
            counts[two] = 0;
            let mut at = one;
            loop {
                lengths[at] += 1;
                if next[at] == usize::MAX {
                    break;
                }
                at = next[at];
            }
            next[at] = two;
            at = two;
            while at != usize::MAX {
                lengths[at] += 1;
                at = next[at];
            }
        }
        let mut sizes = [0usize; 258];
        lengths
            .iter()
            .filter(|length| **length > 0)
            .for_each(|length| sizes[*length] += 1);
        for length in (17..258).rev() {
            while sizes[length] > 0 {
                let mut shorter = length - 2;
                while sizes[shorter] == 0 {
                    shorter -= 1;
                }
                sizes[length] -= 2;
                sizes[length - 1] += 1;
                sizes[shorter + 1] += 2;
                sizes[shorter] -= 1;
            }
        }
        if let Some(longest) = (1..17).rev().find(|length| sizes[*length] > 0) {
            sizes[longest] -= 1;
        }
        let mut symbols: Vec<u8> = (0..=255)
            .filter(|at| lengths[usize::from(*at)] > 0)
            .collect();
        symbols.sort_by_key(|symbol| lengths[usize::from(*symbol)]);
        let mut codes = [(0, 0); 256];
        let mut rest = symbols.iter();
        let mut code = 0u16;
        for length in 1..17 {
            for symbol in rest.by_ref().take(sizes[length]) {
                codes[usize::from(*symbol)] = (code, length as u8);
                code += 1;
            }
            code <<= 1;
        }
        Codes {
            counts: std::array::from_fn(|at| sizes[at + 1] as u8),
            symbols,
            codes,
        }
    }
}

/// Writes bits.
#[derive(Default)]
struct Bits {
    /// The bytes.
    out: Vec<u8>,
    /// Bits that do not fill a byte yet, the last one lowest.
    held: u32,
    /// How many there are.
    count: u32,
}

impl Bits {
    /// Adds bits.
    fn put(&mut self, bits: u32, count: u32) {
        self.held = self.held << count | bits & ((1 << count) - 1);
        self.count += count;
        while self.count >= 8 {
            let byte = (self.held >> (self.count - 8)) as u8;
            self.out.push(byte);
            if byte == 0xff {
                self.out.push(0);
            }
            self.count -= 8;
        }
    }
}

/// Where the symbols of a block go.
trait Sink {
    /// Takes a symbol and the bits behind it. `is_first` tells the code.
    fn put(&mut self, is_first: bool, symbol: u8, bits: u32, count: u32);
}

/// Counts symbols, those of first coefficients and the others.
struct Counter<'c>(&'c mut [Counts; 2]);

impl Sink for Counter<'_> {
    fn put(&mut self, is_first: bool, symbol: u8, _: u32, _: u32) {
        self.0[usize::from(!is_first)][usize::from(symbol)] += 1;
    }
}

/// Writes symbols with their codes.
struct Writer<'w>(&'w mut Bits, &'w [Codes; 2]);

impl Sink for Writer<'_> {
    fn put(&mut self, is_first: bool, symbol: u8, bits: u32, count: u32) {
        let (code, length) = self.1[usize::from(!is_first)].codes[usize::from(symbol)];
        self.0.put(u32::from(code), u32::from(length));
        self.0.put(bits, count);
    }
}

/// Returns how many bits a value needs and what they are.
fn sized(value: i32) -> (u32, u32) {
    let count = 32 - value.unsigned_abs().leading_zeros();
    let bits = if value < 0 { value - 1 } else { value };
    (count, bits as u32)
}

/// Gives the symbols of a block to a sink.
fn send(block: &[i16; 64], before: &mut i32, sink: &mut impl Sink) {
    let first = i32::from(block[0]);
    let (count, bits) = sized(first - *before);
    *before = first;
    sink.put(true, count as u8, bits, count);
    let mut zeros = 0;
    for value in &block[1..] {
        if *value == 0 {
            zeros += 1;
            continue;
        }
        while zeros > 15 {
            sink.put(false, 0xf0, 0, 0);
            zeros -= 16;
        }
        let (count, bits) = sized(i32::from(*value));
        sink.put(false, zeros << 4 | count as u8, bits, count);
        zeros = 0;
    }
    if zeros > 0 {
        sink.put(false, 0, 0, 0);
    }
}

/// Returns how strong eight waves are in eight samples.
#[inline(always)]
fn waves(own: [f32; 8]) -> [f32; 8] {
    let sum = |at: usize| own[at] + own[7 - at];
    let gap = |at: usize| own[at] - own[7 - at];
    let (a, b, c, d) = (
        sum(0) + sum(3),
        sum(1) + sum(2),
        sum(1) - sum(2),
        sum(0) - sum(3),
    );
    let turn = (c + d) * std::f32::consts::FRAC_1_SQRT_2;
    let (e, f, g) = (gap(3) + gap(2), gap(2) + gap(1), gap(1) + gap(0));
    let five = (e - g) * 0.382_683_43;
    let (two, four) = (0.541_196_1 * e + five, 1.306_563 * g + five);
    let three = f * std::f32::consts::FRAC_1_SQRT_2;
    let (high, low) = (gap(0) + three, gap(0) - three);
    [
        a + b,
        high + four,
        d + turn,
        low - two,
        a - b,
        low + two,
        d - turn,
        high - four,
    ]
}

/// Turns samples into divided coefficients, in the order they are written.
#[inline(always)]
fn transform(samples: &[f32; 64], divisors: &[f32; 64]) -> [i16; 64] {
    let mut middle = [0.0; 64];
    for (row, out) in samples.as_chunks().0.iter().zip(middle.as_chunks_mut().0) {
        *out = waves(*row);
    }
    let mut own = [0.0; 64];
    for x in 0..8 {
        let mut column = [0.0; 8];
        for y in 0..8 {
            column[y] = middle[y * 8 + x];
        }
        column = waves(column);
        for y in 0..8 {
            own[y * 8 + x] = column[y];
        }
    }
    let mut whole = [0i32; 64];
    for ((out, value), divisor) in whole.iter_mut().zip(own).zip(divisors) {
        let value = value / divisor;
        *out = (value + HALF.copysign(value)) as i32;
    }
    let mut out = [0; 64];
    for (out, at) in out.iter_mut().zip(ORDER) {
        *out = whole[usize::from(at)] as i16;
    }
    out
}

/// Samples of a color with their size.
struct Plane {
    /// Samples in a row.
    width: usize,
    /// Rows.
    height: usize,
    /// The samples, around 0.
    samples: Vec<f32>,
}

impl Plane {
    /// Computes samples from the pixels of a bitmap.
    #[inline(always)]
    fn new(bitmap: &Bitmap, mix: [f32; 3], shift: f32) -> Plane {
        let mut samples = vec![0.0; bitmap.pixels.len()];
        for (out, &[red, green, blue, alpha]) in samples.iter_mut().zip(&bitmap.pixels) {
            let sum = mix[0] * f32::from(red) + mix[1] * f32::from(green);
            *out = (sum + mix[2] * f32::from(blue)) * f32::from(alpha) / 255.0 - shift;
        }
        Plane {
            width: bitmap.width as usize,
            height: bitmap.height as usize,
            samples,
        }
    }

    /// Returns a plane of half the size.
    #[inline(always)]
    fn half(&self) -> Plane {
        let (width, height) = (self.width.div_ceil(2), self.height.div_ceil(2));
        let mut samples = Vec::with_capacity(width * height);
        for y in 0..height {
            let row = |y: usize| &self.samples[y * self.width..][..self.width];
            let (above, below) = (row(y * 2), row((y * 2 + 1).min(self.height - 1)));
            let ends = |pair: &[f32]| (pair[0], pair[pair.len() - 1]);
            samples.extend(above.chunks(2).zip(below.chunks(2)).map(|(above, below)| {
                let (above, below) = (ends(above), ends(below));
                (above.0 + above.1 + below.0 + below.1) / 4.0
            }));
        }
        Plane {
            width,
            height,
            samples,
        }
    }

    /// Returns a block. What is outside repeats the edge.
    #[inline(always)]
    fn block(&self, x: usize, y: usize, divisors: &[f32; 64]) -> [i16; 64] {
        let mut samples = [0.0; 64];
        for (at, out) in samples.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let row = (y * 8 + at).min(self.height - 1) * self.width;
            let row = &self.samples[row..row + self.width];
            match row.get(x * 8..x * 8 + 8) {
                Some(row) => out.copy_from_slice(row),
                None => {
                    for (at, out) in out.iter_mut().enumerate() {
                        *out = row[(x * 8 + at).min(self.width - 1)];
                    }
                }
            }
        }
        transform(&samples, divisors)
    }
}

/// Adds a part of a file.
fn write_part(out: &mut Vec<u8>, mark: u8, body: &[u8]) {
    out.extend_from_slice(&[0xff, mark]);
    out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(body);
}

/// Turns a bitmap into blocks of divided coefficients with the numbers of their
/// planes. Each block of color stands for `unit` ones of brightness across and
/// down.
#[inline(always)]
fn blocks_of(bitmap: &Bitmap, unit: usize, divisors: &[[f32; 64]; 2]) -> Vec<(usize, [i16; 64])> {
    let bright = Plane::new(bitmap, [0.299, 0.587, 0.114], 128.0);
    let mut blue = Plane::new(bitmap, [-0.168_735_9, -0.331_264_1, 0.5], 0.0);
    let mut red = Plane::new(bitmap, [0.5, -0.418_687_6, -0.081_312_4], 0.0);
    if unit == 2 {
        (blue, red) = (blue.half(), red.half());
    }
    let across = bright.width.div_ceil(8 * unit);
    let down = bright.height.div_ceil(8 * unit);
    let mut blocks = Vec::with_capacity(across * down * (unit * unit + 2));
    for at in 0..across * down {
        let (x, y) = (at % across, at / across);
        for part in 0..unit * unit {
            let (x, y) = (x * unit + part % unit, y * unit + part / unit);
            blocks.push((0, bright.block(x, y, &divisors[0])));
        }
        blocks.push((1, blue.block(x, y, &divisors[1])));
        blocks.push((2, red.block(x, y, &divisors[1])));
    }
    blocks
}

/// Writes a bitmap as a JPEG file with a quality from 0 to 100. What is
/// transparent is put on black.
pub fn write_jpeg(bitmap: &Bitmap, quality: u8) -> Vec<u8> {
    let quality = u32::from(quality.clamp(1, 100));
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - quality * 2
    };
    let mut tint = [99u8; 64];
    TINT.iter().for_each(|(at, value)| tint[*at] = *value);
    let tables = [BRIGHT, tint]
        .map(|table| table.map(|value| ((u32::from(value) * scale + 50) / 100).clamp(1, 255)));
    let spread: [f32; 8] = [
        1.0,
        1.387_039_8,
        1.306_563,
        1.175_875_6,
        1.0,
        0.785_694_96,
        0.541_196_1,
        0.275_899_38,
    ];
    let divisors = tables.map(|table| {
        std::array::from_fn(|at| table[at] as f32 * spread[at / 8] * spread[at % 8] * 8.0)
    });

    let (width, height) = (bitmap.width as usize, bitmap.height as usize);
    let unit = if quality < 90 { 2 } else { 1 };
    let blocks = wide(
        #[inline(always)]
        || blocks_of(bitmap, unit, &divisors),
    );
    let mut counts = [[[0; 257]; 2]; 2];
    let mut before = [0; 3];
    for (part, block) in &blocks {
        let counter = &mut counts[usize::from(*part > 0)];
        send(block, &mut before[*part], &mut Counter(counter));
    }
    let codes = counts.map(|pair| pair.map(|counts| Codes::new(&counts)));

    let mut out = vec![0xff, 0xd8];
    write_part(&mut out, 0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    for (at, table) in tables.iter().enumerate() {
        let mut body = vec![at as u8];
        body.extend(ORDER.iter().map(|place| table[usize::from(*place)] as u8));
        write_part(&mut out, 0xdb, &body);
    }
    let mut body = vec![8];
    body.extend_from_slice(&(height as u16).to_be_bytes());
    body.extend_from_slice(&(width as u16).to_be_bytes());
    let size = unit as u8 * 0x11;
    body.extend_from_slice(&[3, 1, size, 0, 2, 0x11, 1, 3, 0x11, 1]);
    write_part(&mut out, 0xc0, &body);
    for (at, pair) in codes.iter().enumerate() {
        for (kind, codes) in pair.iter().enumerate() {
            let mut body = vec![(kind << 4 | at) as u8];
            body.extend_from_slice(&codes.counts);
            body.extend_from_slice(&codes.symbols);
            write_part(&mut out, 0xc4, &body);
        }
    }
    write_part(&mut out, 0xda, &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);
    let mut bits = Bits::default();
    let mut before = [0; 3];
    for (part, block) in &blocks {
        let codes = &codes[usize::from(*part > 0)];
        send(block, &mut before[*part], &mut Writer(&mut bits, codes));
    }
    bits.put(0x7f, 7);
    out.append(&mut bits.out);
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}
