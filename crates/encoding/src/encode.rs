//! Encoding of form data and queries.

use crate::tables::{self, Index};
use crate::{Encoding, Scheme};
use std::cell::RefCell;
use std::collections::HashMap;

/// Pointers by character.
type Reverse = HashMap<char, u16>;

thread_local! {
    static REVERSE: RefCell<Vec<(Index, bool, Reverse)>> = const { RefCell::new(Vec::new()) };
}

/// Finds the pointer of a character, using a table made on first use.
fn pointer(index: Index, c: char) -> Option<usize> {
    pointer_in(index, false, c)
}

/// Finds the pointer of a character in a table made on first use. With
/// `shift` the pointers 8272 to 8835 of JIS X 0208 do not count.
fn pointer_in(index: Index, shift: bool, c: char) -> Option<usize> {
    REVERSE.with_borrow_mut(|tables| {
        let at = tables
            .iter()
            .position(|(known, kind, _)| *known == index && *kind == shift);
        let at = at.unwrap_or_else(|| {
            tables.push((index, shift, reverse(index, shift)));
            tables.len() - 1
        });
        tables[at].2.get(&c).map(|pointer| usize::from(*pointer))
    })
}

/// Builds the table of pointers by character.
fn reverse(index: Index, shift: bool) -> Reverse {
    let mut table = Reverse::new();
    for (pointer, c) in index.entries() {
        let skipped = match index {
            Index::Big5 => pointer < (0xa1 - 0x81) * 157,
            Index::Jis0208 => shift && (8272..=8835).contains(&pointer),
            _ => false,
        };
        if skipped {
            continue;
        }
        let last_wins = index == Index::Big5
            && matches!(
                c,
                '\u{2550}' | '\u{255e}' | '\u{2561}' | '\u{256a}' | '\u{5341}' | '\u{5345}'
            );
        if last_wins || !table.contains_key(&c) {
            table.insert(c, pointer as u16);
        }
    }
    table
}

/// Encodes `text`, calling `missing` to write characters that the encoding
/// lacks.
pub fn encode(
    text: &str,
    encoding: Encoding,
    missing: &mut dyn FnMut(char, &mut Vec<u8>),
) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let scheme = encoding.output().scheme;
    match scheme {
        Scheme::Utf8 => out.extend_from_slice(text.as_bytes()),
        Scheme::Iso2022Jp => iso_2022_jp(text, missing, &mut out),
        _ => {
            for c in text.chars() {
                if c.is_ascii() {
                    out.push(c as u8);
                } else if !push(scheme, c, &mut out) {
                    missing(c, &mut out);
                }
            }
        }
    }
    out
}

/// Appends a character that is not ASCII. Returns whether it could.
fn push(scheme: Scheme, c: char, out: &mut Vec<u8>) -> bool {
    let bytes = match scheme {
        Scheme::Single(table) => (0x80..=0xff)
            .find(|byte| tables::single(table, *byte) == Some(c))
            .map(|b| vec![b]),
        Scheme::UserDefined => ('\u{f780}'..='\u{f7ff}')
            .contains(&c)
            .then(|| vec![(u32::from(c) - 0xf780 + 0x80) as u8]),
        Scheme::Gb(long) => gb18030(c, long),
        Scheme::Big5 => pointer(Index::Big5, c).map(|at| {
            let trail = at % 157;
            let offset = if trail < 0x3f { 0x40 } else { 0x62 };
            vec![(at / 157 + 0x81) as u8, (trail + offset) as u8]
        }),
        Scheme::EucKr => pointer(Index::EucKr, c)
            .map(|at| vec![(at / 190 + 0x81) as u8, (at % 190 + 0x41) as u8]),
        Scheme::EucJp => euc_jp(c),
        Scheme::ShiftJis => shift_jis(c),
        _ => None,
    };
    let found = bytes.is_some();
    out.extend(bytes.unwrap_or_default());
    found
}

