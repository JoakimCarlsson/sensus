//! Arithmetic codes.

use super::tables::{
    AFTER_LESS_PROBABLE, CONTEXTS, LESS_PROBABLE, WIDE_IN_FIELDS, WIDE_IN_FRAMES, WIDE_LAST,
};

/// The states of all contexts: twice the probability's number, plus the more
/// probable bit.
pub type States = [u8; 1024];

/// Returns the states a slice starts with. `table` is 0 for I slices.
pub fn first_states(table: usize, quantizer: i32) -> States {
    let quantizer = quantizer.clamp(0, 51);
    std::array::from_fn(|at| {
        let (slope, offset) = CONTEXTS[table][at];
        let state = (((i32::from(slope) * quantizer) >> 4) + i32::from(offset)).clamp(1, 126);
        match state <= 63 {
            true => (63 - state) as u8 * 2,
            false => (state - 64) as u8 * 2 + 1,
        }
    })
}

/// The part of the range of the less probable bit, by twice the state's number
/// and quarter of the range.
pub(super) static PARTS: [[u8; 4]; 128] = {
    let mut parts = [[2; 4]; 128];
    let mut at = 0;
    while at < 126 {
        parts[at] = LESS_PROBABLE[at / 2];
        at += 1;
    }
    parts
};

/// The states that follow, first on a probable and then on an improbable bit.
pub(super) static NEXT: [u8; 256] = {
    let mut next = [0; 256];
    let mut at = 0;
    while at < 128 {
        let (state, bit) = (at as u8 / 2, at as u8 & 1);
        let after = if state < 62 { state + 1 } else { state };
        next[at] = after * 2 + bit;
        let bit = if state == 0 { 1 - bit } else { bit };
        next[at + 128] = AFTER_LESS_PROBABLE[at / 2] * 2 + bit;
        at += 1;
    }
    next
};

/// Reads arithmetic codes.
#[derive(Clone, Copy)]
pub struct Cabac<'d> {
    /// The bytes.
    data: &'d [u8],
    /// The place of the next byte.
    at: usize,
    /// What was read, less what was already used.
    value: u64,
    /// How many bits were read ahead.
    count: i32,
    /// How wide the range is.
    range: u32,
}

impl<'d> Cabac<'d> {
    /// Starts at some bytes.
    pub fn new(data: &'d [u8]) -> Cabac<'d> {
        let mut own = Cabac {
            data,
            at: 0,
            value: 0,
            count: -9,
            range: 510,
        };
        own.fill();
        own
    }

    /// Whether far more was read than there is.
    pub fn is_over(&self) -> bool {
        self.at > self.data.len() + 8
    }

    /// Reads bytes ahead.
    #[inline(always)]
    fn fill(&mut self) {
        let word = match self.data.get(self.at..self.at + 4) {
            Some(bytes) => u32::from_be_bytes(bytes.try_into().unwrap_or_default()),
            None => self.look_at_end(),
        };
        self.at += 4;
        self.value = self.value << 32 | u64::from(word);
        self.count += 32;
    }

    /// Returns four bytes of which some are behind the end.
    #[cold]
    fn look_at_end(&self) -> u32 {
        (0..4).fold(0, |word, i| {
            word << 8 | u32::from(self.data.get(self.at + i).copied().unwrap_or(0))
        })
    }

    /// Takes a bit that a context tells the probability of.
    #[inline(always)]
    pub fn bit(&mut self, state: &mut u8) -> bool {
        let known = usize::from(*state & 127);
        let part = u32::from(PARTS[known][(self.range >> 6 & 3) as usize]);
        let range = self.range - part;
        let limit = u64::from(range) << self.count;
        let is_rare = self.value >= limit;
        let mask = u64::from(is_rare).wrapping_neg();
        self.value -= limit & mask;
        let range = range.wrapping_add(part.wrapping_sub(range) & mask as u32);
        *state = NEXT[known | mask as usize & 128];
        let shift = range.leading_zeros() - 23;
        self.range = range << shift;
        self.count -= shift as i32;
        if self.count < 0 {
            self.fill();
        }
        (known & 1 != 0) ^ is_rare
    }

    /// Takes a bit that is as likely 0 as 1.
    #[inline(always)]
    pub fn even(&mut self) -> bool {
        self.count -= 1;
        if self.count < 0 {
            self.fill();
        }
        let limit = u64::from(self.range) << self.count;
        let bit = self.value >= limit;
        if bit {
            self.value -= limit;
        }
        bit
    }

    /// Takes the bit that tells whether something ends.
    pub fn is_end(&mut self) -> bool {
        self.range -= 2;
        let limit = u64::from(self.range) << self.count;
        if self.value >= limit {
            return true;
        }
        let shift = self.range.leading_zeros() - 23;
        self.range <<= shift;
        self.count -= shift as i32;
        if self.count < 0 {
            self.fill();
        }
        false
    }

    /// Returns the bytes behind a bit that told that something ends.
    pub fn rest(&self) -> &'d [u8] {
        let read = self.at as i64 * 8 - i64::from(self.count);
        let from = ((read + 7) / 8).max(0) as usize;
        self.data.get(from.min(self.data.len())..).unwrap_or(&[])
    }

