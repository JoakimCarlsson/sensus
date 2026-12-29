//! Bits of NAL units, and the codes of levels that are not arithmetic.

use super::tables::{RUNS, TOKENS, ZEROS, ZEROS_OF_EIGHT, ZEROS_OF_FOUR};
use crate::Broken;

/// Appends the bytes a NAL unit stands for, without those that only keep start
/// codes out of it.
pub fn unescape(data: &[u8], out: &mut Vec<u8>) {
    out.reserve(data.len());
    let mut from = 0;
    let mut at = 2;
    while at < data.len() {
        if data[at] > 3 {
            at += 3;
        } else if data[at] == 3 && data[at - 1] == 0 && data[at - 2] == 0 {
            out.extend_from_slice(&data[from..at]);
            from = at + 1;
            at += 3;
        } else {
            at += 1;
        }
    }
    out.extend_from_slice(&data[from..]);
}

/// Reads bits, the high ones of a byte first. Behind the end there are zeros.
#[derive(Clone, Copy)]
pub struct Bits<'d> {
    /// The bytes.
    data: &'d [u8],
    /// The place of the next bit.
    at: usize,
    /// The place behind the last bit that means something.
    end: usize,
}

impl<'d> Bits<'d> {
    /// Starts at bytes without a NAL unit's escapes, which end with a bit that
    /// is set.
    pub fn new(data: &'d [u8]) -> Bits<'d> {
        let len = data
            .iter()
            .rposition(|&byte| byte != 0)
            .map_or(0, |at| at + 1);
        let end = match len {
            0 => 0,
            _ => len * 8 - 1 - data[len - 1].trailing_zeros() as usize,
        };
        Bits { data, at: 0, end }
    }

    /// Whether there is more before the bit that ends the data.
    pub fn has_more(&self) -> bool {
        self.at < self.end
    }

    /// Whether more was read than there is.
    pub fn is_over(&self) -> bool {
        self.at > self.end
    }

    /// Returns the next 32 bits in the high half and at least 25 more below.
    #[inline(always)]
    fn look(&self) -> u64 {
        let from = self.at >> 3;
        let word = match self.data.get(from..from + 8) {
            Some(bytes) => u64::from_be_bytes(bytes.try_into().unwrap_or_default()),
            None => self.look_at_end(from),
        };
        word << (self.at & 7)
    }

    /// Returns eight bytes of which some are behind the end.
    #[cold]
    fn look_at_end(&self, from: usize) -> u64 {
        (0..8).fold(0, |word, i| {
            word << 8 | u64::from(self.data.get(from + i).copied().unwrap_or(0))
        })
    }

    /// Returns how many bits were read.
    pub fn place(&self) -> usize {
        self.at
    }

    /// Skips bits.
    #[inline(always)]
    pub fn skip(&mut self, count: u32) {
        self.at += count as usize;
    }

    /// Takes up to 32 bits.
    #[inline(always)]
    pub fn take(&mut self, count: u32) -> u32 {
        let bits = (self.look() >> 32 >> (32 - count)) as u32;
        self.at += count as usize;
        bits
    }

    /// Takes a bit.
    #[inline(always)]
    pub fn flag(&mut self) -> bool {
        let bit = self
            .data
            .get(self.at >> 3)
            .is_some_and(|byte| byte << (self.at & 7) & 128 != 0);
        self.at += 1;
        bit
    }

    /// Takes a number whose length is written with zeros before it.
    #[inline(always)]
    pub fn number(&mut self) -> u32 {
        let word = self.look();
        let zeros = word.leading_zeros();
        if zeros <= 28 {
            self.at += 2 * zeros as usize + 1;
            return ((word << zeros >> (63 - zeros)) - 1) as u32;
        }
        self.long_number()
    }

    /// Takes a number with more than 28 zeros before it.
    #[cold]
    fn long_number(&mut self) -> u32 {
        let mut zeros = 0;
        while !self.flag() {
            zeros += 1;
            if zeros > 32 || self.is_over() {
                return u32::MAX;
            }
        }
        match zeros {
            32 => u32::MAX,
            _ => ((1u64 << zeros) - 1 + u64::from(self.take(zeros))) as u32,
        }
    }

    /// Takes a number up to `most`.
    ///
    /// # Errors
    ///
    /// Fails when the number is larger.
    pub fn up_to(&mut self, most: u32) -> Result<u32, Broken> {
        let number = self.number();
        if number > most {
            return Err(Broken("a number is too large"));
        }
        Ok(number)
    }

    /// Takes a number with a sign.
    #[inline(always)]
    pub fn signed(&mut self) -> i32 {
        let number = self.number();
        let half = (number >> 1) as i32;
        if number & 1 == 1 {
            half.wrapping_add(1)
        } else {
            -half
        }
    }

    /// Takes a number up to `most`, which is written as a bit if that is 1.
    #[inline(always)]
    pub fn choice(&mut self, most: u32) -> u32 {
        match most {
            0 => 0,
            1 => u32::from(!self.flag()),
            _ => self.number(),
        }
    }

    /// Goes on at the start of a byte.
    pub fn align(&mut self) {
        self.at = (self.at + 7) & !7;
    }

    /// Returns the bytes from here on.
    pub fn rest(&self) -> &'d [u8] {
        self.data.get(self.at.div_ceil(8)..).unwrap_or(&[])
    }

