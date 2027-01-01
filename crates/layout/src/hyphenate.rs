//! Parting words with a hyphen where `hyphens: auto` allows it.

use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use unicode::Hyphens;

use crate::engine::Engine;
use crate::fonts::FontSet;
use crate::geometry::{Axes, Len};
use crate::inline::{Cursor, Item, ItemKind, Line, Paragraph, direction_of, spacing_of};
use crate::shaping::{Shaped, Spacing};
use std::rc::Rc;

/// Where a line that is too long looks for a word to part.
pub(crate) struct Parting {
    /// The byte after the last place the line could end at.
    pub from: u32,
    /// The byte up to which the text does not fit.
    pub to: u32,
    /// How wide the line may be.
    pub room: Len,
    /// How much of that comes before the first part.
    pub indent: Len,
    /// Whether a word is parted even if its first part does not fit.
    pub is_forced: bool,
}

/// How many bytes a word can have that is parted. Longer ones are no words.
const MOST: usize = 400;

/// How many letters a word and its parts have at least.
struct Least {
    /// The whole word.
    word: usize,
    /// What is before the hyphen.
    before: usize,
    /// What is after it.
    after: usize,
}

impl Least {
    /// Reads `hyphenate-limit-chars`. What it leaves open is as usual in the
    /// language.
    fn of(style: &Style, hyphens: &Hyphens) -> Least {
        let items = style.get(Property::HYPHENATE_LIMIT_CHARS).items();
        let read = |at: usize| items.get(at).map(Value::number);
        let count = |number: Option<f64>| number.map(|number| number.max(0.0) as usize);
        let before = read(1).and_then(count);
        let after = read(2).map_or(before, count);
        Least {
            word: read(0).and_then(count).unwrap_or(5),
            before: before.unwrap_or(hyphens.before.max(2)),
            after: after.unwrap_or(hyphens.after.max(2)),
        }
    }
}

/// Reports whether a character is part of a word, as letters and the marks on
/// them are. An apostrophe is one between letters, and a soft hyphen says that
/// the word is parted there only.
fn is_in_word(c: char) -> bool {
    c.is_alphabetic() || matches!(c, '\'' | '\u{2019}' | '\u{ad}') || unicode::category(c).is_mark()
}

/// Returns how many letters a text has, without the marks on them.
fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// Returns the word around byte `at` of a text as its first byte and the one
/// after its last one, unless it is too long.
fn word_around(text: &str, at: usize) -> Option<(usize, usize)> {
    let low = text.floor_char_boundary(at.saturating_sub(MOST));
    let high = text.ceil_char_boundary(at + MOST);
    let is_edge = |c: char| !is_in_word(c);
    let start = match text[low..at].rfind(is_edge) {
        Some(found) => low + found + text[low + found..].chars().next()?.len_utf8(),
        None if low == 0 => 0,
        None => return None,
    };
    let end = match text[at..high].find(is_edge) {
        Some(found) => at + found,
        None if high == text.len() => high,
        None => return None,
    };
    Some((start, end))
}

/// Reports whether nothing but punctuation is beside a word up to the next
/// spaces or places where a line can end, as opposed to one in an address.
fn is_alone(paragraph: &Paragraph, start: usize, end: usize) -> bool {
    let text = &paragraph.text;
    let is_edge = |at: usize, c: char| c.is_whitespace() || paragraph.can_break(at);
    let before = text[..start].char_indices().rev().take(MOST);
    let after = text[end..].char_indices().take(MOST);
    let mut is_open = !paragraph.can_break(start);
    for (at, c) in before {
        if !is_open || c.is_whitespace() {
            break;
        }
        if c.is_alphanumeric() {
            return false;
        }
        is_open = !paragraph.can_break(at);
    }
    for (at, c) in after {
        if is_edge(end + at, c) {
            break;
        }
        if c.is_alphanumeric() {
            return false;
        }
    }
    true
}

/// Calls `found` with every byte of a word where it may be parted.
fn each_place(
    word: &str,
    hyphens: &Hyphens,
    least: &Least,
    is_english: bool,
    found: &mut dyn FnMut(usize),
) {
    let is_name = is_english && word.starts_with(char::is_uppercase);
    if is_name || word.contains('\u{ad}') || letters(word) < least.word {
        return;
    }
    for at in hyphens.places(word) {
        if letters(&word[..at]) >= least.before && letters(&word[at..]) >= least.after {
            found(at);
        }
    }
}

/// Returns the mark that shows that a word goes on, for letters that run as
/// those of an item at a level do, with the text that it is.
pub fn hyphen_of(
    style: &Style,
    set: &FontSet,
    axes: Axes,
    level: u8,
    spacing: Spacing,
) -> (Shaped, String) {
    let text = match style.get(Property::HYPHENATE_CHARACTER) {
        Value::Text(text) => text.to_string(),
        _ if set.first().font.glyph('\u{2010}') != 0 => "\u{2010}".to_owned(),
        _ => "-".to_owned(),
    };
    let shaped = set.shape(&text, "", direction_of(style, axes, level), spacing);
    (shaped, text)
}

