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

/// Moves the points of fixed numbers back by some digits and rounds.
#[inline(always)]
fn settle(value: [i32; 8], digits: u32) -> [i32; 8] {
    value.map(|value| (value + (1 << (digits - 1))) >> digits)
}

/// Adds multiples of values, eight at a time.
#[inline(always)]
fn mix<const N: usize>(parts: [(&[i32; 8], i32); N]) -> [i32; 8] {
    std::array::from_fn(|at| parts.iter().map(|(own, times)| own[at] * times).sum())
}

/// Turns eight times eight samples into how strong eight waves are in them. The
/// numbers have 13 binary digits, as in the slow transform all others are
/// compared with. `digits` are how many too many the results of products have,
/// and `even` turns the sums into results.
#[inline(always)]
fn waves(own: &[[i32; 8]; 8], digits: u32, even: impl Fn([i32; 8]) -> [i32; 8]) -> [[i32; 8]; 8] {
    let sum: [[i32; 8]; 4] = std::array::from_fn(|at| mix([(&own[at], 1), (&own[7 - at], 1)]));
    let gap: [[i32; 8]; 4] = std::array::from_fn(|at| mix([(&own[at], 1), (&own[7 - at], -1)]));
    let (a, d) = (
        mix([(&sum[0], 1), (&sum[3], 1)]),
        mix([(&sum[0], 1), (&sum[3], -1)]),
    );
    let (b, c) = (
        mix([(&sum[1], 1), (&sum[2], 1)]),
        mix([(&sum[1], 1), (&sum[2], -1)]),
    );
    let [e, f, g, h] = &gap;
    let odd = |times: [i32; 4]| {
        settle(
            mix([(e, times[0]), (f, times[1]), (g, times[2]), (h, times[3])]),
            digits,
        )
    };
    [
        even(mix([(&a, 1), (&b, 1)])),
        odd([11363, 9633, 6437, 2260]),
        settle(mix([(&d, 10703), (&c, 4433)]), digits),
        odd([9633, -2259, -11362, -6436]),
        even(mix([(&a, 1), (&b, -1)])),
        odd([6437, -11362, 2261, 9633]),
        settle(mix([(&d, 4433), (&c, -10704)]), digits),
        odd([2260, -6436, 9633, -11363]),
    ]
}

/// Swaps rows and columns.
#[inline(always)]
fn turned(own: &[[i32; 8]; 8]) -> [[i32; 8]; 8] {
    std::array::from_fn(|y| std::array::from_fn(|x| own[x][y]))
}

/// Turns samples into divided coefficients, in the order they are written.
#[inline(always)]
fn transform(samples: &[[i32; 8]; 8], divisors: &[f32; 64]) -> [i16; 64] {
    let rows = waves(&turned(samples), 11, |value| value.map(|value| value << 2));
    let own = waves(&turned(&rows), 15, |value| settle(value, 2));
    let mut whole = [0i32; 64];
    for ((out, value), divisor) in whole.iter_mut().zip(own.as_flattened()).zip(divisors) {
        let size = ((value.abs() as f32 + divisor / 2.0) / divisor) as i32;
        *out = if *value < 0 { -size } else { size };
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
    /// The samples.
    samples: Vec<u8>,
}

impl Plane {
    /// Computes samples from the pixels of a bitmap. `mix` are the shares of the
    /// colors with 16 binary digits, `base` is added.
    #[inline(always)]
    fn new(bitmap: &Bitmap, mix: [i32; 3], base: i32) -> Plane {
        let mut samples = vec![0; bitmap.pixels.len()];
        for (out, &[red, green, blue, alpha]) in samples.iter_mut().zip(&bitmap.pixels) {
            let [red, green, blue] =
                [red, green, blue].map(|part| (i32::from(part) * i32::from(alpha) + 127) / 255);
            *out = ((mix[0] * red + mix[1] * green + mix[2] * blue + base) >> 16) as u8;
        }
        Plane {
            width: bitmap.width as usize,
            height: bitmap.height as usize,
            samples,
        }
    }

    /// Returns a plane of half the size, with the edge repeated until the last
    /// block is full. Halves are rounded down and up in turn.
    #[inline(always)]
    fn half(&self) -> Plane {
        let (own, height) = (self.width.div_ceil(2), self.height.div_ceil(2));
        let width = own.next_multiple_of(8);
        let mut samples = Vec::with_capacity(width * height);
        for y in 0..height {
            let row = |y: usize| &self.samples[y * self.width..][..self.width];
            let (above, below) = (row(y * 2), row((y * 2 + 1).min(self.height - 1)));
            let ends = |pair: &[u8]| u16::from(pair[0]) + u16::from(pair[pair.len() - 1]);
            let pairs = above.chunks(2).zip(below.chunks(2));
            let sums = pairs.map(|(above, below)| ends(above) + ends(below));
            let edge = 2 * (u16::from(above[self.width - 1]) + u16::from(below[self.width - 1]));
            let all = sums
                .chain(std::iter::repeat_n(edge, width - own))
                .enumerate();
            samples.extend(all.map(|(x, sum)| ((sum + 1 + (x as u16 & 1)) >> 2) as u8));
        }
        Plane {
            width,
            height,
            samples,
        }
    }

    /// Returns a block. What is outside repeats the edge, and blocks that are
    /// outside as a whole have only the first coefficient of the one before.
    #[inline(always)]
    fn block(&self, x: usize, y: usize, divisors: &[f32; 64], before: i16) -> [i16; 64] {
        if x * 8 >= self.width || y * 8 >= self.height {
            let mut block = [0; 64];
            block[0] = before;
            return block;
        }
        let samples = std::array::from_fn(|at| {
            let row = (y * 8 + at).min(self.height - 1) * self.width;
            let row = &self.samples[row..row + self.width];
            match row[x * 8..].first_chunk::<8>() {
                Some(row) => row.map(|value| i32::from(value) - 128),
                None => {
                    std::array::from_fn(|at| i32::from(row[(x * 8 + at).min(self.width - 1)]) - 128)
                }
            }
        });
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
    let middle = (128 << 16) + (1 << 15) - 1;
    let bright = Plane::new(bitmap, [19595, 38470, 7471], 1 << 15);
    let mut blue = Plane::new(bitmap, [-11059, -21709, 32768], middle);
    let mut red = Plane::new(bitmap, [32768, -27439, -5329], middle);
    if unit == 2 {
        (blue, red) = (blue.half(), red.half());
    }
    let across = bright.width.div_ceil(8 * unit);
    let down = bright.height.div_ceil(8 * unit);
    let mut blocks = Vec::with_capacity(across * down * (unit * unit + 2));
    for at in 0..across * down {
        let (x, y) = (at % across, at / across);
        let mut before = 0;
        for part in 0..unit * unit {
            let (x, y) = (x * unit + part % unit, y * unit + part / unit);
            let block = bright.block(x, y, &divisors[0], before);
            before = block[0];
            blocks.push((0, block));
        }
        blocks.push((1, blue.block(x, y, &divisors[1], 0)));
        blocks.push((2, red.block(x, y, &divisors[1], 0)));
    }
    blocks
}

/// Writes a bitmap as a JPEG file with a quality from 0 to 100. What is
/// transparent is put on black. With `is_full` colors are as fine as brightness,
/// otherwise half as fine.
pub fn write_jpeg(bitmap: &Bitmap, quality: u8, is_full: bool) -> Vec<u8> {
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
    let divisors = tables.map(|table| table.map(|value| value as f32 * 8.0));

    let (width, height) = (bitmap.width as usize, bitmap.height as usize);
    let unit = if is_full { 1 } else { 2 };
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