    /// Goes on at other bytes.
    pub fn restart(&mut self, data: &'d [u8]) {
        *self = Cabac::new(data);
    }

    /// Takes the levels of a block that has some, and returns how many there
    /// are. `put` gets the place in the scan and the level.
    #[inline(always)]
    pub fn levels(
        &mut self,
        states: &mut States,
        kind: Block,
        most: usize,
        is_field: bool,
        mut put: impl FnMut(usize, i32),
    ) -> usize {
        let mut own = *self;
        let starts = &STARTS[kind as usize];
        let (present, last) = match is_field {
            false => (starts.present, starts.last),
            true => (starts.field_present, starts.field_last),
        };
        let mut places = [0u8; 64];
        let mut count = 0;
        let mut at = 0;
        let maps = if is_field {
            &WIDE_IN_FIELDS
        } else {
            &WIDE_IN_FRAMES
        };
        loop {
            if at == most - 1 {
                places[count & 63] = at as u8;
                count += 1;
                break;
            }
            let (one, two) = match most {
                64 => (usize::from(maps[at]), usize::from(WIDE_LAST[at])),
                8 => (at.min(5) / 2, at.min(5) / 2),
                _ => (at, at),
            };
            if own.bit(&mut states[(present + one) & 1023]) {
                places[count & 63] = at as u8;
                count += 1;
                if own.bit(&mut states[(last + two) & 1023]) {
                    break;
                }
            }
            at += 1;
        }
        let sizes = starts.sizes;
        let most_large = if matches!(kind, Block::ColorAverages) {
            3
        } else {
            4
        };
        let (mut ones, mut large) = (0, 0);
        for &place in places[..count].iter().rev() {
            let first = if large > 0 { 0 } else { (ones + 1).min(4) };
            let mut size = 1;
            if own.bit(&mut states[(sizes + first) & 1023]) {
                let context = (sizes + 5 + large.min(most_large)) & 1023;
                size = 2;
                while size < 15 && own.bit(&mut states[context]) {
                    size += 1;
                }
                if size == 15 {
                    size += own.long_rest(0);
                }
                large += 1;
            } else {
                ones += 1;
            }
            let level = if own.even() { -size } else { size };
            put(usize::from(place), level);
        }
        *self = own;
        count
    }

    /// Takes a number whose length is written with ones before it, from
    /// `length` bits on.
    pub fn long_rest(&mut self, mut length: u32) -> i32 {
        let mut number = 0i32;
        while self.even() {
            number = number.wrapping_add(1 << length);
            length += 1;
            if length > 24 {
                return number;
            }
        }
        let rest = (0..length).fold(0, |rest, _| rest << 1 | i32::from(self.even()));
        number.wrapping_add(rest)
    }
}

