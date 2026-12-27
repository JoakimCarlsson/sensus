//! Grids that take rows or columns from the grid around them.

use crate::engine::Engine;
use crate::geometry::{Axes, Len};
use crate::tree::{BoxId, Kind};
use css::value::Value;
use css::{Property, Word};
use dom::Atom;

/// The rows or columns a grid lends to a grid that is one of its items.
#[derive(Clone, PartialEq, Debug)]
pub struct Lent {
    /// The names of the lines before, between and after them.
    pub lines: Vec<Vec<Atom>>,
    /// The space between them in the grid that lends them.
    pub gap: Len,
    /// Where they start in the content of the borrowing grid, and how large
    /// they are. Empty until the lending grid has sized them.
    pub tracks: Vec<(Len, Len)>,
}

/// Returns the property that lists the columns, with `is_column`, or the rows.
fn template(is_column: bool) -> Property {
    if is_column {
        Property::GRID_TEMPLATE_COLUMNS
    } else {
        Property::GRID_TEMPLATE_ROWS
    }
}

/// Reads the names that `subgrid [a] repeat(auto-fill, [b])` gives to `count`
/// lines. Without a count, as many lines as are listed are returned.
pub fn own_names(value: &Value, count: Option<usize>) -> Vec<Vec<Atom>> {
    let mut before = Vec::new();
    let mut repeated = Vec::new();
    let mut after = Vec::new();
    let mut has_repeated = false;
    let mut names: Option<Vec<Atom>> = None;
    for item in value.items().iter().skip(1) {
        match item {
            Value::Mark('[') => names = Some(Vec::new()),
            Value::Mark(']') => {
                let list = if has_repeated {
                    &mut after
                } else {
                    &mut before
                };
                list.extend(names.take());
            }
            Value::Name(name) => names.iter_mut().for_each(|list| list.push(*name)),
            Value::Function(function) if function.name == Word::REPEAT => {
                let mut list = Vec::new();
                let mut open: Option<Vec<Atom>> = None;
                for item in function.items.iter().skip(1) {
                    match item {
                        Value::Mark('[') => open = Some(Vec::new()),
                        Value::Mark(']') => list.extend(open.take()),
                        Value::Name(name) => open.iter_mut().for_each(|own| own.push(*name)),
                        _ => {}
                    }
                }
                match function.items.first().and_then(Value::number) {
                    Some(times) => {
                        for _ in 0..(times as usize).min(10_000) {
                            before.extend(list.iter().cloned());
                        }
                    }
                    None => {
                        repeated = list;
                        has_repeated = true;
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(count) = count
        && !repeated.is_empty()
    {
        let times = count.saturating_sub(before.len() + after.len()) / repeated.len();
        for _ in 0..times {
            before.extend(repeated.iter().cloned());
        }
    }
    before.append(&mut after);
    if let Some(count) = count {
        before.resize(count, Vec::new());
    }
    before
}

impl Engine<'_> {
    /// Reports whether a grid item takes its columns, with `is_column`, or its
    /// rows from a grid whose lines run as `around`.
    pub fn is_subgrid(&self, id: BoxId, is_column: bool, around: Axes) -> bool {
        let style = self.style(id);
        let contain = style.get(Property::CONTAIN).items();
        let is_contained = contain.iter().any(|item| {
            [Word::LAYOUT, Word::PAINT, Word::STRICT, Word::CONTENT]
                .into_iter()
                .any(|word| item.is(word))
        });
        matches!(self.tree[id].kind, Kind::Grid)
            && self.axes(id).is_parallel(around)
            && !is_contained
            && style.get(Property::CONTAINER_TYPE).is(Word::NORMAL)
            && style
                .get(template(is_column))
                .items()
                .first()
                .is_some_and(|item| item.is(Word::SUBGRID))
    }

    /// Returns how many tracks an item with an automatic place spans, if its
    /// list of line names says so.
    pub fn subgrid_span(&self, id: BoxId, is_column: bool, around: Axes) -> Option<i32> {
        if !self.is_subgrid(id, is_column, around) {
            return None;
        }
        let names = own_names(self.style(id).get(template(is_column)), None);
        (names.len() > 2).then(|| names.len() as i32 - 1)
    }

    /// Returns the borders, paddings and margins of a borrowing grid at the
    /// start and end of the lending grid's columns, with `is_column`, or rows.
    pub fn subgrid_edges(
        &self,
        id: BoxId,
        is_column: bool,
        around: Axes,
        base: Option<Len>,
    ) -> (Len, Len) {
        let frame = self.frame(id, base);
        let margins = self.plain_margins(id, around, base);
        if !is_column {
            (
                frame.border.start + frame.padding.start + margins.start,
                frame.border.end + frame.padding.end + margins.end,
            )
        } else {
            let left = frame.left() + margins.left;
            let right = frame.inline() - frame.left() + margins.right;
            if around.is_reversed {
                (right, left)
            } else {
                (left, right)
            }
        }
    }
}
