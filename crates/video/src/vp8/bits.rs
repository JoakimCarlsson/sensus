//! Reads bits that have chances, as VP8 and VP9 write them.

/// What is added to the count of bits when there are no more bytes, so that
/// zeros follow.
const ENDLESS: i32 = 1 << 30;

/// Reads bits that have chances.
#[derive(Clone, Debug)]
pub(crate) struct Bits<'d> {
    /// The bytes that are left.
    data: &'d [u8],
    /// What was read ahead, from the highest bit on.
    value: u64,
    /// How many bits were read ahead beyond the eight that a step needs.
    count: i32,
    /// How wide the range is.
    range: u32,
}

impl<'d> Bits<'d> {
    /// Starts at some bytes.
    pub fn new(data: &'d [u8]) -> Bits<'d> {
        Bits {
            data,
            value: 0,
            count: -8,
            range: 255,
        }
    }

    /// Reads ahead.
    #[inline]
    fn fill(&mut self) {
        let free = (48 - self.count) as u32;
        if let Some((head, rest)) = self.data.split_first_chunk::<8>() {
            let size = (free & !7) + 8;
            let bytes = (size / 8) as usize;
            let own = u64::from_be_bytes(*head) >> (64 - size.min(64));
            self.value |= own << (free & 7);
            self.count += size as i32;
            self.data = if bytes == 8 {
                rest
            } else {
                &self.data[bytes..]
            };
            return;
        }
        self.fill_slowly(free as i32);
    }

    /// Reads the last bytes ahead.
    #[cold]
    #[inline(never)]
    fn fill_slowly(&mut self, mut free: i32) {
        while free >= 0 {
            let Some((byte, rest)) = self.data.split_first() else {
                self.count += ENDLESS;
                return;
            };
            self.data = rest;
            self.value |= u64::from(*byte) << free;
            self.count += 8;
            free -= 8;
        }
    }

    /// Reports whether more was read than there is.
    pub fn is_over(&self) -> bool {
        self.data.is_empty() && self.count > 64 && self.count < ENDLESS
    }

    /// Takes a bit that is 0 with a chance out of 256.
    #[inline(always)]
    pub fn bit(&mut self, chance: u8) -> bool {
        if self.count < 0 {
            self.fill();
        }
        let split = 1 + (((self.range - 1) * u32::from(chance)) >> 8);
        let large = u64::from(split) << 56;
        let bit = self.value >= large;
        let range = if bit { self.range - split } else { split };
        self.value -= if bit { large } else { 0 };
        let shift = range.leading_zeros() - 24;
        self.range = range << shift;
        self.value <<= shift;
        self.count -= shift as i32;
        bit
    }

    /// Takes a bit that is as likely 0 as 1.
    #[inline(always)]
    pub fn flag(&mut self) -> bool {
        self.bit(128)
    }

    /// Takes a number.
    pub fn number(&mut self, count: u32) -> i32 {
        (0..count).fold(0, |number, _| number << 1 | i32::from(self.flag()))
    }

    /// Takes a number with a sign behind it.
    pub fn signed(&mut self, count: u32) -> i32 {
        let number = self.number(count);
        if self.flag() { -number } else { number }
    }

    /// Takes a number with a sign, if a bit says that there is one.
    pub fn maybe(&mut self, count: u32) -> Option<i32> {
        self.flag().then(|| self.signed(count))
    }

    /// Takes a value that is written as a way through a tree. Each two entries
    /// of the tree are where 0 and 1 lead to: a later entry, or nothing but
    /// the value with its sign turned.
    #[inline]
    pub fn tree(&mut self, tree: &[i8], chances: &[u8]) -> u8 {
        let mut at = 0;
        loop {
            let next = tree[at + usize::from(self.bit(chances[at / 2]))];
            if next <= 0 {
                return next.unsigned_abs();
            }
            at = next as usize;
        }
    }
}
