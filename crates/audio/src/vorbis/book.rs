//! Codebooks, section 3 of the Vorbis I specification.

use super::bits::{Bits, width};
use crate::Broken;

/// How many bits are looked up at once.
const FAST: u32 = 10;

/// The most values all vectors of a setup may have.
pub const MOST_VALUES: usize = 1 << 24;

/// A code that is longer than [`FAST`] bits.
struct Long {
    /// Its bits, the first one highest.
    code: u32,
    /// How many bits it has.
    length: u32,
    /// The entry it stands for.
    entry: u32,
}

/// A codebook.
pub struct Book {
    /// How many values a vector has.
    pub dimensions: usize,
    /// For the next bits: the entry times 64 and the length of its code, which
    /// is 0 if the code is longer.
    fast: Vec<u32>,
    /// The longer codes in order.
    long: Vec<Long>,
    /// The vectors of all entries one after the other, if they have any.
    vectors: Vec<f32>,
}

/// Reads a float in the form of section 9.2.2.
fn float(bits: &mut Bits) -> Option<f64> {
    let packed = bits.read(32)?;
    let size = f64::from(packed & 0x1f_ffff);
    let exponent = (packed >> 21 & 0x3ff).cast_signed() - 788;
    let number = size * 2f64.powi(exponent);
    Some(if packed >> 31 == 1 { -number } else { number })
}

/// Returns the greatest number whose power of `dimensions` is at most
/// `entries`.
fn root(entries: usize, dimensions: usize) -> usize {
    let fits = |number: usize| {
        let power = u32::try_from(dimensions)
            .ok()
            .and_then(|dimensions| number.checked_pow(dimensions));
        power.is_some_and(|power| power <= entries)
    };
    let mut number = (entries as f64).powf(1.0 / dimensions as f64) as usize + 1;
    while number > 0 && !fits(number) {
        number -= 1;
    }
    number
}

/// Reads the lengths of the codes of all entries, 0 for unused ones.
fn lengths(bits: &mut Bits, entries: usize) -> Option<Vec<u8>> {
    let mut lengths = Vec::new();
    if bits.flag()? {
        let mut length = bits.read(5)? as u8 + 1;
        while lengths.len() < entries {
            let count = bits.index(width(entries - lengths.len()))?;
            if length > 32 || count > entries - lengths.len() {
                return None;
            }
            lengths.resize(lengths.len() + count, length);
            length += 1;
        }
    } else {
        let sparse = bits.flag()?;
        for _ in 0..entries {
            let used = !sparse || bits.flag()?;
            lengths.push(if used { bits.read(5)? as u8 + 1 } else { 0 });
        }
    }
    Some(lengths)
}

/// Gives every entry with a length the lowest code that is free, section 3.2.1.
/// Codes have their first bit highest. Returns nothing if there are not enough.
fn codes(lengths: &[u8]) -> Option<Vec<Long>> {
    let mut free = [0u32; 33];
    let mut codes = Vec::new();
    let mut started = false;
    for (entry, &length) in lengths.iter().enumerate() {
        let length = usize::from(length);
        if length == 0 {
            continue;
        }
        let code = if started {
            let from = (1..=length).rev().find(|&n| free[n] != 0)?;
            let code = std::mem::take(&mut free[from]);
            for (n, free) in free.iter_mut().enumerate().take(length + 1).skip(from + 1) {
                *free = code | 1 << (32 - n);
            }
            code
        } else {
            started = true;
            for (n, free) in free.iter_mut().enumerate().take(length + 1).skip(1) {
                *free = 1 << (32 - n);
            }
            0
        };
        codes.push(Long {
            code,
            length: length as u32,
            entry: entry as u32,
        });
    }
    Some(codes)
}

