//! Tables: which cells are where, how wide columns and how high rows are.

use crate::engine::{Builder, Engine, Frame, Pages, Range, Space, length, size_names};
use crate::fragment::{Extra, Fragment, Lattice, Stroke};
use crate::geometry::{Axes, Bounds, Edges, Len, Logical};
use crate::paging::{Band, DEEPEST, Piece};
use crate::tree::{BoxId, Kind, Section, flag};
use css::value::Value;
use css::{Property, Word};
use dom::name;
use std::rc::Rc;

/// The largest number of columns a cell can take.
const MOST_COLUMNS: usize = 1000;
/// The largest number of rows.
const MOST_ROWS: usize = 65534;

/// A cell with its place.
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    /// Its box.
    pub id: BoxId,
    /// Its first row.
    pub row: usize,
    /// Its first column.
    pub column: usize,
    /// How many rows it takes.
    pub rows: usize,
    /// How many columns.
    pub columns: usize,
}

/// A row.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    /// Its box.
    pub id: BoxId,
    /// The number of the part of the table it is in.
    pub part: usize,
}

/// Rows and columns with their cells.
#[derive(Debug, Default)]
pub struct Plan {
    /// The parts of the table from top to bottom, with their rows.
    pub parts: Vec<(BoxId, std::ops::Range<usize>)>,
    /// The rows.
    pub rows: Vec<Row>,
    /// The cells.
    pub cells: Vec<Cell>,
    /// How many columns there are.
    pub count: usize,
    /// The boxes of columns, and of those around several.
    pub columns: Vec<(Option<BoxId>, Option<BoxId>)>,
    /// The lines cells share.
    pub lattice: Option<Lattice>,
    /// The halves of those lines that are in the table, by side.
    border: Edges,
    /// The halves that are in cells.
    cell_borders: Vec<Edges>,
}

/// How the rows of a table are cut into columns or pages.
struct Paged {
    /// The header if it is shown in each.
    header: Option<BoxId>,
    /// How many rows that header has.
    head: usize,
    /// Where they end, for those rows.
    pages: Pages,
    /// Where they end for the others, which leave room for the header.
    body: Pages,
    /// How much higher the rows are together.
    added: Len,
    /// Where the header is shown again.
    repeats: Vec<Len>,
}

/// What a column asks for.
#[derive(Clone, Copy, Debug, Default)]
struct Column {
    /// The smallest width.
    min: Len,
    /// The largest.
    max: Len,
    /// A share of the table, in percent.
    percent: f64,
    /// Whether a width is given.
    is_fixed: bool,
    /// The borders and padding that are added to a share in a table whose
    /// cells do not decide about its columns.
    edges: Len,
}

/// Reads how many rows or columns something takes.
fn span(engine: &Engine, id: BoxId, attribute: dom::Atom, most: usize) -> usize {
    let own = &engine.tree[id];
    let Some(node) = own.node.filter(|_| own.pseudo.is_none()) else {
        return 1;
    };
    let text = node.as_element().and_then(|own| own.attribute(attribute));
    let Some(text) = text else { return 1 };
    let digits = text.trim_start().trim_start_matches('+');
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return 1;
    }
    digits[..end]
        .parse::<usize>()
        .map_or(most, |own| own.min(most))
}

/// Shares a size out over some things in the ratio of their weights, or evenly
/// if they have none.
fn share(total: Len, weights: &[f64]) -> Vec<Len> {
    let sum: f64 = weights.iter().sum();
    let count = weights.len() as f64;
    let mut given = 0;
    let mut used = 0.0;
    weights
        .iter()
        .map(|weight| {
            used += if sum > 0.0 { weight / sum } else { 1.0 / count };
            let end = (f64::from(total.0) * used).round() as i32;
            let own = Len(end - given);
            given = end;
            own
        })
        .collect()
}

/// Returns how strong a kind of line is against others of the same width.
fn strength(style: Word) -> u8 {
    match style {
        Word::DOUBLE => 8,
        Word::SOLID => 7,
        Word::DASHED => 6,
        Word::DOTTED => 5,
        Word::RIDGE => 4,
        Word::OUTSET => 3,
        Word::GROOVE => 2,
        Word::INSET => 1,
        _ => 0,
    }
}

/// The properties of borders by side: width, style and colour.
const LINES: [(Property, Property, Property); 4] = [
    (
        Property::BORDER_TOP_WIDTH,
        Property::BORDER_TOP_STYLE,
        Property::BORDER_TOP_COLOR,
    ),
    (
        Property::BORDER_RIGHT_WIDTH,
        Property::BORDER_RIGHT_STYLE,
        Property::BORDER_RIGHT_COLOR,
    ),
    (
        Property::BORDER_BOTTOM_WIDTH,
        Property::BORDER_BOTTOM_STYLE,
        Property::BORDER_BOTTOM_COLOR,
    ),
    (
        Property::BORDER_LEFT_WIDTH,
        Property::BORDER_LEFT_STYLE,
        Property::BORDER_LEFT_COLOR,
    ),
];

/// Which edge of a box a line is.
#[derive(Clone, Copy)]
enum At {
    /// The left one.
    Left,
    /// The right one.
    Right,
    /// The first.
    Start,
    /// The last.
    End,
}

/// The strongest line found so far.
#[derive(Default)]
struct Contest {
    /// The line.
    best: Option<Stroke>,
    /// Whether none may be there.
    is_hidden: bool,
}

impl Contest {
    /// Looks at the line of another box. Those looked at first are stronger.
    fn add(&mut self, engine: &Engine, axes: Axes, id: BoxId, at: At) {
        let sides = axes.sides();
        let side = match at {
            At::Left => sides.left,
            At::Right => sides.right,
            At::Start => sides.start,
            At::End => sides.end,
        };
        let (width, look, color) = LINES[side];
        let style = engine.style(id);
        let own = style.word(look);
        if own == Word::HIDDEN {
            self.is_hidden = true;
        }
        if matches!(own, Word::NONE | Word::HIDDEN) {
            return;
        }
        let width = Len::px(style.px(width));
        let is_stronger = self
            .best
            .is_none_or(|best| (width, strength(own)) > (best.width, strength(best.style)));
        if is_stronger {
            self.best = Some(Stroke {
                width,
                style: own,
                color: style.rgba(color),
            });
        }
    }

    /// Returns the line that won.
    fn end(self) -> Option<Stroke> {
        self.best
            .filter(|best| !self.is_hidden && best.width > Len::ZERO)
    }
}

