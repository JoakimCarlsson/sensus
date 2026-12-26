//! Lookup in the tables that `tools/encodings.py` writes.

/// Labels and the names they stand for.
pub(crate) static LABELS: &str = include_str!("data/labels.txt");
/// Names of the single-byte encodings in the order of their tables.
pub(crate) static SINGLE_NAMES: &str = include_str!("data/single.txt");
static SINGLE: &[u8] = include_bytes!("data/single.bin");
static BIG5_ASTRAL: &[u8] = include_bytes!("data/big5-astral.bin");
static RANGES: &[u8] = include_bytes!("data/ranges.bin");

/// A table of code points by pointer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Index {
    Big5,
    EucKr,
    Gb18030,
    Jis0208,
    Jis0212,
}

impl Index {
    /// Returns the raw table.
    fn data(self) -> &'static [u8] {
        match self {
            Index::Big5 => include_bytes!("data/big5.bin"),
            Index::EucKr => include_bytes!("data/euc-kr.bin"),
            Index::Gb18030 => include_bytes!("data/gb18030.bin"),
            Index::Jis0208 => include_bytes!("data/jis0208.bin"),
            Index::Jis0212 => include_bytes!("data/jis0212.bin"),
        }
    }

    /// Returns the character at a pointer.
    pub(crate) fn get(self, pointer: usize) -> Option<char> {
        let code = u32::from(half(self.data(), pointer)?);
        let astral = self == Index::Big5 && BIG5_ASTRAL[pointer / 8] & (1 << (pointer % 8)) != 0;
        if astral {
            return char::from_u32(code + 0x20000);
        }
        (code != 0).then(|| char::from_u32(code)).flatten()
    }

    /// Returns the pointers and characters of the table.
    pub(crate) fn entries(self) -> impl Iterator<Item = (usize, char)> {
        (0..self.data().len() / 2).filter_map(move |at| Some((at, self.get(at)?)))
    }
}

/// Reads the 16-bit number at an index.
fn half(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at * 2..at * 2 + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

/// Returns the character of a byte from 0x80 in a single-byte encoding.
pub(crate) fn single(table: u8, byte: u8) -> Option<char> {
    let code = half(SINGLE, usize::from(table) * 128 + usize::from(byte - 0x80))?;
    (code != 0).then(|| char::from_u32(code.into())).flatten()
}

/// Iterates over the pairs of pointer and code point of GB 18030.
fn ranges() -> impl DoubleEndedIterator<Item = (u32, u32)> {
    (0..RANGES.len() / 4).filter_map(|at| {
        Some((
            half(RANGES, at * 2)?.into(),
            half(RANGES, at * 2 + 1)?.into(),
        ))
    })
}

/// Returns the character of a four-byte GB 18030 pointer.
pub(crate) fn range_char(pointer: u32) -> Option<char> {
    if (189_000..=1_237_575).contains(&pointer) {
        return char::from_u32(pointer - 189_000 + 0x10000);
    }
    if pointer > 39_419 {
        return None;
    }
    if pointer == 7457 {
        return Some('\u{e7c7}');
    }
    let (start, code) = ranges().rev().find(|(start, _)| *start <= pointer)?;
    char::from_u32(code + pointer - start)
}

/// Returns the four-byte GB 18030 pointer of a character.
pub(crate) fn range_pointer(c: char) -> u32 {
    let code = u32::from(c);
    if code >= 0x10000 {
        return code - 0x10000 + 189_000;
    }
    if code == 0xe7c7 {
        return 7457;
    }
    let (start, first) = ranges()
        .rev()
        .find(|(_, first)| *first <= code)
        .unwrap_or((0, 0x80));
    start + code - first
}
