//! Grids that take rows or columns from the grid around them.

use crate::engine::Engine;
use crate::geometry::{Axes, Edges, Len};
use crate::tree::{BoxId, Kind};
use css::value::Value;
use css::{Property, Word};
use dom::Atom;

/// How far the base lines that items share are from the start and from the end
/// of each track, where there are any.
pub type SharedLines = Vec<[Option<Len>; 2]>;

/// Returns the base lines a grid shares with a grid that borrows its tracks, as
/// that one sees them. `edges` is the room the borrowing grid takes before and
/// after the tracks, and `half` what its wider gaps take of a track.
pub fn lines_inside(outer: &[[Option<Len>; 2]], edges: (Len, Len), half: Len) -> SharedLines {
    let last = outer.len().saturating_sub(1);
    let around = |at: usize| track_edges(at, last, edges, half);
    let lines = outer.iter().enumerate();
    lines
        .map(|(at, [start, end])| {
            let (before, after) = around(at);
            [start.map(|own| own - before), end.map(|own| own - after)]
        })
        .collect()
}

/// Adds the base lines of a borrowing grid to those of the tracks it borrows.
/// The arguments are those of [`lines_inside`].
pub fn join_lines(
    outer: &mut [[Option<Len>; 2]],
    inner: &[[Option<Len>; 2]],
    edges: (Len, Len),
    half: Len,
) {
    let last = outer.len().saturating_sub(1);
    for (at, (own, [start, end])) in outer.iter_mut().zip(inner).enumerate() {
        let (before, after) = track_edges(at, last, edges, half);
        own[0] = own[0].max(start.map(|line| line + before));
        own[1] = own[1].max(end.map(|line| line + after));
    }
}

/// Returns how much of a borrowed track is not that of the borrowing grid, at
/// its start and at its end.
fn track_edges(at: usize, last: usize, edges: (Len, Len), half: Len) -> (Len, Len) {
    let before = if at == 0 { edges.0 } else { half };
    let after = if at == last { edges.1 } else { half };
    (before, after)
}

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
    /// How far from the start and end of each of them the base lines are that
    /// items of both grids share. Empty until the lending grid has sized them.
    pub shared: SharedLines,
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
        let is_own_column = is_column == self.axes(id).is_parallel(around);
        matches!(self.tree[id].kind, Kind::Grid)
            && !is_contained
            && style.get(Property::CONTAINER_TYPE).is(Word::NORMAL)
            && style
                .get(template(is_own_column))
                .items()
                .first()
                .is_some_and(|item| item.is(Word::SUBGRID))
            && self.lanes_axis(id).is_none_or(|own| own == is_own_column)
            && self
                .lanes_axis(self.tree[id].parent)
                .is_none_or(|around| around == is_column)
    }

    /// Returns how many tracks an item with an automatic place spans, if its
    /// list of line names says so.
    pub fn subgrid_span(&self, id: BoxId, is_column: bool, around: Axes) -> Option<i32> {
        if !self.is_subgrid(id, is_column, around) {
            return None;
        }
        let is_own_column = is_column == self.axes(id).is_parallel(around);
        let names = own_names(self.style(id).get(template(is_own_column)), None);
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
        let own = self.axes(id);
        let frame = self.frame(id, base);
        let turn = |edges: &Edges| around.edges(&own.from_edges(edges));
        let parts = [
            turn(&frame.border),
            turn(&frame.padding),
            self.plain_margins(id, around, base),
        ];
        let sum = |pick: fn(&Edges) -> Len| parts.iter().map(pick).sum::<Len>();
        if !is_column {
            return (sum(|part| part.start), sum(|part| part.end));
        }
        let (left, right) = (sum(|part| part.left), sum(|part| part.right));
        if around.is_reversed {
            (right, left)
        } else {
            (left, right)
        }
    }

    /// Returns what a grid of which the lines run as `around` lends to one of
    /// its items: its columns, with `is_column`, or its rows.
    pub fn lent_to(&self, id: BoxId, is_column: bool, around: Axes) -> Option<Lent> {
        let lent = self.borrowed(id);
        if is_column == self.axes(id).is_parallel(around) {
            lent.inline
        } else {
            lent.block
        }
    }
}