impl Engine<'_> {
    /// Finds out which cells of a table are where.
    pub fn make_plan(&self, id: BoxId) -> Plan {
        let mut plan = Plan::default();
        let mut bodies = Vec::new();
        let (mut head, mut foot) = (None, None);
        for child in &self.tree[id].children {
            match self.tree[*child].kind {
                Kind::Rows(Section::Head) if head.is_none() => head = Some(*child),
                Kind::Rows(Section::Foot) if foot.is_none() => foot = Some(*child),
                Kind::Rows(_) => bodies.push(*child),
                Kind::ColumnGroup => {
                    let own = &self.tree[*child];
                    if own.children.is_empty() {
                        let count = span(self, *child, name::span, MOST_COLUMNS).max(1);
                        plan.columns
                            .extend(std::iter::repeat_n((None, Some(*child)), count));
                    }
                    for column in &own.children {
                        let count = span(self, *column, name::span, MOST_COLUMNS).max(1);
                        let own = (Some(*column), Some(*child));
                        plan.columns.extend(std::iter::repeat_n(own, count));
                    }
                }
                Kind::Column => {
                    let count = span(self, *child, name::span, MOST_COLUMNS).max(1);
                    plan.columns
                        .extend(std::iter::repeat_n((Some(*child), None), count));
                }
                _ => {}
            }
        }
        let parts = head.into_iter().chain(bodies).chain(foot);
        for (number, part) in parts.enumerate() {
            self.add_part(&mut plan, part, number);
        }
        plan.count = plan.count.max(plan.columns.len());
        plan.columns.resize(plan.count, (None, None));
        if self.collapses(id) {
            self.find_lattice(id, &mut plan);
        }
        plan
    }

    /// Adds the rows of a part of a table.
    fn add_part(&self, plan: &mut Plan, part: BoxId, number: usize) {
        let first = plan.rows.len();
        let rows: Vec<BoxId> = self.tree[part]
            .children
            .iter()
            .copied()
            .filter(|row| matches!(self.tree[*row].kind, Kind::Row) && self.tree[*row].is_in_flow())
            .collect();
        let end = first + rows.len();
        let mut taken: Vec<usize> = Vec::new();
        for (at, row) in rows.into_iter().enumerate() {
            let at = first + at;
            plan.rows.push(Row {
                id: row,
                part: number,
            });
            let mut column = 0;
            for cell in &self.tree[row].children {
                if !matches!(self.tree[*cell].kind, Kind::Cell) || !self.tree[*cell].is_in_flow() {
                    continue;
                }
                while taken.get(column).is_some_and(|until| *until > at) {
                    column += 1;
                }
                let columns = span(self, *cell, name::colspan, MOST_COLUMNS).max(1);
                let rows = match span(self, *cell, name::rowspan, MOST_ROWS) {
                    0 => end - at,
                    rows => rows.min(end - at),
                };
                if taken.len() < column + columns {
                    taken.resize(column + columns, 0);
                }
                for until in &mut taken[column..column + columns] {
                    *until = (*until).max(at + rows);
                }
                plan.cells.push(Cell {
                    id: *cell,
                    row: at,
                    column,
                    rows,
                    columns,
                });
                column += columns;
                plan.count = plan.count.max(column);
            }
        }
        plan.parts.push((part, first..end));
    }

    /// Reports whether the cells of a table share their borders.
    fn collapses(&self, id: BoxId) -> bool {
        self.style(id).word(Property::BORDER_COLLAPSE) == Word::COLLAPSE
    }

    /// Finds the lines cells share.
    fn find_lattice(&self, id: BoxId, plan: &mut Plan) {
        let axes = self.axes(id);
        let (rows, columns) = (plan.rows.len(), plan.count);
        let mut owner = vec![usize::MAX; rows * columns];
        for (number, cell) in plan.cells.iter().enumerate() {
            for row in cell.row..cell.row + cell.rows {
                for column in cell.column..cell.column + cell.columns {
                    owner[row * columns + column] = number;
                }
            }
        }
        let (first, last) = if axes.is_reversed {
            (At::Right, At::Left)
        } else {
            (At::Left, At::Right)
        };
        let owner_of = |row: usize, column: usize| {
            let own = owner[row * columns + column];
            (own != usize::MAX).then_some(own)
        };
        let mut lattice = Lattice::default();
        for row in 0..=rows {
            let mut line = Vec::with_capacity(columns);
            for column in 0..columns {
                let above = row.checked_sub(1).and_then(|row| owner_of(row, column));
                let below = (row < rows).then(|| owner_of(row, column)).flatten();
                if above.is_some() && above == below {
                    line.push(None);
                    continue;
                }
                let mut contest = Contest::default();
                let mut add = |id: Option<BoxId>, at: At| {
                    if let Some(id) = id {
                        contest.add(self, axes, id, at);
                    }
                };
                add(above.map(|own| plan.cells[own].id), At::End);
                add(below.map(|own| plan.cells[own].id), At::Start);
                let row_above = row.checked_sub(1).map(|row| plan.rows[row]);
                let row_below = plan.rows.get(row).copied();
                add(row_above.map(|own| own.id), At::End);
                add(row_below.map(|own| own.id), At::Start);
                let part_above = row_above.map(|own| own.part);
                let part_below = row_below.map(|own| own.part);
                if part_above != part_below {
                    add(part_above.map(|own| plan.parts[own].0), At::End);
                    add(part_below.map(|own| plan.parts[own].0), At::Start);
                }
                for (is_edge, at) in [(row == 0, At::Start), (row == rows, At::End)] {
                    if is_edge {
                        add(plan.columns[column].0, at);
                        add(plan.columns[column].1, at);
                        add(Some(id), at);
                    }
                }
                line.push(contest.end());
            }
            lattice.across.push(line);
        }
        for (row, own_row) in plan.rows.iter().enumerate() {
            let mut line = Vec::with_capacity(columns + 1);
            for column in 0..=columns {
                let before = column
                    .checked_sub(1)
                    .and_then(|column| owner_of(row, column));
                let after = (column < columns).then(|| owner_of(row, column)).flatten();
                if before.is_some() && before == after {
                    line.push(None);
                    continue;
                }
                let mut contest = Contest::default();
                let mut add = |id: Option<BoxId>, at: At| {
                    if let Some(id) = id {
                        contest.add(self, axes, id, at);
                    }
                };
                add(before.map(|own| plan.cells[own].id), last);
                add(after.map(|own| plan.cells[own].id), first);
                let is_edge = [(column == 0, first), (column == columns, last)];
                for (is_edge, at) in is_edge {
                    if is_edge {
                        add(Some(own_row.id), at);
                        add(Some(plan.parts[own_row.part].0), at);
                    }
                }
                let column_before = column.checked_sub(1).map(|column| plan.columns[column]);
                let column_after = plan.columns.get(column).copied();
                add(column_before.and_then(|own| own.0), last);
                add(column_after.and_then(|own| own.0), first);
                let group_before = column_before.and_then(|own| own.1);
                let group_after = column_after.and_then(|own| own.1);
                if group_before != group_after {
                    add(group_before, last);
                    add(group_after, first);
                }
                for (is_edge, at) in is_edge {
                    if is_edge {
                        add(Some(id), at);
                    }
                }
                line.push(contest.end());
            }
            lattice.down.push(line);
        }
        self.halve(plan, &lattice, axes);
        plan.lattice = Some(lattice);
    }

    /// Gives the halves of shared lines to the table and its cells.
    fn halve(&self, plan: &mut Plan, lattice: &Lattice, axes: Axes) {
        let width = |own: &Option<Stroke>| own.map_or(Len::ZERO, |own| own.width);
        let widest = |own: &mut dyn Iterator<Item = Len>| own.max().unwrap_or_default();
        let before = |own: Len| Len::px((own.to_f64() / 2.0).floor());
        let after = |own: Len| own - before(own);
        let turn = |first: Len, last: Len| {
            if axes.is_reversed {
                (last, first)
            } else {
                (first, last)
            }
        };
        let (rows, columns) = (plan.rows.len(), plan.count);
        let start = lattice
            .across
            .first()
            .map_or(Len::ZERO, |line| widest(&mut line.iter().map(width)));
        let end = lattice
            .across
            .last()
            .map_or(Len::ZERO, |line| widest(&mut line.iter().map(width)));
        let first = widest(&mut lattice.down.iter().map(|line| width(&line[0])));
        let last = widest(&mut lattice.down.iter().map(|line| width(&line[columns])));
        let (left, right) = turn(before(first), after(last));
        plan.border = Edges {
            left,
            right,
            start: before(start),
            end: after(end),
        };
        plan.cell_borders = plan
            .cells
            .iter()
            .map(|cell| {
                let over = cell.column..cell.column + cell.columns;
                let along = cell.row..cell.row + cell.rows;
                let bottom = (cell.row + cell.rows).min(rows);
                let start = widest(&mut lattice.across[cell.row][over.clone()].iter().map(width));
                let end = widest(&mut lattice.across[bottom][over].iter().map(width));
                let lines = &lattice.down[along];
                let first = widest(&mut lines.iter().map(|line| width(&line[cell.column])));
                let last = cell.column + cell.columns;
                let last = widest(&mut lines.iter().map(|line| width(&line[last])));
                let (left, right) = turn(after(first), before(last));
                Edges {
                    left,
                    right,
                    start: after(start),
                    end: before(end),
                }
            })
            .collect();
    }

    /// Returns the borders of a table or cell that are halves of shared lines.
    pub fn shared_border(&self, id: BoxId) -> Option<Edges> {
        match self.tree[id].kind {
            Kind::Table if self.collapses(id) => Some(self.plan_of(id).border),
            Kind::Cell => {
                let row = self.tree[id].parent;
                let part = self.tree[row].parent;
                let table = self.tree[part].parent;
                if !matches!(self.tree[table].kind, Kind::Table) || !self.collapses(table) {
                    return None;
                }
                let plan = self.plan_of(table);
                let number = plan.cells.iter().position(|cell| cell.id == id)?;
                Some(plan.cell_borders[number])
            }
            _ => None,
        }
    }

    /// Returns the space between columns and between rows.
    fn spacing(&self, id: BoxId, plan: &Plan) -> Logical {
        if self.collapses(id) || plan.count == 0 {
            return Logical::default();
        }
        let value = self.style(id).get(Property::BORDER_SPACING);
        let items = value.items();
        let first = length(&items[0], None).unwrap_or_default();
        let second = items.get(1).and_then(|item| length(item, None));
        Logical::new(first, second.unwrap_or(first))
    }

    /// Returns what a cell or column asks for because of `width`.
    fn asked_width(&self, id: BoxId, frame: &Frame, axes: Axes) -> (Option<Len>, f64) {
        let style = self.style(id);
        let ((size, ..), _) = size_names(axes);
        let value = style.get(size);
        if let Value::Percent(percent) = value {
            return (None, percent.max(0.0));
        }
        let mut space = Space::of(Len::MAX, None);
        space.percent.inline = None;
        let is_known = length(value, None).is_some() || value.as_function().is_some();
        let own = is_known.then(|| self.inline_of(id, value, &space, frame, Len::MAX));
        let own = own.flatten();
        (
            own.filter(|own| *own > frame.inline() || *own > Len::ZERO),
            0.0,
        )
    }

    /// Returns the sizes a cell asks for along the lines of its table.
    fn cell_column(&self, cell: &Cell, axes: Axes) -> Column {
        let own = self.axes(cell.id);
        let frame = self.frame(cell.id, None);
        let range = if own.is_parallel(axes) {
            let height = self.styled_height(cell.id);
            self.range(cell.id, height).plus(frame.inline())
        } else {
            self.border_range(cell.id, axes)
        };
        let style = self.style(cell.id);
        let ((_, least, most), _) = size_names(axes);
        let (asked, percent) = if own.is_parallel(axes) {
            self.asked_width(cell.id, &frame, axes)
        } else {
            (None, 0.0)
        };
        let mut space = Space::of(Len::MAX, None);
        space.percent.inline = None;
        let read = |value: &Value| {
            if length(value, None).is_none() && value.as_function().is_none() {
                return None;
            }
            self.inline_of(cell.id, value, &space, &frame, Len::MAX)
        };
        let mut min = range.min;
        if let Some(least) = read(style.get(least)) {
            min = min.max(least);
        }
        let mut max = asked.unwrap_or(range.max);
        if let Some(most) = read(style.get(most)) {
            max = max.min(most);
        }
        Column {
            min,
            max: max.max(min),
            percent,
            is_fixed: asked.is_some(),
            edges: Len::ZERO,
        }
    }

    /// Returns what the columns of a table ask for.
    fn table_columns(&self, plan: &Plan, axes: Axes, gap: Len) -> Vec<Column> {
        let mut columns = vec![Column::default(); plan.count];
        for (column, (own, group)) in columns.iter_mut().zip(&plan.columns) {
            for id in [*own, *group].into_iter().flatten() {
                let (asked, percent) = self.asked_width(id, &Frame::default(), axes);
                if column.percent == 0.0 {
                    column.percent = percent;
                }
                if let Some(asked) = asked
                    && !column.is_fixed
                {
                    column.max = asked;
                    column.is_fixed = true;
                }
                let ((_, least, _), _) = size_names(axes);
                if let Some(least) = length(self.style(id).get(least), None) {
                    column.min = column.min.max(least);
                }
            }
            column.max = column.max.max(column.min);
        }
        let mut wide = Vec::new();
        for cell in &plan.cells {
            let own = self.cell_column(cell, axes);
            if cell.columns > 1 {
                wide.push((*cell, own));
                continue;
            }
            let column = &mut columns[cell.column];
            column.min = column.min.max(own.min);
            if own.is_fixed && !column.is_fixed {
                column.max = own.max;
                column.is_fixed = true;
            } else if own.is_fixed == column.is_fixed {
                column.max = column.max.max(own.max);
            }
            column.max = column.max.max(column.min);
            column.percent = column.percent.max(own.percent);
        }
        wide.sort_by_key(|(cell, _)| cell.columns);
        for (cell, own) in wide {
            let columns = &mut columns[cell.column..cell.column + cell.columns];
            let gaps = Len(gap.0 * (cell.columns as i32 - 1));
            spread_wide(columns, &own, gaps);
        }
        columns
    }

    /// Reports whether the widths of columns do not depend on cells after the
    /// first row.
    fn is_fixed_table(&self, id: BoxId) -> bool {
        let style = self.style(id);
        let ((size, ..), _) = size_names(self.axes(id));
        let value = style.get(size);
        style.word(Property::TABLE_LAYOUT) == Word::FIXED
            && !value.is(Word::AUTO)
            && !value.is(Word::MAX_CONTENT)
    }

    /// Returns the captions of a table.
    fn captions(&self, id: BoxId) -> Vec<BoxId> {
        let children = self.tree[id].children.iter().copied();
        children
            .filter(|child| {
                let own = &self.tree[*child];
                matches!(own.kind, Kind::Caption) && own.is_in_flow()
            })
            .collect()
    }

    /// Returns the sizes a table asks for.
    pub fn table_range(&self, id: BoxId) -> Range {
        let axes = self.axes(id);
        let plan = self.plan_of(id);
        let gap = self.spacing(id, &plan).inline;
        let gaps = Len(gap.0 * (plan.count as i32 + 1));
        let frame = self.frame(id, None);
        let columns = if self.is_fixed_table(id) {
            self.fixed_columns(id, &plan, axes, gap)
        } else {
            self.table_columns(&plan, axes, gap)
        };
        let min: Len = columns.iter().map(|own| own.min).sum();
        let max: Len = columns.iter().map(|own| own.max).sum();
        let mut widest = max.to_f64();
        let mut left = 100.0;
        let mut others = 0.0;
        for column in &columns {
            let percent = column.percent.min(left);
            if percent > 0.0 {
                widest = widest.max(column.max.to_f64() * 100.0 / percent);
                left -= percent;
            } else {
                others += column.max.to_f64();
            }
        }
        if left < 100.0 && others > 0.0 {
            widest = if left > 0.0 {
                widest.max(others * 100.0 / left)
            } else {
                Len::MAX.to_f64() / 4.0
            };
        }
        let mut range = Range {
            min: min + gaps,
            max: Len::px(widest.min(Len::MAX.to_f64() / 4.0)) + gaps,
        };
        for caption in self.captions(id) {
            let own = self.outer_range(caption, axes);
            let least = (own.min - frame.inline()).or_zero();
            range = range.joined(Range::just(least));
        }
        range
    }

    /// Returns the columns of a table whose cells do not decide about them.
    fn fixed_columns(&self, id: BoxId, plan: &Plan, axes: Axes, gap: Len) -> Vec<Column> {
        let _ = id;
        let mut columns = vec![Column::default(); plan.count];
        for (column, (own, group)) in columns.iter_mut().zip(&plan.columns) {
            let found = own.or(*group);
            let Some(id) = found else { continue };
            let (asked, percent) = self.asked_width(id, &Frame::default(), axes);
            column.percent = percent;
            if let Some(asked) = asked {
                (column.min, column.max, column.is_fixed) = (asked, asked, true);
            }
        }
        for cell in plan.cells.iter().filter(|cell| cell.row == 0) {
            let frame = self.frame(cell.id, None);
            let (asked, percent) = self.asked_width(cell.id, &frame, axes);
            let count = cell.columns as i32;
            let own = &mut columns[cell.column..cell.column + cell.columns];
            let is_open = own
                .iter()
                .all(|column| !column.is_fixed && column.percent == 0.0);
            if !is_open {
                continue;
            }
            let asked = asked.map(|own| (own - Len(gap.0 * (count - 1))).or_zero());
            for column in own {
                column.percent = percent / f64::from(count);
                if percent > 0.0 {
                    column.edges = Len(frame.inline().0 / count);
                }
                if let Some(asked) = asked {
                    let part = Len(asked.0 / count);
                    (column.min, column.max, column.is_fixed) = (part, part, true);
                }
            }
        }
        columns
    }

    /// Returns the widths of columns that fill some room.
    fn column_widths(&self, id: BoxId, plan: &Plan, axes: Axes, gap: Len, room: Len) -> Vec<Len> {
        if plan.count == 0 {
            return Vec::new();
        }
        if self.is_fixed_table(id) {
            let columns = self.fixed_columns(id, plan, axes, gap);
            return spread_fixed(&columns, room);
        }
        spread_columns(&self.table_columns(plan, axes, gap), room)
    }

    /// Returns the room for a cell of a width, and of a height if it has one.
    fn cell_space(&self, cell: &Cell, axes: Axes, width: Len, height: Option<Len>) -> Space {
        let own = self.axes(cell.id);
        let mut space = self.space_in(cell.id, axes, Logical::new(Some(width), None));
        space.fixed = if own.is_parallel(axes) {
            Logical::new(Some(width), height)
        } else {
            Logical::new(height, Some(width))
        };
        space
    }

    /// Returns the height a row or cell asks for.
    fn asked_height(&self, id: BoxId, axes: Axes, whole: Option<Len>) -> Option<Len> {
        let (_, (size, least, _)) = size_names(axes);
        let style = self.style(id);
        let own = length(style.get(size), whole);
        let least = length(style.get(least), whole).filter(|least| *least > Len::ZERO);
        match (own, least) {
            (Some(own), Some(least)) => Some(own.max(least)),
            (own, least) => own.or(least),
        }
    }

    /// Lays out a table.
    pub fn layout_table(&self, id: BoxId, space: &Space) -> Fragment {
        let axes = self.axes(id);
        let plan = self.plan_of(id);
        let frame = self.frame(id, space.base);
        let least = self.range(id, None).min + frame.inline();
        let inline = self.inline_size(id, space, &frame).max(least);
        let gap = self.spacing(id, &plan);
        let gaps = Len(gap.inline.0 * (plan.count as i32 + 1));
        let room = (inline - frame.inline() - gaps).or_zero();
        let widths = self.column_widths(id, &plan, axes, gap.inline, room);
        let whole = widths.iter().copied().sum::<Len>() + gaps;
        let inline = inline.max(whole + frame.inline());
        let hidden = self.collapsed_columns(&plan);
        let gone: Len = collapsed(&widths, &hidden, gap.inline);
        let inline = inline - gone;
        let whole = whole - gone;
        let lefts = starts(&widths, &[], gap.inline);
        let width_of = |cell: &Cell| {
            let last = cell.column + cell.columns - 1;
            lefts[last] + widths[last] - lefts[cell.column]
        };
        let (mut top, mut bottom) = (Vec::new(), Vec::new());
        let (mut above, mut below) = (Len::ZERO, Len::ZERO);
        for caption in self.captions(id) {
            let is_below = matches!(
                self.style(caption).word(Property::CAPTION_SIDE),
                Word::BOTTOM | Word::BLOCK_END
            );
            let own = self.space_in(caption, axes, Logical::new(Some(inline), None));
            let margins = self.plain_margins(caption, axes, own.base);
            let mut own = own;
            own.is_tight = false;
            let mut fragment = self.layout(caption, &own);
            if let Some(pages) = space.pages.as_ref().filter(|_| !is_below) {
                own.pages = self.pages_of(caption, axes, pages, above + margins.start);
                fragment = self.layout(caption, &own);
            }
            let height = fragment.logical(axes).block + margins.block();

            let (list, sum) = if is_below {
                (&mut bottom, &mut below)
            } else {
                (&mut top, &mut above)
            };
            let at = Logical::new(margins.left, *sum + margins.start);
            list.push((at, fragment, caption, own));
            *sum += height;
        }
        let mut own_space = space.clone();
        if let Some(fixed) = &mut own_space.fixed.block {
            *fixed = (*fixed - above - below).or_zero();
        }
        let is_open = space.is_item && space.fixed.block.is_none();
        let known = self
            .known_block(id, &own_space, &frame)
            .or_else(|| {
                let block = self
                    .asked_ratio(id)
                    .and(self.from_inline(id, &frame, inline))?;
                let (least, most) = self.block_limits(id, &own_space, &frame, block);
                Some(most.map_or(block, |most| block.min(most)).max(least))
            })
            .filter(|_| !is_open);
        let mut rows = self.row_heights(id, &plan, axes, &width_of, known, &frame, gap.block);
        let start = above + frame.start();
        let folded = self.collapsed_rows(&plan);
        let natural = rows.iter().map(|row| row.0).sum::<Len>();
        let heights: Vec<Len> = rows.iter().map(|row| row.0).collect();
        let lost = collapsed(&heights, &folded, gap.block);
        for (row, is_folded) in rows.iter_mut().zip(&folded) {
            if *is_folded {
                *row = (Len::ZERO, None);
            }
        }
        let heights: Vec<Len> = rows.iter().map(|row| row.0).collect();
        let mut tops = starts(&heights, &folded, gap.block);
        tops.truncate(heights.len());
        let mut widths = widths.clone();
        for (width, is_hidden) in widths.iter_mut().zip(&hidden) {
            if *is_hidden {
                *width = Len::ZERO;
            }
        }
        let lefts = starts(&widths, &hidden, gap.inline);
        let width_of = |cell: &Cell| {
            let range = cell.column..cell.column + cell.columns;
            let shown = range
                .rev()
                .find(|column| !hidden.get(*column).is_some_and(|own| *own));
            shown.map_or(Len::ZERO, |last| {
                lefts[last] + widths[last] - lefts[cell.column]
            })
        };
        let paged = space.pages.as_ref().map(|pages| {
            let space_of = |cell: &Cell, height: Len| {
                self.cell_space(cell, axes, width_of(cell), Some(height))
            };
            let pages = pages.from(start);
            self.page_table(&plan, pages, axes, &mut rows, &mut tops, &space_of)
        });
        let added = paged.as_ref().map_or(Len::ZERO, |paged| paged.added);
        let content = natural + added;
        let count = rows.len() as i32;
        let down = if count > 0 {
            Len(gap.block.0 * (count + 1))
        } else {
            Len::ZERO
        };
        let content = content + down + frame.block();
        let block = known.map_or(content, |known| known.max(content));
        let (least, _) = self.block_limits(id, &own_space, &frame, content);
        let block = (block.max(least) - lost).or_zero();
        let is_definite = known.is_some();
        let mut builder = Builder::new(id, axes, frame);
        for (at, fragment, ..) in top {
            builder.add(at, fragment);
        }
        let left = frame.left();
        let inner = inline - frame.inline();
        let end = tops
            .last()
            .zip(rows.last())
            .map_or(Len::ZERO, |(top, row)| *top + row.0);
        let place = |from: Len, width: Len| {
            if axes.is_reversed {
                inner - from - width
            } else {
                from
            }
        };
        self.add_columns(&plan, axes, &widths, &lefts, &place, |from, id, width| {
            let first = tops.first().copied().unwrap_or_default();
            let size = Logical::new(width, end - first);
            let fragment = self.finish(Builder::new(id, axes, Frame::default()), size, space);
            let at = Logical::new(left + from, start + first);
            builder.add(at, Rc::new(fragment));
        });
        let inside = |down: Len, row: usize| {
            let mut own = space.clone();
            own.pages = paged.as_ref().map(|paged| {
                let pages = if row < paged.head {
                    &paged.pages
                } else {
                    &paged.body
                };
                pages.from(down)
            });
            own
        };
        let across = (inner - gap.inline - gap.inline).or_zero();
        let mut next = 0;
        for (part, range) in &plan.parts {
            let mut section = Builder::new(*part, axes, Frame::default());
            let first = tops.get(range.start).copied().unwrap_or(gap.block);
            let mut high = Len::ZERO;
            for row in range.clone() {
                let (height, line) = rows[row];
                let mut own = Builder::new(plan.rows[row].id, axes, Frame::default());

                while next < plan.cells.len() && plan.cells[next].row == row {
                    let cell = plan.cells[next];
                    next += 1;
                    let last = (cell.row + cell.rows - 1).max(cell.row);
                    let shown = (cell.row..=last).rev().find(|row| !folded[*row]);
                    let tall = shown.map_or(Len::ZERO, |last| {
                        (tops[last] + rows[last].0 - tops[row]).or_zero()
                    });
                    let width = width_of(&cell);
                    let mut room = self.cell_space(&cell, axes, width, Some(tall));
                    room.is_definite = is_definite
                        || self.asked_height(cell.id, axes, None).is_some()
                        || self.asked_height(plan.rows[row].id, axes, None).is_some();
                    room.baseline = line;
                    room.pages = inside(tops[row], row)
                        .pages
                        .filter(|_| !self.is_unbroken(cell.id, axes));
                    let mut fragment = self.layout(cell.id, &room);
                    let taken = fragment.logical(axes);
                    if taken.inline > width && self.is_fixed_table(id) {
                        Rc::make_mut(&mut fragment).size =
                            axes.physical(Logical::new(width, taken.block));
                    }

                    let from = place(lefts[cell.column], width) - gap.inline;
                    own.add(Logical::new(from, Len::ZERO), fragment);
                }
                own.baseline = line;
                own.last_baseline = own.baseline;
                for child in &self.tree[plan.rows[row].id].children {
                    if self.tree[*child].is(flag::OUT) {
                        own.add_out(*child, Logical::default(), Logical::default());
                    }
                }
                let space = inside(tops[row], row);
                let fragment = self.finish(own, Logical::new(across, height), &space);
                let at = Logical::new(Len::ZERO, tops[row] - first);
                section.add_with_baseline(at, Rc::new(fragment));
                high = at.block + height;
            }
            for child in &self.tree[*part].children {
                if self.tree[*child].is(flag::OUT) {
                    section.add_out(*child, Logical::default(), Logical::default());
                }
            }
            let line = section.baseline.is_some();
            let space = inside(first, range.start);
            let fragment = Rc::new(self.finish(section, Logical::new(across, high), &space));
            let at = Logical::new(left + gap.inline, start + first);
            if line {
                builder.add_with_baseline(at, fragment.clone());
            } else {
                builder.add(at, fragment.clone());
            }
            if paged.as_ref().is_some_and(|own| own.header == Some(*part)) {
                let mut again = (*fragment).clone();
                again.outs.clear();
                let again = Rc::new(again);
                for top in paged.iter().flat_map(|own| &own.repeats) {
                    let at = Logical::new(left + gap.inline, start + *top);
                    builder.add(at, again.clone());
                }
            }
        }
        for (at, mut fragment, caption, own) in bottom {
            let at = Logical::new(at.inline, at.block + above + block);
            if let Some(pages) = &space.pages {
                let mut own = own;
                own.pages = self.pages_of(caption, axes, pages, at.block);
                fragment = self.layout(caption, &own);
            }
            builder.add(at, fragment);
        }
        for child in &self.tree[id].children {
            if self.tree[*child].is(flag::OUT) {
                builder.add_out(*child, Logical::new(left, start), Logical::default());
            }
        }
        let size = Logical::new(inline, above + block + below);
        let outer = axes.physical(size);
        let grid = axes.physical(Logical::new(inline, block));
        let at = axes.offset(Logical::new(Len::ZERO, above), grid, outer);
        let lattice = plan.lattice.as_ref().map(|lattice| {
            let mut lattice = lattice.clone();
            lattice.columns = lefts.clone();
            lattice.columns.push(whole);
            lattice.rows = tops.clone();
            lattice.rows.push(end);
            for column in &mut lattice.columns {
                *column = left + place(*column, Len::ZERO);
            }
            for row in &mut lattice.rows {
                *row += frame.start();
            }
            lattice
        });
        if lattice.is_some() || above + below > Len::ZERO {
            let grid = Bounds::new(at, grid);
            builder.extra = Some(Box::new(Extra::Table(grid, lattice)));
        }
        builder.is_definite = is_definite;
        self.finish(builder, size, space)
    }

    /// Moves rows that would be cut by the end of a column or page to the next
    /// one, where the header of the table is shown again, and makes them higher
    /// where their cells become that. `pages` tells where the rows start, `tops`
    /// where each of them does, and `space_of` the room of a cell of a height.
    fn page_table(
        &self,
        plan: &Plan,
        pages: Pages,
        axes: Axes,
        rows: &mut [(Len, Option<Len>)],
        tops: &mut [Len],
        space_of: &dyn Fn(&Cell, Len) -> Space,
    ) -> Paged {
        let header = plan.parts.iter().find(|(part, _)| {
            self.style(*part).word(Property::DISPLAY) == Word::TABLE_HEADER_GROUP
        });
        let range = header.map_or(0..0, |(_, range)| range.clone());
        let head: Len = rows[range.clone()].iter().map(|row| row.0).sum();
        let is_repeated = head > Len::ZERO
            && head.0 <= pages.height_at(Len::ZERO).0 / 4
            && range.end < rows.len();
        let body = Pages {
            before: pages.before + if is_repeated { head } else { Len::ZERO },
            ..pages.clone()
        };
        let mut paged = Paged {
            header: header.map(|(part, _)| *part).filter(|_| is_repeated),
            head: if is_repeated { range.end } else { 0 },
            pages: pages.clone(),
            body: body.clone(),
            added: Len::ZERO,
            repeats: Vec::new(),
        };
        for (span, pages) in [(0..paged.head, &pages), (paged.head..rows.len(), &body)] {
            if span.is_empty() {
                continue;
            }
            let bands: Vec<Band> = span
                .clone()
                .map(|row| {
                    let own = &plan.rows[row];
                    let (part, inner) = &plan.parts[own.part];
                    Band {
                        start: tops[row] + paged.added,
                        size: rows[row].0,
                        asks: Some((
                            if inner.start == row { *part } else { own.id },
                            if inner.end == row + 1 { *part } else { own.id },
                        )),
                        is_joined: row > inner.start && self.avoids_break(*part),
                        ..Band::default()
                    }
                })
                .collect();
            let cells = plan.cells.iter().filter(|cell| span.contains(&cell.row));
            let pieces: Vec<Piece> = cells
                .map(|cell| {
                    let last = (cell.row + cell.rows - 1).max(cell.row);
                    let height = tops[last] + rows[last].0 - tops[cell.row];
                    let own = &plan.rows[cell.row];
                    Piece {
                        id: cell.id,
                        first: cell.row - span.start,
                        last: last - span.start,
                        top: tops[cell.row] + paged.added,
                        height,
                        after: Len::ZERO,
                        grows: true,
                        is_whole: self.avoids_break(own.id)
                            || self.avoids_break(plan.parts[own.part].0),
                        space: space_of(cell, height),
                    }
                })
                .collect();
            let moved = self.page_rows(pages, axes, (&bands, Len::ZERO), &pieces);
            for (at, row) in span.enumerate() {
                tops[row] += paged.added + moved.rows[at];
                rows[row].0 += moved.grown[at];
            }
            paged.added += moved.all;
        }
        if let Some((top, row)) = tops.last().zip(rows.last()).filter(|_| is_repeated) {
            let end = *top + row.0;
            let mut at = tops[0] + head;
            loop {
                at += pages.height_at(at) - pages.depth(at);
                if at >= end {
                    break;
                }
                paged.repeats.push(at + pages.before);
            }
        }
        paged
    }

    /// Calls a function for the boxes of columns and groups of them, with where
    /// they start and how wide they are.
    fn add_columns(
        &self,
        plan: &Plan,
        _axes: Axes,
        widths: &[Len],
        lefts: &[Len],
        place: &dyn Fn(Len, Len) -> Len,
        mut add: impl FnMut(Len, BoxId, Len),
    ) {
        let mut run = |ids: &dyn Fn(usize) -> Option<BoxId>| {
            let mut at = 0;
            while at < plan.count {
                let Some(id) = ids(at) else {
                    at += 1;
                    continue;
                };
                let first = at;
                while at < plan.count && ids(at) == Some(id) {
                    at += 1;
                }
                let width = lefts[at - 1] + widths[at - 1] - lefts[first];
                add(place(lefts[first], width), id, width);
            }
        };
        run(&|at| plan.columns[at].1);
        run(&|at| plan.columns[at].0);
    }

    /// Finds the heights of rows with their base lines.
    #[allow(clippy::too_many_arguments)]
    fn row_heights(
        &self,
        id: BoxId,
        plan: &Plan,
        axes: Axes,
        width_of: &dyn Fn(&Cell) -> Len,
        known: Option<Len>,
        frame: &Frame,
        gap: Len,
    ) -> Vec<(Len, Option<Len>)> {
        let _ = id;
        let whole = known.map(|known| (known - frame.block()).or_zero());
        let mut rows: Vec<(Len, Option<Len>)> = vec![(Len::ZERO, None); plan.rows.len()];
        let mut below = vec![Len::ZERO; plan.rows.len()];
        let mut tall = Vec::new();
        let mut is_open = vec![true; plan.rows.len()];
        let mut hollow: Vec<Option<Len>> = vec![None; plan.rows.len()];
        for (row, own) in plan.rows.iter().enumerate() {
            if let Some(height) = self.asked_height(own.id, axes, whole) {
                rows[row].0 = height;
                is_open[row] = false;
            }
        }
        for cell in &plan.cells {
            let room = self.cell_space(cell, axes, width_of(cell), None);
            let fragment = self.layout(cell.id, &room);
            let mut height = fragment.logical(axes).block;
            let content = height;
            let own_frame = self.frame(cell.id, None);
            if let Some(asked) = self.asked_height(cell.id, axes, whole) {
                if height > asked && self.has_height_parts(cell.id, DEEPEST) {
                    let mut free = room.clone();
                    free.is_item = true;
                    height = height.min(self.layout(cell.id, &free).logical(axes).block);
                }
                let has_border = self.style(cell.id).word(Property::BOX_SIZING) == Word::BORDER_BOX
                    || self.tree.is_quirky;
                let asked = if has_border {
                    asked
                } else {
                    asked + own_frame.block()
                };
                height = height.max(asked);
                if cell.rows == 1 {
                    is_open[cell.row] = false;
                }
            }
            let is_empty = fragment.baseline.is_none() && fragment.children.is_empty();
            let is_on_line = self.is_on_line(cell.id);
            if is_empty && is_on_line {
                let under = own_frame.end();
                let known = hollow[cell.row];
                hollow[cell.row] = Some(known.map_or(under, |known| known.min(under)));
            }
            if !is_empty && is_on_line {
                let line = fragment.baseline;
                let line = line.unwrap_or(content.min(height) - own_frame.end());
                let row = &mut rows[cell.row];
                row.1 = Some(row.1.map_or(line, |known| known.max(line)));
                if cell.rows == 1 {
                    below[cell.row] = below[cell.row].max(content.min(height) - line);
                }
            }
            if cell.rows > 1 {
                tall.push((*cell, height));
            } else {
                rows[cell.row].0 = rows[cell.row].0.max(height);
            }
        }
        for (row, below) in rows.iter_mut().zip(&below) {
            if let Some(line) = row.1 {
                row.0 = row.0.max(line + *below);
            }
        }
        tall.sort_by_key(|(cell, _)| cell.rows);
        for (cell, height) in tall {
            let range = cell.row..cell.row + cell.rows;
            let gaps = Len(gap.0 * (cell.rows as i32 - 1));
            let used: Len = rows[range.clone()].iter().map(|row| row.0).sum();
            let more = height - gaps - used;
            if more <= Len::ZERO {
                continue;
            }
            let open: Vec<usize> = range.clone().filter(|row| is_open[*row]).collect();
            let open = if open.is_empty() {
                range.collect()
            } else {
                open
            };
            grow_rows(&mut rows, &open, more);
        }
        for (part, range) in &plan.parts {
            let Some(height) = self.asked_height(*part, axes, whole) else {
                continue;
            };
            let gaps = Len(gap.0 * (range.len() as i32 - 1).max(0));
            let used: Len = rows[range.clone()].iter().map(|row| row.0).sum();
            let open: Vec<usize> = range.clone().collect();
            grow_rows(&mut rows, &open, height - gaps - used);
        }
        if let Some(whole) = whole {
            let gaps = Len(gap.0 * (rows.len() as i32 + 1));
            let used: Len = rows.iter().map(|row| row.0).sum();
            let bodies: Vec<usize> = (0..rows.len())
                .filter(|row| {
                    let part = plan.parts[plan.rows[*row].part].0;
                    matches!(self.tree[part].kind, Kind::Rows(Section::Body))
                })
                .collect();
            let open: Vec<usize> = bodies.iter().copied().filter(|row| is_open[*row]).collect();
            let chosen = if !open.is_empty() {
                open
            } else if !bodies.is_empty() {
                bodies
            } else {
                (0..rows.len()).collect()
            };
            grow_rows(&mut rows, &chosen, whole - gaps - used);
        }
        for (row, under) in rows.iter_mut().zip(hollow) {
            row.1 = row.1.or(under.map(|under| row.0 - under));
        }
        rows
    }

    /// Returns for each column whether it or the group around it is collapsed
    /// by `visibility`.
    fn collapsed_columns(&self, plan: &Plan) -> Vec<bool> {
        let columns = plan.columns.iter();
        columns
            .map(|(own, group)| {
                let ids = [*own, *group];
                ids.into_iter().flatten().any(|id| self.is_folded(id))
            })
            .collect()
    }

    /// Returns for each row whether it or the group around it is collapsed by
    /// `visibility`.
    fn collapsed_rows(&self, plan: &Plan) -> Vec<bool> {
        let rows = plan.rows.iter();
        rows.map(|row| self.is_folded(row.id) || self.is_folded(plan.parts[row.part].0))
            .collect()
    }

    /// Reports whether `visibility` collapses a part of a table.
    fn is_folded(&self, id: BoxId) -> bool {
        self.style(id).word(Property::VISIBILITY) == Word::COLLAPSE
    }

    /// Reports whether a cell is on the base line of its row.
    pub fn is_on_line(&self, id: BoxId) -> bool {
        !matches!(
            self.style(id).get(Property::VERTICAL_ALIGN),
            Value::Word(Word::TOP | Word::MIDDLE | Word::BOTTOM)
        )
    }
}

