//! Converting numbers to text and back.

use crate::string::Chars;

/// Writes an integer into memory for its text and returns the text.
pub fn digits(value: i32, text: &mut [u8; 11]) -> &[u8] {
    let mut rest = value.unsigned_abs();
    let mut at = text.len();
    while rest > 0 || at == text.len() {
        at -= 1;
        text[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    if value < 0 {
        at -= 1;
        text[at] = b'-';
    }
    &text[at..]
}

/// Returns the shortest digits that stand for a positive number, and the
/// position of the decimal point relative to their start.
pub fn shortest_digits(value: f64) -> (String, i32) {
    let text = format!("{value:e}");
    let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or_default();
    (digits.replace('.', ""), exponent + 1)
}

/// Returns a number as `String()` writes it.
pub fn to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let mut out = String::with_capacity(24);
    if value < 0.0 {
        out.push('-');
    }
    let value = value.abs();
    if value < 1e15 && value.trunc() == value {
        out.push_str(&(value as u64).to_string());
        return out;
    }
    let (digits, point) = shortest_digits(value);
    let count = digits.len() as i32;
    if count <= point && point <= 21 {
        out.push_str(&digits);
        out.extend(std::iter::repeat_n('0', (point - count) as usize));
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(point as usize);
        out.push_str(whole);
        out.push('.');
        out.push_str(fraction);
    } else if -6 < point && point <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', -point as usize));
        out.push_str(&digits);
    } else {
        push_exponential(&mut out, &digits, point - 1);
    }
    out
}

/// Adds digits with a point after the first and an exponent.
fn push_exponential(out: &mut String, digits: &str, exponent: i32) {
    let (first, rest) = digits.split_at(1);
    out.push_str(first);
    if !rest.is_empty() {
        out.push('.');
        out.push_str(rest);
    }
    out.push('e');
    out.push(if exponent < 0 { '-' } else { '+' });
    out.push_str(&exponent.unsigned_abs().to_string());
}

/// Returns the number of binary digits after the point.
fn fraction_bits(value: f64) -> i32 {
    if value == 0.0 {
        return 0;
    }
    let bits = value.to_bits();
    let exponent = (bits >> 52 & 0x7ff) as i32;
    let mut mantissa = bits & ((1 << 52) - 1);
    if exponent != 0 {
        mantissa |= 1 << 52;
    }
    1075 - exponent.max(1) - mantissa.trailing_zeros() as i32
}

/// Adds one to the last digit of a decimal number.
fn increment(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        match *digit {
            b'9' => *digit = b'0',
            b'.' => {}
            _ => {
                *digit += 1;
                return;
            }
        }
    }
    digits.insert(0, b'1');
}

/// Returns a positive number with a fixed number of digits after the point.
/// Numbers in the middle between two others are rounded up.
fn fixed_positive(value: f64, digits: usize) -> String {
    if fraction_bits(value) != digits as i32 + 1 {
        return format!("{value:.digits$}");
    }
    let mut text = format!("{value:.*}", digits + 1).into_bytes();
    text.pop();
    if digits == 0 {
        text.pop();
    }
    increment(&mut text);
    String::from_utf8(text).unwrap_or_default()
}

/// Returns a number below 10^21 as `toFixed` writes it.
pub fn to_fixed(value: f64, digits: usize) -> String {
    let text = fixed_positive(value.abs(), digits);
    if value < 0.0 {
        format!("-{text}")
    } else {
        text
    }
}

/// Returns `count` digits of a positive number, rounded, and its exponent.
fn precise_digits(value: f64, count: usize) -> (String, i32) {
    let text = format!("{value:.*e}", count - 1);
    let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let mut exponent: i32 = exponent.parse().unwrap_or_default();
    let mut digits = digits.replace('.', "");
    let places = count as i32 - 1 - exponent;
    let is_middle = if places >= 0 {
        fraction_bits(value) == places + 1
    } else {
        let longer = format!("{value:.*e}", count + 25);
        let longer = longer
            .split('e')
            .next()
            .unwrap_or_default()
            .replace('.', "");
        longer.as_bytes()[count] == b'5' && longer[count + 1..].bytes().all(|c| c == b'0')
    };
    if is_middle {
        let longer = format!("{value:.count$e}");
        let (longer, power) = longer.split_once('e').unwrap_or((&longer, "0"));
        let mut longer = longer.replace('.', "").into_bytes();
        if longer.last() == Some(&b'5') {
            exponent = power.parse().unwrap_or_default();
            longer.pop();
            increment(&mut longer);
            if longer.len() > count {
                longer.pop();
                exponent += 1;
            }
            digits = String::from_utf8(longer).unwrap_or_default();
        }
    }
    (digits, exponent)
}

