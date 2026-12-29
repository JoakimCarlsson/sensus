//! Writes bits and the codes of levels that are not arithmetic.

use super::tables::{RUNS, TOKENS, ZEROS, ZEROS_OF_FOUR};

/// Writes bits, the highest of each byte first.
#[derive(Default)]
pub(super) struct BitWriter {
    /// The whole bytes.
    data: Vec<u8>,
    /// The bits that do not fill a byte yet, in the low ones.
    held: u64,
    /// How many these are.
    count: u32,
}

impl BitWriter {
    /// Writes the low `length` bits of a number, at most 32.
    pub fn put(&mut self, value: u32, length: u32) {
        self.held = self.held << length | (u64::from(value) & ((1u64 << length) - 1));
        self.count += length;
        while self.count >= 8 {
            self.count -= 8;
            self.data.push((self.held >> self.count) as u8);
        }
    }

    /// Writes one bit.
    pub fn flag(&mut self, value: bool) {
        self.put(value.into(), 1);
    }

    /// Writes a number as an Exp-Golomb code, `ue(v)`.
    pub fn number(&mut self, value: u32) {
        let code = value + 1;
        let length = 32 - code.leading_zeros();
        self.put(0, length - 1);
        self.put(code, length);
    }

    /// Writes a signed number as an Exp-Golomb code, `se(v)`.
    pub fn signed(&mut self, value: i32) {
        let code = if value > 0 { value * 2 - 1 } else { -value * 2 };
        self.number(code as u32);
    }

    /// Writes ones up to the next whole byte.
    pub fn align_ones(&mut self) {
        if self.count > 0 {
            self.put(0xff, 8 - self.count);
        }
    }

    /// Returns the bytes of a sequence that lies at a byte.
    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }

    /// Writes the bit that ends a sequence and the zeros up to a whole byte, and
    /// returns the bytes.
    pub fn finish(mut self) -> Vec<u8> {
        self.flag(true);
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
        self.data
    }
}

/// The codes of `coeff_token` as length and bits, by the table and by four times
/// the levels plus the trailing ones.
static TOKEN_CODES: [[(u8, u16); 68]; 5] = {
    let mut codes = [[(0, 0); 68]; 5];
    let mut table = 0;
    while table < 5 {
        let mut at = 0;
        while at < TOKENS[table].len() {
            let (length, bits, value) = TOKENS[table][at];
            codes[table][value as usize] = (length, bits);
            at += 1;
        }
        table += 1;
    }
    codes
};

/// Writes the code of a value out of a list of codes with length, bits and
/// value.
fn put_listed(bits: &mut BitWriter, codes: &[(u8, u16, u8)], value: usize) {
    if let Some(&(length, code, _)) = codes.iter().find(|own| usize::from(own.2) == value) {
        bits.put(code.into(), length.into());
    }
}

/// Writes the number of a level, `level_prefix` and `level_suffix`, with a
/// suffix of so many bits.
fn put_level(bits: &mut BitWriter, code: u32, suffix: u32) {
    let (short, mut escaped) = match suffix {
        0 if code < 14 => (Some((code, 0, 0)), 0),
        0 if code < 30 => (Some((14, code - 14, 4)), 0),
        0 => (None, code - 30),
        _ if code < 15 << suffix => (Some((code >> suffix, code, suffix)), 0),
        _ => (None, code - (15 << suffix)),
    };
    let (prefix, rest, length) = short.unwrap_or_else(|| {
        if escaped < 4096 {
            return (15, escaped, 12);
        }
        escaped += 4096;
        let prefix = 34 - escaped.leading_zeros();
        (prefix, escaped - (1 << (prefix - 3)), prefix - 3)
    });
    bits.put(0, prefix);
    bits.put(1, 1);
    bits.put(rest, length);
}

/// Writes a block of levels in the order they are scanned, `residual_block`, and
/// returns how many are not zero. `around` is the mean number of levels of the
/// blocks beside it, or nothing for the averages of colour. Levels must be
/// within 2000.
pub(super) fn put_block(bits: &mut BitWriter, levels: &[i16], around: Option<u8>) -> u8 {
    let most = levels.len();
    let mut values = [0i16; 16];
    let mut runs = [0usize; 16];
    let (mut total, mut zeros, mut last) = (0, 0, 0);
    for (at, &level) in levels.iter().enumerate().rev() {
        if level == 0 {
            if total > 0 {
                runs[total - 1] += 1;
            }
            continue;
        }
        if total == 0 {
            last = at;
        }
        values[total] = level;
        total += 1;
    }
    if total > 0 {
        zeros = last + 1 - total;
    }
    let values = &values[..total];
    let ones = values
        .iter()
        .take(3)
        .take_while(|level| level.unsigned_abs() == 1)
        .count();
    let token = total * 4 + ones;
    match around {
        Some(8..) => {
            let code = match total {
                0 => 3,
                _ => (total - 1) * 4 + ones,
            };
            bits.put(code as u32, 6);
        }
        _ => {
            let table = match around {
                Some(0..=1) => 0,
                Some(2..=3) => 1,
                Some(_) => 2,
                None => 3,
            };
            let (length, code) = TOKEN_CODES[table][token];
            bits.put(code.into(), length.into());
        }
    }
    if total == 0 {
        return 0;
    }
    for level in &values[..ones] {
        bits.flag(*level < 0);
    }
    let mut suffix = u32::from(total > 10 && ones < 3);
    for (at, &level) in values.iter().enumerate().skip(ones) {
        let size = u32::from(level.unsigned_abs());
        let mut code = 2 * size - 2 + u32::from(level < 0);
        if at == ones && ones < 3 {
            code -= 2;
        }
        put_level(bits, code, suffix);
        suffix = suffix.max(1);
        if size > 3 << (suffix - 1) && suffix < 6 {
            suffix += 1;
        }
    }
    if total < most {
        let codes = match most {
            4 => ZEROS_OF_FOUR[total - 1],
            _ => ZEROS[total - 1],
        };
        put_listed(bits, codes, zeros);
    }
    let mut left = zeros;
    for &run in &runs[..total - 1] {
        if left == 0 {
            break;
        }
        put_listed(bits, RUNS[left.min(7) - 1], run);
        left -= run;
    }
    total as u8
}