/// Returns where columns or rows of some sizes start, with a gap before each
/// that is not collapsed away. The last entry is where one more would start.
fn starts(sizes: &[Len], collapsed: &[bool], gap: Len) -> Vec<Len> {
    let mut at = gap;
    let mut starts = Vec::with_capacity(sizes.len() + 1);
    for (number, size) in sizes.iter().enumerate() {
        starts.push(at);
        if !collapsed.get(number).is_some_and(|own| *own) {
            at += *size + gap;
        }
    }
    starts.push(at);
    starts
}

/// Returns how much smaller a table is without the columns or rows that are
/// collapsed away, with the gaps that go with them.
fn collapsed(sizes: &[Len], collapsed: &[bool], gap: Len) -> Len {
    let gone = sizes.iter().zip(collapsed).filter(|(_, own)| **own);
    gone.map(|(size, _)| *size + gap).sum()
}

/// Makes some rows higher, together by `more`.
fn grow_rows(rows: &mut [(Len, Option<Len>)], open: &[usize], more: Len) {
    if more <= Len::ZERO || open.is_empty() {
        return;
    }
    let weights: Vec<f64> = open.iter().map(|row| rows[*row].0.to_f64()).collect();
    for (row, own) in open.iter().zip(share(more, &weights)) {
        rows[*row].0 += own;
    }
}

