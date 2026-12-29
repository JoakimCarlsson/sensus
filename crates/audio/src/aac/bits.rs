//! Reads bits and prefix codes, and raises to the powers that AAC and MP3 use.

use std::sync::LazyLock;

/// The numbers from 0 on, raised to 4/3.
static POWERS: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let power = |number| f64::from(number).powf(4.0 / 3.0) as f32;
    (0..8207).map(power).collect()
});

/// Returns the numbers from 0 to 8206, which is all there can be, raised to
/// 4/3.
pub(crate) fn powers() -> &'static [f32] {
    &POWERS
}

/// Returns 2 to the power of a fourth of `power`, which must be from -500 to
/// 500.
#[inline]
pub(crate) fn quarter(power: i32) -> f32 {
    /// 2 to the power of 0, 1/4, 1/2 and 3/4.
    const PARTS: [f32; 4] = [1.0, 1.189_207_1, std::f32::consts::SQRT_2, 1.681_792_9];
    PARTS[(power & 3) as usize] * f32::from_bits(((127 + (power >> 2)) as u32) << 23)
}

/// Reads bits from the highest of each byte on. Behind the end are zeros.
#[derive(Clone)]
pub(crate) struct Bits<'a> {
    /// The bytes.
    data: &'a [u8],
    /// How many bits were read.
    at: usize,
}

impl<'a> Bits<'a> {
    /// Starts to read bytes.
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    /// Returns the next 32 bits without reading them.
    #[inline(always)]
    pub fn peek(&self) -> u32 {
        let from = self.at / 8;
        let word = match self.data.get(from..).and_then(|rest| rest.first_chunk()) {
            Some(bytes) => u64::from_be_bytes(*bytes),
            None => self.last(from),
        };
        ((word << (self.at % 8)) >> 32) as u32
    }

    /// Returns the eight bytes from a place on, of which some are missing.
    #[cold]
    fn last(&self, from: usize) -> u64 {
        let mut bytes = [0; 8];
        let rest = self.data.get(from..).unwrap_or_default();
        bytes[..rest.len()].copy_from_slice(rest);
        u64::from_be_bytes(bytes)
    }

    /// Skips bits.
    #[inline(always)]
    pub fn skip(&mut self, count: usize) {
        self.at += count;
    }

    /// Reads up to 32 bits as a number.
    #[inline(always)]
    pub fn take(&mut self, count: u32) -> u32 {
        let bits = u64::from(self.peek()) << count;
        self.at += count as usize;
        (bits >> 32) as u32
    }

    /// Reads a bit.
    #[inline(always)]
    pub fn flag(&mut self) -> bool {
        self.take(1) == 1
    }

    /// Returns how many bits were read.
    pub fn at(&self) -> usize {
        self.at
    }

    /// Goes to a place, counted in bits from the start.
    pub fn go(&mut self, at: usize) {
        self.at = at;
    }

    /// Returns how many bits are left.
    pub fn left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.at)
    }

    /// Reports whether more was read than there is.
    pub fn over(&self) -> bool {
        self.at > self.data.len() * 8
    }

    /// Goes to the start of a byte, unless it is there.
    pub fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }
}

/// How many bits the first look at a code takes.
const QUICK: u32 = 9;

/// A complete prefix code, whose words may be up to 20 bits long.
pub(crate) struct Codes {
    /// For each start of a word its entry in `list`, if it is short enough.
    quick: [u16; 1 << QUICK],
    /// The words in the order of their bits, each as 32 times its symbol plus
    /// its length.
    list: &'static [u16],
    /// The first bits of each word, followed by zeros.
    starts: Vec<u32>,
}

impl Codes {
    /// Prepares to read a code.
    pub fn new(list: &'static [u16]) -> Self {
        let mut quick = [0; 1 << QUICK];
        let mut starts = Vec::with_capacity(list.len());
        let mut start = 0u32;
        for &entry in list {
            let length = u32::from(entry % 32);
            starts.push(start);
            if length <= QUICK {
                let first = (start >> (32 - QUICK)) as usize;
                quick[first..first + (1 << (QUICK - length))].fill(entry);
            }
            start = start.wrapping_add(1 << (32 - length));
        }
        Self {
            quick,
            list,
            starts,
        }
    }

    /// Reads a symbol from the first of 32 bits and returns it with its
    /// length.
    #[inline(always)]
    pub fn find(&self, bits: u32) -> (usize, usize) {
        let mut entry = self.quick[(bits >> (32 - QUICK)) as usize];
        if entry == 0 {
            entry = self.search(bits);
        }
        (usize::from(entry / 32), usize::from(entry % 32))
    }

    /// Finds the entry of a long word.
    #[inline(never)]
    fn search(&self, bits: u32) -> u16 {
        self.list[self.starts.partition_point(|&start| start <= bits) - 1]
    }

    /// Reads a symbol.
    #[inline(always)]
    pub fn read(&self, bits: &mut Bits) -> usize {
        let (symbol, length) = self.find(bits.peek());
        bits.skip(length);
        symbol
    }
}
