//! Strings: flat ones, parts of others and concatenations not yet carried out.

use crate::syntax::names::{decode_code_point, encode_wtf8};
use crate::value::Kind;
use gc::{Gc, Heap, Marker, Trace};
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::Cell;
use std::cmp::Ordering;

/// The characters are UTF-16 instead of Latin-1.
const WIDE: u8 = 1;
/// Two strings follow whose characters are the content.
const ROPE: u8 = 2;
/// The characters belong to the string that follows.
const SLICE: u8 = 4;
/// The characters are in memory outside of the heap that belongs to this one.
const OWNED: u8 = 8;
/// The string is the only one with its content among the atoms.
const ATOM: u8 = 16;

/// Shorter concatenations are carried out at once.
const MIN_ROPE: usize = 24;
/// Shorter parts are copied.
const MIN_SLICE: usize = 24;
/// The largest length of a string.
pub const MAX_LENGTH: usize = (1 << 29) - 24;

/// A string on the heap.
#[repr(C)]
pub struct Str {
    /// Always [`Kind::String`].
    kind: Kind,
    /// How the characters are stored.
    flags: Cell<u8>,
    /// Number of UTF-16 code units.
    length: u32,
    /// The hash, or 0 if it is not known yet.
    hash: Cell<u32>,
    /// The characters, or null for a rope.
    data: Cell<*const u8>,
}

/// A pointer to a string.
pub type JsStr = Gc<Str>;

/// The characters of a string.
#[derive(Clone, Copy, Debug)]
pub enum Chars<'s> {
    /// One byte per character, up to U+00FF.
    Latin1(&'s [u8]),
    /// UTF-16.
    Wide(&'s [u16]),
}

/// Runs an expression with the characters as a slice of either type.
#[macro_export]
macro_rules! with_chars {
    ($chars:expr, $slice:ident => $body:expr) => {
        match $chars {
            $crate::string::Chars::Latin1($slice) => $body,
            $crate::string::Chars::Wide($slice) => $body,
        }
    };
}

/// Mixes a value into a hash.
#[inline(always)]
fn mix(hash: u32, value: u32) -> u32 {
    (hash.rotate_left(5) ^ value).wrapping_mul(0x9e37_79b9)
}

/// Returns the hash of code units, which is never 0.
#[inline]
pub fn hash_units(units: impl Iterator<Item = u32>) -> u32 {
    units.fold(0, mix).max(1)
}

impl<'s> Chars<'s> {
    /// Returns the number of code units.
    #[inline(always)]
    pub fn len(self) -> usize {
        with_chars!(self, chars => chars.len())
    }

    /// Reports whether there are none.
    #[inline(always)]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Returns the code unit at a position that must exist.
    #[inline(always)]
    pub fn at(self, index: usize) -> u16 {
        match self {
            Chars::Latin1(chars) => chars[index].into(),
            Chars::Wide(chars) => chars[index],
        }
    }

    /// Returns the code unit at a position.
    #[inline(always)]
    pub fn get(self, index: usize) -> Option<u16> {
        (index < self.len()).then(|| self.at(index))
    }

    /// Returns the code point at a position and its length in code units.
    pub fn code_point(self, index: usize) -> (u32, usize) {
        let first = u32::from(self.at(index));
        if (0xd800..0xdc00).contains(&first)
            && let Some(second @ 0xdc00..=0xdfff) = self.get(index + 1)
        {
            let low = u32::from(second) - 0xdc00;
            return (0x10000 + ((first - 0xd800) << 10) + low, 2);
        }
        (first, 1)
    }

    /// Returns a part.
    pub fn slice(self, start: usize, end: usize) -> Chars<'s> {
        match self {
            Chars::Latin1(chars) => Chars::Latin1(&chars[start..end]),
            Chars::Wide(chars) => Chars::Wide(&chars[start..end]),
        }
    }

    /// Returns all code units.
    pub fn units(self) -> impl DoubleEndedIterator<Item = u16> + ExactSizeIterator + 's {
        (0..self.len()).map(move |index| self.at(index))
    }

    /// Returns all code points; surrogates without a partner stay as they are.
    pub fn code_points(self) -> impl Iterator<Item = u32> + 's {
        let mut at = 0;
        std::iter::from_fn(move || {
            if at >= self.len() {
                return None;
            }
            let (c, length) = self.code_point(at);
            at += length;
            Some(c)
        })
    }

    /// Copies the code units.
    pub fn to_units(self) -> Vec<u16> {
        match self {
            Chars::Latin1(chars) => chars.iter().map(|c| u16::from(*c)).collect(),
            Chars::Wide(chars) => chars.to_vec(),
        }
    }

    /// Returns the hash.
    pub fn hash(self) -> u32 {
        with_chars!(self, chars => hash_units(chars.iter().map(|c| u32::from(*c))))
    }

    /// Reports whether both have the same code units.
    pub fn equals(self, other: Chars) -> bool {
        match (self, other) {
            (Chars::Latin1(a), Chars::Latin1(b)) => a == b,
            (Chars::Wide(a), Chars::Wide(b)) => a == b,
            (Chars::Latin1(a), Chars::Wide(b)) | (Chars::Wide(b), Chars::Latin1(a)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| u16::from(*a) == *b)
            }
        }
    }

    /// Compares by code units.
    pub fn compare(self, other: Chars) -> Ordering {
        match (self, other) {
            (Chars::Latin1(a), Chars::Latin1(b)) => a.cmp(b),
            (Chars::Wide(a), Chars::Wide(b)) => a.cmp(b),
            _ => self.units().cmp(other.units()),
        }
    }

    /// Finds the first place at or after `from` where the other one occurs.
    pub fn find(self, needle: Chars, from: usize) -> Option<usize> {
        let count = needle.len();
        if from + count > self.len() {
            return None;
        }
        if count == 0 {
            return Some(from);
        }
        match (self, needle) {
            (Chars::Latin1(text), Chars::Latin1(needle)) => find_bytes(&text[from..], needle),
            (Chars::Latin1(_), Chars::Wide(wide)) if wide.iter().any(|c| *c > 255) => None,
            _ => {
                let first = needle.at(0);
                let last = self.len() - count - from;
                (0..=last).find(|at| {
                    let at = from + at;
                    self.at(at) == first && self.slice(at, at + count).equals(needle)
                })
            }
        }
        .map(|at| at + from)
    }

    /// Finds the last place at or before `from` where the other one occurs.
    pub fn rfind(self, needle: Chars, from: usize) -> Option<usize> {
        let last = self.len().checked_sub(needle.len())?.min(from);
        (0..=last)
            .rev()
            .find(|at| self.slice(*at, at + needle.len()).equals(needle))
    }

    /// Returns the text with U+FFFD for surrogates without a partner.
    pub fn to_text(self) -> String {
        match self {
            Chars::Latin1(chars) if chars.is_ascii() => {
                unsafe { std::str::from_utf8_unchecked(chars) }.to_owned()
            }
            Chars::Latin1(chars) => chars.iter().map(|c| char::from(*c)).collect(),
            Chars::Wide(chars) => String::from_utf16_lossy(chars),
        }
    }
}

