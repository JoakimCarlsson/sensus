//! The range coder, sections 4.1 and 5.1 of RFC 6716.

/// Reads or writes the symbols of a frame. What reads ignores the symbol it is
/// given and returns the one that is there; what writes returns the one it was
/// given. So the same steps can take a frame apart and put it together.
pub trait Code {
    /// Whether symbols are written.
    const WRITES: bool;

    /// Returns the place of the next symbol among `total`, and the size of one
    /// of them. What writes returns `within`, a place that belongs to the symbol.
    fn place(&self, total: u32, within: u32) -> (u32, u32);

    /// Codes the symbol from `low` to `high` of `total`, where `step` is what
    /// [`Code::place`] gave.
    fn take(&mut self, low: u32, high: u32, total: u32, step: u32);

    /// Codes a flag that is set once in `1 << shift` times.
    fn flag(&mut self, shift: u32, set: bool) -> bool;

    /// Codes a symbol with a table that tells how much of `1 << shift` lies above
    /// each one, down to zero.
    fn symbol(&mut self, above: &[u8], shift: u32, symbol: usize) -> usize;

    /// Codes up to 25 plain bits.
    fn bits(&mut self, count: u32, bits: u32) -> u32;

    /// Returns the bits used so far with those the range still holds, and the
    /// size of the range.
    fn spent(&self) -> (i32, u32);

    /// Returns the bits of the frame.
    fn total(&self) -> i32;

    /// Codes a number below `total`, which is at least two, where all are as
    /// likely.
    fn uniform(&mut self, total: u32, value: u32) -> u32 {
        let most = total - 1;
        let extra = (32 - most.leading_zeros()).saturating_sub(8);
        let total = (most >> extra) + 1;
        let (place, step) = self.place(total, value >> extra);
        self.take(place, place + 1, total, step);
        (place << extra | self.bits(extra, value & ((1 << extra) - 1))).min(most)
    }

    /// Returns how many bits were used, rounded up.
    #[inline]
    fn used(&self) -> i32 {
        let (used, size) = self.spent();
        used - (32 - size.leading_zeros() as i32)
    }

    /// Returns how many eighths of bits were used, rounded up.
    #[inline]
    fn used_eighths(&self) -> i32 {
        let (used, size) = self.spent();
        let mut whole = 32 - size.leading_zeros();
        let mut part = size >> (whole - 16);
        for _ in 0..3 {
            part = (part * part) >> 15;
            let more = part >> 16;
            whole = whole * 2 + more;
            part >>= more;
        }
        used * 8 - whole as i32
    }
}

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

