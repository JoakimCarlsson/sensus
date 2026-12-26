//! Domain names with characters outside ASCII, as UTS 46 processes them.

use crate::normalize::{Form, normalize};
use crate::property::{
    BidiClass, JoiningType, bidi_class, category, combining_class, joining_type, last_not_above,
    word,
};

static RANGES: &[u8] = include_bytes!("data/idna.bin");
static TEXT: &str = include_str!("data/idna.txt");

const VALID: u32 = 0xfd;
const IGNORED: u32 = 0xfe;
const DISALLOWED: u32 = 0xff;

/// Returns the entry of a character in the mapping table.
fn entry(c: char) -> u32 {
    let at = last_not_above(RANGES.len() / 8, c.into(), |at| word(RANGES, at * 2));
    word(RANGES, at * 2 + 1)
}

/// Converts a domain name to its ASCII form, or returns `None` when it is not
/// valid. The rules are those of the URL standard.
pub fn domain_to_ascii(domain: &str) -> Option<String> {
    let lower = domain.to_ascii_lowercase();
    if lower.is_ascii() {
        return Some(lower);
    }
    let (labels, valid) = process(&lower);
    if !valid {
        return None;
    }
    let mut out = String::new();
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            out.push('.');
        }
        if label.is_ascii() {
            out.push_str(label);
        } else {
            out.push_str("xn--");
            out.push_str(&punycode(label)?);
        }
    }
    Some(out)
}

/// Converts a domain name to the form shown to people. Labels that are not
/// valid stay as they are.
pub fn domain_to_unicode(domain: &str) -> String {
    process(&domain.to_ascii_lowercase()).0.join(".")
}

/// Maps and splits a domain name. Returns the labels and whether all are
/// valid.
fn process(domain: &str) -> (Vec<String>, bool) {
    let mut valid = true;
    let mut mapped = String::with_capacity(domain.len());
    for c in domain.chars() {
        let entry = entry(c);
        match entry & 0xff {
            VALID | DISALLOWED => mapped.push(c),
            IGNORED => {}
            length => {
                let start = (entry >> 8) as usize;
                mapped.push_str(&TEXT[start..start + length as usize]);
            }
        }
    }
    let mapped = normalize(&mapped, Form::Nfc);
    let mut labels = Vec::new();
    for label in mapped.split('.') {
        let Some(encoded) = label.strip_prefix("xn--") else {
            valid &= is_valid(label);
            labels.push(label.to_string());
            continue;
        };
        match from_punycode(encoded) {
            Some(decoded) if !decoded.is_empty() && !decoded.is_ascii() => {
                valid &= is_valid(&decoded) && normalize(&decoded, Form::Nfc) == decoded;
                labels.push(decoded);
            }
            _ => {
                valid = false;
                labels.push(label.to_string());
            }
        }
    }
    let rtl = labels.iter().any(|label| {
        label
            .chars()
            .any(|c| matches!(bidi_class(c), BidiClass::R | BidiClass::AL | BidiClass::AN))
    });
    if rtl {
        valid &= labels.iter().all(|label| follows_bidi_rule(label));
    }
    (labels, valid)
}

/// Reports whether a label holds only allowed characters in allowed places.
fn is_valid(label: &str) -> bool {
    let Some(first) = label.chars().next() else {
        return true;
    };
    !category(first).is_mark()
        && label.chars().all(|c| entry(c) & 0xff == VALID && c != '.')
        && joiners_fit(label)
}

/// Reports whether zero-width joiners stand where they have a meaning.
fn joiners_fit(label: &str) -> bool {
    const VIRAMA: u8 = 9;
    let chars: Vec<char> = label.chars().collect();
    for (at, c) in chars.iter().enumerate() {
        if !matches!(c, '\u{200c}' | '\u{200d}') {
            continue;
        }
        if at > 0 && combining_class(chars[at - 1]) == VIRAMA {
            continue;
        }
        if *c == '\u{200d}' {
            return false;
        }
        let solid = |c: &&char| joining_type(**c) != JoiningType::Transparent;
        let before = chars[..at].iter().rev().find(solid);
        let after = chars[at + 1..].iter().find(solid);
        let joins = before
            .is_some_and(|c| matches!(joining_type(*c), JoiningType::Left | JoiningType::Dual))
            && after.is_some_and(|c| {
                matches!(joining_type(*c), JoiningType::Right | JoiningType::Dual)
            });
        if !joins {
            return false;
        }
    }
    true
}