impl Engine<'_> {
    /// Returns how wide the mark for a word that goes on is after the text of
    /// an item.
    pub(crate) fn hyphen_width(&self, item: &Item) -> Len {
        let style = self.style(item.id);
        let set = self.book.set(style);
        let axes = self.axes(item.id);
        let (shaped, _) = hyphen_of(style, &set, axes, item.level, Spacing::default());
        let spacing = match item.level % 2 {
            1 => spacing_of(style, &set).letter,
            _ => 0.0,
        };
        Len::above(shaped.width + spacing)
    }

    /// Reports whether words of the text of an item may be parted wherever
    /// their language allows it.
    #[inline]
    pub(crate) fn parts_words(&self, style: &Style) -> bool {
        style.word(Property::HYPHENS) == Word::AUTO
    }

    /// Returns the bytes of a paragraph between two others of an item where
    /// words may be parted, in order. The last one is the end of the item if
    /// `has_end` is set and a word can be parted there.
    pub(crate) fn word_parts(
        &self,
        paragraph: &Paragraph,
        item: &Item,
        (from, to): (u32, u32),
        has_end: bool,
    ) -> Vec<u32> {
        let mut places = Vec::new();
        let language = self.language_of(item.id);
        let Some(hyphens) = Hyphens::of(&language) else {
            return places;
        };
        let is_english = language
            .get(..2)
            .is_some_and(|own| own.eq_ignore_ascii_case("en"));
        let least = Least::of(self.style(item.id), &hyphens);
        let text = &paragraph.text;
        let (from, to) = (from as usize, to as usize);
        let last = if has_end { to } else { to.saturating_sub(1) };
        let mut at = from;
        while let Some(next) = text[at..to].find(is_in_word) {
            at += next;
            let Some((start, end)) = word_around(text, at) else {
                break;
            };
            let mut add = |place: usize| {
                if (from + 1..=last).contains(&(start + place)) {
                    places.push((start + place) as u32);
                }
            };
            if is_alone(paragraph, start, end) {
                each_place(&text[start..end], &hyphens, &least, is_english, &mut add);
            }
            at = end.min(to);
        }
        places
    }

    /// Ends a line with a part of a word and a hyphen: the longest that fits, or
    /// the shortest there is if it is forced. The word may have started in an
    /// earlier text of the line. Returns how wide the line is then, with its
    /// indent, or nothing if no word can be parted.
    pub(crate) fn part_word(
        &self,
        paragraph: &Paragraph,
        line: &mut Line,
        cursor: &mut Cursor,
        parting: &Parting,
    ) -> Option<Len> {
        let last = line.items.len().checked_sub(1)?;
        let mut shortest = None;
        for number in (0..=last).rev() {
            let part = &line.items[number];
            let item = &paragraph.items[part.item];
            let run = match &item.kind {
                ItemKind::Text(run) => run,
                ItemKind::Open
                | ItemKind::Close
                | ItemKind::Gap(_)
                | ItemKind::Out
                | ItemKind::Float => continue,
                _ => break,
            };
            let start = part.start.max(parting.from);
            let end = if number == last { parting.to } else { part.end };
            let style = self.style(item.id);
            let wraps = style.word(Property::TEXT_WRAP_MODE) != Word::NOWRAP;
            if start < end && wraps && self.parts_words(style) {
                let places = self.word_parts(paragraph, item, (start, end), number != last);
                let widths = line.items[..number].iter().map(|part| part.width);
                let before = widths.fold(parting.indent, |all, own| all + own);
                let hyphen = self.hyphen_width(item);
                let width_to = |place: u32| {
                    let own = run.width(part.start - item.start, place - item.start);
                    Len::above(own) + part.lead() + hyphen
                };
                let fits = |place: &&u32| before + width_to(**place) <= parting.room;
                if let Some(place) = places.iter().rev().find(fits) {
                    let width = width_to(*place);
                    end_with_hyphen(paragraph, line, cursor, (number, *place, width));
                    return Some(before + width);
                }
                if let Some(place) = places.first() {
                    shortest = Some((before, (number, *place, width_to(*place))));
                }
            }
            if part.start <= parting.from {
                break;
            }
        }
        let (before, cut) = shortest.filter(|_| parting.is_forced)?;
        end_with_hyphen(paragraph, line, cursor, cut);
        Some(before + cut.2)
    }
}

/// Cuts a line off at a byte of the text of one of its parts, which gets a
/// hyphen and a width, and sets where the next line starts.
fn end_with_hyphen(
    paragraph: &Paragraph,
    line: &mut Line,
    cursor: &mut Cursor,
    (number, place, width): (usize, u32, Len),
) {
    line.items.truncate(number + 1);
    let part = &mut line.items[number];
    part.end = place;
    part.width = width;
    part.has_hyphen = true;
    let is_end = place == paragraph.items[part.item].end;
    cursor.item = part.item + usize::from(is_end);
    cursor.at = if is_end { 0 } else { place };
    let mut open = Vec::clone(&line.open);
    for part in &line.items {
        let item = &paragraph.items[part.item];
        match item.kind {
            ItemKind::Open => open.push(item.id),
            ItemKind::Close => drop(open.pop()),
            _ => {}
        }
    }
    cursor.open = Rc::new(open);
}
