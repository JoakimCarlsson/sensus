//! Integers of any size.

use crate::value::{Kind, Value};
use gc::{Gc, Heap, Marker, Trace};
use std::cmp::Ordering;

/// Most digits of 32 bits a number may have.
const MAX_DIGITS: usize = 1 << 25;
/// Products of shorter numbers are computed digit by digit.
const KARATSUBA: usize = 40;

/// The size of a number: digits of 32 bits, the lowest first, without zeros at
/// the end.
pub type Digits = Vec<u32>;

/// An integer on the heap.
#[repr(C)]
pub struct BigInt {
    /// Always [`Kind::BigInt`].
    kind: Kind,
    /// The number.
    pub number: Number,
}

/// An integer of any size.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Number {
    /// Whether it is below zero.
    pub negative: bool,
    /// Its size.
    pub digits: Digits,
}

unsafe impl Trace for BigInt {
    fn trace(&self, _: &mut Marker) {}
}

/// The result was too large.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLarge;

impl BigInt {
    /// Puts a number on the heap.
    pub fn alloc(heap: &Heap, number: Number) -> Value {
        heap.add_external(number.digits.len() * 4);
        Value::cell(heap.alloc(BigInt {
            kind: Kind::BigInt,
            number,
        }))
    }

    /// Makes a value of a literal without its `n`.
    pub fn from_literal(heap: &Heap, text: &str) -> Value {
        Self::alloc(heap, Number::parse_literal(text).unwrap_or_default())
    }

    /// Returns the number of a value that is a big integer.
    pub fn of(value: Value) -> Option<Gc<BigInt>> {
        value.is_bigint().then(|| unsafe { value.cast::<BigInt>() })
    }
}

/// Removes zeros at the end.
fn trim(digits: &mut Digits) {
    while digits.last() == Some(&0) {
        digits.pop();
    }
}

