//! Collects the coefficients of a frame of VP8, so that their chances can be
//! chosen before they are written.

use super::blocks::{BANDS, LARGE};
use super::header::Chances;
use super::tables::UPDATES;
use super::writer::{BIT, Writer, chance_of, price};

/// The chances of tokens, by kind of block, place and what came before.
type Table = [[[[u8; 11]; 3]; 8]; 4];

/// How many chances there are.
const COUNT: usize = 4 * 8 * 3 * 11;

/// The bits of coefficients.
pub(super) struct Tokens {
    /// The bits, in the lowest place, with the number of their chance above.
    /// Numbers from [`COUNT`] on stand for chances that never change.
    bits: Vec<u16>,
    /// How often each was 0 and 1.
    counts: Box<[[u32; 2]; COUNT]>,
}

impl Tokens {
    /// Makes an empty collection in some room.
    pub fn new(mut room: Vec<u16>) -> Tokens {
        room.clear();
        Tokens {
            bits: room,
            counts: Box::new([[0; 2]; COUNT]),
        }
    }

    /// Returns the room for another frame.
    pub fn into_room(self) -> Vec<u16> {
        self.bits
    }

    /// Adds a bit with a chance that may change.
    #[inline(always)]
    fn put(&mut self, bit: bool, chance: usize) {
        self.bits.push((chance as u16) << 1 | u16::from(bit));
        self.counts[chance][usize::from(bit)] += 1;
    }

    /// Adds a bit with a chance that stays.
    #[inline(always)]
    fn fixed(&mut self, bit: bool, chance: u8) {
        self.put_fixed(bit, usize::from(chance));
    }

    /// Adds a bit with the number of a chance that stays.
    #[inline(always)]
    fn put_fixed(&mut self, bit: bool, chance: usize) {
        self.bits
            .push(((COUNT + chance) as u16) << 1 | u16::from(bit));
    }

    /// Adds a coefficient that is larger than one.
    fn large(&mut self, value: i32, own: usize) {
        self.put(value > 4, own + 3);
        if value <= 4 {
            self.put(value > 2, own + 4);
            if value > 2 {
                self.put(value > 3, own + 5);
            }
            return;
        }
        let kind = LARGE.iter().rposition(|(least, _)| *least <= value);
        let kind = kind.unwrap_or_default();
        self.put(kind > 1, own + 6);
        match kind {
            0 | 1 => self.put(kind == 1, own + 7),
            2 | 3 => {
                self.put(false, own + 8);
                self.put(kind == 3, own + 9);
            }
            _ => {
                self.put(true, own + 8);
                self.put(kind == 5, own + 10);
            }
        }
        let (least, chances) = LARGE[kind];
        for (at, chance) in chances.iter().rev().enumerate().rev() {
            self.fixed((value - least) >> at & 1 == 1, *chance);
        }
    }

    /// Adds the coefficients of a small block from one on, in the order they are
    /// written, of which `end` ones count. Returns whether there are any.
    #[inline]
    pub fn block(
        &mut self,
        kind: usize,
        before: u8,
        first: usize,
        (own, end): &([i16; 16], usize),
    ) -> bool {
        let place =
            |at: usize, before: usize| ((kind * 8 + usize::from(BANDS[at])) * 3 + before) * 11;
        let mut chance = place(first, before.into());
        self.put(*end > first, chance);
        if *end <= first {
            return false;
        }
        for (at, &value) in own.iter().enumerate().take(*end).skip(first) {
            self.put(value != 0, chance + 1);
            if value == 0 {
                chance = place(at + 1, 0);
                continue;
            }
            let size = i32::from(value).abs();
            self.put(size > 1, chance + 2);
            if size > 1 {
                self.large(size, chance);
            }
            self.fixed(value < 0, 128);
            if at + 1 < 16 {
                chance = place(at + 1, if size > 1 { 2 } else { 1 });
                self.put(at + 1 < *end, chance);
            }
        }
        true
    }

    /// Chooses new chances where that saves bits and puts which they are.
    pub fn improve(&self, chances: &mut Chances, bits: &mut Writer) {
        let old = flat(&mut chances.tokens);
        let updates = UPDATES.as_flattened().as_flattened().as_flattened();
        for ((old, update), counts) in old.iter_mut().zip(updates).zip(self.counts.iter()) {
            let new = chance_of(*counts);
            let cost = |chance: u8| {
                let [zeros, ones] = counts.map(u64::from);
                zeros * u64::from(price(false, chance)) + ones * u64::from(price(true, chance))
            };
            let more = 8 * BIT + price(true, *update) - price(false, *update);
            let is_better = new != *old && cost(new) + u64::from(more) < cost(*old);
            bits.put(is_better, *update);
            if is_better {
                bits.number(new.into(), 8);
                *old = new;
            }
        }
    }

    /// Writes all bits.
    pub fn write(&self, chances: &mut Chances, bits: &mut Writer) {
        let mut all = [0; COUNT + 256];
        all[..COUNT].copy_from_slice(flat(&mut chances.tokens));
        for (at, own) in all[COUNT..].iter_mut().enumerate() {
            *own = at as u8;
        }
        for own in &self.bits {
            bits.put(own & 1 == 1, all[usize::from(own >> 1)]);
        }
    }
}

/// Returns all chances one after the other.
fn flat(own: &mut Table) -> &mut [u8] {
    own.as_flattened_mut().as_flattened_mut().as_flattened_mut()
}
