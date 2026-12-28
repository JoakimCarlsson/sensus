//! Reads bits, section 2 of the Vorbis I specification.

/// Reads bits, the lowest of each byte first. All reads give nothing at the end
/// of the data, which is no error in the middle of a packet.
pub struct Bits<'a> {
    /// The bytes.
    data: &'a [u8],
    /// How many bits were used.
    at: usize,
}

impl<'a> Bits<'a> {
    /// Starts at the first bit.
    pub fn new(data: &'a [u8]) -> Self {
        Bits { data, at: 0 }
    }

    /// Returns the next 32 bits, with zeros after the end.
    #[inline(always)]
    pub fn peek(&self) -> u32 {
        let rest = self.data.get(self.at / 8..).unwrap_or(&[]);
        let bytes = rest.first_chunk().copied().unwrap_or_else(|| {
            let mut bytes = [0; 8];
            bytes[..rest.len()].copy_from_slice(rest);
            bytes
        });
        (u64::from_le_bytes(bytes) >> (self.at % 8)) as u32
    }

    /// Drops bits, if there are as many.
    #[inline(always)]
    pub fn skip(&mut self, count: u32) -> Option<()> {
        self.at += count as usize;
        (self.at <= 8 * self.data.len()).then_some(())
    }

    /// Reads up to 32 bits.
    #[inline(always)]
    pub fn read(&mut self, count: u32) -> Option<u32> {
        let bits = u64::from(self.peek()) & ((1 << count) - 1);
        self.skip(count)?;
        Some(bits as u32)
    }

    /// Reads up to 32 bits as a place in a list.
    pub fn index(&mut self, count: u32) -> Option<usize> {
        self.read(count).map(|bits| bits as usize)
    }

    /// Reads one bit.
    #[inline(always)]
    pub fn flag(&mut self) -> Option<bool> {
        self.read(1).map(|bit| bit == 1)
    }
}

/// Returns how many bits a number has without the zeros in front.
pub fn width(number: usize) -> u32 {
    usize::BITS - number.leading_zeros()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of section 2.1.6, read back.
    #[test]
    fn reads() {
        let mut bits = Bits::new(&[0xfc, 0x48, 0xce, 0x06]);
        assert_eq!(bits.read(4), Some(12));
        assert_eq!(bits.read(3), Some(7));
        assert_eq!(bits.read(7), Some(17));
        assert_eq!(bits.read(13), Some(6969));
        assert_eq!(bits.read(6), None);
        assert_eq!(width(7), 3);
    }
}
