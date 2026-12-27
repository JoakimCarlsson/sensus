//! The lossless pictures of WebP.

use crate::{Bitmap, Broken};
use compress::{prefix_codes, prefix_lengths};

/// The first byte.
const MARK: u8 = 0x2f;
/// The order in which the lengths of the codes for lengths are written.
const LENGTH_ORDER: [usize; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];
/// Pixels nearby, as how far left and up they are, for short distances.
const NEAR: [(i8, i8); 120] = [
    (0, 1),
    (1, 0),
    (1, 1),
    (-1, 1),
    (0, 2),
    (2, 0),
    (1, 2),
    (-1, 2),
    (2, 1),
    (-2, 1),
    (2, 2),
    (-2, 2),
    (0, 3),
    (3, 0),
    (1, 3),
    (-1, 3),
    (3, 1),
    (-3, 1),
    (2, 3),
    (-2, 3),
    (3, 2),
    (-3, 2),
    (0, 4),
    (4, 0),
    (1, 4),
    (-1, 4),
    (4, 1),
    (-4, 1),
    (3, 3),
    (-3, 3),
    (2, 4),
    (-2, 4),
    (4, 2),
    (-4, 2),
    (0, 5),
    (3, 4),
    (-3, 4),
    (4, 3),
    (-4, 3),
    (5, 0),
    (1, 5),
    (-1, 5),
    (5, 1),
    (-5, 1),
    (2, 5),
    (-2, 5),
    (5, 2),
    (-5, 2),
    (4, 4),
    (-4, 4),
    (3, 5),
    (-3, 5),
    (5, 3),
    (-5, 3),
    (0, 6),
    (6, 0),
    (1, 6),
    (-1, 6),
    (6, 1),
    (-6, 1),
    (2, 6),
    (-2, 6),
    (6, 2),
    (-6, 2),
    (4, 5),
    (-4, 5),
    (5, 4),
    (-5, 4),
    (3, 6),
    (-3, 6),
    (6, 3),
    (-6, 3),
    (0, 7),
    (7, 0),
    (1, 7),
    (-1, 7),
    (5, 5),
    (-5, 5),
    (7, 1),
    (-7, 1),
    (4, 6),
    (-4, 6),
    (6, 4),
    (-6, 4),
    (2, 7),
    (-2, 7),
    (7, 2),
    (-7, 2),
    (3, 7),
    (-3, 7),
    (7, 3),
    (-7, 3),
    (5, 6),
    (-5, 6),
    (6, 5),
    (-6, 5),
    (8, 0),
    (4, 7),
    (-4, 7),
    (7, 4),
    (-7, 4),
    (8, 1),
    (8, 2),
    (6, 6),
    (-6, 6),
    (8, 3),
    (5, 7),
    (-5, 7),
    (7, 5),
    (-7, 5),
    (8, 4),
    (6, 7),
    (-6, 7),
    (7, 6),
    (-7, 6),
    (8, 5),
    (7, 7),
    (-7, 7),
    (8, 6),
    (8, 7),
];
/// How many bits the quick table of a code looks at.
const QUICK: u32 = 8;
/// The error for data that breaks the rules.
const DAMAGED: Broken = Broken("the pixels are damaged");

/// Reads bits, the lowest first.
struct Bits<'d> {
    /// The bytes that are left.
    data: &'d [u8],
    /// Bits that were read ahead.
    held: u64,
    /// How many there are.
    count: u32,
    /// How many of them were made up after the end.
    missing: u32,
}