impl Code for Range<'_> {
    const WRITES: bool = false;

    #[inline]
    fn place(&self, total: u32, _: u32) -> (u32, u32) {
        let step = self.size / total;
        (total - (self.value / step + 1).min(total), step)
    }

    #[inline]
    fn take(&mut self, low: u32, high: u32, total: u32, step: u32) {
        let above = step * (total - high);
        self.value = self.value.wrapping_sub(above);
        self.size = if low > 0 {
            step * (high - low)
        } else {
            self.size - above
        };
        self.refill();
    }

    #[inline]
    fn flag(&mut self, shift: u32, _: bool) -> bool {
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

    #[inline]
    fn symbol(&mut self, above: &[u8], shift: u32, _: usize) -> usize {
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

    #[inline]
    fn bits(&mut self, count: u32, _: u32) -> u32 {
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

    #[inline]
    fn spent(&self) -> (i32, u32) {
        (self.used, self.size)
    }

    #[inline]
    fn total(&self) -> i32 {
        self.data.len() as i32 * 8
    }
}

/// Writes symbols to the start of a frame and plain bits to its end.
#[derive(Clone, Debug)]
pub struct Writer {
    /// The bytes from the start.
    front: Vec<u8>,
    /// The bytes from the end, the last one first.
    back: Vec<u8>,
    /// The low end of the range.
    low: u32,
    /// The size of the range.
    size: u32,
    /// Plain bits that do not fill a byte yet, the first one lowest.
    plain: u64,
    /// How many plain bits there are of them.
    plain_left: u32,
    /// The bits used so far, with those the range still holds.
    used: i32,
    /// How many bytes the frame is going to have.
    bytes: usize,
}

impl Writer {
    /// Starts a frame of a number of bytes.
    pub fn new(bytes: usize) -> Self {
        Writer {
            front: Vec::with_capacity(bytes),
            back: Vec::new(),
            low: 0,
            size: 1 << 31,
            plain: 0,
            plain_left: 0,
            used: 33,
            bytes,
        }
    }

    /// Changes how many bytes the frame is going to have.
    pub fn resize(&mut self, bytes: usize) {
        self.bytes = bytes;
    }

    /// Returns the size of the range.
    pub fn state(&self) -> u32 {
        self.size
    }

    /// Writes the highest 8 bits of the low end, and what goes beyond them to the
    /// bytes before.
    #[inline]
    fn carry(&mut self, bits: u32) {
        if bits > 255 {
            for byte in self.front.iter_mut().rev() {
                *byte = byte.wrapping_add(1);
                if *byte != 0 {
                    break;
                }
            }
        }
        self.front.push(bits as u8);
    }

    /// Writes bytes until the range is large enough for the next symbol.
    #[inline]
    fn refill(&mut self) {
        while self.size <= 1 << 23 {
            self.carry(self.low >> 23);
            self.low = (self.low << 8) & 0x7fff_ffff;
            self.size <<= 8;
            self.used += 8;
        }
    }

    /// Writes as few bytes as tell the range apart from others.
    fn close(&mut self) {
        let mut places = self.size.leading_zeros();
        let mut mask = 0x7fff_ffff_u32 >> places;
        let mut end = self.low.wrapping_add(mask) & !mask;
        if end | mask >= self.low + self.size {
            places += 1;
            mask >>= 1;
            end = self.low.wrapping_add(mask) & !mask;
        }
        let mut left = places as i32;
        while left > 0 {
            self.carry(end >> 23);
            end = (end << 8) & 0x7fff_ffff;
            left -= 8;
        }
    }

    /// Ends the frame and returns its bytes. What does not fit is lost, which
    /// does not happen to those who watch [`Code::used`].
    pub fn finish(mut self) -> Vec<u8> {
        self.close();
        let mut whole = self.front;
        whole.resize(self.bytes, 0);
        while self.plain_left >= 8 {
            self.back.push(self.plain as u8);
            self.plain >>= 8;
            self.plain_left -= 8;
        }
        if self.plain_left > 0 {
            self.back.push(self.plain as u8);
        }
        for (byte, back) in whole.iter_mut().rev().zip(&self.back) {
            *byte |= back;
        }
        whole
    }
}

impl Code for Writer {
    const WRITES: bool = true;

    #[inline]
    fn place(&self, total: u32, within: u32) -> (u32, u32) {
        (within, self.size / total)
    }

    #[inline]
    fn take(&mut self, low: u32, high: u32, total: u32, step: u32) {
        if low > 0 {
            self.low += self.size - step * (total - low);
            self.size = step * (high - low);
        } else {
            self.size -= step * (total - high);
        }
        self.refill();
    }

    #[inline]
    fn flag(&mut self, shift: u32, set: bool) -> bool {
        let part = self.size >> shift;
        if set {
            self.low += self.size - part;
            self.size = part;
        } else {
            self.size -= part;
        }
        self.refill();
        set
    }

    #[inline]
    fn symbol(&mut self, above: &[u8], shift: u32, symbol: usize) -> usize {
        let step = self.size >> shift;
        let bottom = step * u32::from(above[symbol]);
        if symbol > 0 {
            let top = step * u32::from(above[symbol - 1]);
            self.low += self.size - top;
            self.size = top - bottom;
        } else {
            self.size -= bottom;
        }
        self.refill();
        symbol
    }

    #[inline]
    fn bits(&mut self, count: u32, bits: u32) -> u32 {
        self.plain |= u64::from(bits) << self.plain_left;
        self.plain_left += count;
        while self.plain_left >= 32 {
            self.back.extend((self.plain as u32).to_le_bytes());
            self.plain >>= 32;
            self.plain_left -= 32;
        }
        self.used += count as i32;
        bits
    }

    #[inline]
    fn spent(&self) -> (i32, u32) {
        (self.used, self.size)
    }

    #[inline]
    fn total(&self) -> i32 {
        self.bytes as i32 * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was written is read again, with the same count of bits all the way.
    #[test]
    fn reads_what_was_written() {
        let mut seed = 1u32;
        let mut next = |most: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % most
        };
        for _ in 0..200 {
            let mut writer = Writer::new(600);
            let steps: Vec<(u32, u32)> = (0..400).map(|_| (next(4), next(1 << 20))).collect();
            let mut used = Vec::new();
            for &(kind, value) in &steps {
                code(&mut writer, kind, value);
                used.push(writer.used_eighths());
            }
            let state = writer.state();
            let bytes = writer.finish();
            let mut range = Range::new(&bytes);
            for (&(kind, value), used) in steps.iter().zip(used) {
                assert_eq!(code(&mut range, kind, 0), expected(kind, value));
                assert_eq!(range.used_eighths(), used);
            }
            assert_eq!(range.state(), state);
        }
    }

    /// Codes one of four kinds of symbols.
    fn code(range: &mut impl Code, kind: u32, value: u32) -> u32 {
        let own = expected(kind, value);
        match kind {
            0 => u32::from(range.flag(3, own == 1)),
            1 => range.symbol(&[200, 90, 1, 0], 8, own as usize) as u32,
            2 => range.bits(5, own),
            _ => range.uniform(5000, own),
        }
    }

    /// Returns the symbol of a kind that stands for a number.
    fn expected(kind: u32, value: u32) -> u32 {
        value % [2, 4, 32, 5000][kind as usize]
    }
}
