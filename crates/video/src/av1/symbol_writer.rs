//! Writes symbols so that [`super::symbol::Symbols`] reads them.

use super::cdf::Cdf;
use super::symbol::adapt;

/// Writes the symbols of a tile.
pub(super) struct SymbolWriter {
    /// The bytes that are settled, but for carries.
    out: Vec<u8>,
    /// The lowest number that still says what was written, without `out`.
    low: u64,
    /// How many bits `low` has.
    held: u32,
    /// The size of the range.
    range: u32,
}

impl SymbolWriter {
    /// Starts an empty one.
    pub fn new() -> SymbolWriter {
        SymbolWriter {
            out: Vec::new(),
            low: 0,
            held: 15,
            range: 1 << 15,
        }
    }

    /// Adds one to the bytes that are settled.
    fn carry(&mut self) {
        for byte in self.out.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    /// Goes on with the part of the range from `low` to `high`, as the reader
    /// counts them.
    #[inline]
    fn narrow(&mut self, low: u32, high: u32) {
        self.low += u64::from(self.range - high);
        if self.low >> self.held != 0 {
            self.carry();
            self.low &= (1 << self.held) - 1;
        }
        let range = high - low;
        let bits = range.leading_zeros() - 16;
        self.range = range << bits;
        self.low <<= bits;
        self.held += bits;
        while self.held >= 24 {
            self.held -= 8;
            self.out.push((self.low >> self.held) as u8);
            self.low &= (1 << self.held) - 1;
        }
    }

    /// Writes a symbol and adapts its chances.
    #[inline]
    pub fn symbol<const L: usize>(&mut self, chances: &mut Cdf<L>, value: usize) {
        let part = self.range >> 8;
        let bound = |value: usize| match value + 2 < L {
            true => ((part * u32::from(chances.0[value] >> 6)) >> 1) + 4 * (L - 2 - value) as u32,
            false => 0,
        };
        let high = if value == 0 {
            self.range
        } else {
            bound(value - 1)
        };
        self.narrow(bound(value), high);
        adapt(chances, value);
    }

    /// Writes a symbol that is either 0 or 1.
    #[inline]
    pub fn flag(&mut self, chances: &mut Cdf<3>, value: bool) {
        self.symbol(chances, usize::from(value));
    }

    /// Writes a flag with a chance out of 32768 that does not adapt.
    pub fn fixed(&mut self, chance: u32, value: bool) {
        let low = (((self.range >> 8) * (chance >> 6)) >> 1) + 4;
        if value {
            self.narrow(0, low);
        } else {
            self.narrow(low, self.range);
        }
    }

    /// Writes a bit.
    pub fn bit(&mut self, value: bool) {
        self.fixed(1 << 14, value);
    }

    /// Writes the lowest bits of a number.
    pub fn number(&mut self, value: u32, bits: u32) {
        for at in (0..bits).rev() {
            self.bit(value >> at & 1 == 1);
        }
    }

    /// Ends the tile and returns its bytes.
    pub fn finish(mut self) -> Vec<u8> {
        let mut end = ((self.low + 0x3fff) & !0x3fff) | 0x4000;
        if end >> self.held != 0 {
            self.carry();
            end &= (1 << self.held) - 1;
        }
        let bits = self.held - 14;
        let spare = bits.next_multiple_of(8) - bits;
        let end = (end >> 14) << spare;
        for at in (0..(bits + spare) / 8).rev() {
            self.out.push((end >> (8 * at)) as u8);
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::super::symbol::Symbols;
    use super::*;

    /// What is written is read again.
    #[test]
    fn again() {
        let mut state = 1u32;
        let mut next = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 16
        };
        let values: Vec<u32> = (0..100_000).map(|_| next()).collect();
        let start = Cdf([24000, 9000, 700, 0, 0]);
        let mut writer = SymbolWriter::new();
        let mut chances = start;
        for &value in &values {
            match value % 3 {
                0 => writer.symbol(&mut chances, (value / 3 % 9).min(3) as usize),
                1 => writer.number(value / 3 % 32, 5),
                _ => writer.fixed(32000, value % 7 == 0),
            }
        }
        let data = writer.finish();
        let mut symbols = Symbols::new(&data, true);
        let mut chances = start;
        for (at, &value) in values.iter().enumerate() {
            let is_same = match value % 3 {
                0 => symbols.symbol(&mut chances) == (value / 3 % 9).min(3) as usize,
                1 => symbols.number(5) == value / 3 % 32,
                _ => symbols.fixed(32000) == (value % 7 == 0),
            };
            assert!(is_same, "{at} {} of {}", value % 3, data.len());
        }
    }
}