impl Bits<'_> {
    /// Reads ahead until there are at least 32 bits.
    #[inline]
    fn fill(&mut self) {
        while self.count <= 56 {
            let byte = if let [byte, rest @ ..] = self.data {
                self.data = rest;
                *byte
            } else {
                self.missing += 8;
                0
            };
            self.held |= u64::from(byte) << self.count;
            self.count += 8;
        }
    }

    /// Reports whether bits were used that do not exist.
    fn is_over(&self) -> bool {
        self.missing > self.count
    }

    /// Takes a number of up to 24 bits.
    #[inline]
    fn take(&mut self, count: u32) -> u32 {
        if self.count < count {
            self.fill();
        }
        let bits = self.held as u32 & ((1 << count) - 1);
        self.held >>= count;
        self.count -= count;
        bits
    }

    /// Takes a symbol.
    #[inline]
    fn symbol(&mut self, code: &Code) -> u16 {
        if self.count < 15 {
            self.fill();
        }
        let (symbol, length) = code.quick[self.held as usize & ((1 << QUICK) - 1)];
        if length != u8::MAX {
            self.held >>= length;
            self.count -= u32::from(length);
            return symbol;
        }
        let (mut own, mut first, mut from) = (0u32, 0u32, 0u32);
        for length in 1..16 {
            own = own << 1 | (self.held >> (length - 1)) as u32 & 1;
            let count = u32::from(code.counts[length]);
            if own < first + count {
                self.held >>= length;
                self.count -= length as u32;
                return code.symbols[(from + own - first) as usize];
            }
            from += count;
            first = (first + count) << 1;
        }
        0
    }

    /// Takes a length or distance that starts with a symbol.
    #[inline]
    fn large(&mut self, symbol: u32) -> u32 {
        if symbol < 4 {
            return symbol + 1;
        }
        let extra = (symbol - 2) >> 1;
        ((2 + (symbol & 1)) << extra) + self.take(extra) + 1
    }
}

/// A code of symbols.
struct Code {
    /// The symbol and length by the next bits, where the largest length stands
    /// for longer codes.
    quick: Vec<(u16, u8)>,
    /// How many codes each length has.
    counts: [u16; 16],
    /// The symbols in the order of their codes.
    symbols: Vec<u16>,
}

impl Code {
    /// Makes the code with some lengths.
    fn new(lengths: &[u8]) -> Result<Code, Broken> {
        let mut counts = [0u16; 16];
        lengths
            .iter()
            .for_each(|length| counts[usize::from(*length)] += 1);
        counts[0] = 0;
        let mut symbols: Vec<u16> = (0..lengths.len() as u16)
            .filter(|symbol| lengths[usize::from(*symbol)] > 0)
            .collect();
        symbols.sort_by_key(|symbol| lengths[usize::from(*symbol)]);
        if let [only] = symbols[..] {
            return Ok(Code {
                quick: vec![(only, 0); 1 << QUICK],
                counts,
                symbols,
            });
        }
        let room: u32 = (1..16)
            .map(|length| u32::from(counts[length]) << (15 - length))
            .sum();
        if room != 1 << 15 {
            return Err(DAMAGED);
        }
        let mut quick = vec![(0, u8::MAX); 1 << QUICK];
        let mut code = 0u32;
        let mut before = 0;
        for symbol in &symbols {
            let length = u32::from(lengths[usize::from(*symbol)]);
            code <<= length - before;
            before = length;
            if length <= QUICK {
                let from = (code.reverse_bits() >> (32 - length)) as usize;
                for place in quick[from..].iter_mut().step_by(1 << length) {
                    *place = (*symbol, length as u8);
                }
            }
            code += 1;
        }
        Ok(Code {
            quick,
            counts,
            symbols,
        })
    }

    /// Reads a code for some symbols.
    fn read(bits: &mut Bits<'_>, size: usize) -> Result<Code, Broken> {
        let mut lengths = vec![0u8; size];
        if bits.take(1) == 1 {
            let has_two = bits.take(1) == 1;
            let width = if bits.take(1) == 1 { 8 } else { 1 };
            let first = bits.take(width) as usize;
            *lengths.get_mut(first).ok_or(DAMAGED)? = 1;
            if has_two {
                let second = bits.take(8) as usize;
                *lengths.get_mut(second).ok_or(DAMAGED)? = 1;
            }
            return Code::new(&lengths);
        }
        let mut own = [0; 19];
        let count = 4 + bits.take(4) as usize;
        for place in LENGTH_ORDER.iter().take(count) {
            own[*place] = bits.take(3) as u8;
        }
        let code = Code::new(&own)?;
        let mut left = if bits.take(1) == 1 {
            let width = 2 + 2 * bits.take(3);
            2 + bits.take(width) as usize
        } else {
            size
        };
        let (mut at, mut before) = (0, 8);
        while at < size && left > 0 {
            left -= 1;
            let symbol = bits.symbol(&code);
            let (value, count) = match symbol {
                0..16 => {
                    if symbol > 0 {
                        before = symbol as u8;
                    }
                    (symbol as u8, 1)
                }
                16 => (before, 3 + bits.take(2) as usize),
                17 => (0, 3 + bits.take(3) as usize),
                _ => (0, 11 + bits.take(7) as usize),
            };
            lengths.get_mut(at..at + count).ok_or(DAMAGED)?.fill(value);
            at += count;
        }
        Code::new(&lengths)
    }
}

