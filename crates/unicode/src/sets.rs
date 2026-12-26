//! Sets of characters by the names regular expressions use, and case folding.

use crate::property::{last_not_above, word};
use std::sync::OnceLock;

/// Finds the data of a set.
fn find(name: &str) -> Option<&'static [u8]> {
    include_str!("data/sets.txt").lines().find_map(|line| {
        let mut fields = line.split(' ');
        fields.next()?.split('|').find(|other| *other == name)?;
        let offset: usize = fields.next()?.parse().ok()?;
        let length: usize = fields.next()?.parse().ok()?;
        include_bytes!("data/sets.bin").get(offset..offset + length)
    })
}

/// Returns the code points with a property as sorted ranges, first and last.
/// A binary property has only a name; `gc`, `sc` and `scx` need a value.
/// Names are compared exactly. Returns nothing for unknown names.
pub fn code_points(name: &str, value: Option<&str>) -> Option<Vec<(u32, u32)>> {
    let data = match value {
        Some(value) => find(&format!("{name}={value}")),
        None if name.contains('=') => None,
        None => find(name),
    }?;
    let mut ranges = Vec::new();
    let mut start = None;
    let (mut edge, mut part, mut shift) = (0u32, 0u32, 0);
    for byte in data {
        part |= u32::from(byte & 127) << shift;
        shift += 7;
        if byte & 128 != 0 {
            continue;
        }
        edge += part;
        (part, shift) = (0, 0);
        start = match start {
            None => Some(edge),
            Some(first) => {
                ranges.push((first, edge - 1));
                None
            }
        };
    }
    Some(ranges)
}

/// Reports whether sorted ranges have a code point.
fn has(ranges: &[(u32, u32)], c: char) -> bool {
    let c = u32::from(c);
    let at = ranges.partition_point(|(first, _)| *first <= c);
    at > 0 && ranges[at - 1].1 >= c
}

/// Reports whether an identifier can start with a character.
pub fn is_id_start(c: char) -> bool {
    static SET: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    if c.is_ascii() {
        return c.is_ascii_alphabetic();
    }
    has(
        SET.get_or_init(|| code_points("ID_Start", None).unwrap_or_default()),
        c,
    )
}

/// Reports whether an identifier can go on with a character.
pub fn is_id_continue(c: char) -> bool {
    static SET: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    has(
        SET.get_or_init(|| code_points("ID_Continue", None).unwrap_or_default()),
        c,
    )
}

/// Returns the emoji sequences of a kind, such as `RGI_Emoji`.
pub fn emoji_sequences(name: &str) -> Option<Vec<&'static str>> {
    let mut found = Vec::new();
    for line in include_str!("data/emoji.txt").lines() {
        let mut words = line.split(' ');
        if words.next() == Some(name) || name == "RGI_Emoji" {
            found.extend(words);
        }
    }
    (!found.is_empty()).then_some(found)
}

/// Bytes of a run in the table of case folding.
const RUN: usize = 4;

/// Returns the code point that stands for all forms that differ only in case.
pub fn fold(c: u32) -> u32 {
    if c < 128 {
        return if (65..=90).contains(&c) { c + 32 } else { c };
    }
    let table = include_bytes!("data/fold.bin");
    let count = table.len() / (RUN * 4);
    let at = last_not_above(count, c, |at| word(table, at * RUN)) * RUN;
    let (first, last, step) = (word(table, at), word(table, at + 1), word(table, at + 2));
    if c < first || c > last || !(c - first).is_multiple_of(step) {
        return c;
    }
    c.wrapping_add(word(table, at + 3))
}

/// Returns all code points that fold to another one, with their target.
pub fn folds() -> impl Iterator<Item = (u32, u32)> {
    let table = include_bytes!("data/fold.bin");
    (0..table.len() / 4).step_by(RUN).flat_map(move |at| {
        let distance = word(table, at + 3);
        (word(table, at)..=word(table, at + 1))
            .step_by(word(table, at + 2) as usize)
            .map(move |c| (c, c.wrapping_add(distance)))
    })
}

#[cfg(test)]
mod tests {
    use super::{code_points, emoji_sequences, fold, folds, is_id_continue, is_id_start};

    #[test]
    fn sets_are_found_by_all_names() {
        let upper = code_points("gc", Some("Lu")).unwrap();
        assert_eq!(upper[0], (65, 90));
        assert_eq!(code_points("gc", Some("Uppercase_Letter")), Some(upper));
        assert_eq!(
            code_points("sc", Some("Latn")).unwrap()[..2],
            [(65, 90), (97, 122)]
        );
        assert_ne!(
            code_points("sc", Some("Zyyy")),
            code_points("scx", Some("Zyyy"))
        );
        assert!(code_points("Alpha", None).is_some());
        assert!(code_points("alphabetic", None).is_none());
        assert!(code_points("gc=Lu", None).is_none());
        assert!(is_id_start('é') && !is_id_start('1') && is_id_continue('\u{300}'));
    }

    #[test]
    fn folding_ignores_case() {
        assert_eq!(fold('É'.into()), 'é'.into());
        assert_eq!(fold('Ā'.into()), 'ā'.into());
        assert_eq!(fold('ā'.into()), 'ā'.into());
        assert_eq!(fold('ſ'.into()), 's'.into());
        assert_eq!(fold(0x212a), 'k'.into());
        assert!(folds().all(|(from, to)| fold(from) == to && fold(to) == to));
    }

    #[test]
    fn sequences_have_all_kinds() {
        let flags = emoji_sequences("RGI_Emoji_Flag_Sequence").unwrap();
        assert!(flags.contains(&"🇸🇪"));
        assert!(emoji_sequences("RGI_Emoji").unwrap().len() > 3000);
        assert!(emoji_sequences("Emoji").is_none());
    }
}
