//! How elements look as style sheets say.

use css::{Property, Word};
use dom::NodeRef;
use extract::{Display, Look, Styles};
use web::Web;

/// Knows how the elements of a page look.
pub struct Live<'w>(pub &'w Web);

impl Styles for Live<'_> {
    fn look(&self, node: NodeRef) -> Look {
        if node.as_element().is_none() {
            return Look {
                display: Display::Inline,
                visible: true,
                preserve: false,
            };
        }
        let style = self.0.style_of(node);
        let display = match style.word(Property::DISPLAY) {
            Word::NONE => Display::None,
            Word::INLINE
            | Word::CONTENTS
            | Word::RUBY
            | Word::RUBY_TEXT
            | Word::INLINE_BLOCK
            | Word::INLINE_FLEX
            | Word::INLINE_GRID
            | Word::INLINE_GRID_LANES => Display::Inline,
            Word::TABLE | Word::INLINE_TABLE => Display::Table,
            Word::TABLE_ROW => Display::Row,
            Word::TABLE_CELL => Display::Cell,
            _ => Display::Block,
        };
        let spaces = style.word(Property::WHITE_SPACE_COLLAPSE);
        Look {
            display,
            visible: style.word(Property::VISIBILITY) == Word::VISIBLE,
            preserve: matches!(spaces, Word::PRESERVE | Word::BREAK_SPACES),
        }
    }
}