/// Makes columns wide enough for a cell over all of them.
fn spread_wide(columns: &mut [Column], own: &Column, gaps: Len) {
    if own.percent > 0.0 {
        let known: f64 = columns.iter().map(|column| column.percent).sum();
        let open: Vec<usize> = (0..columns.len())
            .filter(|at| columns[*at].percent == 0.0)
            .collect();
        if own.percent > known && !open.is_empty() {
            let weights: Vec<f64> = open.iter().map(|at| columns[*at].max.to_f64()).collect();
            let sum: f64 = weights.iter().sum();
            for (at, weight) in open.iter().zip(&weights) {
                let part = if sum > 0.0 {
                    weight / sum
                } else {
                    1.0 / open.len() as f64
                };
                columns[*at].percent = (own.percent - known) * part;
            }
        }
    }
    let open: Vec<usize> = (0..columns.len())
        .filter(|at| !columns[*at].is_fixed && columns[*at].percent == 0.0)
        .collect();
    let chosen = if open.is_empty() {
        (0..columns.len()).collect()
    } else {
        open
    };
    let min: Len = columns.iter().map(|column| column.min).sum();
    let more = own.min - gaps - min;
    if more > Len::ZERO {
        let weights: Vec<f64> = chosen.iter().map(|at| columns[*at].max.to_f64()).collect();
        for (at, own) in chosen.iter().zip(share(more, &weights)) {
            columns[*at].min += own;
            columns[*at].max = columns[*at].max.max(columns[*at].min);
        }
    }
    let max: Len = columns.iter().map(|column| column.max).sum();
    let more = own.max - gaps - max;
    if more > Len::ZERO {
        let weights: Vec<f64> = chosen.iter().map(|at| columns[*at].max.to_f64()).collect();
        for (at, own) in chosen.iter().zip(share(more, &weights)) {
            columns[*at].max += own;
        }
    }
}

