//! `hanging-punctuation`: marks at the ends of lines that stick out.

use css::style::Style;
use css::{Property, Word};
use unicode::{Category, category};

use crate::engine::Engine;
use crate::geometry::Len;
use crate::inline::{Item, ItemKind, Line, Paragraph, is_hanging_space, spaces_of};

/// Which marks stick out of lines.
#[derive(Clone, Copy)]
pub(crate) struct Hanging {
    /// Opening marks at the start of the first line.
    first: bool,
    /// Closing marks at the end of the last line.
    last: bool,
    /// Stops and commas at the ends of all lines.
    forced: bool,
    /// Stops and commas at the ends of lines they do not fit in.
    allowed: bool,
}

/// A mark at the end of a line that may stick out.
#[derive(Clone, Copy)]
pub(crate) struct Hung {
    /// How wide it is.
    pub width: Len,
    /// Whether it sticks out even if it fits.
    pub always: bool,
}

impl Hanging {
    /// Reads the property. Returns nothing if no marks stick out.
    #[inline]
    pub(crate) fn of(style: &Style) -> Option<Hanging> {
        let value = style.get(Property::HANGING_PUNCTUATION);
        if value.is(Word::NONE) {
            return None;
        }
        let items = value.items();
        let has = |word: Word| items.iter().any(|item| item.is(word));
        Some(Hanging {
            first: has(Word::FIRST),
            last: has(Word::LAST),
            forced: has(Word::FORCE_END),
            allowed: has(Word::ALLOW_END),
        })
    }
}

/// Reports whether a character is a quotation mark that may open or close.
fn is_quote(c: char) -> bool {
    matches!(c, '\'' | '"')
        || matches!(
            category(c),
            Category::InitialPunctuation | Category::FinalPunctuation
        )
}

/// Reports whether a character can stick out at the start of a text.
fn is_opening(c: char) -> bool {
    c == '\u{3000}' || is_quote(c) || category(c) == Category::OpenPunctuation
}

/// Reports whether a character can stick out at the end of a text.
fn is_closing(c: char) -> bool {
    is_quote(c) || category(c) == Category::ClosePunctuation
}

/// Reports whether a character is a stop or comma that can stick out at the end
/// of a line.
fn is_stop(c: char) -> bool {
    matches!(
        c,
        ',' | '.'
            | '\u{60c}'
            | '\u{6d4}'
            | '\u{3001}'
            | '\u{3002}'
            | '\u{ff0c}'
            | '\u{ff0e}'
            | '\u{fe50}'
            | '\u{fe51}'
            | '\u{fe52}'
            | '\u{ff61}'
            | '\u{ff64}'
    )
}

