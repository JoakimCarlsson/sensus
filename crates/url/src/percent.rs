//! Percent-encoding.

use encoding::Encoding;

/// Which characters are written as percent signs and digits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Set {
    /// Control characters and everything outside ASCII.
    Control,
    /// The set for fragments.
    Fragment,
    /// The set for queries.
    Query,
    /// The set for queries of special schemes.
    SpecialQuery,
    /// The set for paths.
    Path,
    /// The set for user names and passwords.
    Userinfo,
    /// What `encodeURIComponent` encodes.
    Component,
    /// The set for form data, except that a space becomes `+`.
    Form,
}

impl Set {
    /// Reports whether a byte is encoded.
    pub fn contains(self, byte: u8) -> bool {
        if !(0x20..=0x7e).contains(&byte) {
            return true;
        }
        match self {
            Set::Control => false,
            Set::Fragment => matches!(byte, b' ' | b'"' | b'<' | b'>' | b'`'),
            Set::Query => matches!(byte, b' ' | b'"' | b'#' | b'<' | b'>'),
            Set::SpecialQuery => byte == b'\'' || Set::Query.contains(byte),
            Set::Path => {
                matches!(byte, b'?' | b'^' | b'`' | b'{' | b'}') || Set::Query.contains(byte)
            }
            Set::Userinfo => {
                matches!(
                    byte,
                    b'/' | b':' | b';' | b'=' | b'@' | b'[' | b'\\' | b']' | b'|'
                ) || Set::Path.contains(byte)
            }
            Set::Component => {
                matches!(byte, b'$'..=b'&' | b'+' | b',') || Set::Userinfo.contains(byte)
            }
            Set::Form => {
                matches!(byte, b'!' | b'\''..=b')' | b'~') || Set::Component.contains(byte)
            }
        }
    }
}

/// Appends a byte as a percent sign and two digits.
fn push_byte(out: &mut String, byte: u8) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(DIGITS[usize::from(byte >> 4)] as char);
    out.push(DIGITS[usize::from(byte & 15)] as char);
}

/// Appends `text` to `out`, encoding the bytes in `set`.
pub fn encode(out: &mut String, text: &str, set: Set) {
    for byte in text.bytes() {
        if set.contains(byte) {
            push_byte(out, byte);
        } else {
            out.push(byte as char);
        }
    }
}

/// Appends `text` in an encoding. Characters it lacks become encoded numeric
/// references. With `plus`, a space becomes a plus sign.
pub(crate) fn encode_as(out: &mut String, text: &str, encoding: Encoding, set: Set, plus: bool) {
    let mut missing = Vec::new();
    let bytes = encoding::encode(text, encoding, &mut |c, bytes: &mut Vec<u8>| {
        let start = bytes.len();
        bytes.extend(format!("&#{};", u32::from(c)).bytes());
        missing.push(start..bytes.len());
    });
    for (at, byte) in bytes.iter().enumerate() {
        let reference =
            matches!(byte, b'&' | b'#' | b';') && missing.iter().any(|range| range.contains(&at));
        if plus && *byte == b' ' {
            out.push('+');
        } else if reference || set.contains(*byte) {
            push_byte(out, *byte);
        } else {
            out.push(*byte as char);
        }
    }
}

/// Decodes percent signs followed by two digits.
pub fn decode(text: &[u8]) -> Vec<u8> {
    let digit = |byte: Option<&u8>| byte.and_then(|byte| (*byte as char).to_digit(16));
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at] == b'%'
            && let (Some(high), Some(low)) = (digit(text.get(at + 1)), digit(text.get(at + 2)))
        {
            out.push((high * 16 + low) as u8);
            at += 3;
            continue;
        }
        out.push(text[at]);
        at += 1;
    }
    out
}