/// Returns a finite number as `toExponential` writes it.
pub fn to_exponential(value: f64, digits: Option<usize>) -> String {
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    let value = value.abs();
    let (text, exponent) = match digits {
        _ if value == 0.0 => ("0".repeat(digits.unwrap_or(0) + 1), 0),
        Some(digits) => precise_digits(value, digits + 1),
        None => {
            let (text, point) = shortest_digits(value);
            (text, point - 1)
        }
    };
    push_exponential(&mut out, &text, exponent);
    out
}

/// Returns a finite number as `toPrecision` writes it.
pub fn to_precision(value: f64, count: usize) -> String {
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    let value = value.abs();
    let (digits, exponent) = if value == 0.0 {
        ("0".repeat(count), 0)
    } else {
        precise_digits(value, count)
    };
    if exponent < -6 || exponent >= count as i32 {
        push_exponential(&mut out, &digits, exponent);
    } else if exponent < 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', -exponent as usize - 1));
        out.push_str(&digits);
    } else {
        let (whole, fraction) = digits.split_at(exponent as usize + 1);
        out.push_str(whole);
        if !fraction.is_empty() {
            out.push('.');
            out.push_str(fraction);
        }
    }
    out
}

/// Returns a number in another base.
pub fn to_radix(value: f64, radix: u32) -> String {
    if !value.is_finite() {
        return to_string(value);
    }
    let digit = |digit: u32| char::from_digit(digit, radix).unwrap_or('0');
    let base = f64::from(radix);
    let mut whole = value.abs().trunc();
    let mut fraction = value.abs() - whole;
    let next = f64::from_bits(value.abs().to_bits() + 1);
    let mut delta = (0.5 * (next - value.abs())).max(f64::from_bits(1));
    let mut after = Vec::new();
    if fraction >= delta {
        loop {
            fraction *= base;
            delta *= base;
            let part = fraction as u32;
            after.push(part);
            fraction -= f64::from(part);
            if (fraction > 0.5 || (fraction == 0.5 && part & 1 == 1)) && fraction + delta > 1.0 {
                loop {
                    let Some(last) = after.pop() else {
                        whole += 1.0;
                        break;
                    };
                    if last + 1 < radix {
                        after.push(last + 1);
                        break;
                    }
                }
                break;
            }
            if fraction < delta {
                break;
            }
        }
    }
    let mut before = Vec::new();
    while (whole.to_bits() >> 52 & 0x7ff) as i32 > 1075 {
        whole /= base;
        before.push('0');
    }
    loop {
        let rest = whole % base;
        before.push(digit(rest as u32));
        whole = (whole - rest) / base;
        if whole <= 0.0 {
            break;
        }
    }
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    out.extend(before.iter().rev());
    if !after.is_empty() {
        out.push('.');
        out.extend(after.into_iter().map(digit));
    }
    out
}

/// Reports whether a code unit is white space or ends a line.
pub fn is_space(unit: u16) -> bool {
    matches!(
        unit,
        9..=13
            | 32
            | 0xa0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
            | 0xfeff
    )
}

/// Returns the range without white space at the start and end.
pub fn trim(chars: Chars) -> (usize, usize) {
    let start = chars.units().position(|unit| !is_space(unit));
    let Some(start) = start else {
        return (chars.len(), chars.len());
    };
    let last = chars.units().rposition(|unit| !is_space(unit));
    (start, last.map_or(start, |last| last + 1))
}

