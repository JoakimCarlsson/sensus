//! Where phrases of Japanese texts start, by the weights of BudouX.

/// The weights, as `tools/phrases.py` describes them.
static TABLE: &[u8] = include_bytes!("data/phrases.bin");

/// Where the letters of each feature are, counted from a place between two
/// letters: the first, and the one after the last. They are in the order of the
/// table.
const FEATURES: [(isize, isize); 13] = [
    (-3, -2),
    (-2, -1),
    (-1, 0),
    (0, 1),
    (1, 2),
    (2, 3),
    (-2, 0),
    (-1, 1),
    (0, 2),
    (-3, 0),
    (-2, 1),
    (-1, 2),
    (0, 3),
];

/// Reads the 16-bit number at an offset.
fn short(table: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([table[at], table[at + 1]])
}

/// Returns the weight of some letters in the entries of a feature, or zero if
/// they have none.
fn weight(entries: &[u8], letters: &[u16]) -> i32 {
    let size = 2 * letters.len() + 2;
    let (mut low, mut high) = (0, entries.len() / size);
    while low < high {
        let middle = (low + high) / 2;
        let entry = &entries[middle * size..(middle + 1) * size];
        let own = (0..letters.len()).map(|at| short(entry, 2 * at));
        match own.cmp(letters.iter().copied()) {
            std::cmp::Ordering::Equal => return i32::from(short(entry, size - 2) as i16),
            std::cmp::Ordering::Less => low = middle + 1,
            std::cmp::Ordering::Greater => high = middle,
        }
    }
    0
}

/// Returns the part of the table with the entries of each feature.
fn parts() -> [&'static [u8]; 13] {
    let mut at = 4;
    FEATURES.map(|(first, last)| {
        let size = 2 * (last - first) as usize + 2;
        let start = at + 2;
        at = start + usize::from(short(TABLE, at)) * size;
        &TABLE[start..at]
    })
}

/// Reports whether a character is not seen and no part of a phrase.
fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
    )
}

/// Returns the offsets in a Japanese text where phrases start, but for the
/// first.
pub fn phrases(text: &str) -> Vec<usize> {
    let shown = text.char_indices().filter(|(_, c)| !is_unseen(*c));
    let (places, letters): (Vec<usize>, Vec<u16>) = shown
        .map(|(at, c)| (at, u16::try_from(u32::from(c)).unwrap_or(0)))
        .unzip();
    let parts = parts();
    let total = i32::from_le_bytes([TABLE[0], TABLE[1], TABLE[2], TABLE[3]]);
    let starts_at = |at: &usize| {
        let weights = FEATURES.iter().zip(parts).map(|((first, last), entries)| {
            let first = at.checked_add_signed(*first);
            let last = at.checked_add_signed(*last);
            let own = first.zip(last).and_then(|(from, to)| letters.get(from..to));
            own.map_or(0, |own| weight(entries, own))
        });
        2 * weights.sum::<i32>() > total
    };
    (1..letters.len())
        .filter(starts_at)
        .map(|at| places[at])
        .collect()
}