/// Reports whether one of `N` places from `at` on, which must exist, may be
/// where a text with these first and last bytes occurs.
#[inline(always)]
fn may_start<const N: usize>(starts: &[u8], ends: &[u8], at: usize, first: u8, last: u8) -> bool {
    let (Some(starts), Some(ends)) = (starts[at..].first_chunk(), ends[at..].first_chunk()) else {
        return true;
    };
    let (starts, ends): (&[u8; N], &[u8; N]) = (starts, ends);
    starts
        .iter()
        .zip(ends)
        .fold(false, |any, (a, b)| any | ((*a == first) & (*b == last)))
}

/// Finds the first place where bytes occur in others.
fn find_bytes(text: &[u8], needle: &[u8]) -> Option<usize> {
    let (first, last) = (needle[0], needle[needle.len() - 1]);
    let places = (text.len() + 1).checked_sub(needle.len())?;
    let (starts, ends) = (&text[..places], &text[needle.len() - 1..]);
    let is_found = |at: &usize| {
        starts[*at] == first && ends[*at] == last && text[*at..*at + needle.len()] == *needle
    };
    let mut at = 0;
    if places >= 16 {
        if may_start::<16>(starts, ends, 0, first, last)
            && let Some(at) = (0..16).find(is_found)
        {
            return Some(at);
        }
        at = 16;
        while at + 32 <= places {
            if may_start::<32>(starts, ends, at, first, last)
                && let Some(at) = (at..at + 32).find(is_found)
            {
                return Some(at);
            }
            at += 32;
        }
        while at < places {
            let from = at.min(places - 16);
            if may_start::<16>(starts, ends, from, first, last)
                && let Some(at) = (at..from + 16).find(is_found)
            {
                return Some(at);
            }
            at = from + 16;
        }
    }
    (at..places).find(is_found)
}

