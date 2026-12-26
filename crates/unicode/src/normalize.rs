//! Unicode normalization forms.

use crate::property::{combining_class, last_not_above, word};
use std::borrow::Cow;

static DECOMPOSE: &[u8] = include_bytes!("data/decompose.bin");
static DECOMPOSED: &[u8] = include_bytes!("data/decomposed.bin");
static COMPOSE: &[u8] = include_bytes!("data/compose.bin");

/// Marks a compatibility mapping in the table.
const COMPATIBLE: u32 = 1 << 31;

const HANGUL: u32 = 0xac00;
const LEADING: u32 = 0x1100;
const VOWEL: u32 = 0x1161;
const TRAILING: u32 = 0x11a7;
const VOWELS: u32 = 21;
const TRAILINGS: u32 = 28;
const SYLLABLES: u32 = 19 * VOWELS * TRAILINGS;

/// A normalization form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    /// Canonical composition.
    Nfc,
    /// Canonical decomposition.
    Nfd,
    /// Compatibility composition.
    Nfkc,
    /// Compatibility decomposition.
    Nfkd,
}

/// Normalizes text.
pub fn normalize(text: &str, form: Form) -> Cow<'_, str> {
    let limit = match form {
        Form::Nfc => '\u{300}',
        Form::Nfd => '\u{c0}',
        Form::Nfkc | Form::Nfkd => '\u{a0}',
    };
    if text.chars().all(|c| c < limit) {
        return text.into();
    }
    let compatible = matches!(form, Form::Nfkc | Form::Nfkd);
    let mut chars = Vec::with_capacity(text.len());
    for c in text.chars() {
        decompose(c, compatible, &mut chars);
    }
    order(&mut chars);
    if matches!(form, Form::Nfc | Form::Nfkc) {
        compose(&mut chars);
    }
    chars.into_iter().map(|(c, _)| c).collect::<String>().into()
}

/// Makes a character from a table entry.
fn to_char(code: u32) -> char {
    char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// Appends the full decomposition of a character with combining classes.
fn decompose(c: char, compatible: bool, out: &mut Vec<(char, u8)>) {
    let code = u32::from(c);
    if code < 0xa0 {
        out.push((c, 0));
        return;
    }
    if (HANGUL..HANGUL + SYLLABLES).contains(&code) {
        let index = code - HANGUL;
        out.push((to_char(LEADING + index / (VOWELS * TRAILINGS)), 0));
        out.push((to_char(VOWEL + index % (VOWELS * TRAILINGS) / TRAILINGS), 0));
        if !index.is_multiple_of(TRAILINGS) {
            out.push((to_char(TRAILING + index % TRAILINGS), 0));
        }
        return;
    }
    let key = |at: usize| word(DECOMPOSE, at * 2) & !COMPATIBLE;
    let at = last_not_above(DECOMPOSE.len() / 8, code, key);
    let flags = word(DECOMPOSE, at * 2);
    if key(at) != code || (flags & COMPATIBLE != 0 && !compatible) {
        out.push((c, combining_class(c)));
        return;
    }
    let place = word(DECOMPOSE, at * 2 + 1);
    let start = (place & 0xffff) as usize;
    for part in start..start + (place >> 16) as usize {
        decompose(to_char(word(DECOMPOSED, part)), compatible, out);
    }
}

/// Puts combining marks in canonical order.
fn order(chars: &mut [(char, u8)]) {
    for run in chars.split_mut(|(_, class)| *class == 0) {
        run.sort_by_key(|(_, class)| *class);
    }
}

/// Returns the character two characters combine to.
fn pair(first: char, second: char) -> Option<char> {
    let (a, b) = (u32::from(first), u32::from(second));
    if (LEADING..LEADING + 19).contains(&a) && (VOWEL..VOWEL + VOWELS).contains(&b) {
        let index = ((a - LEADING) * VOWELS + b - VOWEL) * TRAILINGS;
        return char::from_u32(HANGUL + index);
    }
    if (HANGUL..HANGUL + SYLLABLES).contains(&a)
        && (a - HANGUL).is_multiple_of(TRAILINGS)
        && (TRAILING + 1..TRAILING + TRAILINGS).contains(&b)
    {
        return char::from_u32(a + b - TRAILING);
    }
    let (mut low, mut high) = (0, COMPOSE.len() / 12);
    while low < high {
        let middle = (low + high) / 2;
        let key = (word(COMPOSE, middle * 3), word(COMPOSE, middle * 3 + 1));
        match key.cmp(&(a, b)) {
            std::cmp::Ordering::Equal => return char::from_u32(word(COMPOSE, middle * 3 + 2)),
            std::cmp::Ordering::Less => low = middle + 1,
            std::cmp::Ordering::Greater => high = middle,
        }
    }
    None
}

/// Combines characters where the standard allows it.
fn compose(chars: &mut Vec<(char, u8)>) {
    let mut starter: Option<usize> = None;
    let mut kept = 0;
    let mut last = 0;
    for at in 0..chars.len() {
        let (c, class) = chars[at];
        if let Some(start) = starter {
            let adjacent = kept == start + 1;
            let free = adjacent || (last < class && last != 0);
            if free && let Some(joined) = pair(chars[start].0, c) {
                chars[start].0 = joined;
                continue;
            }
        }
        if class == 0 {
            starter = Some(kept);
        }
        last = class;
        chars[kept] = (c, class);
        kept += 1;
    }
    chars.truncate(kept);
}
