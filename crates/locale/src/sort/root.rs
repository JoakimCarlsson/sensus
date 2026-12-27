//! The weights that languages share.

use super::Element;
use super::rules::Sequences;
use crate::data::text;
use std::collections::HashMap;
use std::sync::OnceLock;

/// Weights of characters that the table lacks start here, in the order of the
/// characters.
pub(super) const IMPLICIT: u32 = 0x1_0000;

/// The weight after all others of the table.
pub(super) const LAST: u32 = 0xffff;

/// The table.
pub(super) struct Root {
    /// The characters with an entry, sorted, where their elements start and how
    /// many there are.
    singles: Vec<(u32, u32, u8)>,
    /// The elements, each in four bytes.
    elements: Vec<u32>,
    /// The sequences that start with a character.
    pub(super) sequences: HashMap<char, Sequences>,
    /// The weights of letters, sorted.
    pub(super) letters: Vec<u32>,
}

/// Puts the weights of the table in four bytes.
fn pack(first: u32, second: u32, third: u32, is_variable: bool) -> u32 {
    first << 16 | second << 6 | third << 1 | u32::from(is_variable)
}

/// Returns the element that was packed.
fn unpack(packed: u32) -> Element {
    let (second, third) = (packed >> 6 & 0x3ff, packed >> 1 & 0x1f);
    Element {
        first: u64::from(packed >> 16) << 32,
        second: second << 16,
        third: third << 16,
        case: if matches!(third, 8..=12 | 14 | 17 | 18 | 29) {
            2
        } else {
            0
        },
        is_variable: packed & 1 == 1,
    }
}

/// Reads an element: how much its weight grew, and the weights that are not the
/// usual ones.
fn read(text: &str, letter: &mut u32) -> u32 {
    let (is_variable, text) = match text.strip_prefix('*') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let mut parts = text.split('.');
    let step = parts.next().unwrap_or_default();
    let first = match step.strip_prefix('+') {
        Some(step) => {
            let step = i32::from_str_radix(step, 36).unwrap_or(0);
            *letter = letter.wrapping_add_signed(step);
            *letter
        }
        None => 0,
    };
    let mut next = |usual| {
        let part = parts.next();
        part.map_or(usual, |part| u32::from_str_radix(part, 36).unwrap_or(0))
    };
    let (second, third) = (next(32), next(2));
    pack(first, second, third, is_variable)
}

impl Root {
    /// Returns the table, which is read on first use.
    pub(super) fn get() -> &'static Root {
        static ROOT: OnceLock<Root> = OnceLock::new();
        ROOT.get_or_init(Root::read)
    }

    /// Reads the table.
    fn read() -> Root {
        let mut root = Root {
            singles: Vec::new(),
            elements: Vec::new(),
            sequences: HashMap::new(),
            letters: Vec::new(),
        };
        let (mut code, mut letter) = (0u32, 0u32);
        for line in text("sort/root").lines() {
            let Some((codes, elements)) = line.split_once('\t') else {
                continue;
            };
            let mut codes = codes.split(' ');
            let mut next = || i32::from_str_radix(codes.next()?, 36).ok();
            code = code.wrapping_add_signed(next().unwrap_or(0));
            let rest: Vec<char> = std::iter::from_fn(next)
                .filter_map(|code| char::from_u32(code as u32))
                .collect();
            let elements = elements.split(' ').map(|text| read(text, &mut letter));
            if rest.is_empty() {
                let start = root.elements.len();
                root.elements.extend(elements);
                let count = (root.elements.len() - start) as u8;
                root.singles.push((code, start as u32, count));
            } else if let Some(start) = char::from_u32(code) {
                let elements = elements.map(unpack).collect();
                let all = root.sequences.entry(start).or_default();
                all.push((rest, elements));
            }
        }

        root.singles.sort_unstable();
        root.letters = root.elements.iter().map(|own| own >> 16).collect();
        root.letters.sort_unstable();
        root.letters.dedup();
        root.elements.shrink_to_fit();
        root
    }

    /// Returns the packed elements of a character.
    fn packed(&self, at: usize) -> &[u32] {
        let (_, start, count) = self.singles[at];
        &self.elements[start as usize..][..usize::from(count)]
    }

    /// Adds the elements of a character.
    pub(super) fn add_single(&self, c: char, found: &mut Vec<Element>) {
        match self
            .singles
            .binary_search_by_key(&u32::from(c), |(code, ..)| *code)
        {
            Ok(at) => found.extend(self.packed(at).iter().map(|one| unpack(*one))),
            Err(_) => found.push(implicit(c)),
        }
    }

    /// Calls a function with every character and its first weight.
    pub(super) fn each(&self, mut call: impl FnMut(char, u32)) {
        for (at, (code, ..)) in self.singles.iter().enumerate() {
            if let Some(c) = char::from_u32(*code)
                && let Some(first) = self.packed(at).first()
            {
                call(c, first >> 16);
            }
        }
    }
}

/// Returns the element of a character the table lacks: ideographs of the first
/// block, other ideographs, then the rest.
fn implicit(c: char) -> Element {
    let code = u32::from(c);
    let group = match code {
        0x4e00..=0x9fff | 0xfa0e..=0xfa29 => 0,
        _ if unicode::script(c).code() == "Hani" => 1,
        _ => 2,
    };
    Element {
        first: u64::from(IMPLICIT + (group << 21) + code) << 32,
        second: 32 << 16,
        third: 2 << 16,
        case: 0,
        is_variable: false,
    }
}