impl Str {
    /// Allocates a flat string with room for its characters behind it.
    fn allocate(heap: &Heap, length: usize, wide: bool) -> JsStr {
        let size = length << usize::from(wide);
        let cell = Str {
            kind: Kind::String,
            flags: Cell::new(if wide { WIDE } else { 0 }),
            length: length as u32,
            hash: Cell::new(0),
            data: Cell::new(std::ptr::null()),
        };
        let string = heap.alloc_extra(cell, size);
        string.data.set(string.behind().cast());
        string
    }

    /// Returns the address after the cell's own fields.
    #[inline(always)]
    fn behind(&self) -> *mut u8 {
        let start: *const Str = self;
        unsafe { start.add(1).cast_mut().cast() }
    }

    /// Makes a string of Latin-1 characters.
    pub fn latin1(heap: &Heap, chars: &[u8]) -> JsStr {
        let string = Self::allocate(heap, chars.len(), false);
        unsafe {
            string
                .behind()
                .copy_from_nonoverlapping(chars.as_ptr(), chars.len());
        }
        string
    }

    /// Makes a string of UTF-16 code units, stored as Latin-1 if possible.
    pub fn wide(heap: &Heap, units: &[u16]) -> JsStr {
        if units.iter().fold(0, |all, unit| all | unit) < 256 {
            let string = Self::allocate(heap, units.len(), false);
            for (at, unit) in units.iter().enumerate() {
                unsafe { string.behind().add(at).write(*unit as u8) };
            }
            return string;
        }
        let string = Self::allocate(heap, units.len(), true);
        unsafe {
            string
                .behind()
                .cast::<u16>()
                .copy_from_nonoverlapping(units.as_ptr(), units.len());
        }
        string
    }

    /// Makes a string of characters of either kind.
    pub fn from_chars(heap: &Heap, chars: Chars) -> JsStr {
        match chars {
            Chars::Latin1(chars) => Self::latin1(heap, chars),
            Chars::Wide(chars) => Self::wide(heap, chars),
        }
    }

    /// Makes a string of text.
    pub fn from_text(heap: &Heap, text: &str) -> JsStr {
        Self::from_wtf8(heap, text.as_bytes())
    }

    /// Makes a string of text that may have lone surrogates.
    pub fn from_wtf8(heap: &Heap, text: &[u8]) -> JsStr {
        if text.is_ascii() {
            return Self::latin1(heap, text);
        }
        Self::wide(heap, &crate::syntax::names::decode_wtf8(text))
    }

    /// Makes the concatenation of two strings, whose lengths together must not
    /// exceed [`MAX_LENGTH`].
    pub fn concat(heap: &Heap, left: JsStr, right: JsStr) -> JsStr {
        let (first, second) = (left.len(), right.len());
        if first == 0 {
            return right;
        }
        if second == 0 {
            return left;
        }
        let wide = left.is_wide() || right.is_wide();
        let length = first + second;
        if length < MIN_ROPE {
            let string = Self::allocate(heap, length, wide);
            unsafe {
                if wide {
                    let start = string.behind().cast::<u16>();
                    let target = std::slice::from_raw_parts_mut(start, length);
                    left.write_to(&mut target[..first]);
                    right.write_to(&mut target[first..]);
                } else {
                    let target = std::slice::from_raw_parts_mut(string.behind(), length);
                    left.write_to(&mut target[..first]);
                    right.write_to(&mut target[first..]);
                }
            }
            return string;
        }
        let cell = Str {
            kind: Kind::String,
            flags: Cell::new(u8::from(wide)),
            length: length as u32,
            hash: Cell::new(0),
            data: Cell::new(std::ptr::null()),
        };
        let string = heap.alloc_extra(cell, 2 * size_of::<JsStr>());
        unsafe { string.behind().cast::<[JsStr; 2]>().write([left, right]) };
        string.flags.set(ROPE | u8::from(wide));
        string
    }