impl Book {
    /// Reads a codebook. `room` is how many values its vectors may have, and is
    /// lowered by those.
    ///
    /// # Errors
    ///
    /// Fails when it is cut off, breaks the rules or is too large.
    pub fn new(bits: &mut Bits, room: &mut usize) -> Result<Self, Broken> {
        const BROKEN: Broken = Broken("broken Vorbis codebook");
        if bits.read(24) != Some(0x56_4342) {
            return Err(BROKEN);
        }
        let dimensions = bits.index(16).ok_or(BROKEN)?;
        let entries = bits.index(24).ok_or(BROKEN)?;
        if dimensions == 0 {
            return Err(BROKEN);
        }
        let lengths = lengths(bits, entries).ok_or(BROKEN)?;
        let codes = codes(&lengths).ok_or(BROKEN)?;
        let vectors = match bits.read(4) {
            Some(0) => Vec::new(),
            Some(kind @ 1..=2) => {
                let size = entries * dimensions;
                *room = room
                    .checked_sub(size)
                    .ok_or(Broken("too large Vorbis codebook"))?;
                vectors(bits, kind == 1, entries, dimensions).ok_or(BROKEN)?
            }
            _ => return Err(BROKEN),
        };
        let mut book = Book {
            dimensions,
            fast: vec![0; 1 << FAST],
            long: Vec::new(),
            vectors,
        };
        if let [only] = &codes[..] {
            book.fast.fill(only.entry << 6 | only.length);
            return Ok(book);
        }
        for code in codes {
            if code.length > FAST {
                book.long.push(code);
                continue;
            }
            let first = code.code.reverse_bits() as usize;
            for place in book.fast[first..].iter_mut().step_by(1 << code.length) {
                *place = code.entry << 6 | code.length;
            }
        }
        book.long.sort_unstable_by_key(|code| code.code);
        Ok(book)
    }

    /// Reads the number of an entry. Gives nothing at the end of the packet and
    /// for unused codes.
    #[inline(always)]
    pub fn entry(&self, bits: &mut Bits) -> Option<usize> {
        let next = bits.peek();
        let fast = self.fast[next as usize % (1 << FAST)];
        if fast & 63 != 0 {
            bits.skip(fast & 63)?;
            return Some((fast >> 6) as usize);
        }
        self.slow(bits, next)
    }

    /// Does what [`Book::entry`] does for longer codes.
    #[cold]
    fn slow(&self, bits: &mut Bits, next: u32) -> Option<usize> {
        let next = next.reverse_bits();
        let after = self.long.partition_point(|long| long.code <= next);
        let long = self.long.get(after.checked_sub(1)?)?;
        if (next ^ long.code) >> (32 - long.length) != 0 {
            return None;
        }
        bits.skip(long.length)?;
        Some(long.entry as usize)
    }

    /// Reports whether entries stand for vectors.
    pub fn has_vectors(&self) -> bool {
        !self.vectors.is_empty()
    }

    /// Reads a vector. Gives nothing where [`Book::entry`] does.
    #[inline(always)]
    pub fn vector(&self, bits: &mut Bits) -> Option<&[f32]> {
        let start = self.entry(bits)? * self.dimensions;
        self.vectors.get(start..start + self.dimensions)
    }
}

/// Reads the vectors of all entries, section 3.2.1. They are put together from
/// a small list of values, or else each has its own.
fn vectors(bits: &mut Bits, shared: bool, entries: usize, dimensions: usize) -> Option<Vec<f32>> {
    let (least, step) = (float(bits)?, float(bits)?);
    let size = bits.read(4)? + 1;
    let adds = bits.flag()?;
    let count = if shared {
        root(entries, dimensions)
    } else {
        entries * dimensions
    };
    let values: Vec<f64> = (0..count)
        .map(|_| Some(f64::from(bits.read(size)?) * step + least))
        .collect::<Option<_>>()?;
    let mut vectors = Vec::with_capacity(entries * dimensions);
    for entry in 0..entries {
        let (mut last, mut rest) = (0.0, entry);
        for n in 0..dimensions {
            let place = if shared {
                let place = rest % count;
                rest /= count;
                place
            } else {
                entry * dimensions + n
            };
            let value = values[place] + last;
            if adds {
                last = value;
            }
            vectors.push(value as f32);
        }
    }
    Some(vectors)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of section 3.2.1.
    #[test]
    fn gives_codes() {
        let codes = codes(&[2, 4, 4, 4, 4, 2, 3, 3]).unwrap();
        let bits: Vec<u32> = codes.iter().map(|x| x.code >> (32 - x.length)).collect();
        assert_eq!(
            bits,
            [0b00, 0b0100, 0b0101, 0b0110, 0b0111, 0b10, 0b110, 0b111]
        );
    }

    /// More codes than there can be are refused.
    #[test]
    fn refuses_too_many() {
        assert!(codes(&[1, 1, 1]).is_none());
    }

    /// Roots are exact.
    #[test]
    fn roots() {
        assert_eq!(root(81, 4), 3);
        assert_eq!(root(80, 4), 2);
        assert_eq!(root(125, 3), 5);
        assert_eq!(root(7, 1), 7);
        assert_eq!(root(0, 2), 0);
    }
}
