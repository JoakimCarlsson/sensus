//! Writes bits that have chances, as VP8 and VP9 read them.

use std::sync::LazyLock;

/// How many parts of a bit prices are told in.
pub(crate) const BIT: u32 = 256;

/// What a bit costs by the chance out of 256 that it is what it is.
static PRICES: LazyLock<[u16; 257]> = LazyLock::new(|| {
    std::array::from_fn(|chance| {
        let share = chance.max(1) as f64 / 256.0;
        (-share.log2() * f64::from(BIT)).round() as u16
    })
});

/// Returns what a bit costs that is 0 with a chance out of 256.
#[inline]
pub(crate) fn price(bit: bool, chance: u8) -> u32 {
    let chance = usize::from(chance);
    PRICES[if bit { 256 - chance } else { chance }].into()
}

/// Returns the chance out of 256 that something is 0, by how often it was 0 and
/// how often 1.
pub(crate) fn chance_of([zeros, ones]: [u32; 2]) -> u8 {
    let all = u64::from(zeros) + u64::from(ones);
    if all == 0 {
        return 128;
    }
    ((u64::from(zeros) * 256 + all / 2) / all).clamp(1, 255) as u8
}

/// Gives each step on the way to a value through a tree to a function: the
/// number of the node and the bit. Trees are as [`super::bits::Bits::tree`]
/// reads them.
#[inline]
pub(crate) fn walk(tree: &[i8], value: u8, each: &mut impl FnMut(usize, bool)) {
    /// Finds the way from a node on, as bits after a leading one.
    fn find(tree: &[i8], at: usize, value: i8, way: u32) -> Option<u32> {
        (0..2).find_map(|bit| {
            let next = tree[at + bit as usize];
            let way = way << 1 | bit;
            if next > 0 {
                find(tree, next as usize, value, way)
            } else {
                (-next == value).then_some(way)
            }
        })
    }
    let Some(way) = find(tree, 0, value as i8, 1) else {
        return;
    };
    let mut at = 0;
    for step in (0..31 - way.leading_zeros()).rev() {
        let bit = way >> step & 1;
        each(at / 2, bit == 1);
        at = tree[at + bit as usize].max(0) as usize;
    }
}

/// Returns what a way through a tree costs.
pub(crate) fn tree_price(tree: &[i8], chances: &[u8], value: u8) -> u32 {
    let mut sum = 0;
    walk(tree, value, &mut |node, bit| {
        sum += price(bit, chances[node])
    });
    sum
}

/// Writes bits that have chances.
#[derive(Clone, Debug)]
pub(crate) struct Writer {
    /// What is written.
    out: Vec<u8>,
    /// How wide the range is.
    range: u32,
    /// Where the range starts.
    bottom: u32,
    /// How many bits there are beyond a whole byte, less than zero until then.
    count: i32,
}

impl Writer {
    /// Makes an empty one that adds to some bytes.
    pub fn new(out: Vec<u8>) -> Writer {
        Writer {
            out,
            range: 255,
            bottom: 0,
            count: -24,
        }
    }

    /// Adds one to the number that the written bytes are.
    #[cold]
    fn carry(&mut self) {
        for byte in self.out.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    /// Puts a bit that is 0 with a chance out of 256.
    #[inline]
    pub fn put(&mut self, bit: bool, chance: u8) {
        let split = 1 + (((self.range - 1) * u32::from(chance)) >> 8);
        if bit {
            self.bottom += split;
            self.range -= split;
        } else {
            self.range = split;
        }
        let mut shift = self.range.leading_zeros() as i32 - 24;
        self.range <<= shift;
        self.count += shift;
        if self.count >= 0 {
            let before = shift - self.count;
            if (u64::from(self.bottom) << before) >> 32 != 0 {
                self.carry();
            }
            self.out.push((self.bottom >> (24 - before)) as u8);
            self.bottom = ((u64::from(self.bottom) << before) & 0xff_ffff) as u32;
            shift = self.count;
            self.count -= 8;
        }
        self.bottom <<= shift;
    }

    /// Puts a bit that is as likely 0 as 1.
    #[inline]
    pub fn flag(&mut self, bit: bool) {
        self.put(bit, 128);
    }

    /// Puts a number whose bits are as likely 0 as 1.
    pub fn number(&mut self, value: u32, count: u32) {
        for at in (0..count).rev() {
            self.flag(value >> at & 1 == 1);
        }
    }

    /// Puts what is held back and returns all bytes.
    pub fn finish(mut self) -> Vec<u8> {
        self.number(0, 32);
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vp8::bits::Bits;

    /// What is written is read again.
    #[test]
    fn again() {
        let mut state = 7u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 16
        };
        let all: Vec<(bool, u8)> = (0..20_000)
            .map(|_| {
                let chance = (next() % 255 + 1) as u8;
                (next() % 256 >= u32::from(chance), chance)
            })
            .collect();
        let mut writer = Writer::new(Vec::new());
        all.iter()
            .for_each(|(bit, chance)| writer.put(*bit, *chance));
        let bytes = writer.finish();
        let mut bits = Bits::new(&bytes);
        assert!(all.iter().all(|(bit, chance)| bits.bit(*chance) == *bit));
    }
}