/// Returns the number at the start of text in the form of a decimal literal,
/// with its length.
pub fn parse_decimal(text: &[u8]) -> Option<(f64, usize)> {
    let mut at = usize::from(matches!(text.first(), Some(b'+' | b'-')));
    if text[at..].starts_with(b"Infinity") {
        let value = if text[0] == b'-' {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        return Some((value, at + 8));
    }
    let digits = |from: usize| {
        text[from..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let whole = digits(at);
    at += whole;
    let mut fraction = 0;
    if text.get(at) == Some(&b'.') {
        fraction = digits(at + 1);
        if whole + fraction > 0 {
            at += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return None;
    }
    if matches!(text.get(at), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(text.get(at + 1), Some(b'+' | b'-')));
        let count = digits(at + 1 + sign);
        if count > 0 {
            at += 1 + sign + count;
        }
    }
    let value = std::str::from_utf8(&text[..at]).ok()?.parse().ok()?;
    Some((value, at))
}

/// Returns the number a string stands for when it is used as one.
pub fn parse(chars: Chars) -> f64 {
    let (start, end) = trim(chars);
    if start == end {
        return 0.0;
    }
    let text: Vec<u8> = match chars.slice(start, end) {
        Chars::Latin1(chars) => chars.to_vec(),
        Chars::Wide(units) => {
            if units.iter().any(|unit| *unit > 127) {
                return f64::NAN;
            }
            units.iter().map(|unit| *unit as u8).collect()
        }
    };
    if text.len() > 2 && text[0] == b'0' {
        let base = match text[1] | 32 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 0,
        };
        if base != 0 {
            let digits = String::from_utf8_lossy(&text[2..]);
            if !digits.chars().all(|c| c.is_digit(base)) {
                return f64::NAN;
            }
            return crate::syntax::lexer::parse_digits(&digits, base);
        }
    }
    match parse_decimal(&text) {
        Some((value, length)) if length == text.len() => value,
        _ => f64::NAN,
    }
}

/// Returns a number as a 32-bit integer the way bit operators see it.
#[inline]
pub fn to_int32(value: f64) -> i32 {
    let int = value as i32;
    if f64::from(int) == value {
        return int;
    }
    wrap_int32(value)
}

/// Returns the low 32 bits of a number that is no small integer.
#[cold]
fn wrap_int32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let bits = value.to_bits();
    let exponent = (bits >> 52 & 0x7ff) as i32 - 1075;
    let mantissa = (bits & ((1 << 52) - 1)) | 1 << 52;
    let magnitude = match exponent {
        ..=-53 => 0,
        -52..0 => mantissa >> -exponent,
        0..32 => mantissa << exponent,
        _ => 0,
    } as i32;
    if value < 0.0 {
        magnitude.wrapping_neg()
    } else {
        magnitude
    }
}

/// Raises a number to a power the way the language does.
pub fn power(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        return f64::NAN;
    }
    base.powf(exponent)
}

/// Returns the remainder of a division, with the sign of the first number.
#[inline]
pub fn remainder(left: f64, right: f64) -> f64 {
    left % right
}

#[cfg(test)]
mod tests {
    use super::{parse, to_exponential, to_fixed, to_int32, to_precision, to_radix, to_string};
    use crate::string::Chars;

    #[test]
    fn numbers_are_written_as_the_language_does() {
        for (value, text) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.5, "1.5"),
            (100.0, "100"),
            (1e21, "1e+21"),
            (123_456_789_012_345_680_000.0, "123456789012345680000"),
            (1e-6, "0.000001"),
            (1e-7, "1e-7"),
            (1.25e-9, "1.25e-9"),
            (-1.7976931348623157e308, "-1.7976931348623157e+308"),
            (5e-324, "5e-324"),
            (0.1 + 0.2, "0.30000000000000004"),
        ] {
            assert_eq!(to_string(value), text);
        }
    }

    #[test]
    fn digits_are_rounded_up_in_the_middle() {
        assert_eq!(to_fixed(0.5, 0), "1");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(1.45, 1), "1.4");
        assert_eq!(to_fixed(-1.5, 0), "-2");
        assert_eq!(to_fixed(9.5, 0), "10");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(123.456, 2), "123.46");
        assert_eq!(to_precision(1.25, 2), "1.3");
        assert_eq!(to_precision(123_456.0, 2), "1.2e+5");
        assert_eq!(to_precision(0.000_001, 2), "0.0000010");
        assert_eq!(to_precision(25.0, 1), "3e+1");
        assert_eq!(to_exponential(12345.0, Some(3)), "1.235e+4");
        assert_eq!(to_exponential(0.0, Some(2)), "0.00e+0");
        assert_eq!(to_exponential(123.0, None), "1.23e+2");
    }

    #[test]
    fn other_bases() {
        assert_eq!(to_radix(255.0, 16), "ff");
        assert_eq!(to_radix(-0.5, 2), "-0.1");
        assert_eq!(to_radix(0.1, 3), "0.0022002200220022002200220022002201");
        assert_eq!(to_radix(1e21, 16), "3635c9adc5dea00000");
    }

    #[test]
    fn text_is_read() {
        let read = |text: &str| parse(Chars::Latin1(text.as_bytes()));
        assert_eq!(read("  12.5e1\n"), 125.0);
        assert_eq!(read(""), 0.0);
        assert_eq!(read("0x10"), 16.0);
        assert_eq!(read("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(read(".5"), 0.5);
        assert_eq!(read("5."), 5.0);
        for text in ["1x", "0x", "-0x1", "1e", "inf", ".", "1_0", "+-1"] {
            assert!(read(text).is_nan(), "{text}");
        }
    }

    #[test]
    fn integers_wrap() {
        assert_eq!(to_int32(4_294_967_296.0), 0);
        assert_eq!(to_int32(2_147_483_648.0), i32::MIN);
        assert_eq!(to_int32(-2_147_483_649.0), i32::MAX);
        assert_eq!(to_int32(-1.9), -1);
        assert_eq!(to_int32(f64::NAN), 0);
        assert_eq!(to_int32(1e300), 0);
        assert_eq!(to_int32(9_007_199_254_740_993.0), 0);
    }
}
