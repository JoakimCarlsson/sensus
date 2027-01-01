//! What `text-box-trim` cuts off the first and last lines of a block.

use css::style::Style;
use css::{Property, Word};
use std::rc::Rc;

use crate::engine::Engine;
use crate::fonts::Used;
use crate::geometry::Len;
use crate::inline::is_central;
use crate::line::is_under_first;
use crate::tree::{BoxId, Kind, Tree, flag};

/// Reports whether any box of a page asks for its first or last lines to be
/// trimmed.
pub fn has_trims(tree: &Tree) -> bool {
    let asks = |style: &Rc<Style>| style.word(Property::TEXT_BOX_TRIM) != Word::NONE;
    let mut last: Option<&Rc<Style>> = None;
    tree.boxes.iter().any(|own| {
        let is_known = last.is_some_and(|last| Rc::ptr_eq(last, &own.style));
        last = Some(&own.style);
        !is_known && asks(&own.style) || own.first_line.as_ref().is_some_and(asks)
    })
}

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
            let is_atom = own.is(flag::INLINE) && matches!(own.kind, Kind::Block);
            if is_atom || own.is(flag::ROOT | flag::ITEM | flag::OUT | flag::FLOATS) {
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
            let is_edge = beyond.iter().all(|child| self.makes_no_line(*child));
            if !is_edge || !matches!(self.tree[parent].kind, Kind::Block | Kind::Inline) {
                return false;
            }
            id = parent;
        }
    }

    /// Reports whether a box beside one with lines has no line of its own: it
    /// is out of the flow, or an anonymous block around nothing but space that
    /// collapses and elements without borders and padding, as is left of an
    /// element in a line that a block splits.
    fn makes_no_line(&self, id: BoxId) -> bool {
        let mut left = vec![id];
        while let Some(next) = left.pop() {
            let own = &self.tree[next];
            if own.is(flag::OUT | flag::FLOATS) {
                continue;
            }
            let is_empty = match &own.kind {
                Kind::Block => own.is(flag::ANONYMOUS),
                Kind::Inline => {
                    let frame = self.frame(next, None);
                    frame.inline() == Len::ZERO && frame.block() == Len::ZERO
                }
                Kind::Text(source) => {
                    self.style(next).word(Property::WHITE_SPACE_COLLAPSE) == Word::COLLAPSE
                        && source.read(|text, _| text.trim_ascii().is_empty())
                }
                _ => false,
            };
            if !is_empty {
                return false;
            }
            left.extend(own.children.iter().copied());
        }
        true
    }

    /// Returns how much to cut off the start of the first line of a block, or
    /// the end of its last one, given how far the line goes from its base line
    /// to that side. `in_first` says that the line has the styles of a first
    /// line.
    pub fn text_box_trim(&self, id: BoxId, reach: Len, is_end: bool, in_first: bool) -> Len {
        if !self.trims_text || !self.is_trimmed(id, is_end) {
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
    /// that `text-box-edge` names. A single name stands for both sides, where
    /// it is one of the other side as well.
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
        } else if first.is(Word::IDEOGRAPHIC) {
            ideographic_edges(&used, false).0
        } else if first.is(Word::IDEOGRAPHIC_INK) {
            ideographic_edges(&used, true).0
        } else {
            used.ascent
        };
        let under = if last.is(Word::ALPHABETIC) {
            let roman = used.font.face.baseline_mark(b"romn");
            roman.map_or(0.0, |at| -at * used.scale())
        } else if last.is(Word::IDEOGRAPHIC) {
            ideographic_edges(&used, false).1
        } else if last.is(Word::IDEOGRAPHIC_INK) {
            ideographic_edges(&used, true).1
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

/// Returns how far up and down from the base line the box of the ideographs
/// of a font goes, or that of their ink if `is_ink`. A font that does not say
/// has a box as high as its size, divided as its ascent and descent are.
fn ideographic_edges(used: &Used, is_ink: bool) -> (f32, f32) {
    let face = &used.font.face;
    let mark = |tag: &[u8; 4]| face.baseline_mark(tag).map(|at| at * used.scale());
    let height = used.ascent + used.descent;
    let share = if height > 0.0 {
        used.size / height
    } else {
        0.0
    };
    let under = mark(b"ideo").map_or(used.descent * share, |at| -at);
    let over = mark(b"idtp").unwrap_or(used.size - under);
    if !is_ink {
        return (over, under);
    }
    (
        mark(b"icft").unwrap_or(over),
        mark(b"icfb").map_or(under, |at| -at),
    )
}
