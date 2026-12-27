//! `-webkit-line-clamp`: a box that ends after some of its lines.

use crate::engine::{Engine, Space};
use crate::fragment::{Fragment, Shape};
use crate::geometry::Len;
use crate::inline::ItemKind;
use crate::tree::{BoxId, Kind, flag};
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;

/// Returns after how many lines a box with this style ends, if it is one that
/// `-webkit-line-clamp` works on: its `display` was `-webkit-box`, which the
/// cascade has turned into a block.
pub fn lines_of(style: &Style) -> Option<u32> {
    let is_box = matches!(
        style.original_display,
        Word::WEBKIT_BOX | Word::WEBKIT_INLINE_BOX
    );
    let is_down = style.word(Property::WEBKIT_BOX_ORIENT) == Word::VERTICAL;
    match style.get(Property::WEBKIT_LINE_CLAMP) {
        Value::Number(count) if is_box && is_down && *count >= 1.0 => Some(*count as u32),
        _ => None,
    }
}

impl Engine<'_> {
    /// Ends a box after its line number `count`, if it has more: the line gets
    /// dots at its end and the boxes around it are only as high as up to there.
    /// Lines in what does not mix with the box are not counted.
    pub fn clamp(&self, fragment: &mut Fragment, count: u32, space: &Space) {
        if fragment.axes.is_vertical || self.line_count(fragment) <= count {
            return;
        }
        let mut left = count;
        self.end_at(fragment, &mut left, space.fixed.block.is_none());
    }

    /// Reports whether the lines of a box in another one count for it.
    fn is_counted(&self, fragment: &Fragment) -> bool {
        let own = &self.tree[fragment.id];
        matches!(fragment.shape, Shape::Block)
            && matches!(own.kind, Kind::Block)
            && !own.is(flag::OUT)
            && !own.is(flag::FLOATS)
            && !own.is(flag::CONTEXT)
    }

    /// Returns how many lines a box has.
    fn line_count(&self, fragment: &Fragment) -> u32 {
        fragment
            .children
            .iter()
            .map(|child| match child.fragment.shape {
                Shape::Line(_) => 1,
                _ if self.is_counted(&child.fragment) => self.line_count(&child.fragment),
                _ => 0,
            })
            .sum()
    }

    /// Looks for the last line that is shown, `left` lines from here, and ends
    /// the box after it. Returns whether it was found. `may_shrink` says whether
    /// the box may become less high.
    fn end_at(&self, fragment: &mut Fragment, left: &mut u32, may_shrink: bool) -> bool {
        let id = fragment.id;
        let mut found = None;
        for (number, child) in fragment.children.iter_mut().enumerate() {
            if matches!(child.fragment.shape, Shape::Line(_)) {
                *left -= 1;
                if *left == 0 {
                    let line = Rc::make_mut(&mut child.fragment);
                    let dots = self.dots(id);
                    let width = line.size.width;
                    add_dots(line, Len::ZERO, width - dots, id);
                    found = Some((number, child.at.y + child.fragment.size.height, Len::ZERO));
                    break;
                }
            } else if self.is_counted(&child.fragment) {
                let before = child.fragment.size.height;
                if self.line_count(&child.fragment) < *left {
                    *left -= self.line_count(&child.fragment);
                    continue;
                }
                self.end_at(Rc::make_mut(&mut child.fragment), left, true);
                let after = child.fragment.size.height;
                found = Some((number, child.at.y + after, before - after));
                break;
            }
        }
        let Some((number, end, removed)) = found else {
            return false;
        };
        for child in &mut fragment.children[number + 1..] {
            child.at.y -= removed;
        }
        let style = self.tree[id].style.clone();
        if may_shrink && style.get(Property::HEIGHT).is(Word::AUTO) {
            let height = end + fragment.padding.bottom + fragment.border.bottom;
            let least = crate::engine::length(style.get(Property::MIN_HEIGHT), None);
            fragment.size.height = height.max(least.unwrap_or(Len::ZERO));
        }
        true
    }
}

/// Puts the dots of `block` after the last text in a part of a line that leaves
/// room for them before `limit`, cutting text off after a word, or else inside
/// one. `at` is where the part starts on the line. Returns whether dots were
/// placed.
fn add_dots(fragment: &mut Fragment, at: Len, limit: Len, block: BoxId) -> bool {
    for child in fragment.children.iter_mut().rev() {
        let start = at + child.at.x;
        let width = child.fragment.size.width;
        let own = Rc::make_mut(&mut child.fragment);
        let Shape::Text(part) = &mut own.shape else {
            if add_dots(own, start, limit, block) {
                return true;
            }
            continue;
        };
        let item = &part.paragraph.items[part.item as usize];
        let ItemKind::Text(run) = &item.kind else {
            continue;
        };
        if start + width <= limit {
            part.cut = Some((part.end, Some(block)));
            return true;
        }
        let text = &part.paragraph.text[part.start as usize..part.end as usize];
        let from = part.start - item.start;
        let fits = |end: &usize| start + Len::above(run.width(from, from + *end as u32)) <= limit;
        let words = text.match_indices(' ').map(|(end, _)| end);
        let best = words.filter(fits).last().or_else(|| {
            let ends = text.char_indices().map(|(end, _)| end);
            ends.filter(|end| *end > 0).filter(fits).last()
        });
        match best {
            Some(end) => {
                let end = text[..end].trim_end().len();
                part.cut = Some((part.start + end as u32, Some(block)));
                return true;
            }
            None => part.cut = Some((part.start, None)),
        }
    }
    false
}