/// Checks a label of a right-to-left domain name against RFC 5893.
fn follows_bidi_rule(label: &str) -> bool {
    use BidiClass::{AL, AN, BN, CS, EN, ES, ET, L, NSM, ON, R};
    let classes: Vec<BidiClass> = label.chars().map(bidi_class).collect();
    let Some(first) = classes.first() else {
        return true;
    };
    let last = classes.iter().rev().find(|class| **class != NSM);
    match first {
        R | AL => {
            let has = |wanted: BidiClass| classes.contains(&wanted);
            classes
                .iter()
                .all(|class| matches!(class, R | AL | AN | EN | ES | CS | ET | ON | BN | NSM))
                && matches!(last, Some(R | AL | EN | AN))
                && !(has(EN) && has(AN))
        }
        L => {
            classes
                .iter()
                .all(|class| matches!(class, L | EN | ES | CS | ET | ON | BN | NSM))
                && matches!(last, Some(L | EN))
        }
        _ => false,
    }
}

const BASE: u32 = 36;
const THRESHOLD_MIN: u32 = 1;
const THRESHOLD_MAX: u32 = 26;

/// Adapts the bias of a Punycode string.
fn adapt(delta: u32, count: u32, first: bool) -> u32 {
    let mut delta = if first { delta / 700 } else { delta / 2 };
    delta += delta / count;
    let mut k = 0;
    while delta > (BASE - THRESHOLD_MIN) * THRESHOLD_MAX / 2 {
        delta /= BASE - THRESHOLD_MIN;
        k += BASE;
    }
    k + (BASE - THRESHOLD_MIN + 1) * delta / (delta + 38)
}

/// Returns the threshold for a digit at position `k`.
fn threshold(k: u32, bias: u32) -> u32 {
    k.saturating_sub(bias).clamp(THRESHOLD_MIN, THRESHOLD_MAX)
}

/// Encodes a label in Punycode without its prefix.
fn punycode(label: &str) -> Option<String> {
    let mut out: String = label.chars().filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    let total = label.chars().count() as u32;
    if basic > 0 {
        out.push('-');
    }
    let digit = |value: u32| char::from_digit_lower(value);
    let (mut n, mut delta, mut bias, mut handled) = (128, 0u32, 72, basic);
    while handled < total {
        let next = label
            .chars()
            .map(u32::from)
            .filter(|code| *code >= n)
            .min()?;
        delta = delta.checked_add((next - n).checked_mul(handled + 1)?)?;
        n = next;
        for c in label.chars().map(u32::from) {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c != n {
                continue;
            }
            let mut q = delta;
            let mut k = BASE;
            loop {
                let t = threshold(k, bias);
                if q < t {
                    break;
                }
                out.push(digit(t + (q - t) % (BASE - t)));
                q = (q - t) / (BASE - t);
                k += BASE;
            }
            out.push(digit(q));
            bias = adapt(delta, handled + 1, handled == basic);
            delta = 0;
            handled += 1;
        }
        delta = delta.checked_add(1)?;
        n += 1;
    }
    Some(out)
}

/// Turns numbers into the digits of Punycode.
trait PunycodeDigit {
    /// Returns the digit for a value below 36.
    fn from_digit_lower(value: u32) -> char;
}

impl PunycodeDigit for char {
    fn from_digit_lower(value: u32) -> char {
        if value < 26 {
            (b'a' + value as u8) as char
        } else {
            (b'0' + (value - 26) as u8) as char
        }
    }
}

/// Decodes Punycode without its prefix.
fn from_punycode(text: &str) -> Option<String> {
    if !text.is_ascii() {
        return None;
    }
    let (basic, digits) = text.rsplit_once('-').unwrap_or(("", text));
    let mut out: Vec<char> = basic.chars().collect();
    let (mut n, mut i, mut bias) = (128u32, 0u32, 72);
    let mut bytes = digits.bytes();
    while bytes.len() > 0 {
        let start = i;
        let mut weight = 1u32;
        let mut k = BASE;
        loop {
            let digit = match bytes.next()? {
                byte @ b'a'..=b'z' => u32::from(byte - b'a'),
                byte @ b'A'..=b'Z' => u32::from(byte - b'A'),
                byte @ b'0'..=b'9' => u32::from(byte - b'0') + 26,
                _ => return None,
            };
            i = i.checked_add(digit.checked_mul(weight)?)?;
            let t = threshold(k, bias);
            if digit < t {
                break;
            }
            weight = weight.checked_mul(BASE - t)?;
            k += BASE;
        }
        let count = out.len() as u32 + 1;
        bias = adapt(i - start, count, start == 0);
        n = n.checked_add(i / count)?;
        i %= count;
        out.insert(i as usize, char::from_u32(n)?);
        i += 1;
    }
    Some(out.into_iter().collect())
}