/// Returns the widths of columns whose cells do not decide about them.
fn spread_fixed(columns: &[Column], room: Len) -> Vec<Len> {
    let mut widths: Vec<Len> = columns
        .iter()
        .map(|column| {
            if column.is_fixed {
                column.max
            } else {
                room.times(column.percent / 100.0) + column.edges
            }
        })
        .collect();
    let used: Len = widths.iter().copied().sum();
    let more = room - used;
    if more <= Len::ZERO {
        return widths;
    }
    let pick = |is: &dyn Fn(&Column) -> bool| -> Vec<usize> {
        (0..columns.len()).filter(|at| is(&columns[*at])).collect()
    };
    let open = pick(&|column| !column.is_fixed && column.percent == 0.0);
    let fixed = pick(&|column| column.is_fixed);
    let (chosen, weights) = if !open.is_empty() {
        let count = open.len();
        (open, vec![1.0; count])
    } else if !fixed.is_empty() {
        let weights = fixed.iter().map(|at| widths[*at].to_f64()).collect();
        (fixed, weights)
    } else {
        let weights = columns.iter().map(|column| column.percent).collect();
        ((0..columns.len()).collect(), weights)
    };
    for (at, own) in chosen.iter().zip(share(more, &weights)) {
        widths[*at] += own;
    }
    widths
}

