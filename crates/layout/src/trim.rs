//! What `text-box-trim` cuts off the first and last lines of a block.

use css::{Property, Word};

use crate::engine::Engine;
use crate::geometry::Len;
use crate::inline::is_central;
use crate::tree::{BoxId, Kind, flag};

impl Engine<'_> {
    /// Reports whether the first line in a box, or the last one if `is_end`,
    /// is to be trimmed: by the box itself, or by a block around it that has
    /// no line, border or padding between its edge and that of this box.
    fn is_trimmed(&self, mut id: BoxId, is_end: bool) -> bool {
        let (side, padding, border) = if is_end {
            (
                Word::TRIM_END,
                Property::PADDING_BOTTOM,
                Property::BORDER_BOTTOM_WIDTH,
            )
        } else {
            (
                Word::TRIM_START,
                Property::PADDING_TOP,
                Property::BORDER_TOP_WIDTH,
            )
        };
        loop {
            let own = &self.tree[id];
            let style = self.style(id);
            if !own.is(flag::ANONYMOUS) {
                let trim = style.word(Property::TEXT_BOX_TRIM);
                if trim == side || trim == Word::TRIM_BOTH {
                    return true;
                }
                let has_edge = [padding, border]
                    .iter()
                    .any(|property| style.get(*property).resolve(0.0).is_some_and(|w| w > 0.0));
                if has_edge {
                    return false;
                }
            }
            let parent = own.parent;
            if own.is(flag::ROOT) || own.is(flag::CONTEXT | flag::ITEM) {
                return false;
            }
            let siblings = &self.tree[parent].children;
            let Some(at) = siblings.iter().position(|child| *child == id) else {
                return false;
            };
            let beyond = if is_end {
                &siblings[at + 1..]
            } else {
                &siblings[..at]
            };
            let is_edge = beyond
                .iter()
                .all(|child| self.tree[*child].is(flag::OUT) || self.tree[*child].is(flag::FLOATS));
            if !is_edge || !matches!(self.tree[parent].kind, Kind::Block) {
                return false;
            }
            id = parent;
        }
    }

    /// Returns how much to cut off the start of the first line of a block, or
    /// the end of its last one, given how far the line goes from its base line
    /// to that side. `in_first` says that the line has the styles of a first
    /// line.
    pub fn text_box_trim(&self, id: BoxId, reach: Len, is_end: bool, in_first: bool) -> Len {
        if !self.is_trimmed(id, is_end) {
            return Len::ZERO;
        }
        self.is_first.set(in_first);
        let style = self.style(id);
        let words = style.get(Property::TEXT_BOX_EDGE).items();
        let first = &words[0];
        let last = &words[words.len() - 1];
        let set = self.book.set(style);
        let used = set.first();
        let (ascent, descent) = if is_central(style) {
            let half = (used.ascent + used.descent) / 2.0;
            (half, half)
        } else {
            (used.ascent, used.descent)
        };
        let edge = if is_end {
            if words.len() > 1 && last.is(Word::ALPHABETIC) {
                0.0
            } else {
                descent
            }
        } else if first.is(Word::CAP) {
            used.metrics.cap_height * used.scale()
        } else if first.is(Word::EX) {
            used.metrics.x_height * used.scale()
        } else {
            ascent
        };
        self.is_first.set(false);
        reach - Len::px(edge.into())
    }
}
