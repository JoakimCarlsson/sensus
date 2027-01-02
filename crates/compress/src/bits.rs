//! Reading and writing bits, the lowest first.

use crate::Error;

/// Reads bits from bytes.
#[derive(Clone, Copy)]
pub(crate) struct Reader<'a> {
    /// The input.
    data: &'a [u8],
    /// Offset of the next byte to buffer.
    at: usize,
    /// Buffered bits.
    buffer: u64,
    /// Number of buffered bits.
    count: u32,
}

impl<'a> Reader<'a> {
    /// Starts at the first byte.
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Reader {
            data,
            at: 0,
            buffer: 0,
            count: 0,
        }
    }

    /// Starts at a bit.
    pub(crate) fn at_bit(data: &'a [u8], bit: usize) -> Self {
        let mut reader = Reader::new(data);
        reader.at = (bit / 8).min(data.len());
        reader.refill();
        let skipped = (bit % 8) as u32;
        reader.buffer >>= skipped;
        reader.count = reader.count.saturating_sub(skipped);
        reader
    }

    /// Buffers at least 56 bits if the input has them.
    #[inline(always)]
    pub(crate) fn refill(&mut self) {
        if let Some(bytes) = self.data.get(self.at..self.at + 8) {
            let word = u64::from_le_bytes(bytes.try_into().unwrap_or_default());
            self.buffer |= word << self.count;
            let taken = (63 - self.count) / 8;
            self.at += taken as usize;
            self.count += taken * 8;
        } else {
            self.refill_slowly();
        }
    }

    /// Buffers bytes one by one near the end of the input.
    #[cold]
    fn refill_slowly(&mut self) {
        while self.count <= 56
            && let Some(byte) = self.data.get(self.at)
        {
            self.buffer |= u64::from(*byte) << self.count;
            self.at += 1;
            self.count += 8;
        }
    }

    /// Returns the buffered bits, with zeros after the end of the input.
    #[inline(always)]
    pub(crate) fn peek(&self) -> u64 {
        self.buffer
    }

    /// Drops buffered bits.
    ///
    /// # Errors
    ///
    /// Fails when fewer are buffered.
    #[inline(always)]
    pub(crate) fn consume(&mut self, count: u32) -> Result<(), Error> {
        if count > self.count {
            return Err(Error::Truncated);
        }
        self.buffer >>= count;
        self.count -= count;
        Ok(())
    }

    /// Takes up to 32 bits.
    ///
    /// # Errors
    ///
    /// Fails at the end of the input.
    #[inline]
    pub(crate) fn take(&mut self, count: u32) -> Result<u32, Error> {
        if self.count < count {
            self.refill();
        }
        let value = (self.buffer & ((1 << count) - 1)) as u32;
        self.consume(count)?;
        Ok(value)
    }

    /// Drops bits up to the next whole byte and returns them.
    pub(crate) fn align(&mut self) -> u64 {
        let extra = self.count % 8;
        let dropped = self.buffer & ((1 << extra) - 1);
        self.buffer >>= extra;
        self.count -= extra;
        dropped
    }

    /// Takes whole bytes after [`Reader::align`].
    ///
    /// # Errors
    ///
    /// Fails when the input is shorter.
    pub(crate) fn bytes(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let start = self.position();
        let end = start.checked_add(count).ok_or(Error::Truncated)?;
        let bytes = self.data.get(start..end).ok_or(Error::Truncated)?;
        self.at = end;
        self.buffer = 0;
        self.count = 0;
        Ok(bytes)
    }

    /// Takes whole bytes after [`Reader::align`], or fewer at the end of the
    /// input. Returns also whether there were enough.
    pub(crate) fn most_bytes(&mut self, count: usize) -> (&'a [u8], bool) {
        let rest = self.data.len() - self.position();
        let bytes = self.bytes(count.min(rest)).unwrap_or_default();
        (bytes, count <= rest)
    }

    /// Returns the offset of the first byte that was not touched.
    pub(crate) fn position(&self) -> usize {
        self.at - (self.count / 8) as usize
    }

    /// Returns how many bits were read.
    pub(crate) fn bit_position(&self) -> usize {
        self.at * 8 - self.count as usize
    }

    /// Reports whether no whole byte is left.
    pub(crate) fn is_over(&self) -> bool {
        self.position() >= self.data.len()
    }
}

/// Writes bits to bytes.
#[derive(Default)]
pub(crate) struct Writer {
    /// Complete bytes.
    pub(crate) out: Vec<u8>,
    /// Bits not written yet.
    buffer: u64,
    /// Number of bits not written yet.
    count: u32,
}

impl Writer {
    /// Appends up to 32 bits.
    #[inline(always)]
    pub(crate) fn put(&mut self, value: u32, count: u32) {
        self.buffer |= u64::from(value) << self.count;
        self.count += count;
        if self.count >= 32 {
            self.out
                .extend_from_slice(&(self.buffer as u32).to_le_bytes());
            self.buffer >>= 32;
            self.count -= 32;
        }
    }

    /// Fills up the last byte with zeros.
    pub(crate) fn align(&mut self) {
        let bytes = self.count.div_ceil(8) as usize;
        self.out
            .extend_from_slice(&self.buffer.to_le_bytes()[..bytes]);
        self.buffer = 0;
        self.count = 0;
    }
}
