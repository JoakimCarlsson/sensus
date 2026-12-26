//! Symbols and the keys of properties.

use crate::string::{Chars, JsStr, Str};
use crate::value::{Kind, Value};
use gc::{Gc, Heap, Marker, Trace, Weak};
use std::cell::{Cell, RefCell};
use std::num::NonZeroU64;

/// Set in keys that are an index.
const INDEX: u64 = 0xfffe << 48;

/// What a symbol is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SymbolUse {
    /// Made by `Symbol()` or known from the start.
    Plain,
    /// Made by `Symbol.for()`.
    Registered,
    /// A private name of a class.
    Private,
}

/// A symbol on the heap.
#[repr(C)]
pub struct Symbol {
    /// Always [`Kind::Symbol`].
    kind: Kind,
    /// What it is for.
    pub usage: SymbolUse,
    /// The description.
    pub description: Option<JsStr>,
}

/// A pointer to a symbol.
pub type Sym = Gc<Symbol>;

impl Symbol {
    /// Makes a symbol.
    pub fn new(heap: &Heap, description: Option<JsStr>, usage: SymbolUse) -> Sym {
        heap.alloc(Symbol {
            kind: Kind::Symbol,
            usage,
            description,
        })
    }
}

unsafe impl Trace for Symbol {
    fn trace(&self, marker: &mut Marker) {
        self.description.trace(marker);
    }
}

/// The key of a property: an index below 2^32 - 1, an atom or a symbol.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Key(NonZeroU64);

impl Key {
    /// Makes a key from an index, which must be below 2^32 - 1.
    #[inline(always)]
    pub const fn index(index: u32) -> Key {
        unsafe { Key(NonZeroU64::new_unchecked(INDEX | index as u64)) }
    }

    /// Makes a key from a symbol.
    #[inline(always)]
    pub fn symbol(symbol: Sym) -> Key {
        unsafe { Key(NonZeroU64::new_unchecked(symbol.as_ptr() as u64)) }
    }

    /// Makes a key from an atom that is not an index.
    #[inline(always)]
    fn atom(atom: JsStr) -> Key {
        unsafe { Key(NonZeroU64::new_unchecked(atom.as_ptr() as u64)) }
    }

    /// Returns the bits.
    #[inline(always)]
    pub fn bits(self) -> u64 {
        self.0.get()
    }

    /// Returns the index.
    #[inline(always)]
    pub fn as_index(self) -> Option<u32> {
        (self.bits() >= INDEX).then_some(self.bits() as u32)
    }

    /// Returns the symbol.
    #[inline]
    pub fn as_symbol(self) -> Option<Sym> {
        if self.as_index().is_some() {
            return None;
        }
        unsafe { Value::cell(Gc::<u8>::from_ptr(self.bits() as *mut u8)) }.as_symbol()
    }

    /// Returns the atom.
    #[inline]
    pub fn as_atom(self) -> Option<JsStr> {
        if self.as_index().is_some() {
            return None;
        }
        unsafe { Value::cell(Gc::<u8>::from_ptr(self.bits() as *mut u8)) }.as_string()
    }

    /// Reports whether the key is a private name.
    pub fn is_private(self) -> bool {
        self.as_symbol()
            .is_some_and(|symbol| symbol.usage == SymbolUse::Private)
    }

    /// Returns the key as programs see it.
    pub fn to_value(self, heap: &Heap) -> Value {
        match self.as_index() {
            Some(index) => Str::from_text(heap, &index.to_string()).into(),
            None => unsafe { Value::cell(Gc::<u8>::from_ptr(self.bits() as *mut u8)) },
        }
    }

    /// Returns the key as text for messages.
    pub fn display(self) -> String {
        if let Some(index) = self.as_index() {
            return index.to_string();
        }
        if let Some(symbol) = self.as_symbol() {
            let text = symbol.description.map(|text| text.to_string());
            let text = text.unwrap_or_default();
            return if symbol.usage == SymbolUse::Private {
                text
            } else {
                format!("Symbol({text})")
            };
        }
        self.as_atom()
            .map(|atom| atom.to_string())
            .unwrap_or_default()
    }

    /// Returns a hash.
    #[inline(always)]
    pub fn hash(self) -> u32 {
        ((self.bits() >> 4 ^ self.bits() << 32).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u32
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}

unsafe impl Trace for Key {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        if self.as_index().is_none() {
            unsafe { marker.mark(Gc::<u8>::from_ptr(self.bits() as *mut u8)) };
        }
    }
}

/// Returns the index that text stands for, if it is one below 2^32 - 1 in its
/// usual form.
pub fn parse_index(chars: Chars) -> Option<u32> {
    let length = chars.len();
    if length == 0 || length > 10 {
        return None;
    }
    let first = chars.at(0);
    if first == u16::from(b'0') {
        return (length == 1).then_some(0);
    }
    let mut value = 0u64;
    for unit in chars.units() {
        let digit = unit.wrapping_sub(u16::from(b'0'));
        if digit > 9 {
            return None;
        }
        value = value * 10 + u64::from(digit);
    }
    (value < u64::from(u32::MAX)).then_some(value as u32)
}

/// Strings that are stored only once, so that comparing them is comparing
/// pointers. Those nobody uses anymore vanish.
pub struct Atoms {
    /// A hash table whose size is a power of two.
    table: RefCell<Vec<Option<JsStr>>>,
    /// Number of atoms.
    count: Cell<usize>,
}

impl Atoms {
    /// Creates an empty table.
    pub fn new(heap: &Heap) -> Gc<Atoms> {
        heap.alloc(Atoms {
            table: RefCell::new(vec![None; 2048]),
            count: Cell::new(0),
        })
    }

