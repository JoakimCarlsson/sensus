//! `white-space-trim`, and spaces that `word-space-transform` puts between
//! phrases.

use std::rc::Rc;

use css::style::Style;
use css::{Property, Word};
use unicode::{LineRules, Strictness, WordBreak};

use crate::engine::Engine;
use crate::inline::{Item, ItemKind, Origin, Paragraph, Run, spaces_of, word_space};
use crate::tree::{BoxId, Kind};

/// Which white space beside or in an element is dropped.
#[derive(Clone, Copy, Default)]
pub(crate) struct Discards {
    /// That before it.
    pub before: bool,
    /// That after it.
    pub after: bool,
    /// That at its start and end.
    pub inner: bool,
}

impl Discards {
    /// Reads the property.
    #[inline]
    pub(crate) fn of(style: &Style) -> Discards {
        let value = style.get(Property::WHITE_SPACE_TRIM);
        if value.is(Word::NONE) {
            return Discards::default();
        }
        let items = value.items();
        let has = |word: Word| items.iter().any(|item| item.is(word));
        Discards {
            before: has(Word::DISCARD_BEFORE),
            after: has(Word::DISCARD_AFTER),
            inner: has(Word::DISCARD_INNER),
        }
    }
}

/// Reports whether a character is white space of a document.
pub(crate) fn is_white(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

impl Paragraph {
    /// Drops the text between two bytes.
    fn remove(&mut self, from: usize, to: usize) {
        if from >= to {
            return;
        }
        self.text.replace_range(from..to, "");
        let (from, to) = (from as u32, to as u32);
        let moved = |at: u32| {
            if at >= to {
                at + from - to
            } else {
                at.min(from)
            }
        };
        let first = self.items.partition_point(|item| item.end <= from);
        let rest = self.items.split_off(first).into_iter();
        self.items.extend(rest.filter_map(|mut item| {
            let had_text = item.end > item.start;
            (item.start, item.end) = (moved(item.start), moved(item.end));
            let holds_text = matches!(
                item.kind,
                ItemKind::Text(_) | ItemKind::Newline | ItemKind::Tab
            );
            let is_kept = !holds_text || !had_text || item.end > item.start;
            is_kept.then_some(item)
        }));
        let first = self.origins.partition_point(|own| own.end <= from);
        let origins = self.origins.split_off(first).into_iter();
        let parts = origins.flat_map(|own| {
            let before = Origin {
                end: own.end.min(from),
                ..own
            };
            let start = own.start.max(to);
            let after = Origin {
                start,
                first: own.first + start - own.start,
                ..own
            };
            [before, after]
        });
        let kept = parts.filter(|own| own.start < own.end);
        self.origins.extend(kept.map(|own| Origin {
            start: moved(own.start),
            end: moved(own.end),
            ..own
        }));
    }

    /// Puts spaces before bytes of the text, which are in order: into the items
    /// around them, or between items outside of the elements that end or start
    /// there. `empty` is what texts are before they are turned into glyphs.
    fn insert_spaces(&mut self, places: &[(usize, char)], empty: &Rc<Run>) {
        let size = |(_, space): &(usize, char)| space.len_utf8() as u32;
        let mut text = String::with_capacity(self.text.len() + 3 * places.len());
        let mut from = 0;
        for (at, space) in places {
            text.push_str(&self.text[from..*at]);
            text.push(*space);
            from = *at;
        }
        text.push_str(&self.text[from..]);
        self.text = text;
        let (mut shift, mut left) = (0, places.iter().peekable());
        for mut item in std::mem::take(&mut self.items) {
            let is_end = matches!(item.kind, ItemKind::Close);
            let is_before = |(at, _): &&(usize, char)| {
                let at = *at as u32;
                at < item.start || at == item.start && !is_end
            };
            while let Some(place) = left.next_if(is_before) {
                let start = place.0 as u32 + shift;
                shift += size(place);
                self.items.push(Item {
                    kind: ItemKind::Text(empty.clone()),
                    id: item.id,
                    start,
                    end: place.0 as u32 + shift,
                    level: 0,
                });
            }
            item.start += shift;
            while let Some(place) = left.next_if(|(at, _)| (*at as u32) < item.end) {
                shift += size(place);
            }
            item.end += shift;
            self.items.push(item);
        }
        let (mut shift, mut left) = (0, places.iter().peekable());
        for mut own in std::mem::take(&mut self.origins) {
            while let Some(place) = left.next_if(|(at, _)| *at as u32 <= own.start) {
                shift += size(place);
            }
            while let Some(place) = left.next_if(|(at, _)| (*at as u32) < own.end) {
                let at = place.0 as u32;
                self.origins.push(Origin {
                    start: own.start + shift,
                    end: at + shift,
                    ..own
                });
                shift += size(place);
                own.first += at - own.start;
                own.start = at;
            }
            own.start += shift;
            own.end += shift;
            self.origins.push(own);
        }
    }
}

impl Engine<'_> {
    /// Reports whether an item is something between texts that no white space is
    /// dropped across.
    fn stops_white(&self, item: &Item) -> bool {
        match item.kind {
            ItemKind::Newline => matches!(self.tree[item.id].kind, Kind::Break),
            ItemKind::Atom | ItemKind::Block => true,
            _ => false,
        }
    }

    /// Drops the spaces at the end of a text that would become one with others.
    /// Returns whether there were any.
    pub(crate) fn trim_before(&self, made: &mut Paragraph) -> bool {
        if !made.text.ends_with(' ') {
            return false;
        }
        let last = made
            .items
            .iter()
            .rev()
            .find(|item| matches!(item.kind, ItemKind::Text(_)));
        let collapses = last.is_some_and(|item| spaces_of(self.style(item.id)).collapses);
        let length = made.text.len();
        let kept = made.text.trim_end_matches(' ').len();
        if !collapses || kept == length {
            return false;
        }
        made.remove(kept, length);
        true
    }

    /// Drops the white space at the end of an element in a line, whose text
    /// starts at a byte. Returns whether there was any.
    pub(crate) fn trim_inner_end(&self, made: &mut Paragraph, start: usize) -> bool {
        let inside = made.items.iter().rev();
        let mut inside = inside.take_while(|item| item.end as usize > start);
        let stop = inside.find(|item| self.stops_white(item));
        let start = stop.map_or(start, |item| start.max(item.end as usize));
        let length = made.text.len();
        let kept = start + made.text[start..].trim_end_matches(is_white).len();
        made.remove(kept, length);
        kept < length
    }

    /// Drops the white space a block starts with up to the last end of a line
    /// before anything else, and that at its end from the first end of a line
    /// on.
    pub(crate) fn trim_block(&self, made: &mut Paragraph) {
        let stop = made.items.iter().rev().find(|item| self.stops_white(item));
        let start = stop.map_or(0, |item| item.end as usize);
        let length = made.text.len();
        let kept = start + made.text[start..].trim_end_matches(is_white).len();
        if let Some(at) = made.text[kept..].find('\n') {
            made.remove(kept + at, length);
        }
        let stop = made.items.iter().find(|item| self.stops_white(item));
        let end = stop.map_or(made.text.len(), |item| item.start as usize);
        let text = &made.text[..end];
        let white = end - text.trim_start_matches(is_white).len();
        if let Some(at) = text[..white].rfind('\n') {
            made.remove(0, at + 1);
        }
    }

    /// Puts spaces between the phrases of Japanese texts that ask for them.
    /// `empty` is what texts are before they are turned into glyphs.
    pub(crate) fn space_phrases(&self, made: &mut Paragraph, empty: &Rc<Run>) {
        let space_in = |id: BoxId| {
            let style = self.style(id);
            let value = style.get(Property::WORD_SPACE_TRANSFORM);
            let is_automatic = value.items().iter().any(|item| item.is(Word::AUTO_PHRASE));
            let space = word_space(style).filter(|_| is_automatic)?;
            let language = self.language_of(id).to_ascii_lowercase();
            (language.split('-').next() == Some("ja")).then_some(space)
        };
        let mut places = Vec::new();
        let mut starts: Option<Vec<usize>> = None;
        for item in &made.items {
            let ItemKind::Text(_) = item.kind else {
                continue;
            };
            let Some(space) = space_in(item.id) else {
                continue;
            };
            let starts = starts.get_or_insert_with(|| phrase_breaks(&made.text));
            let range = item.start as usize..item.end as usize;
            let own = starts.iter().filter(|at| range.contains(at));
            places.extend(own.map(|at| (*at, space)));
        }
        if !places.is_empty() {
            made.insert_spaces(&places, empty);
        }
    }
}

/// Returns the bytes of a Japanese text where phrases start and lines can end.
fn phrase_breaks(text: &str) -> Vec<usize> {
    let rules = LineRules {
        strictness: Strictness::Normal,
        word_break: WordBreak::Normal,
        is_cjk: true,
        is_practical: true,
    };
    let mut breaks = vec![false; text.len() + 1];
    unicode::line_breaks(text, rules, |at, _| breaks[at] = true);
    let mut starts = unicode::phrases(text);
    starts.retain(|at| breaks[*at] && !text[..*at].ends_with([' ', '\u{200b}', '\u{3000}']));
    starts
}
