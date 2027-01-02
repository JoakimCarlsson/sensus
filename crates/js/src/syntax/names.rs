//! Names and strings of a script, each stored once.

use super::arena::Arena;
use super::lexer::{KEYWORDS, Kind};
use dom::FastHasher;
use std::hash::Hasher;
use std::sync::OnceLock;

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

/// The hashes of texts and their numbers by hash.
#[derive(Clone)]
struct Index {
    /// The hash of each text.
    hashes: Vec<u32>,
    /// The number after that of a text at the first free place from its hash on,
    /// 0 where nothing is. The size is a power of two.
    places: Vec<u32>,
    /// The number after that of the text of each single byte, 0 if there is none.
    letters: [u32; 128],
}

/// What all tables start with: the known names and the reserved words.
struct Start {
    /// The texts.
    texts: Vec<&'static [u8]>,
    /// The kind of token each of them is as a name.
    kinds: Vec<Kind>,
    /// Where they are.
    index: Index,
}

/// Returns what all tables start with.
fn start() -> &'static Start {
    static START: OnceLock<Start> = OnceLock::new();
    START.get_or_init(|| {
        let mut texts: Vec<&'static [u8]> = TEXTS.iter().map(|text| text.as_bytes()).collect();
        for (word, _) in KEYWORDS {
            if !texts.contains(&word.as_bytes()) {
                texts.push(word.as_bytes());
            }
        }
        let kind_of = |text: &&[u8]| {
            let known = KEYWORDS.iter().find(|(word, _)| word.as_bytes() == *text);
            known.map_or(Kind::Ident, |(_, kind)| *kind)
        };
        let mut index = Index {
            hashes: Vec::new(),
            places: vec![0; 256],
            letters: [0; 128],
        };
        for text in &texts {
            index.push(text, hash(text));
        }
        Start {
            kinds: texts.iter().map(kind_of).collect(),
            texts,
            index,
        }
    })
}

/// Returns the hash of a text.
#[inline]
fn hash(text: &[u8]) -> u32 {
    let mut hasher = FastHasher::default();
    hasher.write_usize(text.len());
    match (text.first_chunk::<8>(), text.last_chunk::<8>()) {
        (Some(first), Some(last)) if text.len() <= 16 => {
            hasher.write_u64(u64::from_le_bytes(*first));
            hasher.write_u64(u64::from_le_bytes(*last));
        }
        (None, _) => {
            let word = text
                .iter()
                .fold(0, |word, byte| word << 8 | u64::from(*byte));
            hasher.write_u64(word);
        }
        _ => hasher.write(text),
    }
    (hasher.finish() >> 20) as u32
}

impl Index {
    /// Adds the text after the last one.
    fn push(&mut self, text: &[u8], hash: u32) {
        self.hashes.push(hash);
        let number = self.hashes.len() as u32;
        if let [letter @ 0..128] = text {
            self.letters[usize::from(*letter)] = number;
        }
        if self.hashes.len() * 2 > self.places.len() {
            self.places = vec![0; self.places.len() * 4];
            for number in 1..=number {
                self.place(number);
            }
        } else {
            self.place(number);
        }
    }

    /// Notes the place of a text by the number after its own.
    fn place(&mut self, number: u32) {
        let mask = self.places.len() - 1;
        let mut at = self.hashes[number as usize - 1] as usize & mask;
        while self.places[at] != 0 {
            at = (at + 1) & mask;
        }
        self.places[at] = number;
    }
}

/// The names and strings of one script, as WTF-8.
pub struct Names<'a> {
    /// Holds texts that are not in the source.
    arena: &'a Arena,
    /// The texts by number.
    texts: Vec<&'a [u8]>,
    /// The numbers by text.
    index: Index,
}

impl<'a> Names<'a> {
    /// Creates a table with only the known names.
    pub fn new(arena: &'a Arena) -> Self {
        let start = start();
        Names {
            arena,
            texts: start.texts.clone(),
            index: start.index.clone(),
        }
    }

    /// Returns the kind of token a name without escapes is.
    #[inline]
    pub fn kind(name: Name) -> Kind {
        let kinds = &start().kinds;
        kinds.get(name.0 as usize).copied().unwrap_or(Kind::Ident)
    }

    /// Returns the number of a text with a hash if it is known.
    #[inline]
    fn find(&self, text: &[u8], hash: u32) -> Option<Name> {
        let mask = self.index.places.len() - 1;
        let mut at = hash as usize & mask;
        loop {
            let number = self.index.places[at].checked_sub(1)?;
            let index = number as usize;
            if self.index.hashes[index] == hash && self.texts[index] == text {
                return Some(Name(number));
            }
            at = (at + 1) & mask;
        }
    }

    /// Returns the number of a text that lives as long as the table.
    #[inline]
    pub fn add(&mut self, text: &'a [u8]) -> Name {
        if let [letter @ 0..128] = text
            && let Some(number) = self.index.letters[usize::from(*letter)].checked_sub(1)
        {
            return Name(number);
        }
        let hash = hash(text);
        if let Some(name) = self.find(text, hash) {
            return name;
        }
        self.texts.push(text);
        self.index.push(text, hash);
        Name(self.texts.len() as u32 - 1)
    }

    /// Returns the number of a text that is copied if it is new.
    pub fn copy(&mut self, text: &[u8]) -> Name {
        if let Some(name) = self.find(text, hash(text)) {
            return name;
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