    /// Makes the concatenation of several strings, which have a length together,
    /// at once.
    pub(crate) fn flat<I: Iterator<Item = JsStr>>(
        heap: &Heap,
        length: usize,
        parts: impl Fn() -> I,
    ) -> JsStr {
        let wide = parts().any(|part| part.is_wide());
        let string = Self::allocate(heap, length, wide);
        let mut done = 0;
        for part in parts() {
            let count = part.len();
            unsafe {
                if wide {
                    let start = string.behind().cast::<u16>().add(done);
                    part.write_to(std::slice::from_raw_parts_mut(start, count));
                } else {
                    let start = string.behind().add(done);
                    part.write_to(std::slice::from_raw_parts_mut(start, count));
                }
            }
            done += count;
        }
        string
    }

    /// Makes a part of a string.
    pub fn substring(heap: &Heap, string: JsStr, start: usize, end: usize) -> JsStr {
        let length = end - start;
        if length == string.len() {
            return string;
        }
        let chars = string.chars().slice(start, end);
        if length < MIN_SLICE {
            return Self::from_chars(heap, chars);
        }
        let mut base = string;
        while base.flags.get() & SLICE != 0 {
            base = unsafe { *base.behind().cast::<JsStr>() };
        }
        let data = match chars {
            Chars::Latin1(chars) => chars.as_ptr(),
            Chars::Wide(chars) => chars.as_ptr().cast(),
        };
        let cell = Str {
            kind: Kind::String,
            flags: Cell::new(string.flags.get() & WIDE),
            length: length as u32,
            hash: Cell::new(0),
            data: Cell::new(data),
        };
        let part = heap.alloc_extra(cell, size_of::<JsStr>());
        unsafe { part.behind().cast::<JsStr>().write(base) };
        part.flags.set(part.flags.get() | SLICE);
        part
    }

    /// Returns the number of code units.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.length as usize
    }

    /// Reports whether the string is empty.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Reports whether the characters are stored as UTF-16.
    #[inline(always)]
    fn is_wide(&self) -> bool {
        self.flags.get() & WIDE != 0
    }

    /// Reports whether the string is an atom.
    #[inline(always)]
    pub(crate) fn is_atom(&self) -> bool {
        self.flags.get() & ATOM != 0
    }

    /// Notes that the string is an atom.
    pub(crate) fn set_atom(&self) {
        self.flags.set(self.flags.get() | ATOM);
    }

    /// Returns the characters.
    #[inline(always)]
    pub fn chars(&self) -> Chars<'_> {
        if self.data.get().is_null() {
            self.flatten();
        }
        let data = self.data.get();
        unsafe {
            if self.is_wide() {
                Chars::Wide(std::slice::from_raw_parts(data.cast(), self.len()))
            } else {
                Chars::Latin1(std::slice::from_raw_parts(data, self.len()))
            }
        }
    }

    /// Returns how the characters of a rope are laid out in memory.
    fn layout(&self) -> Layout {
        let shift = usize::from(self.is_wide());
        unsafe { Layout::from_size_align_unchecked(self.len() << shift, 1 << shift) }
    }

    /// Carries out a concatenation.
    #[cold]
    #[inline(never)]
    fn flatten(&self) {
        let layout = self.layout();
        unsafe {
            let data = alloc(layout);
            if data.is_null() {
                handle_alloc_error(layout);
            }
            if self.is_wide() {
                self.write_to(std::slice::from_raw_parts_mut(
                    data.cast::<u16>(),
                    self.len(),
                ));
            } else {
                self.write_to(std::slice::from_raw_parts_mut(data, self.len()));
            }
            self.data.set(data);
        }
        self.flags.set((self.flags.get() & !ROPE) | OWNED);
        let this: *const Str = self;
        unsafe { Gc::from_ptr(this.cast_mut()) }.add_external(layout.size());
    }

    /// Copies the characters to memory of the same length.
    fn write_to<T: From<u8> + Unit>(&self, target: &mut [T]) {
        let this: *const Str = self;
        let mut pending: Vec<*const Str> = vec![this];
        let mut end = target.len();
        while let Some(part) = pending.pop() {
            let part = unsafe { &*part };
            if part.data.get().is_null() {
                let [left, right] = unsafe { *part.behind().cast::<[JsStr; 2]>() };
                pending.push(left.as_ptr());
                pending.push(right.as_ptr());
                continue;
            }
            let start = end - part.len();
            T::copy(part.chars(), &mut target[start..end]);
            end = start;
        }
    }

    /// Returns the hash of the content.
    #[inline]
    pub fn hash(&self) -> u32 {
        if self.hash.get() == 0 {
            self.hash.set(self.chars().hash());
        }
        self.hash.get()
    }

    /// Reports whether both strings have the same content.
    #[inline]
    pub fn equals(&self, other: &Str) -> bool {
        std::ptr::eq(self, other)
            || (self.length == other.length
                && !(self.is_atom() && other.is_atom())
                && self.chars().equals(other.chars()))
    }

    /// Returns the content as WTF-8.
    pub fn to_wtf8(&self) -> Vec<u8> {
        match self.chars() {
            Chars::Latin1(chars) if chars.is_ascii() => chars.to_vec(),
            chars => encode_wtf8(chars.units()),
        }
    }

    /// Reports whether the content is the given ASCII text.
    pub fn is(&self, text: &str) -> bool {
        self.len() == text.len() && self.chars().equals(Chars::Latin1(text.as_bytes()))
    }
}