/// Colors that were used lately, by their hash.
struct Lately {
    /// The colors.
    colors: Vec<u32>,
    /// How far a hash is shifted.
    shift: u32,
}

impl Lately {
    /// Remembers a color.
    #[inline]
    fn put(&mut self, color: u32) {
        let at = color.wrapping_mul(0x1e35_a7bd) >> self.shift;
        self.colors[at as usize] = color;
    }
}

/// A change of the pixels that is to be undone.
enum Change {
    /// Pixels are stored as what they differ from a guess. Has the size of the
    /// squares as a power of two and their ways to guess.
    Guess(u32, Vec<u32>),
    /// Red and blue lost what green tells about them.
    Mix(u32, Vec<u32>),
    /// Red and blue are stored as what they differ from green.
    Green,
    /// Pixels are numbers of colors. Has the colors and the width before.
    Numbers(Vec<u32>, usize),
}

/// Reads the pixels of a picture or of data about it.
fn read_pixels(
    bits: &mut Bits<'_>,
    width: usize,
    height: usize,
    is_main: bool,
) -> Result<Vec<u32>, Broken> {
    let lately_bits = if bits.take(1) == 1 { bits.take(4) } else { 0 };
    if lately_bits > 11 {
        return Err(DAMAGED);
    }
    let mut lately = (lately_bits > 0).then(|| Lately {
        colors: vec![0; 1 << lately_bits],
        shift: 32 - lately_bits,
    });
    let extra = if lately_bits > 0 { 1 << lately_bits } else { 0 };
    let mut squares = None;
    let mut count = 1;
    if is_main && bits.take(1) == 1 {
        let size = bits.take(3) + 2;
        let across = width.div_ceil(1 << size);
        let mut numbers = read_pixels(bits, across, height.div_ceil(1 << size), false)?;
        for number in &mut numbers {
            *number = *number >> 8 & 0xffff;
            count = count.max(*number as usize + 1);
        }
        squares = Some((size, across, numbers));
    }
    let mut groups = Vec::new();
    for _ in 0..count {
        if bits.is_over() {
            return Err(DAMAGED);
        }
        groups.push([
            Code::read(bits, 280 + extra)?,
            Code::read(bits, 256)?,
            Code::read(bits, 256)?,
            Code::read(bits, 256)?,
            Code::read(bits, 40)?,
        ]);
    }
    let total = width * height;
    let mut out: Vec<u32> = Vec::with_capacity(total);
    let mut group = &groups[0];
    while out.len() < total {
        if let Some((size, across, numbers)) = &squares {
            let (x, y) = (out.len() % width, out.len() / width);
            group = &groups[numbers[(y >> size) * across + (x >> size)] as usize];
        }
        let symbol = u32::from(bits.symbol(&group[0]));
        if symbol < 256 {
            let red = u32::from(bits.symbol(&group[1]));
            let blue = u32::from(bits.symbol(&group[2]));
            let alpha = u32::from(bits.symbol(&group[3]));
            let color = alpha << 24 | red << 16 | symbol << 8 | blue;
            out.push(color);
            if let Some(lately) = &mut lately {
                lately.put(color);
            }
        } else if symbol < 280 {
            let length = bits.large(symbol - 256) as usize;
            let symbol = u32::from(bits.symbol(&group[4]));
            let far = bits.large(symbol) as usize;
            let far = if far > 120 {
                far - 120
            } else {
                let (x, y) = NEAR[far - 1];
                (isize::from(x) + isize::from(y) * width as isize).max(1) as usize
            };
            let from = out.len().checked_sub(far).ok_or(DAMAGED)?;
            if bits.is_over() {
                return Err(DAMAGED);
            }
            for at in from..from + length.min(total - out.len()) {
                let color = out[at];
                out.push(color);
                if let Some(lately) = &mut lately {
                    lately.put(color);
                }
            }
        } else {
            let lately = lately.as_mut().ok_or(DAMAGED)?;
            let color = lately.colors[symbol as usize - 280];
            out.push(color);
            lately.put(color);
        }
    }
    if bits.is_over() {
        return Err(DAMAGED);
    }
    Ok(out)
}

