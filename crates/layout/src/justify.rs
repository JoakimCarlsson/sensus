//! Where `text-align: justify` puts more space into a line.

use css::style::Style;
use css::{Property, Word};
use unicode::{Category, JoiningType, joining_type};

use crate::fragment::TextPart;
use crate::inline::{Item, Run};
use crate::shaping::is_word_space;

/// After which letters of a text space is added.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Gaps {
    /// Those that are spaces between words.
    #[default]
    Words,
    /// Spaces between words, ideographs, and letters before ideographs.
    Ideographs,
    /// All of them.
    Letters,
}

impl Gaps {
    /// Reads `text-justify`. Nothing is returned if no space is added.
    pub fn of(style: &Style, is_ascii: bool) -> Option<Gaps> {
        match style.word(Property::TEXT_JUSTIFY) {
            Word::NONE => None,
            Word::INTER_CHARACTER => Some(Gaps::Letters),
            Word::AUTO if !is_ascii => Some(Gaps::Ideographs),
            _ => Some(Gaps::Words),
        }
    }

    /// Reports whether space is added after the letters that start at a byte of
    /// a text and end before another one.
    fn is_after(self, text: &str, at: usize, end: usize) -> bool {
        let Some(c) = text[at..].chars().next() else {
            return false;
        };
        if is_word_space(c) {
            return true;
        }
        if unicode::category(c) == Category::Format {
            return false;
        }
        let mut later = text[end..].chars();
        let next = later.find(|c| unicode::category(*c) != Category::Format);
        match self {
            Gaps::Words => false,
            Gaps::Ideographs => is_ideographic(c) || next.is_some_and(is_ideographic),
            Gaps::Letters => !next.is_some_and(|next| is_held(c, next)),
        }
    }
}

/// Reports whether a character is one of those of Chinese and Japanese that
/// stand on their own.
fn is_ideographic(c: char) -> bool {
    c >= '\u{2e80}' && unicode::is_east_asian(c) && unicode::script(c).code() != "Hang"
}

/// Reports whether nothing may come between two characters: a mark after its
/// letter, or a letter of a cursive script and the one it may join.
fn is_held(c: char, next: char) -> bool {
    let is_cursive = c >= '\u{600}'
        && (unicode::script(c).code() == "Arab"
            || !matches!(
                joining_type(c),
                JoiningType::NonJoining | JoiningType::Transparent
            ));
    is_cursive || !next.is_ascii() && unicode::category(next).is_mark()
}

/// Returns how many letters of the text of an item get space after them, from
/// one byte of its paragraph to another.
pub fn count(gaps: Gaps, text: &str, item: &Item, run: &Run, from: u32, to: u32) -> usize {
    if gaps == Gaps::Words {
        return text[from as usize..to.max(from) as usize]
            .matches(is_word_space)
            .count();
    }
    let places = run.letters(from - item.start, to.max(from) - item.start);
    places
        .filter(|(at, end)| {
            let end = end.map_or(item.end, |end| item.start + end);
            gaps.is_after(text, (item.start + at) as usize, end as usize)
        })
        .count()
}

/// Reports whether space is drawn to the right of the letters at a byte of an
/// item, of which a part is shown: for text from left to right that after them,
/// otherwise that after the letters before them.
pub fn is_wider(part: &TextPart, item: &Item, run: &Run, at: u32) -> bool {
    let (gaps, text) = (part.gaps, &part.paragraph.text);
    let is_after = |at: u32| {
        let from = item.start + at;
        from < part.gaps_end && count(gaps, text, item, run, from, from + 1) > 0
    };
    if gaps == Gaps::Words {
        let from = item.start + at;
        return from < part.gaps_end && text[from as usize..].starts_with(is_word_space);
    }
    if item.level % 2 == 0 {
        return is_after(at);
    }
    let before = run.letters(part.start - item.start, at).last();
    before.is_some_and(|(before, _)| is_after(before))
}