impl std::fmt::Display for Str {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.chars().to_text())
    }
}

/// A code unit of either kind.
trait Unit: Copy {
    /// Copies characters to memory of the same length.
    fn copy(from: Chars, to: &mut [Self]);
}

impl Unit for u8 {
    fn copy(from: Chars, to: &mut [u8]) {
        match from {
            Chars::Latin1(chars) => to.copy_from_slice(chars),
            Chars::Wide(chars) => {
                for (to, from) in to.iter_mut().zip(chars) {
                    *to = *from as u8;
                }
            }
        }
    }
}

impl Unit for u16 {
    fn copy(from: Chars, to: &mut [u16]) {
        match from {
            Chars::Latin1(chars) => {
                for (to, from) in to.iter_mut().zip(chars) {
                    *to = (*from).into();
                }
            }
            Chars::Wide(chars) => to.copy_from_slice(chars),
        }
    }
}

unsafe impl Trace for Str {
    fn trace(&self, marker: &mut Marker) {
        let flags = self.flags.get();
        if flags & ROPE != 0 {
            let [left, right] = unsafe { *self.behind().cast::<[JsStr; 2]>() };
            marker.mark(left);
            marker.mark(right);
        } else if flags & SLICE != 0 {
            marker.mark(unsafe { *self.behind().cast::<JsStr>() });
        }
    }
}

impl Drop for Str {
    fn drop(&mut self) {
        if self.flags.get() & OWNED != 0 {
            unsafe { dealloc(self.data.get().cast_mut(), self.layout()) };
        }
    }
}

/// Collects characters, as Latin-1 as long as that is possible.
#[derive(Debug)]
pub enum Builder {
    /// Only characters up to U+00FF so far.
    Latin1(Vec<u8>),
    /// UTF-16.
    Wide(Vec<u16>),
}

impl Default for Builder {
    fn default() -> Self {
        Builder::Latin1(Vec::new())
    }
}

impl Builder {
    /// Creates a builder with room for some characters.
    pub fn with_capacity(capacity: usize) -> Self {
        Builder::Latin1(Vec::with_capacity(capacity))
    }

    /// Returns the number of code units.
    pub fn len(&self) -> usize {
        match self {
            Builder::Latin1(chars) => chars.len(),
            Builder::Wide(chars) => chars.len(),
        }
    }

    /// Reports whether nothing was added.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Switches to UTF-16.
    #[cold]
    fn widen(&mut self) -> &mut Vec<u16> {
        if let Builder::Latin1(chars) = self {
            *self = Builder::Wide(chars.iter().map(|c| u16::from(*c)).collect());
        }
        match self {
            Builder::Wide(chars) => chars,
            Builder::Latin1(_) => unreachable!("was just replaced"),
        }
    }

    /// Adds a code unit.
    #[inline]
    pub fn push(&mut self, unit: u16) {
        match self {
            Builder::Latin1(chars) if unit < 256 => chars.push(unit as u8),
            Builder::Wide(chars) => chars.push(unit),
            Builder::Latin1(_) => self.widen().push(unit),
        }
    }

    /// Adds a code point, which may be a surrogate.
    pub fn push_code_point(&mut self, c: u32) {
        if c > 0xffff {
            self.push(0xd800 + ((c - 0x10000) >> 10) as u16);
            self.push(0xdc00 + (c & 0x3ff) as u16);
        } else {
            self.push(c as u16);
        }
    }