/// Adds two colors, each part on its own.
#[inline]
fn add(a: u32, b: u32) -> u32 {
    let high = (a & 0xff00_ff00).wrapping_add(b & 0xff00_ff00) & 0xff00_ff00;
    let low = (a & 0xff_00ff).wrapping_add(b & 0xff_00ff) & 0xff_00ff;
    high | low
}

/// Subtracts two colors, each part on its own.
#[inline]
fn subtract(a: u32, b: u32) -> u32 {
    let high = (a | 0xff_00ff).wrapping_sub(b & 0xff00_ff00) & 0xff00_ff00;
    let low = (a | 0xff00_ff00).wrapping_sub(b & 0xff_00ff) & 0xff_00ff;
    high | low
}

/// Returns the color between two.
#[inline]
fn middle(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xfefe_fefe) >> 1) + (a & b)
}

/// Combines the parts of three colors.
#[inline]
fn each(a: u32, b: u32, c: u32, how: impl Fn(i32, i32, i32) -> i32) -> u32 {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    u32::from_le_bytes(std::array::from_fn(|at| {
        let sum = how(i32::from(a[at]), i32::from(b[at]), i32::from(c[at]));
        sum.clamp(0, 255) as u8
    }))
}

/// Returns how much two colors differ.
#[inline]
fn gap(a: u32, b: u32) -> u32 {
    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
    (0..4).map(|at| u32::from(a[at].abs_diff(b[at]))).sum()
}

/// Guesses a pixel from those to the left, above, above to the right and above
/// to the left.
#[inline]
fn guess(how: u32, left: u32, above: u32, right: u32, corner: u32) -> u32 {
    match how {
        1 => left,
        2 => above,
        3 => right,
        4 => corner,
        5 => middle(middle(left, right), above),
        6 => middle(left, corner),
        7 => middle(left, above),
        8 => middle(corner, above),
        9 => middle(above, right),
        10 => middle(middle(left, corner), middle(above, right)),
        11 => {
            if gap(above, corner) < gap(left, corner) {
                left
            } else {
                above
            }
        }
        12 => each(left, above, corner, |a, b, c| a + b - c),
        13 => each(middle(left, above), corner, 0, |a, b, _| a + (a - b) / 2),
        _ => 0xff00_0000,
    }
}

impl Change {
    /// Undoes it.
    fn undo(&self, pixels: &mut Vec<u32>, width: usize) {
        match self {
            Change::Green => {
                for pixel in pixels {
                    let green = *pixel >> 8 & 255;
                    *pixel = add(*pixel, green << 16 | green);
                }
            }
            Change::Mix(size, squares) => {
                let across = width.div_ceil(1 << size);
                for (at, pixel) in pixels.iter_mut().enumerate() {
                    let square = (at / width >> size) * across + (at % width >> size);
                    let [to_red, to_blue, red_to_blue, _] = squares[square].to_le_bytes();
                    let part = |by: u8, own: u32| {
                        (i32::from(by as i8) * i32::from(own as u8 as i8) >> 5) as u32
                    };
                    let green = *pixel >> 8;
                    let red = (*pixel >> 16).wrapping_add(part(to_red, green)) & 255;
                    let blue = pixel
                        .wrapping_add(part(to_blue, green))
                        .wrapping_add(part(red_to_blue, red));
                    *pixel = *pixel & 0xff00_ff00 | red << 16 | blue & 255;
                }
            }
            Change::Guess(size, squares) => {
                let across = width.div_ceil(1 << size);
                for at in 0..pixels.len() {
                    let (x, y) = (at % width, at / width);
                    let guess = match (x, y) {
                        (0, 0) => 0xff00_0000,
                        (_, 0) => pixels[at - 1],
                        (0, _) => pixels[at - width],
                        _ => guess(
                            squares[(y >> size) * across + (x >> size)] >> 8 & 15,
                            pixels[at - 1],
                            pixels[at - width],
                            pixels[at - width + 1],
                            pixels[at - width - 1],
                        ),
                    };
                    pixels[at] = add(pixels[at], guess);
                }
            }
            Change::Numbers(colors, width) => {
                let shift = shared(colors.len());
                let (depth, across) = (8 >> shift, width.div_ceil(1 << shift));
                let mut out = Vec::with_capacity(pixels.len() << shift);
                for row in pixels.chunks_exact(across) {
                    for x in 0..*width {
                        let byte = row[x >> shift] >> 8 & 255;
                        let bit = (x & ((1 << shift) - 1)) * depth;
                        let number = byte >> bit & ((1 << depth) - 1);
                        out.push(colors.get(number as usize).copied().unwrap_or(0));
                    }
                }
                *pixels = out;
            }
        }
    }
}

