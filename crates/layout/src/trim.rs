//! What `text-box-trim` cuts off the first and last lines of a block.

use css::{Property, Word};

use crate::engine::Engine;
use crate::geometry::Len;
use crate::inline::is_central;
use crate::line::is_under_first;
use crate::tree::{BoxId, Kind, flag};

impl Engine<'_> {
    /// Reports whether the first line in a box, or the last one if `is_end`,
    /// is to be trimmed: by the box itself, or by a block around it that has
    /// no line, border or padding between its edge and that of this box.
    fn is_trimmed(&self, mut id: BoxId, is_end: bool) -> bool {
        let side = if is_end {
            Word::TRIM_END
        } else {
            Word::TRIM_START
        };
        loop {
            let own = &self.tree[id];
            let style = self.style(id);
            if !own.is(flag::ANONYMOUS) {
                let trim = style.word(Property::TEXT_BOX_TRIM);
                if trim == side || trim == Word::TRIM_BOTH {
                    return true;
                }
                let frame = self.frame(id, None);
                let edge = if is_end {
                    frame.block() - frame.start()
                } else {
                    frame.start()
                };
                if edge > Len::ZERO {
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
        let (over, under) = self.letter_edges(id);
        self.is_first.set(false);
        let edge = if is_end == is_under_first(self.axes(id)) {
            over
        } else {
            under
        };
        reach - edge
    }

    /// Returns how far up and down from the base line the parts of letters go
    /// that `text-box-edge` names.
    fn letter_edges(&self, id: BoxId) -> (Len, Len) {
        let style = self.style(id);
        let words = style.get(Property::TEXT_BOX_EDGE).items();
        let first = &words[0];
        let last = &words[words.len() - 1];
        let set = self.book.set(style);
        let used = set.first();
        let middle = if is_central(style) {
            (used.ascent - used.descent) / 2.0
        } else {
            0.0
        };
        let over = if first.is(Word::CAP) {
            used.metrics.cap_height * used.scale()
        } else if first.is(Word::EX) {
            used.metrics.x_height * used.scale()
        } else {
            used.ascent
        };
        let under = if words.len() > 1 && last.is(Word::ALPHABETIC) {
            0.0
        } else {
            used.descent
        };
        (
            Len::px((over - middle).into()),
            Len::px((under + middle).into()),
        )
    }

    /// Returns how far up and down from its base line the content of an element
    /// in a line goes, whose letters go up and down by `whole`.
    pub fn trimmed_edges(&self, id: BoxId, whole: (Len, Len)) -> (Len, Len) {
        let trim = self.style(id).word(Property::TEXT_BOX_TRIM);
        if trim == Word::NONE {
            return whole;
        }
        let own = self.letter_edges(id);
        let is_turned = is_under_first(self.axes(id));
        let (at_over, at_under) = if is_turned {
            (Word::TRIM_END, Word::TRIM_START)
        } else {
            (Word::TRIM_START, Word::TRIM_END)
        };
        let pick = |side: Word, own: Len, whole: Len| {
            if trim == side || trim == Word::TRIM_BOTH {
                own
            } else {
                whole
            }
        };
        (
            pick(at_over, own.0, whole.0),
            pick(at_under, own.1, whole.1),
        )
    }
}
