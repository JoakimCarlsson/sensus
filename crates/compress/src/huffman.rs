//! Prefix codes as deflate and Brotli use them.

use crate::Error;
use crate::bits::Reader;

/// Codes up to this length are found with one lookup.
const QUICK: u32 = 10;
/// The longest code.
const LONGEST: usize = 15;

/// A table for decoding a prefix code.
pub(crate) struct Decoder {
    /// Symbol and length by the next bits, for short codes. The symbol is
    /// shifted left by 4; an entry of zero means a longer code.
    quick: Vec<u16>,
    /// Bits used to index `quick`.
    bits: u32,
    /// Number of codes of each length.
    counts: [u16; LONGEST + 1],
    /// Symbols in the order of their codes.
    symbols: Vec<u16>,
}

/// Reverses the lowest `length` bits.
fn reverse(code: u32, length: u32) -> u32 {
    code.reverse_bits() >> (32 - length)
}

impl Decoder {
    /// Builds the canonical code with the given lengths, 0 for unused symbols.
    /// `partial` allows codes that do not cover all bit patterns.
    ///
    /// # Errors
    ///
    /// Fails when no such code exists.
    pub(crate) fn new(lengths: &[u8], partial: bool) -> Result<Self, Error> {
        let mut counts = [0u16; LONGEST + 1];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        counts[0] = 0;
        let longest = counts.iter().rposition(|count| *count > 0).unwrap_or(0);
        let mut offsets = [0u16; LONGEST + 2];
        let mut left = 1i32;
        for length in 1..=LONGEST {
            left = left * 2 - i32::from(counts[length]);
            if left < 0 {
                return Err(Error::Invalid);
            }
            offsets[length + 1] = offsets[length] + counts[length];
        }
        if left > 0 && !partial {
            return Err(Error::Invalid);
        }
        let mut symbols = vec![0; usize::from(offsets[LONGEST + 1])];
        for (symbol, length) in lengths.iter().enumerate() {
            if *length > 0 {
                let slot = &mut offsets[usize::from(*length)];
                symbols[usize::from(*slot)] = symbol as u16;
                *slot += 1;
            }
        }
        let bits = (longest as u32).clamp(1, QUICK);
        let mut quick = vec![0; 1 << bits];
        let mut code = 0;
        let mut at = 0;
        for length in 1..=bits {
            for _ in 0..counts[length as usize] {
                let entry = symbols[at] << 4 | length as u16;
                let mut slot = reverse(code, length) as usize;
                while slot < quick.len() {
                    quick[slot] = entry;
                    slot += 1 << length;
                }
                code += 1;
                at += 1;
            }
            code <<= 1;
        }
        Ok(Decoder {
            quick,
            bits,
            counts,
            symbols,
        })
    }

    /// Builds a code with a single symbol that takes no bits.
    pub(crate) fn single(symbol: u16) -> Self {
        Decoder {
            quick: vec![symbol << 4; 1],
            bits: 0,
            counts: [0; LONGEST + 1],
            symbols: vec![symbol],
        }
    }

    /// Reads a symbol. The reader must have been refilled so that 15 bits are
    /// buffered unless the input ends.
    ///
    /// # Errors
    ///
    /// Fails at the end of the input and for bits that are no code.
    #[inline(always)]
    pub(crate) fn read(&self, reader: &mut Reader) -> Result<u16, Error> {
        let bits = reader.peek();
        let entry = self.quick[bits as usize & (self.quick.len() - 1)];
        if entry & 15 != 0 {
            reader.consume(u32::from(entry & 15))?;
            return Ok(entry >> 4);
        }
        self.read_slowly(reader)
    }

    /// Reads a symbol whose code is longer than the table covers.
    #[cold]
    fn read_slowly(&self, reader: &mut Reader) -> Result<u16, Error> {
        if self.bits == 0 {
            return Ok(self.symbols[0]);
        }
        let bits = reader.peek();
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for length in 1..=LONGEST {
            code |= (bits >> (length - 1) & 1) as i32;
            let count = i32::from(self.counts[length]);
            if code - count < first {
                reader.consume(length as u32)?;
                return Ok(self.symbols[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(Error::Invalid)
    }
}

/// Chooses code lengths for symbols by how often they occur, none longer than
/// `limit`.
pub(crate) fn lengths(frequencies: &[u32], limit: usize) -> Vec<u8> {
    let mut lengths = vec![0u8; frequencies.len()];
    let mut order: Vec<usize> = (0..frequencies.len())
        .filter(|at| frequencies[*at] > 0)
        .collect();
    match order.as_slice() {
        [] => return lengths,
        [only] => {
            lengths[*only] = 1;
            return lengths;
        }
        _ => {}
    }
    order.sort_unstable_by_key(|at| frequencies[*at]);
    let count = order.len();
    let mut weights: Vec<u64> = order.iter().map(|at| frequencies[*at].into()).collect();
    let mut parents = vec![0usize; 2 * count - 1];
    let (mut leaf, mut inner) = (0, count);
    for made in count..2 * count - 1 {
        let mut take = |weights: &[u64]| {
            if leaf < count && (inner >= made || weights[leaf] <= weights[inner]) {
                leaf += 1;
                leaf - 1
            } else {
                inner += 1;
                inner - 1
            }
        };
        let (first, second) = (take(&weights), take(&weights));
        parents[first] = made;
        parents[second] = made;
        weights.push(weights[first] + weights[second]);
    }
    let mut depths = vec![0usize; 2 * count - 1];
    let mut counts = vec![0u32; limit + 1];
    for at in (0..2 * count - 2).rev() {
        depths[at] = depths[parents[at]] + 1;
        if at < count {
            counts[depths[at].min(limit)] += 1;
        }
    }
    let total = |counts: &[u32]| -> u64 {
        (1..=limit)
            .map(|length| u64::from(counts[length]) << (limit - length))
            .sum()
    };
    let mut sum = total(&counts);
    while sum > 1 << limit {
        counts[limit] -= 1;
        let shorter = (1..limit).rev().find(|length| counts[*length] > 0);
        let shorter = shorter.expect("a code that is too full has short codes");
        counts[shorter] -= 1;
        counts[shorter + 1] += 2;
        sum -= 1;
    }
    let mut at = 0;
    for length in (1..=limit).rev() {
        for _ in 0..counts[length] {
            lengths[order[at]] = length as u8;
            at += 1;
        }
    }
    lengths
}

/// Returns the canonical codes for lengths, with their bits reversed for
/// writing.
pub(crate) fn codes(lengths: &[u8]) -> Vec<u16> {
    let mut counts = [0u32; LONGEST + 2];
    for length in lengths {
        counts[usize::from(*length)] += 1;
    }
    counts[0] = 0;
    let mut next = [0u32; LONGEST + 2];
    for length in 1..=LONGEST {
        next[length + 1] = (next[length] + counts[length]) << 1;
    }
    lengths
        .iter()
        .map(|length| {
            if *length == 0 {
                return 0;
            }
            let code = &mut next[usize::from(*length)];
            *code += 1;
            reverse(*code - 1, (*length).into()) as u16
        })
        .collect()
}
