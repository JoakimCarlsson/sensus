//! Reads the bits of headers.

use crate::Broken;

/// The error of data that ends too early.
pub(super) const ENDS: Broken = Broken("the data ends too early");

/// Reads bits, the highest of a byte first.
#[derive(Clone)]
pub(super) struct Bits<'a> {
    /// All the bytes.
    data: &'a [u8],
    /// The place of the next bit.
    place: usize,
}

impl<'a> Bits<'a> {
    /// Starts at the first bit of some bytes.
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, place: 0 }
    }

    /// Reads a bit.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    pub fn bit(&mut self) -> Result<bool, Broken> {
        let byte = *self.data.get(self.place / 8).ok_or(ENDS)?;
        let bit = byte >> (7 - self.place % 8) & 1;
        self.place += 1;
        Ok(bit == 1)
    }

    /// Reads a number of up to 32 bits.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    pub fn number(&mut self, bits: u32) -> Result<u32, Broken> {
        let mut number = 0;
        for _ in 0..bits {
            number = number << 1 | u32::from(self.bit()?);
        }
        Ok(number)
    }

    /// Reads a number of up to 31 bits as a signed type.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    pub fn int(&mut self, bits: u32) -> Result<i32, Broken> {
        Ok(self.number(bits)? as i32)
    }

    /// Reads a number whose highest bit is its sign, called `su` in the
    /// specification.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    pub fn signed(&mut self, bits: u32) -> Result<i32, Broken> {
        let number = self.int(bits)?;
        Ok(number << (32 - bits) >> (32 - bits))
    }

    /// Reads a number below `count`, called `ns` in the specification.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    pub fn below(&mut self, count: u32) -> Result<u32, Broken> {
        let width = count.ilog2() + 1;
        let short = (1 << width) - count;
        let number = self.number(width - 1)?;
        if number < short {
            return Ok(number);
        }
        Ok((number << 1) - short + u32::from(self.bit()?))
    }

    /// Skips a number that starts with as many zeros as it has further bits,
    /// called `uvlc` in the specification.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    pub fn skip_long(&mut self) -> Result<(), Broken> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
        }
        if zeros < 32 {
            self.number(zeros)?;
        }
        Ok(())
    }

    /// Returns the bytes behind the bits that were read.
    pub fn rest(&self) -> &'a [u8] {
        self.data.get(self.place.div_ceil(8)..).unwrap_or_default()
    }
}

/// Takes a number in groups of seven bits off the front of some bytes, called
/// `leb128` in the specification.
///
/// # Errors
///
/// Fails when the data ends or the number has more than 32 bits.
pub(super) fn take_size(data: &mut &[u8]) -> Result<usize, Broken> {
    let mut size = 0u64;
    for at in 0..8 {
        let (byte, rest) = data.split_first().ok_or(ENDS)?;
        *data = rest;
        size |= u64::from(byte & 0x7f) << (at * 7);
        if byte & 0x80 == 0 {
            let size = u32::try_from(size).map_err(|_| Broken("a size is too large"))?;
            return Ok(size as usize);
        }
    }
    Err(Broken("a size is too long"))
}
