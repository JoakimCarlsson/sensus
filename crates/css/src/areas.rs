//! The named areas of a grid.

use crate::value::Value;
use dom::Atom;

/// A named area with its first row and column and those after its last.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Area {
    /// The name.
    pub name: Atom,
    /// The rows.
    pub rows: (usize, usize),
    /// The columns.
    pub columns: (usize, usize),
}

/// Returns the cells of a row, where dots are nothing.
fn cells(text: &str) -> Vec<Option<&str>> {
    let mut cells = Vec::new();
    let mut rest = text.trim();
    while let Some(first) = rest.chars().next() {
        let is_dot = first == '.';
        let end = rest.find(|c: char| c.is_ascii_whitespace() || (c == '.') != is_dot);
        let (cell, after) = rest.split_at(end.unwrap_or(rest.len()));
        cells.push((!is_dot).then_some(cell));
        rest = after.trim_start();
    }
    cells
}

/// Reads the areas of rows, with the number of columns. Nothing is returned if
/// they are no rectangles.
pub fn read(rows: &[Value]) -> Option<(Vec<Area>, usize)> {
    let mut areas: Vec<Area> = Vec::new();
    let mut width = None;
    for (row, value) in rows.iter().enumerate() {
        let Value::Text(text) = value else {
            return None;
        };
        let cells = cells(text);
        let is_name = |c: char| c.is_alphanumeric() || c == '-' || c == '_' || c >= '\u{80}';
        if cells.is_empty()
            || cells
                .iter()
                .flatten()
                .any(|cell| !cell.chars().all(is_name))
        {
            return None;
        }
        if *width.get_or_insert(cells.len()) != cells.len() {
            return None;
        }
        let mut at = 0;
        while at < cells.len() {
            let Some(name) = cells[at] else {
                at += 1;
                continue;
            };
            let start = at;
            while at < cells.len() && cells[at] == Some(name) {
                at += 1;
            }
            let name = Atom::new(name);
            match areas.iter_mut().find(|area| area.name == name) {
                Some(area) if area.rows.1 == row && area.columns == (start, at) => {
                    area.rows.1 = row + 1;
                }
                Some(_) => return None,
                None => areas.push(Area {
                    name,
                    rows: (row, row + 1),
                    columns: (start, at),
                }),
            }
        }
    }
    Some((areas, width?))
}

/// Reports whether rows describe rectangles.
pub fn is_valid(rows: &[Value]) -> bool {
    read(rows).is_some()
}

/// Writes rows with one space between cells and one dot for those that are
/// nothing.
pub fn tidy(rows: &mut [Value]) {
    for row in rows {
        if let Value::Text(text) = row {
            let cells = cells(text).into_iter().map(|cell| cell.unwrap_or("."));
            *row = Value::text(cells.collect::<Vec<_>>().join(" "));
        }
    }
}