/// Returns how many numbers share a pixel, as a power of two.
fn shared(colors: usize) -> u32 {
    match colors {
        0..=2 => 3,
        3..=4 => 2,
        5..=16 => 1,
        _ => 0,
    }
}

/// Reads pixels without the header, as alpha, red, green and blue in one
/// number.
pub(crate) fn read_body(data: &[u8], width: u32, height: u32) -> Result<Vec<u32>, Broken> {
    let mut bits = Bits {
        data,
        held: 0,
        count: 0,
        missing: 0,
    };
    read_changed(&mut bits, width as usize, height as usize)
}

/// Reads pixels and what was changed about them.
fn read_changed(bits: &mut Bits<'_>, width: usize, height: usize) -> Result<Vec<u32>, Broken> {
    let mut own = width;
    let mut changes: Vec<(Change, usize)> = Vec::new();
    while bits.take(1) == 1 {
        if changes.len() == 4 {
            return Err(DAMAGED);
        }
        let kind = bits.take(2);
        let change = match kind {
            0 | 1 => {
                let size = bits.take(3) + 2;
                let (across, down) = (own.div_ceil(1 << size), height.div_ceil(1 << size));
                let squares = read_pixels(bits, across, down, false)?;
                if kind == 0 {
                    Change::Guess(size, squares)
                } else {
                    Change::Mix(size, squares)
                }
            }
            2 => Change::Green,
            _ => {
                let count = bits.take(8) as usize + 1;
                let mut colors = read_pixels(bits, count, 1, false)?;
                for at in 1..count {
                    colors[at] = add(colors[at], colors[at - 1]);
                }
                let before = own;
                own = own.div_ceil(1 << shared(count));
                Change::Numbers(colors, before)
            }
        };
        let width = if matches!(change, Change::Numbers(..)) {
            0
        } else {
            own
        };
        changes.push((change, width));
    }
    let mut pixels = read_pixels(bits, own, height, true)?;
    for (change, width) in changes.iter().rev() {
        change.undo(&mut pixels, *width);
    }
    Ok(pixels)
}

/// Reads a picture.
pub(crate) fn read(data: &[u8]) -> Result<Bitmap, Broken> {
    let mut bits = Bits {
        data,
        held: 0,
        count: 0,
        missing: 0,
    };
    if bits.take(8) != u32::from(MARK) {
        return Err(DAMAGED);
    }
    let (width, height) = (bits.take(14) + 1, bits.take(14) + 1);
    let has_alpha = bits.take(1) == 1;
    bits.take(3);
    let pixels = read_changed(&mut bits, width as usize, height as usize)?;
    let pixels = pixels.into_iter().map(|pixel| {
        let [blue, green, red, alpha] = pixel.to_le_bytes();
        [red, green, blue, if has_alpha { alpha } else { 255 }]
    });
    Ok(Bitmap {
        width,
        height,
        pixels: pixels.collect(),
    })
}

/// Writes bits, the lowest first.
#[derive(Default)]
struct Writer {
    /// The bytes.
    out: Vec<u8>,
    /// Bits that do not fill a byte yet.
    held: u64,
    /// How many there are.
    count: u32,
}

