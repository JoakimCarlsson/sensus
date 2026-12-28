//! Writes arithmetic codes.

use super::cabac::{Block, NEXT, PARTS, States};
use super::tables::{WIDE_IN_FRAMES, WIDE_LAST};

/// Writes arithmetic codes, as the encoding process of the standard does.
pub(super) struct CabacWriter {
    /// The whole bytes.
    data: Vec<u8>,
    /// The low end of the range, with the bits that wait above its ten.
    low: u64,
    /// How many bits wait; the first one is never written.
    pending: i32,
    /// How wide the range is.
    range: u32,
    /// The states of the contexts.
    states: States,
}

impl CabacWriter {
    /// Starts behind some bytes with the states of a slice.
    pub fn new(data: Vec<u8>, states: States) -> CabacWriter {
        CabacWriter {
            data,
            low: 0,
            pending: -1,
            range: 510,
            states,
        }
    }

    /// Takes the whole bytes that wait, and adds a carry to those before.
    #[inline(always)]
    fn flush(&mut self) {
        while self.pending >= 8 {
            self.pending -= 8;
            let shift = 10 + self.pending;
            let byte = self.low >> shift;
            self.low &= (1 << shift) - 1;
            if byte > 0xff {
                for before in self.data.iter_mut().rev() {
                    *before = before.wrapping_add(1);
                    if *before != 0 {
                        break;
                    }
                }
            }
            self.data.push(byte as u8);
        }
    }

    /// Makes the range at least 256 wide again.
    #[inline(always)]
    fn renormalize(&mut self) {
        let shift = self.range.leading_zeros() - 23;
        self.range <<= shift;
        self.low <<= shift;
        self.pending += shift as i32;
        self.flush();
    }

    /// Writes a bit that a context tells the probability of.
    #[inline(always)]
    pub fn bit(&mut self, context: usize, value: bool) {
        let state = &mut self.states[context & 1023];
        let known = usize::from(*state & 127);
        let part = u32::from(PARTS[known][(self.range >> 6 & 3) as usize]);
        let is_rare = value != (known & 1 != 0);
        *state = NEXT[known | usize::from(is_rare) << 7];
        self.range -= part;
        if is_rare {
            self.low += u64::from(self.range);
            self.range = part;
        }
        self.renormalize();
    }

    /// Writes a bit that is as likely 0 as 1.
    #[inline(always)]
    pub fn even(&mut self, value: bool) {
        self.low <<= 1;
        if value {
            self.low += u64::from(self.range);
        }
        self.pending += 1;
        self.flush();
    }

    /// Writes the low `length` bits of a number as even ones.
    fn evens(&mut self, value: u32, length: u32) {
        for at in (0..length).rev() {
            self.even(value >> at & 1 != 0);
        }
    }

    /// Writes the bit that tells whether something ends, which it does not.
    pub fn go_on(&mut self) {
        self.range -= 2;
        self.renormalize();
    }

    /// Writes the bit that tells that the slice ends, and returns the bytes with
    /// the bit that stops them.
    pub fn finish(mut self) -> Vec<u8> {
        self.range -= 2;
        self.low += u64::from(self.range);
        self.range = 2;
        self.renormalize();
        self.low |= 0x80;
        self.low <<= 3;
        self.pending += 3;
        self.flush();
        if self.pending > 0 {
            let byte = self.low >> (10 + self.pending - 8);
            if byte > 0xff {
                for before in self.data.iter_mut().rev() {
                    *before = before.wrapping_add(1);
                    if *before != 0 {
                        break;
                    }
                }
            }
            self.data.push(byte as u8);
        }
        self.data
    }

    /// Writes a number whose length is written with ones before it, from
    /// `length` bits on.
    pub fn long_rest(&mut self, mut number: u32, mut length: u32) {
        while number >= 1 << length {
            self.even(true);
            number -= 1 << length;
            length += 1;
        }
        self.even(false);
        self.evens(number, length);
    }

    /// Writes the levels of a block in the order they are scanned, of which
    /// there are as many as a block of its kind has. `around` tells whether the
    /// blocks beside it have levels; without it the block must have some.
    pub fn block(&mut self, kind: Block, levels: &[i16], around: Option<[bool; 2]>) {
        let last = levels.iter().rposition(|&level| level != 0);
        if let Some([left, above]) = around {
            let context = usize::from(left) + 2 * usize::from(above);
            self.bit(kind.coded() + context, last.is_some());
        }
        let Some(last) = last else {
            return;
        };
        let most = levels.len();
        let [present, ends, sizes] = kind.firsts();
        for (at, &level) in levels.iter().enumerate().take(most - 1) {
            let (one, two) = match most {
                64 => (usize::from(WIDE_IN_FRAMES[at]), usize::from(WIDE_LAST[at])),
                _ => (at, at),
            };
            self.bit(present + one, level != 0);
            if level != 0 {
                self.bit(ends + two, at == last);
                if at == last {
                    break;
                }
            }
        }
        let most_large = if matches!(kind, Block::ColorAverages) {
            3
        } else {
            4
        };
        let (mut ones, mut large) = (0, 0);
        for &level in levels[..=last].iter().rev().filter(|&&level| level != 0) {
            let first = if large > 0 { 0 } else { (ones + 1).min(4) };
            let size = u32::from(level.unsigned_abs());
            self.bit(sizes + first, size > 1);
            if size > 1 {
                let context = sizes + 5 + large.min(most_large);
                for _ in 2..size.min(15) {
                    self.bit(context, true);
                }
                if size < 15 {
                    self.bit(context, false);
                } else {
                    self.long_rest(size - 15, 0);
                }
                large += 1;
            } else {
                ones += 1;
            }
            self.even(level < 0);
        }
    }
}