    /// Adds characters.
    pub fn push_chars(&mut self, chars: Chars) {
        match (&mut *self, chars) {
            (Builder::Latin1(to), Chars::Latin1(from)) => to.extend_from_slice(from),
            (Builder::Wide(to), Chars::Wide(from)) => to.extend_from_slice(from),
            (Builder::Wide(to), Chars::Latin1(from)) => {
                to.extend(from.iter().map(|c| u16::from(*c)));
            }
            (Builder::Latin1(_), Chars::Wide(from)) => self.widen().extend_from_slice(from),
        }
    }

    /// Adds text.
    pub fn push_text(&mut self, text: &str) {
        let mut rest = text.as_bytes();
        if rest.is_ascii() {
            return self.push_chars(Chars::Latin1(rest));
        }
        while let Some((c, length)) = decode_code_point(rest) {
            self.push_code_point(c);
            rest = &rest[length..];
        }
    }

    /// Returns the characters.
    pub fn chars(&self) -> Chars<'_> {
        match self {
            Builder::Latin1(chars) => Chars::Latin1(chars),
            Builder::Wide(chars) => Chars::Wide(chars),
        }
    }

    /// Makes a string of what was added.
    pub fn build(&self, heap: &Heap) -> JsStr {
        Str::from_chars(heap, self.chars())
    }
}

#[cfg(test)]
mod tests {
    use super::{Builder, Chars, Str};
    use gc::Heap;

    #[test]
    fn concatenations_are_carried_out_when_needed() {
        let heap = Heap::new();
        let mut string = Str::from_text(&heap, "");
        for part in 0..1000 {
            let part = Str::from_text(&heap, &format!("{part},"));
            string = Str::concat(&heap, string, part);
        }
        let wanted: String = (0..1000).map(|part| format!("{part},")).collect();
        assert_eq!(string.to_string(), wanted);
        let wide = Str::from_text(&heap, "äöü € and so on until it is long");
        let both = Str::concat(&heap, string, wide);
        assert_eq!(both.to_string(), wanted + &wide.to_string());
        assert_eq!(both.hash(), Str::from_text(&heap, &both.to_string()).hash());
    }

    #[test]
    fn parts_share_characters() {
        let heap = Heap::new();
        let string = Str::from_text(&heap, &"0123456789".repeat(10));
        let part = Str::substring(&heap, string, 5, 95);
        let part = Str::substring(&heap, part, 5, 65);
        assert_eq!(part.to_string(), "0123456789".repeat(6));
        assert!(part.equals(&Str::from_text(&heap, &"0123456789".repeat(6))));
        assert_eq!(Str::substring(&heap, string, 3, 5).to_string(), "34");
    }

    #[test]
    fn searches_find_all_forms() {
        let text = Chars::Latin1(b"abcabcabd");
        assert_eq!(text.find(Chars::Latin1(b"abd"), 0), Some(6));
        assert_eq!(text.find(Chars::Latin1(b"abc"), 1), Some(3));
        assert_eq!(text.find(Chars::Latin1(b""), 9), Some(9));
        assert_eq!(text.find(Chars::Latin1(b"x"), 0), None);
        assert_eq!(text.rfind(Chars::Latin1(b"abc"), 9), Some(3));
        let wide: Vec<u16> = "abd".encode_utf16().collect();
        assert_eq!(text.find(Chars::Wide(&wide), 0), Some(6));
    }

    #[test]
    fn searches_find_every_place_of_a_long_text() {
        for count in 1..5 {
            for place in 0..100 {
                let mut text = vec![b'.'; 104];
                text[place..place + count].fill(b'x');
                let needle = vec![b'x'; count];
                let text = Chars::Latin1(&text);
                assert_eq!(text.find(Chars::Latin1(&needle), 0), Some(place));
                assert_eq!(text.find(Chars::Latin1(&needle), place + 1), None);
            }
        }
    }

    #[test]
    fn builders_widen() {
        let heap = Heap::new();
        let mut builder = Builder::default();
        builder.push_text("é");
        assert!(matches!(builder, Builder::Latin1(_)));
        builder.push_text("😀");
        builder.push(0xd800);
        let units: Vec<u16> = builder.build(&heap).chars().units().collect();
        assert_eq!(units, [0xe9, 0xd83d, 0xde00, 0xd800]);
    }
}
