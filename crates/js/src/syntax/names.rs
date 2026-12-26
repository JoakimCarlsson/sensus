//! Names and strings of a script, each stored once.

use super::arena::Arena;
use dom::FastMap;

/// A name or string of a script by its number.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Name(pub u32);

/// Declares names whose numbers are fixed.
macro_rules! known {
    ($($id:ident $text:literal),* $(,)?) => {
        /// The position of each known name.
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Position { $($id),* }

        /// Names whose numbers are the same in every script.
        #[allow(non_upper_case_globals, missing_docs)]
        pub mod known {
            use super::{Name, Position};
            $(pub const $id: Name = Name(Position::$id as u32);)*
        }

        /// The texts of the known names in order.
        const TEXTS: &[&str] = &[$($text),*];
    };
}

known! {
    EMPTY "", ARGUMENTS "arguments", EVAL "eval", THIS "this", NEW_TARGET "new.target",
    HOME "%home", FUNCTION "%function", UNDEFINED "undefined", LET "let", STATIC "static",
    ASYNC "async", OF "of", GET "get", SET "set", AWAIT "await", YIELD "yield", AS "as",
    FROM "from", META "meta", TARGET "target", DEFER "defer", SOURCE "source", USING "using",
    IMPLEMENTS "implements", INTERFACE "interface", PACKAGE "package", PRIVATE "private",
    PROTECTED "protected", PUBLIC "public", CONSTRUCTOR "constructor", PROTOTYPE "prototype",
    PROTO "__proto__", NAME "name", LENGTH "length", DEFAULT "default", STAR_DEFAULT "*default*",
    USE_STRICT "use strict", PRIVATE_CONSTRUCTOR "#constructor", FIELDS "%fields",
    ACCESSOR "accessor", TYPE "type", WITH "with", STAR "*", ANONYMOUS "anonymous",
}

/// The names and strings of one script, as WTF-8.
pub struct Names<'a> {
    /// Holds texts that are not in the source.
    arena: &'a Arena,
    /// The texts by number.
    texts: Vec<&'a [u8]>,
    /// The numbers by text.
    numbers: FastMap<&'a [u8], u32>,
}

impl<'a> Names<'a> {
    /// Creates a table with only the known names.
    pub fn new(arena: &'a Arena) -> Self {
        let texts: Vec<&'a [u8]> = TEXTS.iter().map(|text| text.as_bytes()).collect();
        let numbers = texts.iter().copied().zip(0..).collect();
        Names {
            arena,
            texts,
            numbers,
        }
    }

    /// Returns the number of a text that lives as long as the table.
    #[inline]
    pub fn add(&mut self, text: &'a [u8]) -> Name {
        let next = self.texts.len() as u32;
        let number = *self.numbers.entry(text).or_insert(next);
        if number == next {
            self.texts.push(text);
        }
        Name(number)
    }

    /// Returns the number of a text that is copied if it is new.
    pub fn copy(&mut self, text: &[u8]) -> Name {
        if let Some(number) = self.numbers.get(text) {
            return Name(*number);
        }
        self.add(self.arena.add_slice(text))
    }

    /// Returns the text of a name.
    pub fn text(&self, name: Name) -> &'a [u8] {
        self.texts[name.0 as usize]
    }

    /// Returns the text of a name for messages.
    pub fn display(&self, name: Name) -> String {
        String::from_utf8_lossy(self.text(name)).into_owned()
    }

    /// Returns all texts by number.
    pub fn into_texts(self) -> Vec<&'a [u8]> {
        self.texts
    }
}

/// Appends a code point as WTF-8, joining it with a lone surrogate at the end
/// if both make a pair.
pub fn push_code_point(out: &mut Vec<u8>, c: u32) {
    if let Some(c) = char::from_u32(c) {
        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        return;
    }
    if (0xdc00..=0xdfff).contains(&c)
        && let [.., 0xed, second @ 0xa0..=0xaf, third] = out[..]
    {
        let high = 0xd000 | (u32::from(second) & 63) << 6 | (u32::from(third) & 63);
        out.truncate(out.len() - 3);
        push_code_point(out, 0x10000 + ((high - 0xd800) << 10) + (c - 0xdc00));
        return;
    }
    let part = |shift: u32| (c >> shift & 63) as u8 | 0x80;
    out.extend_from_slice(&[0xe0 | (c >> 12) as u8, part(6), part(0)]);
}

/// Reads the code point at the start of WTF-8 text. Returns it with its length.
#[inline]
pub fn decode_code_point(text: &[u8]) -> Option<(u32, usize)> {
    let first = u32::from(*text.first()?);
    let part = |at: usize| u32::from(text.get(at).copied().unwrap_or(0)) & 63;
    Some(match first {
        0..0x80 => (first, 1),
        0x80..0xe0 => ((first & 31) << 6 | part(1), 2),
        0xe0..0xf0 => ((first & 15) << 12 | part(1) << 6 | part(2), 3),
        _ => (
            (first & 7) << 18 | part(1) << 12 | part(2) << 6 | part(3),
            4,
        ),
    })
}

/// Turns UTF-16 into WTF-8.
pub fn encode_wtf8(units: impl IntoIterator<Item = u16>) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in units {
        if unit < 0x80 {
            out.push(unit as u8);
        } else {
            push_code_point(&mut out, unit.into());
        }
    }
    out
}

/// Turns WTF-8 into UTF-16.
pub fn decode_wtf8(text: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((c, length)) = decode_code_point(rest) {
        if c > 0xffff {
            out.push(0xd800 + ((c - 0x10000) >> 10) as u16);
            out.push(0xdc00 + (c & 0x3ff) as u16);
        } else {
            out.push(c as u16);
        }
        rest = &rest[length.min(rest.len())..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Names, decode_wtf8, encode_wtf8, known, push_code_point};
    use crate::syntax::arena::Arena;

    #[test]
    fn names_are_stored_once() {
        let arena = Arena::default();
        let mut names = Names::new(&arena);
        assert_eq!(names.add(b"eval"), known::EVAL);
        let first = names.copy(b"x");
        assert_eq!(names.add(b"x"), first);
        assert_eq!(names.text(first), b"x");
    }

    #[test]
    fn surrogates_are_kept_and_joined() {
        let units = [0x61, 0xd83d, 0xde00, 0xd800, 0xe9];
        let text = encode_wtf8(units);
        assert_eq!(decode_wtf8(&text), units);
        let mut out = Vec::new();
        push_code_point(&mut out, 0xd83d);
        push_code_point(&mut out, 0xde00);
        assert_eq!(out, "😀".as_bytes());
    }
}
