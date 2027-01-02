//! Places where lines only end if they can end nowhere else: inside of elements
//! with `wrap-inside: avoid`, and inside of phrases.

use css::{Property, Word};
use unicode::{LineClass, line_class};
use unicode::{LineRules, WordBreak};

use crate::engine::Engine;
use crate::inline::{Cursor, ItemKind, Paragraph};

/// How much lines avoid to end at places of a paragraph.
#[derive(Debug, Default)]
pub(crate) struct Reluctance {
    /// How many elements that avoid it each item is in. Empty if there are none.
    depths: Vec<u8>,
    /// The bytes inside of phrases and words. Empty if there are none.
    kept: Vec<bool>,
}

impl Reluctance {
    /// Reports whether a byte is inside of a phrase or word that is kept
    /// together.
    #[inline]
    pub(crate) fn keeps(&self, at: u32) -> bool {
        !self.kept.is_empty() && self.kept[at as usize]
    }

    /// Reports whether places in one text may differ.
    #[inline]
    pub(crate) fn has_phrases(&self) -> bool {
        !self.kept.is_empty()
    }

    /// Follows that an item was put in at a place, which is in the elements that
    /// those beside it both are in.
    pub(crate) fn follow_item(&mut self, at: usize) {
        if self.depths.is_empty() {
            return;
        }
        let of = |at: usize| self.depths.get(at).copied().unwrap_or(0);
        let depth = of(at.saturating_sub(1)).min(of(at));
        self.depths.insert(at.min(self.depths.len()), depth);
    }

    /// Returns how many elements that avoid it an item is in.
    pub(crate) fn depth(&self, item: usize) -> u8 {
        2 * self.depths.get(item).copied().unwrap_or(0)
    }

    /// Returns how much lines avoid to end before a place. Between two things it
    /// is what the elements that both are in ask for.
    pub(crate) fn before(&self, paragraph: &Paragraph, cursor: &Cursor) -> u8 {
        if self.depths.is_empty() && self.kept.is_empty() {
            return 0;
        }
        let byte = cursor.byte(paragraph);
        let own = u8::from(self.keeps(byte));
        if cursor.at > 0 || self.depths.is_empty() {
            return self.depth(cursor.item) + own;
        }
        const FAR: usize = 1000;
        let is_content = |at: &usize| {
            matches!(
                paragraph.items[*at].kind,
                ItemKind::Text(_) | ItemKind::Atom | ItemKind::Tab
            )
        };
        let before = (0..cursor.item).rev().take(FAR).find(is_content);
        let mut following = (cursor.item..paragraph.items.len()).take(FAR);
        let after = following.find(is_content);
        let depth = |at: Option<usize>| at.map_or(0, |at| self.depth(at));
        depth(before).min(depth(after)) + own
    }
}

impl Engine<'_> {
    /// Returns how many elements with `wrap-inside: avoid` each item is in.
    fn avoiding_depths(&self, made: &Paragraph) -> Vec<u8> {
        let mut depth = 0_u8;
        let items = made.items.iter().map(|item| {
            let avoids = || self.style(item.id).word(Property::WRAP_INSIDE) == Word::AVOID;
            match item.kind {
                ItemKind::Open if avoids() => depth = (depth + 1).min(100),
                ItemKind::Close if avoids() => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth
        });
        items.collect()
    }

    /// Returns which bytes where lines can end are inside of phrases of
    /// Japanese texts, or after soft hyphens, in texts with
    /// `word-break: auto-phrase`. Letters of other scripts without spaces, such
    /// as Thai, are in no phrase.
    fn kept_places(&self, made: &Paragraph, rules: LineRules) -> Vec<bool> {
        let mut kept = vec![false; made.text.len() + 1];
        let mut starts: Option<Vec<bool>> = None;
        for item in &made.items {
            let style = self.style(item.id);
            let is_text = matches!(item.kind, ItemKind::Text(_));
            if !is_text || style.word(Property::WORD_BREAK) != Word::AUTO_PHRASE {
                continue;
            }
            let language = self.language_of(item.id);
            let is_japanese = language
                .split('-')
                .next()
                .is_some_and(|own| own.eq_ignore_ascii_case("ja"));
            for at in item.start as usize..item.end as usize {
                if !made.can_break(at) {
                    continue;
                }
                let is_start = |starts: &mut Option<Vec<bool>>| {
                    starts.get_or_insert_with(|| phrase_starts(&made.text, rules))[at]
                };
                let is_foreign = made.text[at..]
                    .chars()
                    .next()
                    .is_some_and(|c| line_class(c) == LineClass::SA);
                kept[at] = made.text[..at].ends_with('\u{ad}')
                    || is_japanese && !is_foreign && !is_start(&mut starts);
            }
        }
        kept
    }

    /// Finds where lines of a paragraph only end if they can end nowhere else.
    /// `avoids` is whether some element in it has `wrap-inside: avoid`, and
    /// `has_phrases` whether some text has `word-break: auto-phrase`.
    pub(crate) fn find_reluctance(
        &self,
        made: &Paragraph,
        rules: LineRules,
        avoids: bool,
        has_phrases: bool,
    ) -> Reluctance {
        Reluctance {
            depths: if avoids {
                self.avoiding_depths(made)
            } else {
                Vec::new()
            },
            kept: if has_phrases {
                self.kept_places(made, rules)
            } else {
                Vec::new()
            },
        }
    }
}

/// Returns for each byte of a Japanese text whether a phrase starts there, or a
/// line can end there even if words are kept together.
fn phrase_starts(text: &str, rules: LineRules) -> Vec<bool> {
    let mut starts = vec![false; text.len() + 1];
    let rules = LineRules {
        word_break: WordBreak::KeepAll,
        ..rules
    };
    unicode::line_breaks(text, rules, |at, _| starts[at] = true);
    for at in unicode::phrases(text) {
        starts[at] = true;
    }
    starts
}