    /// Takes the levels of a block that are not arithmetic, and returns how
    /// many there are. `put` gets the place in the scan and the level.
    ///
    /// # Errors
    ///
    /// Fails when there is no such code.
    #[inline(always)]
    pub fn levels(
        &mut self,
        kind: Tokens,
        most: usize,
        mut put: impl FnMut(usize, i32),
    ) -> Result<usize, Broken> {
        const WRONG: Broken = Broken("there is no such code of levels");
        let word = self.look();
        let token = kind.find(word);
        let (total, ones) = (usize::from(token.value >> 2), usize::from(token.value & 3));
        if token.length == 0 || total > most {
            return Err(WRONG);
        }
        self.skip(u32::from(token.length));
        if total == 0 {
            return Ok(0);
        }
        let mut levels = [0; 16];
        let mut word = self.look();
        for level in &mut levels[..ones] {
            *level = 1 - 2 * (word >> 63) as i32;
            word <<= 1;
        }
        self.skip(ones as u32);
        let mut suffix = u32::from(total > 10 && ones < 3);
        for (at, level) in levels[..total].iter_mut().enumerate().skip(ones) {
            let word = self.look();
            let prefix = word.leading_zeros();
            if prefix > 25 {
                return Err(WRONG);
            }
            self.skip(prefix + 1);
            let size = match (prefix, suffix) {
                (14, 0) => 4,
                (15.., _) => prefix - 3,
                _ => suffix,
            };
            let mut code = ((prefix.min(15) << suffix) + self.take(size)) as i32;
            if prefix >= 15 && suffix == 0 {
                code += 15;
            }
            if prefix >= 16 {
                code += (1 << (prefix - 3)) - 4096;
            }
            if at == ones && ones < 3 {
                code += 2;
            }
            let size = (code >> 1) + 1;
            *level = if code & 1 == 0 { size } else { -size };
            suffix = suffix.max(1);
            if size > 3 << (suffix - 1) && suffix < 6 {
                suffix += 1;
            }
        }
        let mut left = 0;
        if total < most {
            let code = zeros(most, total).at((self.look() >> 55) as usize);
            left = usize::from(code.value);
            self.skip(u32::from(code.length));
        }
        let mut place = left + total;
        if place > most {
            return Err(WRONG);
        }
        for (at, &level) in levels[..total].iter().enumerate() {
            place -= 1;
            put(place, level);
            if left > 0 && at + 1 < total {
                let word = self.look();
                let run = match RUN_LOOKUP[left.min(7) - 1][(word >> 61) as usize] {
                    Code { length: 0, .. } => {
                        let zeros = word.leading_zeros();
                        if zeros > 10 {
                            return Err(WRONG);
                        }
                        self.skip(zeros + 1);
                        zeros as usize + 4
                    }
                    code => {
                        self.skip(u32::from(code.length));
                        usize::from(code.value)
                    }
                };
                if run > left {
                    return Err(WRONG);
                }
                left -= run;
                place -= run;
            }
        }
        Ok(total)
    }
}

/// What the start of the data stands for.
#[derive(Clone, Copy)]
struct Code {
    /// How many bits it has, or none if there is no such code.
    length: u8,
    /// What it means.
    value: u8,
}

/// No code.
const NONE: Code = Code {
    length: 0,
    value: 0,
};

/// Which codes tell how many levels a block has.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tokens {
    /// Those for this mean number of levels around.
    Around(u8),
    /// Those of colour averages of 4:2:0.
    Four,
    /// Those of colour averages of 4:2:2.
    Eight,
}