/// Compares two sizes.
fn compare(a: &[u32], b: &[u32]) -> Ordering {
    a.len()
        .cmp(&b.len())
        .then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

/// Adds two sizes.
fn add(a: &[u32], b: &[u32]) -> Digits {
    let (long, short) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let mut out = Vec::with_capacity(long.len() + 1);
    let mut carry = 0u64;
    for (at, digit) in long.iter().enumerate() {
        carry += u64::from(*digit) + u64::from(short.get(at).copied().unwrap_or(0));
        out.push(carry as u32);
        carry >>= 32;
    }
    if carry > 0 {
        out.push(carry as u32);
    }
    out
}

/// Subtracts a size from one that is not smaller.
fn sub(a: &[u32], b: &[u32]) -> Digits {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (at, digit) in a.iter().enumerate() {
        let mut value = i64::from(*digit) - i64::from(b.get(at).copied().unwrap_or(0)) - borrow;
        borrow = i64::from(value < 0);
        value += borrow << 32;
        out.push(value as u32);
    }
    trim(&mut out);
    out
}

/// Multiplies two sizes.
fn mul(a: &[u32], b: &[u32]) -> Digits {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    if a.len().min(b.len()) >= KARATSUBA {
        return karatsuba(a, b);
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for (at, x) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (place, y) in out[at..].iter_mut().zip(b) {
            carry += u64::from(*x) * u64::from(*y) + u64::from(*place);
            *place = carry as u32;
            carry >>= 32;
        }
        out[at + b.len()] = carry as u32;
    }
    trim(&mut out);
    out
}

/// Multiplies two large sizes by splitting them in halves.
fn karatsuba(a: &[u32], b: &[u32]) -> Digits {
    let half = a.len().max(b.len()).div_ceil(2);
    let split = |digits: &[u32]| {
        let at = half.min(digits.len());
        let mut low = digits[..at].to_vec();
        trim(&mut low);
        (low, digits[at..].to_vec())
    };
    let ((a0, a1), (b0, b1)) = (split(a), split(b));
    let low = mul(&a0, &b0);
    let high = mul(&a1, &b1);
    let middle = mul(&add(&a0, &a1), &add(&b0, &b1));
    let middle = sub(&sub(&middle, &low), &high);
    let mut out = vec![0u32; a.len() + b.len() + 1];
    for (offset, part) in [(0, low), (half, middle), (2 * half, high)] {
        let mut carry = 0u64;
        let mut at = offset;
        for digit in part {
            carry += u64::from(out[at]) + u64::from(digit);
            out[at] = carry as u32;
            carry >>= 32;
            at += 1;
        }
        while carry > 0 {
            carry += u64::from(out[at]);
            out[at] = carry as u32;
            carry >>= 32;
            at += 1;
        }
    }
    trim(&mut out);
    out
}

/// Divides a size by one digit and returns the rest.
fn div_small(digits: &mut Digits, by: u32) -> u32 {
    let mut rest = 0u64;
    for digit in digits.iter_mut().rev() {
        let value = rest << 32 | u64::from(*digit);
        *digit = (value / u64::from(by)) as u32;
        rest = value % u64::from(by);
    }
    trim(digits);
    rest as u32
}

/// Divides sizes; returns the quotient and the rest. The second must not be 0.
fn div_rem(a: &[u32], b: &[u32]) -> (Digits, Digits) {
    if compare(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    if let [small] = b {
        let mut quotient = a.to_vec();
        let rest = div_small(&mut quotient, *small);
        return (quotient, if rest == 0 { Vec::new() } else { vec![rest] });
    }
    let shift = b[b.len() - 1].leading_zeros() as usize;
    let divisor = shift_left(b, shift);
    let mut rest = shift_left(a, shift);
    if rest.len() == a.len() {
        rest.push(0);
    }
    let count = divisor.len();
    let top = u64::from(divisor[count - 1]);
    let second = u64::from(divisor[count - 2]);
    let mut quotient = vec![0u32; rest.len() - count];
    for at in (0..quotient.len()).rev() {
        let head = u64::from(rest[at + count]) << 32 | u64::from(rest[at + count - 1]);
        let mut guess = head / top;
        let mut left = head % top;
        while guess >> 32 != 0 || guess * second > (left << 32 | u64::from(rest[at + count - 2])) {
            guess -= 1;
            left += top;
            if left >> 32 != 0 {
                break;
            }
        }
        let mut borrow = 0i64;
        let mut carry = 0u64;
        for (place, digit) in rest[at..].iter_mut().zip(&divisor) {
            carry += guess * u64::from(*digit);
            let value = i64::from(*place) - borrow - (carry & 0xffff_ffff) as i64;
            *place = value as u32;
            borrow = i64::from(value < 0);
            carry >>= 32;
        }
        let value = i64::from(rest[at + count]) - borrow - carry as i64;
        rest[at + count] = value as u32;
        if value < 0 {
            guess -= 1;
            let mut carry = 0u64;
            for (place, digit) in rest[at..].iter_mut().zip(&divisor) {
                carry += u64::from(*place) + u64::from(*digit);
                *place = carry as u32;
                carry >>= 32;
            }
            rest[at + count] = rest[at + count].wrapping_add(carry as u32);
        }
        quotient[at] = guess as u32;
    }
    trim(&mut quotient);
    trim(&mut rest);
    (quotient, shift_right(&rest, shift))
}

/// Shifts a size to the left.
fn shift_left(digits: &[u32], by: usize) -> Digits {
    if digits.is_empty() {
        return Vec::new();
    }
    let (words, bits) = (by / 32, by % 32);
    let mut out = vec![0; words];
    let mut carry = 0;
    for digit in digits {
        let value = u64::from(*digit) << bits | carry;
        out.push(value as u32);
        carry = value >> 32;
    }
    if carry > 0 {
        out.push(carry as u32);
    }
    out
}

/// Shifts a size to the right.
fn shift_right(digits: &[u32], by: usize) -> Digits {
    let (words, bits) = (by / 32, by % 32);
    let mut out = Vec::new();
    for at in words..digits.len() {
        let high = u64::from(digits.get(at + 1).copied().unwrap_or(0));
        let value = high << 32 | u64::from(digits[at]);
        out.push((value >> bits) as u32);
    }
    trim(&mut out);
    out
}

/// A bit operator on two digits.
type BitOp = fn(u32, u32) -> u32;

impl Number {
    /// Makes a number of its parts.
    fn new(negative: bool, mut digits: Digits) -> Number {
        trim(&mut digits);
        Number {
            negative: negative && !digits.is_empty(),
            digits,
        }
    }

    /// Makes a number of a small one.
    pub fn from_i64(value: i64) -> Number {
        let mut number = Self::from_u64(value.unsigned_abs());
        number.negative = value < 0;
        number
    }

    /// Makes a number of a small one that is not below zero.
    pub fn from_u64(value: u64) -> Number {
        Self::new(false, vec![value as u32, (value >> 32) as u32])
    }

    /// Makes a number of one with 128 bits.
    pub fn from_i128(value: i128) -> Number {
        let size = value.unsigned_abs();
        let digits = (0..4).map(|at| (size >> (32 * at)) as u32).collect();
        Self::new(value < 0, digits)
    }

    /// Returns the number if it fits into 128 bits.
    pub fn to_i128(&self) -> Option<i128> {
        if self.digits.len() > 4 {
            return None;
        }
        let digits = self.digits.iter().rev();
        let size = digits.fold(0u128, |size, digit| size << 32 | u128::from(*digit));
        let size = i128::try_from(size).ok()?;
        Some(if self.negative { -size } else { size })
    }

    /// Makes a number of a double, which must be an integer.
    pub fn from_f64(value: f64) -> Number {
        let bits = value.to_bits();
        let exponent = (bits >> 52 & 0x7ff) as i32 - 1075;
        let mantissa = (bits & ((1 << 52) - 1)) | 1 << 52;
        if value == 0.0 {
            return Number::default();
        }
        let size = Self::from_u64(mantissa).digits;
        let digits = if exponent >= 0 {
            shift_left(&size, exponent as usize)
        } else {
            shift_right(&size, -exponent as usize)
        };
        Self::new(value < 0.0, digits)
    }

    /// Reports whether the number is 0.
    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// Returns the number of bits of the size.
    fn bit_length(&self) -> usize {
        match self.digits.last() {
            Some(last) => self.digits.len() * 32 - last.leading_zeros() as usize,
            None => 0,
        }
    }

    /// Returns the nearest double.
    pub fn to_f64(&self) -> f64 {
        let length = self.bit_length();
        if length > 1024 {
            return if self.negative {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        let shift = length.saturating_sub(64);
        let top = shift_right(&self.digits, shift);
        let mut mantissa = top
            .iter()
            .rev()
            .fold(0u64, |all, digit| all << 32 | u64::from(*digit));
        let lost = (0..shift).any(|bit| self.digits[bit / 32] >> (bit % 32) & 1 == 1);
        mantissa |= u64::from(lost);
        let value = mantissa as f64 * 2f64.powi(shift as i32);
        if self.negative { -value } else { value }
    }

    /// Reads digits in a base from 2 to 36.
    pub fn parse(text: &[u8], radix: u32) -> Option<Number> {
        let mut digits: Digits = Vec::new();
        let (chunk, power) = {
            let (mut chunk, mut power) = (0, 1u64);
            while power * u64::from(radix) <= u64::from(u32::MAX) {
                power *= u64::from(radix);
                chunk += 1;
            }
            (chunk, power)
        };
        let first = text.len() % chunk;
        let (head, tail) = text.split_at(first);
        for part in std::iter::once(head).chain(tail.chunks(chunk)) {
            let mut value = 0u64;
            for byte in part {
                value = value * u64::from(radix) + u64::from(char::from(*byte).to_digit(radix)?);
            }
            let mut carry = value;
            for digit in &mut digits {
                carry += u64::from(*digit) * power;
                *digit = carry as u32;
                carry >>= 32;
            }
            if carry > 0 {
                digits.push(carry as u32);
            }
        }
        Some(Self::new(false, digits))
    }

    /// Reads a literal, perhaps with `0x` and the like in front.
    pub fn parse_literal(text: &str) -> Option<Number> {
        let bytes = text.as_bytes();
        let radix = match bytes.get(1).map(|byte| byte | 32) {
            Some(b'x') if bytes[0] == b'0' => 16,
            Some(b'o') if bytes[0] == b'0' => 8,
            Some(b'b') if bytes[0] == b'0' => 2,
            _ => return Self::parse(bytes, 10),
        };
        if bytes.len() == 2 {
            return None;
        }
        Self::parse(&bytes[2..], radix)
    }

    /// Returns the digits in a base from 2 to 36.
    pub fn to_text(&self, radix: u32) -> String {
        if self.is_zero() {
            return "0".to_owned();
        }
        let (mut chunk, mut power) = (0, 1u32);
        while let Some(next) = power.checked_mul(radix) {
            power = next;
            chunk += 1;
        }
        let mut rest = self.digits.clone();
        let mut out = Vec::new();
        while !rest.is_empty() {
            let mut value = div_small(&mut rest, power);
            for _ in 0..chunk {
                if rest.is_empty() && value == 0 {
                    break;
                }
                out.push(char::from_digit(value % radix, radix).unwrap_or('0'));
                value /= radix;
            }
        }
        if self.negative {
            out.push('-');
        }
        out.iter().rev().collect()
    }

    /// Returns the number with the other sign.
    pub fn negate(&self) -> Number {
        Self::new(!self.negative, self.digits.clone())
    }

    /// Adds two numbers.
    pub fn add(&self, other: &Number) -> Number {
        if self.negative == other.negative {
            return Self::new(self.negative, add(&self.digits, &other.digits));
        }
        match compare(&self.digits, &other.digits) {
            Ordering::Less => Self::new(other.negative, sub(&other.digits, &self.digits)),
            _ => Self::new(self.negative, sub(&self.digits, &other.digits)),
        }
    }

    /// Subtracts a number.
    pub fn sub(&self, other: &Number) -> Number {
        self.add(&other.negate())
    }

    /// Multiplies two numbers.
    ///
    /// # Errors
    ///
    /// Fails when the result is too large.
    pub fn mul(&self, other: &Number) -> Result<Number, TooLarge> {
        if self.digits.len() + other.digits.len() > MAX_DIGITS {
            return Err(TooLarge);
        }
        let digits = mul(&self.digits, &other.digits);
        Ok(Self::new(self.negative != other.negative, digits))
    }

    /// Divides by a number other than 0. Returns the quotient, rounded towards
    /// zero, and the rest.
    pub fn div_rem(&self, other: &Number) -> (Number, Number) {
        let (quotient, rest) = div_rem(&self.digits, &other.digits);
        (
            Self::new(self.negative != other.negative, quotient),
            Self::new(self.negative, rest),
        )
    }

    /// Raises the number to a power that is not below zero.
    ///
    /// # Errors
    ///
    /// Fails when the result is too large.
    pub fn pow(&self, exponent: &Number) -> Result<Number, TooLarge> {
        let is_odd = exponent.digits.first().is_some_and(|digit| digit & 1 == 1);
        if exponent.is_zero() {
            return Ok(Self::from_u64(1));
        }
        if self.is_zero() || self.digits == [1] {
            return Ok(Self::new(self.negative && is_odd, self.digits.clone()));
        }
        let [mut exponent] = exponent.digits[..] else {
            return Err(TooLarge);
        };
        if (self.bit_length() - 1).saturating_mul(exponent as usize) > MAX_DIGITS * 32 {
            return Err(TooLarge);
        }
        let mut result = Self::from_u64(1);
        let mut base = self.clone();
        loop {
            if exponent & 1 == 1 {
                result = result.mul(&base)?;
            }
            exponent >>= 1;
            if exponent == 0 {
                return Ok(result);
            }
            base = base.mul(&base)?;
        }
    }

    /// Shifts the number to the left, or to the right if `by` is below zero.
    ///
    /// # Errors
    ///
    /// Fails when the result is too large.
    pub fn shift(&self, by: &Number) -> Result<Number, TooLarge> {
        if self.is_zero() || by.is_zero() {
            return Ok(self.clone());
        }
        let amount = match by.digits[..] {
            [amount] => amount as usize,
            _ => usize::MAX,
        };
        if !by.negative {
            if amount > MAX_DIGITS * 32 - self.bit_length().min(MAX_DIGITS * 32) {
                return Err(TooLarge);
            }
            return Ok(Self::new(self.negative, shift_left(&self.digits, amount)));
        }
        if amount >= self.bit_length() {
            return Ok(Self::from_i64(if self.negative { -1 } else { 0 }));
        }
        let shifted = Self::new(self.negative, shift_right(&self.digits, amount));
        let lost = (0..amount).any(|bit| self.digits[bit / 32] >> (bit % 32) & 1 == 1);
        if self.negative && lost {
            return Ok(shifted.sub(&Self::from_u64(1)));
        }
        Ok(shifted)
    }

    /// Returns `count` digits of the number in two's complement.
    fn to_twos(&self, count: usize) -> Digits {
        let mut digits = self.digits.clone();
        digits.resize(count, 0);
        if self.negative {
            let mut carry = 1u64;
            for digit in &mut digits {
                carry += u64::from(!*digit);
                *digit = carry as u32;
                carry >>= 32;
            }
        }
        digits
    }

    /// Makes a number of digits in two's complement.
    fn from_twos(mut digits: Digits) -> Number {
        let negative = digits.last().is_some_and(|digit| digit >> 31 == 1);
        if negative {
            let mut carry = 1u64;
            for digit in &mut digits {
                carry += u64::from(!*digit);
                *digit = carry as u32;
                carry >>= 32;
            }
        }
        Self::new(negative, digits)
    }

    /// Applies a bit operator.
    fn bits(&self, other: &Number, op: BitOp) -> Number {
        let count = self.digits.len().max(other.digits.len()) + 1;
        let (a, b) = (self.to_twos(count), other.to_twos(count));
        Self::from_twos(a.iter().zip(b).map(|(a, b)| op(*a, b)).collect())
    }

    /// Applies `&`.
    pub fn and(&self, other: &Number) -> Number {
        self.bits(other, |a, b| a & b)
    }

    /// Applies `|`.
    pub fn or(&self, other: &Number) -> Number {
        self.bits(other, |a, b| a | b)
    }

    /// Applies `^`.
    pub fn xor(&self, other: &Number) -> Number {
        self.bits(other, |a, b| a ^ b)
    }

    /// Applies `~`.
    pub fn not(&self) -> Number {
        self.negate().sub(&Self::from_u64(1))
    }

    /// Keeps the lowest bits. `signed` says how the highest of them counts.
    ///
    /// # Errors
    ///
    /// Fails when the result is too large.
    pub fn wrap(&self, bits: u64, signed: bool) -> Result<Number, TooLarge> {
        if bits == 0 {
            return Ok(Number::default());
        }
        let length = self.bit_length() as u64;
        if !self.negative && (length < bits || (length == bits && !signed)) {
            return Ok(self.clone());
        }
        if self.negative && signed && length < bits {
            return Ok(self.clone());
        }
        if bits > (MAX_DIGITS * 32) as u64 {
            return Err(TooLarge);
        }
        let bits = bits as usize;
        let count = bits.div_ceil(32);
        let mut digits = self.to_twos(count.max(self.digits.len()) + 1);
        digits.truncate(count);
        let spare = count * 32 - bits;
        if let Some(last) = digits.last_mut() {
            *last = *last << spare >> spare;
            if signed && *last >> (31 - spare) & 1 == 1 {
                *last |= !(u32::MAX >> spare);
                return Ok(Self::from_twos(digits));
            }
        }
        Ok(Self::new(false, digits))
    }

    /// Returns the lowest 64 bits in two's complement.
    pub fn low_bits(&self) -> u64 {
        let digits = self.to_twos(2);
        u64::from(digits[0]) | u64::from(digits[1]) << 32
    }

    /// Compares with a double. Returns nothing if that is not a number.
    pub fn compare_f64(&self, other: f64) -> Option<Ordering> {
        if other.is_nan() {
            return None;
        }
        if other.is_infinite() {
            return Some(if other > 0.0 {
                Ordering::Less
            } else {
                Ordering::Greater
            });
        }
        let whole = Self::from_f64(other.trunc());
        let fraction = other - other.trunc();
        Some(self.cmp(&whole).then_with(|| {
            if fraction > 0.0 {
                Ordering::Less
            } else if fraction < 0.0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }))
    }
}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.negative, other.negative) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => compare(&self.digits, &other.digits),
            (true, true) => compare(&other.digits, &self.digits),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Number;

    /// Reads a decimal number.
    fn number(text: &str) -> Number {
        match text.strip_prefix('-') {
            Some(text) => Number::parse(text.as_bytes(), 10).unwrap().negate(),
            None => Number::parse(text.as_bytes(), 10).unwrap(),
        }
    }

    #[test]
    fn arithmetic_agrees_with_128_bits() {
        let samples = [
            0,
            1,
            -1,
            4_294_967_295,
            4_294_967_296,
            -4_294_967_297,
            99_999_999_999_999_999,
            -123_456_789_012_345_678,
            i128::from(i64::MIN),
        ];
        for a in samples {
            for b in samples {
                let (x, y) = (Number::from_i128(a), Number::from_i128(b));
                assert_eq!(x.add(&y).to_i128(), Some(a + b));
                assert_eq!(x.sub(&y).to_i128(), Some(a - b));
                assert_eq!(x.mul(&y).unwrap().to_i128(), Some(a * b));
                assert_eq!(x.and(&y).to_i128(), Some(a & b));
                assert_eq!(x.or(&y).to_i128(), Some(a | b));
                assert_eq!(x.xor(&y).to_i128(), Some(a ^ b));
                assert_eq!(x.cmp(&y), a.cmp(&b));
                if b != 0 {
                    let (quotient, rest) = x.div_rem(&y);
                    assert_eq!(quotient.to_i128(), Some(a / b));
                    assert_eq!(rest.to_i128(), Some(a % b));
                }
            }
            assert_eq!(Number::from_i128(a).not().to_i128(), Some(!a));
            assert_eq!(number(&a.to_string()).to_text(10), a.to_string());
            assert_eq!(Number::from_i128(a).to_f64(), a as f64);
            for by in [1, 31, 32, 40] {
                let shifted = Number::from_i128(a).shift(&Number::from_i64(-by)).unwrap();
                assert_eq!(shifted.to_i128(), Some(a >> by));
            }
        }
    }

    #[test]
    fn large_numbers() {
        let a = number("3").pow(&Number::from_u64(3000)).unwrap();
        let b = number("7").pow(&Number::from_u64(1500)).unwrap();
        let product = a.mul(&b).unwrap();
        let (quotient, rest) = product.add(&Number::from_u64(5)).div_rem(&b);
        assert_eq!((quotient, rest), (a.clone(), Number::from_u64(5)));
        assert_eq!(number(&a.to_text(10)), a);
        assert_eq!(Number::parse(a.to_text(36).as_bytes(), 36), Some(a));
        assert_eq!(
            Number::parse_literal("0xff").unwrap().to_text(2),
            "11111111"
        );
    }

    #[test]
    fn bits_wrap() {
        let wrap = |value: i64, bits, signed| {
            Number::from_i64(value)
                .wrap(bits, signed)
                .unwrap()
                .to_i128()
        };
        assert_eq!(wrap(255, 8, true), Some(-1));
        assert_eq!(wrap(-1, 8, false), Some(255));
        assert_eq!(wrap(128, 8, true), Some(-128));
        assert_eq!(wrap(-128, 8, true), Some(-128));
        assert_eq!(wrap(-129, 8, true), Some(127));
        assert_eq!(wrap(-1, 64, false), Some(i128::from(u64::MAX)));
        assert_eq!(wrap(5, 0, true), Some(0));
    }

    #[test]
    fn doubles_are_compared_exactly() {
        use std::cmp::Ordering;
        let large = number("9007199254740993");
        assert_eq!(
            large.compare_f64(9_007_199_254_740_992.0),
            Some(Ordering::Greater)
        );
        assert_eq!(number("1").compare_f64(1.5), Some(Ordering::Less));
        assert_eq!(number("-1").compare_f64(-1.5), Some(Ordering::Greater));
        assert_eq!(number("1").compare_f64(f64::NAN), None);
        assert_eq!(Number::from_f64(1e21).to_text(10), "1000000000000000000000");
    }
}
