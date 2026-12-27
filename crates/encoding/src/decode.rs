//! Decoding, also of input that arrives in pieces.

use crate::tables::{self, Index};
use crate::{Encoding, Scheme};

/// What stands at the start of some bytes.
enum Unit {
    /// A character made from this many bytes.
    Char(char, usize),
    /// Two characters made from this many bytes.
    Pair(char, char, usize),
    /// No character, such as a change of character set.
    Nothing(usize),
    /// An error that uses up this many bytes.
    Error(usize),
    /// The start of something longer.
    Partial,
}

/// The character set ISO-2022-JP text is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Set {
    Ascii,
    Roman,
    Katakana,
    Double,
}

/// Turns bytes into text piece by piece.
#[derive(Debug)]
pub struct Decoder {
    /// The encoding of the bytes.
    encoding: Encoding,
    /// Bytes of an unfinished character.
    pending: Vec<u8>,
    /// The current set of ISO-2022-JP.
    set: Set,
    /// Whether ISO-2022-JP text just changed its set.
    switched: bool,
    /// Whether the one error of the replacement encoding was reported.
    refused: bool,
}

impl Decoder {
    /// Creates a decoder. It leaves byte order marks alone.
    pub fn new(encoding: Encoding) -> Self {
        Decoder {
            encoding,
            pending: Vec::new(),
            set: Set::Ascii,
            switched: false,
            refused: false,
        }
    }

    /// Returns the encoding of the input.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Appends the text of `bytes` to `out`, with U+FFFD for errors. `last`
    /// says that nothing follows. Returns whether there was no error.
    pub fn decode(&mut self, bytes: &[u8], last: bool, out: &mut String) -> bool {
        if self.pending.is_empty() {
            return self.run(bytes, last, out);
        }
        let mut joined = std::mem::take(&mut self.pending);
        joined.extend_from_slice(bytes);
        self.run(&joined, last, out)
    }

    /// Decodes bytes that continue where the last ones ended.
    fn run(&mut self, bytes: &[u8], last: bool, out: &mut String) -> bool {
        match self.encoding.scheme {
            Scheme::Utf8 => return self.utf8(bytes, last, out),
            Scheme::Replacement => {
                if bytes.is_empty() || self.refused {
                    return true;
                }
                self.refused = true;
                out.push(char::REPLACEMENT_CHARACTER);
                return false;
            }
            _ => {}
        }
        let mut clean = true;
        let mut at = 0;
        while at < bytes.len() {
            let rest = &bytes[at..];
            if self.is_ascii_compatible() {
                let run = rest.iter().position(|byte| *byte >= 0x80);
                let run = run.unwrap_or(rest.len());
                if run > 0 {
                    out.push_str(std::str::from_utf8(&rest[..run]).unwrap_or_default());
                    at += run;
                    continue;
                }
            }
            match self.unit(rest) {
                Unit::Char(c, length) => {
                    out.push(c);
                    at += length;
                }
                Unit::Pair(first, second, length) => {
                    out.push(first);
                    out.push(second);
                    at += length;
                }
                Unit::Nothing(length) => at += length,
                Unit::Error(length) => {
                    out.push(char::REPLACEMENT_CHARACTER);
                    clean = false;
                    at += length;
                }
                Unit::Partial if last => {
                    out.push(char::REPLACEMENT_CHARACTER);
                    clean = false;
                    at += self.partial_length(rest);
                }
                Unit::Partial => {
                    self.pending = rest.to_vec();
                    return clean;
                }
            }
        }
        clean
    }

    /// Returns how much of an unfinished sequence at the very end is one
    /// error.
    fn partial_length(&self, rest: &[u8]) -> usize {
        match self.encoding.scheme {
            Scheme::Iso2022Jp if rest[0] == 0x1b => 1,
            _ => rest.len(),
        }
    }

    /// Reports whether bytes below 0x80 always stand for themselves.
    fn is_ascii_compatible(&self) -> bool {
        !matches!(
            self.encoding.scheme,
            Scheme::Utf16Le | Scheme::Utf16Be | Scheme::Iso2022Jp
        )
    }

