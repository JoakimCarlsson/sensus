//! The range decoder, section 4.1 of RFC 6716.

/// Reads symbols from the start of a frame and plain bits from its end.
pub struct Range<'a> {
    /// The frame.
    data: &'a [u8],
    /// How many bytes were read from the start.
    front: usize,
    /// How many bytes were read from the end.
    back: usize,
    /// The distance of the coded value from the top of the range.
    value: u32,
    /// The size of the range.
    size: u32,
    /// The last byte read, of which one bit is still to be used.
    last: u32,
    /// Plain bits that were read but not used, the next one lowest.
    plain: u64,
    /// How many plain bits were read but not used.
    plain_left: u32,
    /// The bits used so far, with those the range still holds.
    used: i32,
}

impl<'a> Range<'a> {
    /// Starts to decode a frame.
    pub fn new(data: &'a [u8]) -> Self {
        let last = u32::from(data.first().copied().unwrap_or(0));
        let mut range = Range {
            data,
            front: 1,
            back: 0,
            value: 127 - (last >> 1),
            size: 128,
            last,
            plain: 0,
            plain_left: 0,
            used: 9,
        };
        range.refill();
        range
    }

    /// Reads bytes until the range is large enough for the next symbol.
    #[inline]
    fn refill(&mut self) {
        while self.size <= 1 << 23 {
            self.used += 8;
            self.size <<= 8;
            let byte = u32::from(self.data.get(self.front).copied().unwrap_or(0));
            self.front += 1;
            let symbol = ((self.last << 8 | byte) >> 1) & 255;
            self.last = byte;
            self.value = ((self.value << 8) + (255 - symbol)) & 0x7fff_ffff;
        }
    }

    /// Returns the place of the next symbol among `total`, and the size of one
    /// of them.
    #[inline]
    pub fn place(&self, total: u32) -> (u32, u32) {
        let step = self.size / total;
        (total - (self.value / step + 1).min(total), step)
    }

    /// Takes the symbol from `low` to `high` of `total`, where `step` is what
    /// [`Range::place`] gave.
    #[inline]
    pub fn take(&mut self, low: u32, high: u32, total: u32, step: u32) {
        let above = step * (total - high);
        self.value = self.value.wrapping_sub(above);
        self.size = if low > 0 {
            step * (high - low)
        } else {
            self.size - above
        };
        self.refill();
    }

    /// Reads a flag that is set once in `1 << shift` times.
    #[inline]
    pub fn flag(&mut self, shift: u32) -> bool {
        let part = self.size >> shift;
        let set = self.value < part;
        if set {
            self.size = part;
        } else {
            self.value -= part;
            self.size -= part;
        }
        self.refill();
        set
    }

    /// Reads a symbol with a table that tells how much of `1 << shift` lies
    /// above each one, down to zero.
    #[inline]
    pub fn symbol(&mut self, above: &[u8], shift: u32) -> usize {
        let step = self.size >> shift;
        let mut top = self.size;
        for (symbol, &left) in above.iter().enumerate() {
            let bottom = step * u32::from(left);
            if self.value >= bottom {
                self.value -= bottom;
                self.size = top - bottom;
                self.refill();
                return symbol;
            }
            top = bottom;
        }
        above.len() - 1
    }

    /// Reads up to 25 plain bits.
    #[inline]
    pub fn bits(&mut self, count: u32) -> u32 {
        while self.plain_left < count {
            self.back += 1;
            let byte = self
                .data
                .len()
                .checked_sub(self.back)
                .map_or(0, |at| self.data[at]);
            self.plain |= u64::from(byte) << self.plain_left;
            self.plain_left += 8;
        }
        let bits = (self.plain & ((1 << count) - 1)) as u32;
        self.plain >>= count;
        self.plain_left -= count;
        self.used += count as i32;
        bits
    }

    /// Reads a number below `total`, which is at least two, where all are as
    /// likely.
    pub fn uniform(&mut self, total: u32) -> u32 {
        let most = total - 1;
        let extra = (32 - most.leading_zeros()).saturating_sub(8);
        let total = (most >> extra) + 1;
        let (place, step) = self.place(total);
        self.take(place, place + 1, total, step);
        (place << extra | self.bits(extra)).min(most)
    }

    /// Returns how many bits were used, rounded up.
    #[inline]
    pub fn used(&self) -> i32 {
        self.used - (32 - self.size.leading_zeros() as i32)
    }

    /// Returns how many eighths of bits were used, rounded up.
    #[inline]
    pub fn used_eighths(&self) -> i32 {
        let mut whole = 32 - self.size.leading_zeros();
        let mut part = self.size >> (whole - 16);
        for _ in 0..3 {
            part = (part * part) >> 15;
            let more = part >> 16;
            whole = whole * 2 + more;
            part >>= more;
        }
        self.used * 8 - whole as i32
    }

    /// Returns the bits of the frame.
    #[inline]
    pub fn total(&self) -> i32 {
        self.data.len() as i32 * 8
    }

    /// Acts as if all bits were used.
    pub fn exhaust(&mut self) {
        self.used += self.total() - self.used();
    }

    /// Takes bytes off the end and returns them.
    pub fn split_end(&mut self, bytes: usize) -> &'a [u8] {
        let (rest, end) = self.data.split_at(self.data.len() - bytes);
        self.data = rest;
        end
    }

    /// Returns the size of the range, by which streams made for tests check
    /// their decoder.
    pub fn state(&self) -> u32 {
        self.size
    }
}