impl Writer {
    /// Adds a number of up to 24 bits.
    fn put(&mut self, bits: u32, count: u32) {
        self.held |= u64::from(bits) << self.count;
        self.count += count;
        while self.count >= 8 {
            self.out.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    /// Adds a code and returns the bits and length for each symbol.
    fn code(&mut self, counts: &[u32]) -> Vec<(u16, u8)> {
        let used = || (0..counts.len()).filter(|symbol| counts[*symbol] > 0);
        let mut out = vec![(0, 0); counts.len()];
        if used().count() <= 2 && used().all(|symbol| symbol < 256) {
            let symbols: Vec<usize> = used().collect();
            let first = symbols.first().copied().unwrap_or(0);
            self.put(1, 1);
            self.put(u32::from(symbols.len() == 2), 1);
            self.put(1, 1);
            self.put(first as u32, 8);
            if let Some(second) = symbols.get(1) {
                self.put(*second as u32, 8);
                out[first] = (0, 1);
                out[*second] = (1, 1);
            }
            return out;
        }
        let lengths = prefix_lengths(counts, 15);
        let mut runs: Vec<(usize, u32, u32)> = Vec::new();
        let mut at = 0;
        while at < lengths.len() {
            let same = lengths[at..]
                .iter()
                .take_while(|length| **length == lengths[at]);
            let run = same.count();
            if lengths[at] == 0 && run >= 3 {
                let run = run.min(138);
                if run < 11 {
                    runs.push((17, run as u32 - 3, 3));
                } else {
                    runs.push((18, run as u32 - 11, 7));
                }
                at += run;
            } else {
                runs.push((usize::from(lengths[at]), 0, 0));
                at += 1;
            }
        }
        let mut own = [0u32; 19];
        runs.iter().for_each(|run| own[run.0] += 1);
        let own = prefix_lengths(&own, 7);
        let own_codes = prefix_codes(&own);
        self.put(0, 1);
        self.put(15, 4);
        for place in LENGTH_ORDER {
            self.put(u32::from(own[place]), 3);
        }
        self.put(0, 1);
        let is_only = own.iter().filter(|length| **length > 0).count() == 1;
        for (symbol, bits, count) in runs {
            if !is_only {
                self.put(u32::from(own_codes[symbol]), u32::from(own[symbol]));
            }
            self.put(bits, count);
        }
        let is_only = lengths.iter().filter(|length| **length > 0).count() == 1;
        if !is_only {
            let codes = prefix_codes(&lengths).into_iter().zip(lengths);
            out = codes.collect();
        }
        out
    }

    /// Adds pixels.
    fn pixels(&mut self, pixels: &[u32], is_main: bool) {
        self.put(0, 1);
        if is_main {
            self.put(0, 1);
        }
        let tokens = tokens(pixels);
        let mut counts = [
            vec![0u32; 280],
            vec![0; 256],
            vec![0; 256],
            vec![0; 256],
            vec![0; 40],
        ];
        for token in &tokens {
            match *token {
                Token::Pixel(pixel) => {
                    for (counts, shift) in counts.iter_mut().zip([8, 16, 0, 24]) {
                        counts[(pixel >> shift & 255) as usize] += 1;
                    }
                }
                Token::Copy(length, far) => {
                    counts[0][256 + split(length).0 as usize] += 1;
                    counts[4][split(far + 120).0 as usize] += 1;
                }
            }
        }
        let codes = counts.map(|counts| self.code(&counts));
        for token in &tokens {
            match *token {
                Token::Pixel(pixel) => {
                    for (codes, shift) in codes.iter().zip([8, 16, 0, 24]) {
                        let (bits, count) = codes[(pixel >> shift & 255) as usize];
                        self.put(u32::from(bits), u32::from(count));
                    }
                }
                Token::Copy(length, far) => {
                    for (value, codes, from) in
                        [(length, &codes[0], 256), (far + 120, &codes[4], 0)]
                    {
                        let (symbol, extra, count) = split(value);
                        let (bits, length) = codes[from + symbol as usize];
                        self.put(u32::from(bits), u32::from(length));
                        self.put(extra, count);
                    }
                }
            }
        }
    }
}

/// A pixel, or how many pixels are like others and how far back those are.
#[derive(Clone, Copy)]
enum Token {
    /// A pixel.
    Pixel(u32),
    /// Pixels that came before.
    Copy(u32, u32),
}

/// Splits a length or distance into its symbol, the bits behind it and how many
/// those are.
fn split(value: u32) -> (u32, u32, u32) {
    let value = value - 1;
    if value < 4 {
        return (value, 0, 0);
    }
    let high = 31 - value.leading_zeros();
    let extra = high - 1;
    (
        high * 2 + (value >> extra & 1),
        value & ((1 << extra) - 1),
        extra,
    )
}

/// Finds pixels that came before.
fn tokens(pixels: &[u32]) -> Vec<Token> {
    const SIZE: u32 = 14;
    const FARTHEST: usize = (1 << 20) - 120;
    let mut places = vec![usize::MAX; 1 << SIZE];
    let hash = |at: usize| {
        let pair = pixels[at].wrapping_mul(0x1e35_a7bd) ^ pixels[at + 1].wrapping_mul(0x9e37_79b1);
        ((pair ^ pixels[at + 2]).wrapping_mul(0x85eb_ca6b) >> (32 - SIZE)) as usize
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < pixels.len() {
        let mut best = (0, 0);
        if at + 3 <= pixels.len() {
            let place = &mut places[hash(at)];
            for from in [*place, at.wrapping_sub(1)] {
                if from < at && at - from <= FARTHEST {
                    let pairs = pixels[from..].iter().zip(&pixels[at..]).take(4096);
                    let length = pairs.take_while(|(one, two)| one == two).count();
                    if length > best.0 {
                        best = (length, at - from);
                    }
                }
            }
            *place = at;
        }
        if best.0 >= 3 {
            out.push(Token::Copy(best.0 as u32, best.1 as u32));
            at += best.0;
        } else {
            out.push(Token::Pixel(pixels[at]));
            at += 1;
        }
    }
    out
}

/// Writes a picture.
pub(crate) fn write(bitmap: &Bitmap) -> Vec<u8> {
    const SIZE: usize = 4;
    let (width, height) = (bitmap.width as usize, bitmap.height as usize);
    let mut out = Writer::default();
    out.put(u32::from(MARK), 8);
    out.put(bitmap.width - 1, 14);
    out.put(bitmap.height - 1, 14);
    out.put(u32::from(!bitmap.is_opaque()), 1);
    out.put(0, 3);
    let pixels = bitmap.pixels.iter().map(|&[red, green, blue, alpha]| {
        let own = [
            blue.wrapping_sub(green),
            green,
            red.wrapping_sub(green),
            alpha,
        ];
        u32::from_le_bytes(own)
    });
    let pixels: Vec<u32> = pixels.collect();
    let rest = |how: u32, x: usize, y: usize| {
        let at = y * width + x;
        let guess = match (x, y) {
            (0, 0) => 0xff00_0000,
            (_, 0) => pixels[at - 1],
            (0, _) => pixels[at - width],
            _ => guess(
                how,
                pixels[at - 1],
                pixels[at - width],
                pixels[at - width + 1],
                pixels[at - width - 1],
            ),
        };
        subtract(pixels[at], guess)
    };
    let (across, down) = (width.div_ceil(1 << SIZE), height.div_ceil(1 << SIZE));
    let mut ways = Vec::with_capacity(across * down);
    for square in 0..across * down {
        let (left, top) = (square % across << SIZE, square / across << SIZE);
        let cost = |how: &u32| -> u32 {
            let rows = top..(top + (1 << SIZE)).min(height);
            rows.map(|y| {
                let columns = left..(left + (1 << SIZE)).min(width);
                let costs = columns.map(|x| {
                    let bytes = rest(*how, x, y).to_le_bytes();
                    bytes
                        .iter()
                        .map(|byte| u32::from((*byte as i8).unsigned_abs()))
                        .sum::<u32>()
                });
                costs.sum::<u32>()
            })
            .sum()
        };
        ways.push(
            [1u32, 2, 7, 11, 12]
                .into_iter()
                .min_by_key(cost)
                .unwrap_or(1),
        );
    }
    out.put(1, 1);
    out.put(2, 2);
    out.put(1, 1);
    out.put(0, 2);
    out.put(SIZE as u32 - 2, 3);
    let squares: Vec<u32> = ways.iter().map(|way| 0xff00_0000 | way << 8).collect();
    out.pixels(&squares, false);
    out.put(0, 1);
    let rests: Vec<u32> = (0..width * height)
        .map(|at| {
            let (x, y) = (at % width, at / width);
            rest(ways[(y >> SIZE) * across + (x >> SIZE)], x, y)
        })
        .collect();
    out.pixels(&rests, true);
    out.put(0, 7);
    out.out
}
