//! Reads bits and checks sums.

use crate::Broken;
use std::sync::LazyLock;

/// Why a frame cannot be read to its end.
const CUT_OFF: Broken = Broken("FLAC frame is cut off");

/// Reads bits, the highest of each byte first.
pub struct Bits<'a> {
    /// The bytes.
    data: &'a [u8],
    /// The first byte that is not in `window`.
    at: usize,
    /// Bits that were loaded but not used, the next one highest.
    window: u64,
    /// How many bits of `window` are loaded.
    loaded: u32,
}

impl<'a> Bits<'a> {
    /// Starts at the first bit.
    pub fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            at: 0,
            window: 0,
            loaded: 0,
        }
    }

    /// Loads bits until there are more than 56, if there are as many.
    #[inline(always)]
    fn load(&mut self) {
        if let Some(bytes) = self.data[self.at..].first_chunk() {
            self.window |= u64::from_be_bytes(*bytes) >> self.loaded;
            let more = (63 - self.loaded) / 8;
            self.at += more as usize;
            self.loaded += more * 8;
        } else {
            while self.loaded <= 56 && self.at < self.data.len() {
                self.window |= u64::from(self.data[self.at]) << (56 - self.loaded);
                self.at += 1;
                self.loaded += 8;
            }
        }
    }

    /// Drops bits that are loaded.
    #[inline(always)]
    fn skip(&mut self, count: u32) {
        self.window <<= count;
        self.loaded -= count;
    }

    /// Reads up to 32 bits.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    #[inline(always)]
    pub fn read(&mut self, count: u32) -> Result<u32, Broken> {
        if self.loaded < count {
            self.load();
            if self.loaded < count {
                return Err(CUT_OFF);
            }
        }
        let bits = (self.window >> 32 >> (32 - count)) as u32;
        self.skip(count);
        Ok(bits)
    }

    /// Reads a number of up to 33 bits with a sign.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    #[inline(always)]
    pub fn signed(&mut self, count: u32) -> Result<i64, Broken> {
        if self.loaded < count {
            self.load();
            if self.loaded < count {
                return Err(CUT_OFF);
            }
        }
        if count == 0 {
            return Ok(0);
        }
        let number = self.window.cast_signed() >> (64 - count);
        self.skip(count);
        Ok(number)
    }

    /// Counts zeros up to the next one, which is dropped.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    #[inline(always)]
    pub fn zeros(&mut self) -> Result<u32, Broken> {
        let mut count = 0;
        loop {
            let zeros = self.window.leading_zeros();
            if zeros < self.loaded {
                self.skip(zeros + 1);
                return Ok(count + zeros);
            }
            count += self.loaded;
            self.window = 0;
            self.loaded = 0;
            self.load();
            if self.loaded == 0 {
                return Err(CUT_OFF);
            }
        }
    }

    /// Reads numbers with a Rice code whose low part has `low` bits, which is
    /// less than 32.
    ///
    /// # Errors
    ///
    /// Fails at the end of the data.
    pub fn rice(&mut self, low: u32, mut put: impl FnMut(i32), count: usize) -> Result<(), Broken> {
        for _ in 0..count {
            if self.loaded < 48 {
                self.load();
            }
            let zeros = self.window.leading_zeros();
            let length = zeros + 1 + low;
            let folded = if length <= self.loaded && length < 64 {
                let rest = self.window << zeros << 1;
                self.window = rest << low;
                self.loaded -= length;
                zeros << low | (rest >> 32 >> (32 - low)) as u32
            } else {
                let high = self.zeros()?;
                high.wrapping_shl(low) | self.read(low)?
            };
            put((folded >> 1).cast_signed() ^ -(folded & 1).cast_signed());
        }
        Ok(())
    }

    /// Returns how many bytes were used, the last one maybe in part.
    pub fn position(&self) -> usize {
        self.at - self.loaded as usize / 8
    }
}

/// Returns the CRC-8 of the bytes.
pub fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ byte, |sum, _| {
            sum << 1 ^ if sum & 0x80 == 0 { 0 } else { 7 }
        })
    })
}

/// What a byte does to a CRC-16, with up to seven bytes after it.
static CRC16: LazyLock<[[u16; 256]; 8]> = LazyLock::new(|| {
    let mut tables = [[0; 256]; 8];
    for (byte, sum) in tables[0].iter_mut().enumerate() {
        *sum = (0..8).fold((byte as u16) << 8, |sum, _| {
            sum << 1 ^ if sum & 0x8000 == 0 { 0 } else { 0x8005 }
        });
    }
    for n in 1..8 {
        for byte in 0..256 {
            let last: u16 = tables[n - 1][byte];
            tables[n][byte] = last << 8 ^ tables[0][usize::from(last >> 8)];
        }
    }
    tables
});

/// Goes on with a CRC-16.
pub fn crc16(sum: u16, data: &[u8]) -> u16 {
    let tables = &*CRC16;
    let (chunks, rest) = data.as_chunks::<8>();
    let sum = chunks.iter().fold(sum, |sum, chunk| {
        let [high, low] = sum.to_be_bytes();
        let look = |n: usize, byte: u8| tables[7 - n][usize::from(byte)];
        look(0, chunk[0] ^ high)
            ^ look(1, chunk[1] ^ low)
            ^ look(2, chunk[2])
            ^ look(3, chunk[3])
            ^ look(4, chunk[4])
            ^ look(5, chunk[5])
            ^ look(6, chunk[6])
            ^ look(7, chunk[7])
    });
    rest.iter().fold(sum, |sum, byte| {
        sum << 8 ^ tables[0][usize::from(byte ^ (sum >> 8) as u8)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sums of the digits are those of the catalogs of sums.
    #[test]
    fn sums() {
        assert_eq!(crc8(b"123456789"), 0xf4);
        assert_eq!(crc16(0, b"123456789"), 0xfee8);
        assert_eq!(crc16(crc16(0, b"1"), b"23456789"), 0xfee8);
    }

    /// Bits come out as they went in, up to the end.
    #[test]
    fn reads() {
        let mut bits = Bits::new(&[0b1010_0000, 0b0000_0101, 0xff, 0x80]);
        assert_eq!(bits.read(3), Ok(5));
        assert_eq!(bits.zeros(), Ok(10));
        assert_eq!(bits.signed(2), Ok(1));
        assert_eq!(bits.read(9), Ok(0x1ff));
        assert_eq!(bits.position(), 4);
        assert!(bits.zeros().is_err());
    }
}