impl Tokens {
    /// Finds the code that some bits start with.
    #[inline(always)]
    fn find(self, word: u64) -> Code {
        let table = match self {
            Tokens::Around(0..=1) => 0,
            Tokens::Around(2..=3) => 1,
            Tokens::Around(4..=7) => 2,
            Tokens::Around(_) => {
                let code = (word >> 58) as u8;
                let value = match code {
                    3 => 0,
                    _ => ((code >> 2) + 1) << 2 | code & 3,
                };
                return Code { length: 6, value };
            }
            Tokens::Four => 3,
            Tokens::Eight => 4,
        };
        let zeros = (word.leading_zeros() as usize).min(15);
        let next = (word << zeros >> 60) as usize & 7;
        TOKEN_LOOKUP[table][zeros * 8 + next]
    }
}

/// The codes of [`TOKENS`] by the zeros they start with and the three bits
/// behind the first that is set.
static TOKEN_LOOKUP: [[Code; 128]; 5] = {
    let mut tables = [[NONE; 128]; 5];
    let mut table = 0;
    while table < 5 {
        let mut at = 0;
        while at < TOKENS[table].len() {
            let (length, bits, value) = TOKENS[table][at];
            let word = (bits as u32) << (32 - length as u32);
            let zeros = if bits == 0 {
                length as u32
            } else {
                word.leading_zeros()
            };
            let known = (length as u32).saturating_sub(zeros + 1);
            let first = zeros * 8 + (word << zeros << 1 >> 29);
            let mut more = 0;
            while more < 8 >> known {
                tables[table][(first + more) as usize] = Code { length, value };
                more += 1;
            }
            at += 1;
        }
        table += 1;
    }
    let four_threes = Code {
        length: 7,
        value: 4 * 4 + 3,
    };
    let mut at = 56;
    while at < 128 {
        tables[3][at] = four_threes;
        at += 1;
    }
    tables
};

/// Codes of up to nine bits, by the first nine bits.
struct Short([Code; 512]);

impl Short {
    /// Makes a table of codes.
    const fn new(codes: &[(u8, u16, u8)]) -> Short {
        let mut table = [NONE; 512];
        let mut at = 0;
        while at < codes.len() {
            let (length, bits, value) = codes[at];
            let first = (bits as usize) << (9 - length);
            let mut more = 0;
            while more < 512 >> length {
                table[first + more] = Code { length, value };
                more += 1;
            }
            at += 1;
        }
        Short(table)
    }

    /// Finds the code nine bits start with.
    #[inline(always)]
    fn at(&self, bits: usize) -> Code {
        self.0[bits & 511]
    }
}

/// Returns the codes of the zeros among `total` levels where there may be
/// `most`.
#[inline(always)]
fn zeros(most: usize, total: usize) -> &'static Short {
    match most {
        4 => &FOUR_LOOKUP[(total - 1).min(2)],
        8 => &EIGHT_LOOKUP[(total - 1).min(6)],
        _ => &ZERO_LOOKUP[(total - 1).min(14)],
    }
}

/// Makes the tables of some codes.
const fn lookups<const COUNT: usize>(codes: &[&[(u8, u16, u8)]; COUNT]) -> [Short; COUNT] {
    let mut tables = [const { Short([NONE; 512]) }; COUNT];
    let mut at = 0;
    while at < COUNT {
        tables[at] = Short::new(codes[at]);
        at += 1;
    }
    tables
}

/// The codes of [`ZEROS`].
static ZERO_LOOKUP: [Short; 15] = lookups(&ZEROS);

/// The codes of [`ZEROS_OF_FOUR`].
static FOUR_LOOKUP: [Short; 3] = lookups(&ZEROS_OF_FOUR);

/// The codes of [`ZEROS_OF_EIGHT`].
static EIGHT_LOOKUP: [Short; 7] = lookups(&ZEROS_OF_EIGHT);

/// The codes of [`RUNS`] of up to three bits, by the first three bits.
static RUN_LOOKUP: [[Code; 8]; 7] = {
    let mut tables = [[NONE; 8]; 7];
    let mut table = 0;
    while table < 7 {
        let mut at = 0;
        while at < RUNS[table].len() {
            let (length, bits, value) = RUNS[table][at];
            if length <= 3 {
                let mut more = 0;
                while more < 8 >> length {
                    tables[table][((bits as usize) << (3 - length)) + more] =
                        Code { length, value };
                    more += 1;
                }
            }
            at += 1;
        }
        table += 1;
    }
    tables
};
