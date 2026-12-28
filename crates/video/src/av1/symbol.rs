//! Reads symbols that are coded by their chances.

use super::cdf::Cdf;
use super::header::recentered;

/// Reads the symbols of a tile.
pub(super) struct Symbols<'a> {
    /// The bytes that were not read yet.
    data: &'a [u8],
    /// The next bits, turned around. The highest 16 are the place within the
    /// range.
    window: u64,
    /// How many bits behind the highest 16 are there; negative where some of
    /// these are missing.
    count: i32,
    /// The size of the range.
    range: u32,
    /// Whether chances adapt.
    is_adaptive: bool,
}

impl<'a> Symbols<'a> {
    /// Starts with the data of a tile.
    pub fn new(data: &'a [u8], is_adaptive: bool) -> Symbols<'a> {
        let mut own = Symbols {
            data,
            window: 0,
            count: -15,
            range: 1 << 15,
            is_adaptive,
        };
        own.refill();
        own
    }

    /// Adds bytes to the window. Behind the end there are zeros.
    #[inline]
    fn refill(&mut self) {
        let free = 48 - self.count;
        let bytes = free / 8;
        if let Some((first, _)) = self.data.split_first_chunk::<8>() {
            let bits = !u64::from_be_bytes(*first);
            self.window |= bits >> (64 - 8 * bytes) << (free - 8 * bytes);
            self.data = &self.data[bytes as usize..];
        } else {
            for at in 1..=bytes {
                let byte = match self.data.split_first() {
                    Some((byte, rest)) => {
                        self.data = rest;
                        !*byte
                    }
                    None => 0xff,
                };
                self.window |= u64::from(byte) << (free - 8 * at);
            }
        }
        self.count += 8 * bytes;
    }

    /// Goes on with the part of the range from `low` to `high`.
    #[inline(always)]
    fn narrow(&mut self, low: u32, high: u32) {
        let range = high - low;
        let bits = range.leading_zeros() - 16;
        self.window = (self.window - (u64::from(low) << 48)) << bits;
        self.range = range << bits;
        self.count -= bits as i32;
        if self.count < 0 {
            self.refill();
        }
    }

    /// Reads a symbol and adapts its chances.
    #[inline]
    pub fn symbol<const L: usize>(&mut self, chances: &mut Cdf<L>) -> usize {
        let place = (self.window >> 48) as u32;
        let part = self.range >> 8;
        let mut high = self.range;
        let mut value = 0;
        let low = loop {
            let rest = u32::from(chances.0[value]) >> 6;
            let low = ((part * rest) >> 1) + 4 * (L - 2 - value) as u32;
            if place >= low || value == L - 2 {
                break low;
            }
            high = low;
            value += 1;
        };
        self.narrow(low, high);
        if self.is_adaptive {
            adapt(chances, value);
        }
        value
    }

    /// Reads a symbol that is either 0 or 1.
    #[inline]
    pub fn flag(&mut self, chances: &mut Cdf<3>) -> bool {
        self.symbol(chances) == 1
    }

    /// Reads a flag that is as likely as not, or with the given chance of
    /// being true out of 32768.
    #[inline]
    fn chance(&mut self, rest: u32) -> bool {
        let low = (((self.range >> 8) * (rest >> 6)) >> 1) + 4;
        let is_set = ((self.window >> 48) as u32) < low;
        if is_set {
            self.narrow(0, low);
        } else {
            self.narrow(low, self.range);
        }
        is_set
    }

    /// Reads a flag with a chance out of 32768 that does not adapt.
    pub fn fixed(&mut self, chance: u32) -> bool {
        self.chance(chance)
    }

    /// Reads a bit.
    #[inline]
    pub fn bit(&mut self) -> bool {
        self.chance(1 << 14)
    }

    /// Reads a number of some bits.
    pub fn number(&mut self, bits: u32) -> u32 {
        let mut number = 0;
        for _ in 0..bits {
            number = number << 1 | u32::from(self.bit());
        }
        number
    }

    /// Reads a number below `count`, called `NS` in the specification.
    pub fn below(&mut self, count: u32) -> u32 {
        let width = count.ilog2() + 1;
        let short = (1 << width) - count;
        let number = self.number(width - 1);
        if number < short {
            return number;
        }
        (number << 1) - short + u32::from(self.bit())
    }

    /// Reads a number from `least` to `most` that is likely close to another
    /// one, called `decode_signed_subexp_with_ref_bool` in the specification.
    pub fn near(&mut self, least: i32, most: i32, mut bits: u32, from: i32) -> i32 {
        let count = most + 1 - least;
        let mut start = 0;
        let mut is_first = true;
        let value = loop {
            let size = 1 << bits;
            if count <= start + 3 * size {
                break self.below((count - start) as u32) as i32 + start;
            }
            if !self.bit() {
                break self.number(bits) as i32 + start;
            }
            start += size;
            bits += u32::from(!is_first);
            is_first = false;
        };
        recentered(count, from - least, value) + least
    }
}

/// Makes the value that was read more likely.
#[inline(always)]
pub(super) fn adapt<const L: usize>(chances: &mut Cdf<L>, value: usize) {
    let count = chances.0[L - 1];
    let base = if L > 4 { 5 } else { 4 };
    let rate = base + u32::from(count > 15) + u32::from(count > 31);
    for (at, rest) in chances.0[..L - 2].iter_mut().enumerate() {
        *rest = if at < value {
            *rest + ((32768 - *rest) >> rate)
        } else {
            *rest - (*rest >> rate)
        };
    }
    chances.0[L - 1] = count + u16::from(count < 32);
}