/// What a block of levels is of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Averages of brightness.
    Averages,
    /// The levels that averages come without.
    Rest,
    /// Four by four levels.
    Small,
    /// Averages of colour.
    ColorAverages,
    /// The levels of colour that averages come without.
    ColorRest,
    /// Eight by eight levels.
    Wide,
    /// [`Block::Averages`] of blue where it is coded like brightness.
    BlueAverages,
    /// [`Block::Rest`] of blue.
    BlueRest,
    /// [`Block::Small`] of blue.
    BlueSmall,
    /// [`Block::Wide`] of blue.
    BlueWide,
    /// [`Block::Averages`] of red where it is coded like brightness.
    RedAverages,
    /// [`Block::Rest`] of red.
    RedRest,
    /// [`Block::Small`] of red.
    RedSmall,
    /// [`Block::Wide`] of red.
    RedWide,
}

/// Where the contexts of a kind of blocks start.
struct Starts {
    /// Those that tell whether there are levels.
    coded: usize,
    /// Those that tell whether a level is there, in frames.
    present: usize,
    /// Those that tell whether a level is the last, in frames.
    last: usize,
    /// Those that tell whether a level is there, in fields.
    field_present: usize,
    /// Those that tell whether a level is the last, in fields.
    field_last: usize,
    /// Those that tell how large a level is.
    sizes: usize,
}

/// Returns where the contexts of a kind of blocks start, given the first ones
/// of its plane and its offsets among them.
const fn starts(firsts: [usize; 6], coded: usize, present: usize, sizes: usize) -> Starts {
    Starts {
        coded: firsts[0] + coded,
        present: firsts[1] + present,
        last: firsts[2] + present,
        field_present: firsts[3] + present,
        field_last: firsts[4] + present,
        sizes: firsts[5] + sizes,
    }
}

/// The first contexts of brightness and of 4:2:0 colour.
const PLAIN: [usize; 6] = [85, 105, 166, 277, 338, 227];
/// The first contexts of blue where it is coded like brightness.
const BLUE: [usize; 6] = [460, 484, 572, 776, 864, 952];
/// The first contexts of red where it is coded like brightness.
const RED: [usize; 6] = [472, 528, 616, 820, 908, 982];

/// Where the contexts of each [`Block`] start.
static STARTS: [Starts; 14] = [
    starts(PLAIN, 0, 0, 0),
    starts(PLAIN, 4, 15, 10),
    starts(PLAIN, 8, 29, 20),
    starts(PLAIN, 12, 44, 30),
    starts(PLAIN, 16, 47, 39),
    starts([1012, 402, 417, 436, 451, 426], 0, 0, 0),
    starts(BLUE, 0, 0, 0),
    starts(BLUE, 4, 15, 10),
    starts(BLUE, 8, 29, 20),
    starts([1012, 660, 690, 675, 699, 708], 4, 0, 0),
    starts(RED, 0, 0, 0),
    starts(RED, 4, 15, 10),
    starts(RED, 8, 29, 20),
    starts([1012, 718, 748, 733, 757, 766], 8, 0, 0),
];

impl Block {
    /// Returns the first of the contexts that tell whether there are levels.
    #[inline(always)]
    pub fn coded(self) -> usize {
        STARTS[self as usize].coded
    }

    /// Returns the first of the contexts that tell in frames whether a level is
    /// there, whether it is the last and how large it is.
    #[inline(always)]
    pub(super) fn firsts(self) -> [usize; 3] {
        let starts = &STARTS[self as usize];
        [starts.present, starts.last, starts.sizes]
    }

    /// Returns the same kind of block of another plane that is coded like
    /// brightness.
    #[inline(always)]
    pub fn of(self, plane: usize) -> Block {
        match (self, plane) {
            (Block::Averages, 1) => Block::BlueAverages,
            (Block::Rest, 1) => Block::BlueRest,
            (Block::Small, 1) => Block::BlueSmall,
            (Block::Wide, 1) => Block::BlueWide,
            (Block::Averages, 2) => Block::RedAverages,
            (Block::Rest, 2) => Block::RedRest,
            (Block::Small, 2) => Block::RedSmall,
            (Block::Wide, 2) => Block::RedWide,
            _ => self,
        }
    }
}