    /// Returns the position of an atom or the free one where it belongs.
    #[inline]
    fn position(table: &[Option<JsStr>], hash: u32, chars: Chars) -> usize {
        let mask = table.len() - 1;
        let mut at = hash as usize & mask;
        while let Some(atom) = table[at] {
            if atom.hash() == hash && atom.chars().equals(chars) {
                break;
            }
            at = (at + 1) & mask;
        }
        at
    }

    /// Makes room for another atom.
    fn grow(&self) {
        let mut table = self.table.borrow_mut();
        let size = table.len() * 2;
        let old = std::mem::replace(&mut *table, vec![None; size]);
        for atom in old.into_iter().flatten() {
            Self::place(&mut table, atom);
        }
    }

    /// Puts an atom into a table that does not have it.
    fn place(table: &mut [Option<JsStr>], atom: JsStr) {
        let mask = table.len() - 1;
        let mut at = atom.hash() as usize & mask;
        while table[at].is_some() {
            at = (at + 1) & mask;
        }
        table[at] = Some(atom);
    }

    /// Returns the atom with the given characters, made by `make` if there is
    /// none.
    fn find(&self, hash: u32, chars: Chars, make: impl FnOnce() -> JsStr) -> JsStr {
        let at = Self::position(&self.table.borrow(), hash, chars);
        if let Some(atom) = self.table.borrow()[at] {
            return atom;
        }
        let atom = make();
        atom.hash();
        atom.set_atom();
        self.count.set(self.count.get() + 1);
        if self.count.get() * 2 > self.table.borrow().len() {
            self.grow();
        }
        Self::place(&mut self.table.borrow_mut(), atom);
        atom
    }

    /// Returns the key that characters stand for.
    pub fn key_from_chars(&self, heap: &Heap, chars: Chars) -> Key {
        if let Some(index) = parse_index(chars) {
            return Key::index(index);
        }
        Key::atom(self.find(chars.hash(), chars, || Str::from_chars(heap, chars)))
    }

    /// Returns the key that a string stands for.
    #[inline]
    pub fn key(&self, heap: &Heap, string: JsStr) -> Key {
        if string.is_atom() {
            return Key::atom(string);
        }
        let chars = string.chars();
        if let Some(index) = parse_index(chars) {
            return Key::index(index);
        }
        Key::atom(self.find(string.hash(), chars, || Str::from_chars(heap, chars)))
    }
}

unsafe impl Trace for Atoms {
    fn trace(&self, marker: &mut Marker) {
        marker.defer_weak(self);
    }
}

impl Weak for Atoms {
    fn propagate(&self, _: &mut Marker) -> bool {
        false
    }

    fn clear(&self, marker: &Marker) {
        let mut table = self.table.borrow_mut();
        let size = table.len();
        let is_alive = |atom: &Option<JsStr>| atom.is_some_and(|atom| marker.is_marked(atom));
        let alive = table.iter().filter(|atom| is_alive(atom)).count();
        if alive == self.count.get() {
            return;
        }
        let old = std::mem::replace(&mut *table, vec![None; size]);
        for atom in old.into_iter().filter(is_alive).flatten() {
            Self::place(&mut table, atom);
        }
        self.count.set(alive);
    }
}

#[cfg(test)]
mod tests {
    use super::{Atoms, parse_index};
    use crate::string::{Chars, Str};
    use gc::Heap;
    use std::hint::black_box;

    #[test]
    fn equal_strings_have_the_same_key() {
        let heap = Heap::new();
        let atoms = Atoms::new(&heap);
        let a = atoms.key(&heap, Str::from_text(&heap, "abc"));
        let b = atoms.key_from_chars(&heap, Chars::Latin1(b"abc"));
        assert_eq!(a, b);
        assert_ne!(a, atoms.key(&heap, Str::from_text(&heap, "abd")));
        assert_eq!(
            atoms.key(&heap, Str::from_text(&heap, "17")).as_index(),
            Some(17)
        );
    }

    #[test]
    fn unused_atoms_vanish() {
        let heap = Heap::new();
        let atoms = Atoms::new(&heap);
        let kept = atoms.key(&heap, Str::from_text(&heap, "kept"));
        for number in 0..5000 {
            atoms.key(&heap, Str::from_text(&heap, &format!("name{number}")));
        }
        assert_eq!(atoms.count.get(), 5001);
        heap.collect();
        assert!(atoms.count.get() < 100, "{}", atoms.count.get());
        assert_eq!(
            black_box(kept),
            atoms.key(&heap, Str::from_text(&heap, "kept"))
        );
    }

    #[test]
    fn only_usual_forms_are_indexes() {
        let parse = |text: &str| parse_index(Chars::Latin1(text.as_bytes()));
        assert_eq!(parse("0"), Some(0));
        assert_eq!(parse("4294967294"), Some(u32::MAX - 1));
        for text in ["", "01", "4294967295", "-1", "1.0", "99999999999"] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