    /// Decodes UTF-8.
    fn utf8(&mut self, bytes: &[u8], last: bool, out: &mut String) -> bool {
        let mut rest = bytes;
        let mut clean = true;
        loop {
            let error = match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    return clean;
                }
                Err(error) => error,
            };
            let (valid, broken) = rest.split_at(error.valid_up_to());
            out.push_str(std::str::from_utf8(valid).unwrap_or_default());
            if error.error_len().is_none() && !last {
                self.pending = broken.to_vec();
                return clean;
            }
            clean = false;
            out.push(char::REPLACEMENT_CHARACTER);
            rest = &broken[error.error_len().unwrap_or(broken.len())..];
        }
    }

    /// Decodes what stands at the start of `bytes`, which are not empty.
    fn unit(&mut self, bytes: &[u8]) -> Unit {
        match self.encoding.scheme {
            Scheme::Utf16Le => utf16(bytes, u16::from_le_bytes),
            Scheme::Utf16Be => utf16(bytes, u16::from_be_bytes),
            Scheme::Single(table) => match tables::single(table, bytes[0]) {
                Some(c) => Unit::Char(c, 1),
                None => Unit::Error(1),
            },
            Scheme::Gb(_) => gb18030(bytes),
            Scheme::Big5 => big5(bytes),
            Scheme::EucJp => euc_jp(bytes),
            Scheme::ShiftJis => shift_jis(bytes),
            Scheme::EucKr => euc_kr(bytes),
            Scheme::Iso2022Jp => self.iso_2022_jp(bytes),
            Scheme::UserDefined => {
                let code = 0xf780 + u32::from(bytes[0]) - 0x80;
                Unit::Char(char::from_u32(code).unwrap_or('\u{fffd}'), 1)
            }
            Scheme::Utf8 | Scheme::Replacement => Unit::Error(bytes.len()),
        }
    }

    /// Decodes a unit of ISO-2022-JP.
    fn iso_2022_jp(&mut self, bytes: &[u8]) -> Unit {
        if bytes[0] == 0x1b {
            let set = match bytes[1..] {
                [b'(', b'B', ..] => Set::Ascii,
                [b'(', b'J', ..] => Set::Roman,
                [b'(', b'I', ..] => Set::Katakana,
                [b'$', b'@' | b'B', ..] => Set::Double,
                [] | [b'(' | b'$'] => return Unit::Partial,
                _ => {
                    self.switched = false;
                    return Unit::Error(1);
                }
            };
            self.set = set;
            if std::mem::replace(&mut self.switched, true) {
                return Unit::Error(3);
            }
            return Unit::Nothing(3);
        }
        self.switched = false;
        let byte = bytes[0];
        match (self.set, byte) {
            (Set::Double, 0x21..=0x7e) => match bytes.get(1) {
                None => Unit::Partial,
                Some(trail @ 0x21..=0x7e) => {
                    let pointer = usize::from(byte - 0x21) * 94 + usize::from(trail - 0x21);
                    match Index::Jis0208.get(pointer) {
                        Some(c) => Unit::Char(c, 2),
                        None => Unit::Error(2),
                    }
                }
                Some(0x1b) => Unit::Error(1),
                Some(_) => Unit::Error(2),
            },
            (Set::Double, _) | (_, 0x0e | 0x0f | 0x80..) => Unit::Error(1),
            (Set::Katakana, 0x21..=0x5f) => Unit::Char(katakana(byte - 0x21), 1),
            (Set::Katakana, _) => Unit::Error(1),
            (Set::Roman, 0x5c) => Unit::Char('\u{a5}', 1),
            (Set::Roman, 0x7e) => Unit::Char('\u{203e}', 1),
            _ => Unit::Char(byte.into(), 1),
        }
    }
}

