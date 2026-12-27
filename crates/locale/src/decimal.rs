//! Decimal numbers of any length and their rounding.

use std::cmp::Ordering;
use time::round::Mode;

/// A finite decimal number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decimal {
    /// Whether it has a minus sign, which zero can have too.
    pub is_negative: bool,
    /// The digits from 0 to 9 without zeros at the start. Zero has none.
    pub digits: Vec<u8>,
    /// The number of digits before the decimal point, negative if zeros follow
    /// the point.
    pub point: i32,
}

impl Decimal {
    /// Returns the number for a finite float, with the shortest digits that
    /// stand for it.
    pub fn from_f64(value: f64) -> Decimal {
        let mut number = Decimal::parse(&format!("{:e}", value.abs())).unwrap_or_default();
        number.is_negative = value.is_sign_negative();
        number
    }

    /// Reads a number such as `-12.50e3`.
    pub fn parse(text: &str) -> Option<Decimal> {
        let (is_negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if whole.is_empty() && fraction.is_empty() {
            return None;
        }
        let all = whole.bytes().chain(fraction.bytes());
        if !all.clone().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let mut number = Decimal {
            is_negative,
            digits: all.map(|byte| byte - b'0').collect(),
            point: exponent
                .parse::<i32>()
                .ok()?
                .checked_add(whole.len() as i32)?,
        };
        number.trim();
        Some(number)
    }

    /// Removes zeros at both ends.
    fn trim(&mut self) {
        let zeros = self.digits.iter().take_while(|digit| **digit == 0).count();
        self.digits.drain(..zeros);
        self.point -= zeros as i32;
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.point = 0;
        }
    }

    /// Reports whether the number is zero.
    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// Returns the exponent of the first digit, 0 for zero.
    pub fn magnitude(&self) -> i32 {
        if self.is_zero() { 0 } else { self.point - 1 }
    }

    /// Returns the digit with an exponent.
    pub fn digit(&self, exponent: i32) -> u8 {
        let at = self.point - 1 - exponent;
        let digit = usize::try_from(at).ok().and_then(|at| self.digits.get(at));
        digit.copied().unwrap_or(0)
    }

    /// Returns the number of digits after the point that are needed.
    pub fn fraction_length(&self) -> usize {
        (self.digits.len() as i32 - self.point).max(0) as usize
    }

    /// Multiplies the number by a power of ten.
    pub fn shift(&mut self, by: i32) {
        if !self.is_zero() {
            self.point += by;
        }
    }

    /// Rounds to a multiple of `step` times ten to the power of `exponent`.
    /// `step` is one of the increments of `Intl.NumberFormat`, at most 5000.
    pub fn round(&mut self, exponent: i32, step: u32, mode: Mode) {
        if self.is_zero() {
            return;
        }
        let count = (self.point - exponent).max(0) as usize;
        let mut kept: Vec<u8> = (0..count)
            .map(|at| self.digits.get(at).copied().unwrap_or(0))
            .collect();
        let cut = if self.point < exponent { 0 } else { count };
        let rest = self.digits.get(cut..).unwrap_or_default();
        let has_rest = rest.iter().any(|digit| *digit != 0);
        let half_digit = if self.point < exponent {
            Ordering::Less
        } else {
            let first = rest.first().copied().unwrap_or(0);
            let others = rest.iter().skip(1).any(|digit| *digit != 0);
            first.cmp(&5).then(if others {
                Ordering::Greater
            } else {
                Ordering::Equal
            })
        };
        let remainder = kept
            .iter()
            .fold(0, |sum, digit| (sum * 10 + u32::from(*digit)) % step);
        let is_odd = quotient_is_odd(&kept, step);
        let half = match (remainder * 2).cmp(&step) {
            Ordering::Equal if has_rest => Ordering::Greater,
            Ordering::Less if step % 2 == 1 && remainder * 2 + 1 == step => half_digit,
            other => other,
        };
        let up = mode.rounds_up(self.is_negative, has_rest || remainder != 0, half, is_odd);
        change(&mut kept, -i64::from(remainder));
        if up {
            change(&mut kept, i64::from(step));
        }
        self.point = kept.len() as i32 + exponent;
        self.digits = kept;
        self.trim();
    }
}

/// Reports whether a number divided by `step` is odd, without the remainder.
fn quotient_is_odd(digits: &[u8], step: u32) -> bool {
    let rest = digits
        .iter()
        .fold(0, |sum, digit| (sum * 10 + u32::from(*digit)) % (step * 2));
    rest >= step
}

/// Adds a small number to digits, whose sum must not be negative.
fn change(digits: &mut Vec<u8>, by: i64) {
    let mut carry = by;
    for digit in digits.iter_mut().rev() {
        let sum = i64::from(*digit) + carry;
        *digit = sum.rem_euclid(10) as u8;
        carry = sum.div_euclid(10);
        if carry == 0 {
            return;
        }
    }
    while carry > 0 {
        digits.insert(0, (carry % 10) as u8);
        carry /= 10;
    }
}