/// Encodes a character in GBK or gb18030.
fn gb18030(c: char, long: bool) -> Option<Vec<u8>> {
    if c == '\u{e5e5}' {
        return None;
    }
    if !long && c == '\u{20ac}' {
        return Some(vec![0x80]);
    }
    let special = match u32::from(c) {
        0xe81e => Some([0xfe, 0x59]),
        0xe826 => Some([0xfe, 0x61]),
        0xe82b => Some([0xfe, 0x66]),
        0xe82c => Some([0xfe, 0x67]),
        0xe832 => Some([0xfe, 0x6d]),
        0xe843 => Some([0xfe, 0x7e]),
        0xe854 => Some([0xfe, 0x90]),
        0xe864 => Some([0xfe, 0xa0]),
        code @ 0xe78d..=0xe796 => {
            let trail = [0xd9, 0xda, 0xdb, 0xdc, 0xdd, 0xde, 0xdf, 0xec, 0xed, 0xf3];
            Some([0xa6, trail[(code - 0xe78d) as usize]])
        }
        _ => None,
    };
    if let Some(bytes) = special {
        return Some(bytes.to_vec());
    }
    if let Some(at) = pointer(Index::Gb18030, c) {
        let trail = at % 190;
        let offset = if trail < 0x3f { 0x40 } else { 0x41 };
        return Some(vec![(at / 190 + 0x81) as u8, (trail + offset) as u8]);
    }
    if !long {
        return None;
    }
    let at = tables::range_pointer(c);
    Some(vec![
        (at / 12600 + 0x81) as u8,
        (at / 1260 % 10 + 0x30) as u8,
        (at / 10 % 126 + 0x81) as u8,
        (at % 10 + 0x30) as u8,
    ])
}

/// Returns the pointer of a character in JIS X 0208, with the minus sign
/// written as its fullwidth form. `shift` leaves out the extension rows that
/// Shift_JIS does not use.
fn jis0208(c: char, shift: bool) -> Option<usize> {
    pointer_in(
        Index::Jis0208,
        shift,
        if c == '\u{2212}' { '\u{ff0d}' } else { c },
    )
}

/// Encodes a character in EUC-JP.
fn euc_jp(c: char) -> Option<Vec<u8>> {
    match c {
        '\u{a5}' => return Some(vec![0x5c]),
        '\u{203e}' => return Some(vec![0x7e]),
        '\u{ff61}'..='\u{ff9f}' => {
            return Some(vec![0x8e, (u32::from(c) - 0xff61 + 0xa1) as u8]);
        }
        _ => {}
    }
    jis0208(c, false).map(|at| vec![(at / 94 + 0xa1) as u8, (at % 94 + 0xa1) as u8])
}

/// Encodes a character in Shift_JIS.
fn shift_jis(c: char) -> Option<Vec<u8>> {
    match c {
        '\u{80}' => return Some(vec![0x80]),
        '\u{a5}' => return Some(vec![0x5c]),
        '\u{203e}' => return Some(vec![0x7e]),
        '\u{ff61}'..='\u{ff9f}' => return Some(vec![(u32::from(c) - 0xff61 + 0xa1) as u8]),
        _ => {}
    }
    jis0208(c, true).map(|at| {
        let lead = at / 188;
        let trail = at % 188;
        let first = if lead < 0x1f { 0x81 } else { 0xc1 };
        let offset = if trail < 0x3f { 0x40 } else { 0x41 };
        vec![(lead + first) as u8, (trail + offset) as u8]
    })
}

/// Encodes text in ISO-2022-JP, which switches between character sets.
fn iso_2022_jp(text: &str, missing: &mut dyn FnMut(char, &mut Vec<u8>), out: &mut Vec<u8>) {
    const KATAKANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン゛゜";
    let mut set = b'B';
    let switch = |set: &mut u8, wanted: u8, out: &mut Vec<u8>| {
        if *set != wanted {
            *set = wanted;
            out.push(0x1b);
            out.push(if wanted == b'$' { b'$' } else { b'(' });
            out.push(if wanted == b'$' { b'B' } else { wanted });
        }
    };
    for c in text.chars() {
        if matches!(c, '\x0e' | '\x0f' | '\x1b') {
            if set == b'$' {
                switch(&mut set, b'B', out);
            }
            missing('\u{fffd}', out);
        } else if c.is_ascii() {
            if set == b'$' || (set == b'J' && matches!(c, '\\' | '~')) {
                switch(&mut set, b'B', out);
            }
            out.push(c as u8);
        } else if matches!(c, '\u{a5}' | '\u{203e}') {
            switch(&mut set, b'J', out);
            out.push(if c == '\u{a5}' { 0x5c } else { 0x7e });
        } else {
            let wide = match c {
                '\u{ff61}'..='\u{ff9f}' => KATAKANA
                    .chars()
                    .nth((u32::from(c) - 0xff61) as usize)
                    .unwrap_or(c),
                other => other,
            };
            match jis0208(wide, false) {
                Some(at) => {
                    switch(&mut set, b'$', out);
                    out.push((at / 94 + 0x21) as u8);
                    out.push((at % 94 + 0x21) as u8);
                }
                None => {
                    if set == b'$' {
                        switch(&mut set, b'B', out);
                    }
                    missing(c, out);
                }
            }
        }
    }
    switch(&mut set, b'B', out);
}