/// Returns a halfwidth katakana character.
fn katakana(offset: u8) -> char {
    char::from_u32(0xff61 + u32::from(offset)).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// Decodes a UTF-16 character whose units `read` assembles.
fn utf16(bytes: &[u8], read: fn([u8; 2]) -> u16) -> Unit {
    let unit = |at: usize| Some(u32::from(read([*bytes.get(at)?, *bytes.get(at + 1)?])));
    let Some(first) = unit(0) else {
        return Unit::Partial;
    };
    match first {
        0xd800..=0xdbff => match unit(2) {
            None => Unit::Partial,
            Some(second @ 0xdc00..=0xdfff) => {
                let code = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                Unit::Char(char::from_u32(code).unwrap_or('\u{fffd}'), 4)
            }
            Some(_) => Unit::Error(2),
        },
        0xdc00..=0xdfff => Unit::Error(2),
        code => Unit::Char(char::from_u32(code).unwrap_or('\u{fffd}'), 2),
    }
}

/// Returns the outcome for a two-byte sequence: a failed one gives an ASCII
/// second byte back.
fn double(found: Option<char>, trail: u8) -> Unit {
    match found {
        Some(c) => Unit::Char(c, 2),
        None if trail < 0x80 => Unit::Error(1),
        None => Unit::Error(2),
    }
}

/// Decodes a unit of GBK or gb18030.
fn gb18030(bytes: &[u8]) -> Unit {
    let lead = bytes[0];
    if lead == 0x80 {
        return Unit::Char('\u{20ac}', 1);
    }
    if lead == 0xff {
        return Unit::Error(1);
    }
    let Some(&second) = bytes.get(1) else {
        return Unit::Partial;
    };
    if second.is_ascii_digit() {
        let Some(&third) = bytes.get(2) else {
            return Unit::Partial;
        };
        if !(0x81..=0xfe).contains(&third) {
            return Unit::Error(1);
        }
        let Some(&fourth) = bytes.get(3) else {
            return Unit::Partial;
        };
        if !fourth.is_ascii_digit() {
            return Unit::Error(1);
        }
        let pointer = ((u32::from(lead) - 0x81) * 10 + u32::from(second) - 0x30) * 1260
            + (u32::from(third) - 0x81) * 10
            + u32::from(fourth)
            - 0x30;
        return match tables::range_char(pointer) {
            Some(c) => Unit::Char(c, 4),
            None => Unit::Error(4),
        };
    }
    let found = matches!(second, 0x40..=0x7e | 0x80..=0xfe)
        .then(|| {
            let offset = if second < 0x7f { 0x40 } else { 0x41 };
            Index::Gb18030.get(usize::from(lead - 0x81) * 190 + usize::from(second - offset))
        })
        .flatten();
    double(found, second)
}

/// Decodes a unit of Big5.
fn big5(bytes: &[u8]) -> Unit {
    let lead = bytes[0];
    if !(0x81..=0xfe).contains(&lead) {
        return Unit::Error(1);
    }
    let Some(&trail) = bytes.get(1) else {
        return Unit::Partial;
    };
    if !matches!(trail, 0x40..=0x7e | 0xa1..=0xfe) {
        return double(None, trail);
    }
    let offset = if trail < 0x7f { 0x40 } else { 0x62 };
    let pointer = usize::from(lead - 0x81) * 157 + usize::from(trail - offset);
    match pointer {
        1133 => Unit::Pair('\u{ca}', '\u{304}', 2),
        1135 => Unit::Pair('\u{ca}', '\u{30c}', 2),
        1164 => Unit::Pair('\u{ea}', '\u{304}', 2),
        1166 => Unit::Pair('\u{ea}', '\u{30c}', 2),
        _ => double(Index::Big5.get(pointer), trail),
    }
}

/// Decodes a unit of EUC-JP.
fn euc_jp(bytes: &[u8]) -> Unit {
    let lead = bytes[0];
    if !matches!(lead, 0x8e | 0x8f | 0xa1..=0xfe) {
        return Unit::Error(1);
    }
    let Some(&second) = bytes.get(1) else {
        return Unit::Partial;
    };
    match (lead, second) {
        (0x8e, 0xa1..=0xdf) => Unit::Char(katakana(second - 0xa1), 2),
        (0x8f, 0xa1..=0xfe) => {
            let Some(&third) = bytes.get(2) else {
                return Unit::Partial;
            };
            let found = (0xa1..=0xfe)
                .contains(&third)
                .then(|| Index::Jis0212.get(jis_pointer(second, third)))
                .flatten();
            match found {
                Some(c) => Unit::Char(c, 3),
                None if third < 0x80 => Unit::Error(2),
                None => Unit::Error(3),
            }
        }
        (0xa1..=0xfe, 0xa1..=0xfe) => double(Index::Jis0208.get(jis_pointer(lead, second)), second),
        _ => double(None, second),
    }
}

/// Returns the pointer of two EUC bytes.
fn jis_pointer(lead: u8, trail: u8) -> usize {
    usize::from(lead - 0xa1) * 94 + usize::from(trail - 0xa1)
}

/// Decodes a unit of Shift_JIS.
fn shift_jis(bytes: &[u8]) -> Unit {
    let lead = bytes[0];
    match lead {
        0x80 => return Unit::Char('\u{80}', 1),
        0xa1..=0xdf => return Unit::Char(katakana(lead - 0xa1), 1),
        0x81..=0x9f | 0xe0..=0xfc => {}
        _ => return Unit::Error(1),
    }
    let Some(&trail) = bytes.get(1) else {
        return Unit::Partial;
    };
    if !matches!(trail, 0x40..=0x7e | 0x80..=0xfc) {
        return double(None, trail);
    }
    let offset = if trail < 0x7f { 0x40 } else { 0x41 };
    let first = if lead < 0xa0 { 0x81 } else { 0xc1 };
    let pointer = usize::from(lead - first) * 188 + usize::from(trail - offset);
    if (8836..=10715).contains(&pointer) {
        let code = 0xe000 - 8836 + pointer as u32;
        return Unit::Char(char::from_u32(code).unwrap_or('\u{fffd}'), 2);
    }
    double(Index::Jis0208.get(pointer), trail)
}

/// Decodes a unit of EUC-KR.
fn euc_kr(bytes: &[u8]) -> Unit {
    let lead = bytes[0];
    if !(0x81..=0xfe).contains(&lead) {
        return Unit::Error(1);
    }
    let Some(&trail) = bytes.get(1) else {
        return Unit::Partial;
    };
    let found = (0x41..=0xfe)
        .contains(&trail)
        .then(|| Index::EucKr.get(usize::from(lead - 0x81) * 190 + usize::from(trail - 0x41)))
        .flatten();
    double(found, trail)
}
