//! `text-group-align`: all lines of a block moved together.

use css::{Property, Word};

use crate::block::Room;
use crate::engine::Engine;
use crate::geometry::{Axes, Len};
use crate::inline::{Cursor, Limits, Line, Paragraph};
use crate::tree::BoxId;

/// Where the lines of a block are that are aligned together.
#[derive(Clone, Copy)]
pub(crate) struct Group {
    /// How far right of the left side of the block they start.
    left: Len,
    /// How wide the longest of them is.
    width: Len,
}

impl Group {
    /// Returns the sides of the room that lines are aligned in, for those of
    /// the block.
    pub(crate) fn bounds(&self, bounds: (Len, Len)) -> (Len, Len) {
        let left = bounds.0 + self.left;
        (left, left + self.width)
    }
}

impl Engine<'_> {
    /// Fills the lines of a block as if nothing floated and passes each on with
    /// its paragraph and indent. `first` is the text with the styles of the
    /// first line, if that has some.
    pub(crate) fn each_line(
        &self,
        (usual, first): (&Paragraph, Option<&Paragraph>),
        axes: Axes,
        room: &Room,
        indent: Len,
        mut each: impl FnMut(&Paragraph, &Line, Len),
    ) {
        let mut cursor = Cursor::default();
        let mut is_first = true;
        while cursor.item < usual.items.len() {
            let styled = first.filter(|_| is_first);
            let paragraph = styled.unwrap_or(usual);
            self.is_first.set(styled.is_some());
            let indent = if is_first { indent } else { Len::ZERO };
            let mut float = |_, _, _| None;
            let mut limits = Limits {
                width: room.width,
                start: Len::ZERO,
                room: *room,
                is_cut: false,
                float: &mut float,
            };
            let (line, next) = self.fill_line(paragraph, &cursor, axes, indent, &mut limits);
            if !line.is_empty {
                each(paragraph, &line, indent);
            }
            self.is_first.set(false);
            is_first &= line.is_empty;
            if next.item == cursor.item && next.at == cursor.at {
                cursor.item += 1;
                cursor.at = 0;
            } else {
                cursor = next;
            }
        }
    }

    /// Returns where the lines of a block are if they are aligned together.
    pub(crate) fn group_of(
        &self,
        id: BoxId,
        paragraphs: (&Paragraph, Option<&Paragraph>),
        axes: Axes,
        room: &Room,
        indent: Len,
    ) -> Option<Group> {
        let align = self.style(id).word(Property::TEXT_GROUP_ALIGN);
        if align == Word::NONE {
            return None;
        }
        let mut width = Len::ZERO;
        self.each_line(paragraphs, axes, room, indent, |_, line, _| {
            width = width.max(line.width);
        });
        let width = width.min(room.width);
        let free = room.width - width;
        let left = match align {
            Word::CENTER => free.half(),
            Word::RIGHT => free,
            Word::START if axes.is_reversed => free,
            Word::END if !axes.is_reversed => free,
            _ => Len::ZERO,
        };
        Some(Group { left, width })
    }
}
