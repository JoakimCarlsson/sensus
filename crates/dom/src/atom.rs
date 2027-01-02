//! Interned names, compared and hashed as numbers.

use crate::names::STATIC;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};

/// An interned string. Equal strings on one thread have equal atoms.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Atom(pub(crate) u32);

/// A quick hasher for short keys that no attacker gains from colliding.
#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

impl FastHasher {
    /// Mixes one word into the state.
    #[inline(always)]
    fn mix(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.mix(u64::from_le_bytes(*chunk));
        }
        if !rest.is_empty() {
            let mut word = [0; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.mix(u64::from_le_bytes(word));
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.mix(value.into());
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.mix(value.into());
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.mix(value);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.mix(value as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
}

/// A map keyed by short trusted keys.
pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;
/// A set of short trusted keys.
pub type FastSet<K> = HashSet<K, BuildHasherDefault<FastHasher>>;

/// The strings interned so far on one thread.
struct Table {
    /// Atom numbers by string.
    numbers: FastMap<&'static str, u32>,
    /// Strings by atom number.
    strings: Vec<&'static str>,
    /// The numbers of their ASCII-lowercase forms by atom number.
    lower: Vec<u32>,
}

impl Table {
    /// Creates a table holding the names known at compile time.
    fn new() -> Self {
        let mut numbers = FastMap::with_capacity_and_hasher(STATIC.len() * 2, Default::default());
        for (number, string) in STATIC.iter().enumerate() {
            numbers.insert(*string, number as u32);
        }
        let mut table = Table {
            numbers,
            strings: STATIC.to_vec(),
            lower: (0..STATIC.len() as u32).collect(),
        };
        for (number, string) in STATIC.iter().enumerate() {
            if has_uppercase(string) {
                table.lower[number] = table.intern(&string.to_ascii_lowercase());
            }
        }
        table
    }

    /// Returns the number of a string, which gets one if it has none.
    fn intern(&mut self, string: &str) -> u32 {
        if let Some(number) = self.numbers.get(string) {
            return *number;
        }
        let lower = has_uppercase(string).then(|| self.intern(&string.to_ascii_lowercase()));
        let number = self.strings.len() as u32;
        let stored: &'static str = Box::leak(string.into());
        self.strings.push(stored);
        self.lower.push(lower.unwrap_or(number));
        self.numbers.insert(stored, number);
        number
    }
}

/// Reports whether a string has ASCII letters that are uppercase.
fn has_uppercase(string: &str) -> bool {
    string.bytes().any(|byte| byte.is_ascii_uppercase())
}
thread_local! {
    static TABLE: RefCell<Table> = RefCell::new(Table::new());
}

impl Atom {
    /// The empty string.
    pub const EMPTY: Atom = Atom(0);

    /// Interns `string`.
    pub fn new(string: &str) -> Atom {
        TABLE.with_borrow_mut(|table| Atom(table.intern(string)))
    }

    /// Returns the atom of `string` if something interned it before.
    pub fn find(string: &str) -> Option<Atom> {
        TABLE.with_borrow(|table| table.numbers.get(string).copied().map(Atom))
    }

    /// Returns the string.
    #[inline]
    pub fn as_str(self) -> &'static str {
        match STATIC.get(self.0 as usize) {
            Some(string) => string,
            None => TABLE.with_borrow(|table| table.strings[self.0 as usize]),
        }
    }

    /// Reports whether this is the empty string.
    #[inline]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns a number unique to this string on this thread.
    #[inline]
    pub fn number(self) -> u32 {
        self.0
    }

    /// Returns the atom of the ASCII-lowercase form.
    pub fn to_lowercase(self) -> Atom {
        TABLE.with_borrow(|table| Atom(table.lower[self.0 as usize]))
    }

    /// Reports whether any of some atoms is this one if the case of ASCII letters
    /// does not matter.
    pub fn is_any_folded(self, others: &[Atom]) -> bool {
        TABLE.with_borrow(|table| {
            let lower = |atom: Atom| table.lower[atom.0 as usize];
            others.iter().any(|other| lower(*other) == lower(self))
        })
    }
}

impl From<&str> for Atom {
    fn from(string: &str) -> Self {
        Atom::new(string)
    }
}

impl PartialEq<str> for Atom {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl fmt::Display for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}