/// Returns the widths of columns that together fill some room.
fn spread_columns(columns: &[Column], room: Len) -> Vec<Len> {
    let mut left: f64 = 100.0;
    let shares: Vec<Option<Len>> = columns
        .iter()
        .map(|column| {
            let percent = column.percent.min(left);
            left -= percent;
            (column.percent > 0.0).then(|| room.times(percent / 100.0).max(column.min))
        })
        .collect();
    let guess = |level: usize| -> Vec<Len> {
        let all = columns.iter().zip(&shares);
        all.map(|(column, share)| match (level, share) {
            (0, _) => column.min,
            (_, Some(share)) => *share,
            (1, _) => column.min,
            (2, _) if !column.is_fixed => column.min,
            _ => column.max,
        })
        .collect()
    };
    let sum = |widths: &[Len]| widths.iter().copied().sum::<Len>();
    let mut before = guess(0);
    if sum(&before) >= room {
        return before;
    }
    for level in 1..4 {
        let next = guess(level);
        let (low, high) = (sum(&before), sum(&next));
        if high >= room {
            if high == low {
                return next;
            }
            let weights: Vec<f64> = before
                .iter()
                .zip(&next)
                .map(|(low, high)| (*high - *low).to_f64())
                .collect();
            let more = share(room - low, &weights);
            return before
                .iter()
                .zip(more)
                .map(|(own, more)| *own + more)
                .collect();
        }
        before = next;
    }
    let more = room - sum(&before);
    let pick = |is: &dyn Fn(usize) -> bool| -> Vec<usize> {
        (0..columns.len()).filter(|at| is(*at)).collect()
    };
    let open = pick(&|at| !columns[at].is_fixed && shares[at].is_none() && columns[at].max.0 > 0);
    let fixed = pick(&|at| columns[at].is_fixed && shares[at].is_none() && columns[at].max.0 > 0);
    let percent = pick(&|at| shares[at].is_some());
    let empty = pick(&|at| shares[at].is_none());
    let weigh = |chosen: &[usize], own: &dyn Fn(usize) -> f64| -> Vec<f64> {
        chosen.iter().map(|at| own(*at)).collect()
    };
    let (chosen, weights) = if !open.is_empty() {
        let weights = weigh(&open, &|at| columns[at].max.to_f64());
        (open, weights)
    } else if !fixed.is_empty() {
        let weights = weigh(&fixed, &|at| columns[at].max.to_f64());
        (fixed, weights)
    } else if !percent.is_empty() {
        let weights = weigh(&percent, &|at| columns[at].percent);
        (percent, weights)
    } else {
        let weights = vec![1.0; empty.len()];
        (empty, weights)
    };
    for (at, own) in chosen.iter().zip(share(more, &weights)) {
        before[*at] += own;
    }
    before
}