impl Engine<'_> {
    /// Reports whether an edge of an inline element takes no room.
    fn is_thin(&self, item: &Item) -> bool {
        let axes = self.axes(item.id);
        let edges = self.inline_edges(item.id, axes, None);
        let is_left = matches!(item.kind, ItemKind::Open) != axes.is_reversed;
        let own = if is_left { edges.left } else { edges.right };
        own == Len::ZERO
    }

    /// Reports whether nothing that takes room is in some text of an item.
    fn is_blank(&self, paragraph: &Paragraph, item: &Item, from: u32, to: u32) -> bool {
        let text = &paragraph.text[from as usize..to as usize];
        text.is_empty()
            || text.bytes().all(|byte| byte == b' ') && spaces_of(self.style(item.id)).collapses
    }

    /// Reports whether a byte of an item is where the text of a block starts.
    fn starts_text(&self, paragraph: &Paragraph, number: usize, at: u32) -> bool {
        let item = &paragraph.items[number];
        self.is_blank(paragraph, item, item.start, at)
            && paragraph.items[..number]
                .iter()
                .rev()
                .all(|item| match item.kind {
                    ItemKind::Text(_) => self.is_blank(paragraph, item, item.start, item.end),
                    ItemKind::Open | ItemKind::Close => self.is_thin(item),
                    ItemKind::Out | ItemKind::Float => true,
                    _ => false,
                })
    }

    /// Reports whether a byte of an item is where the text of a block ends.
    fn ends_text(&self, paragraph: &Paragraph, number: usize, at: u32) -> bool {
        let item = &paragraph.items[number];
        self.is_blank(paragraph, item, at, item.end)
            && paragraph.items[number + 1..]
                .iter()
                .all(|item| match item.kind {
                    ItemKind::Text(_) => self.is_blank(paragraph, item, item.start, item.end),
                    ItemKind::Open | ItemKind::Close => self.is_thin(item),
                    ItemKind::Out | ItemKind::Float | ItemKind::Newline => true,
                    _ => false,
                })
    }

    /// Reports whether a line can end at a byte of an item with nothing that
    /// takes room between that and its end.
    fn may_end_at(&self, paragraph: &Paragraph, number: usize, at: u32) -> bool {
        let can_end = |at: u32| {
            paragraph.can_break(at as usize)
                || paragraph.text[at as usize..].starts_with(is_hanging_space)
        };
        if at < paragraph.items[number].end {
            return can_end(at);
        }
        for item in &paragraph.items[number + 1..] {
            match item.kind {
                ItemKind::Open | ItemKind::Close if self.is_thin(item) => {}
                ItemKind::Open | ItemKind::Close => return false,
                ItemKind::Out | ItemKind::Float | ItemKind::Gap(_) => {}
                ItemKind::Text(_) if item.end == item.start => {}
                ItemKind::Text(_) | ItemKind::Atom => return can_end(item.start),
                _ => return true,
            }
        }
        true
    }

    /// Returns how wide the mark at a byte of an item is, if it sticks out at the
    /// start of the text of its block, and zero if it does not.
    pub(crate) fn first_hang(&self, paragraph: &Paragraph, number: usize, at: u32) -> Len {
        let item = &paragraph.items[number];
        let hanging = Hanging::of(self.style(item.id)).filter(|own| own.first);
        let (Some(_), ItemKind::Text(run)) = (hanging, &item.kind) else {
            return Len::ZERO;
        };
        let text = &paragraph.text[at as usize..item.end as usize];
        let Some(c) = text.chars().next().filter(|c| is_opening(*c)) else {
            return Len::ZERO;
        };
        if !self.starts_text(paragraph, number, at) {
            return Len::ZERO;
        }
        let from = at - item.start;
        Len::above(run.width(from, from + c.len_utf8() as u32))
    }

    /// Returns the mark before a byte of an item that may stick out if a line
    /// ends there.
    pub(crate) fn end_hang(&self, paragraph: &Paragraph, number: usize, end: u32) -> Option<Hung> {
        let item = &paragraph.items[number];
        let ItemKind::Text(run) = &item.kind else {
            return None;
        };
        let hanging = Hanging::of(self.style(item.id))?;
        let text = &paragraph.text[item.start as usize..end as usize];
        let c = text.chars().next_back()?;
        let hangs_stop = is_stop(c) && (hanging.forced || hanging.allowed);
        let does_hang = if hangs_stop {
            self.may_end_at(paragraph, number, end)
        } else {
            hanging.last && is_closing(c) && self.ends_text(paragraph, number, end)
        };
        let to = end - item.start;
        does_hang.then(|| Hung {
            width: Len::above(run.width(to - c.len_utf8() as u32, to)),
            always: !hangs_stop || hanging.forced,
        })
    }

    /// Returns the mark a line ends with that may stick out.
    pub(crate) fn line_hang(&self, paragraph: &Paragraph, line: &Line) -> Option<Hung> {
        for part in line.items.iter().rev() {
            match paragraph.items[part.item].kind {
                ItemKind::Text(_) if part.has_hyphen => return None,
                ItemKind::Text(_) => {
                    let text = &paragraph.text[part.start as usize..part.end as usize];
                    let shown = text.trim_end_matches(is_hanging_space).len() as u32;
                    if shown > 0 {
                        return self.end_hang(paragraph, part.item, part.start + shown);
                    }
                }
                ItemKind::Open | ItemKind::Close if part.width != Len::ZERO => return None,
                ItemKind::Open
                | ItemKind::Close
                | ItemKind::Gap(_)
                | ItemKind::Newline
                | ItemKind::Out => {}
                _ => return None,
            }
        }
        None
    }

    /// Lets the mark a line ends with stick out, if it does. Returns whether it
    /// does. `room` is how wide the line may be.
    pub(crate) fn hang_end(&self, paragraph: &Paragraph, line: &mut Line, room: Len) -> bool {
        let hung = self.line_hang(paragraph, line);
        let Some(hung) = hung.filter(|own| own.always || line.width > room) else {
            return false;
        };
        line.width -= hung.width;
        line.hung = hung.width;
        true
    }
}
