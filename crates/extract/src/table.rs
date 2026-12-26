//! Tables.

use crate::line_of;
use crate::look::{Display, Styles, attribute, for_children, visit};
use dom::{NodeRef, Tree, name};
use json::Json;

/// The most cells a table may be filled up to.
const MOST_CELLS: usize = 200_000;

/// The cells of a table, with all rows equally long.
pub(crate) struct Grid {
    /// The text of the cells by row.
    pub(crate) rows: Vec<Vec<String>>,
    /// Whether the first row holds headings.
    pub(crate) has_header: bool,
}

/// Collects the rows of a table that are shown, those of `thead` first and
/// those of `tfoot` last.
fn rows(table: NodeRef, styles: &dyn Styles) -> Vec<NodeRef> {
    let (mut head, mut body, mut foot) = (Vec::new(), Vec::new(), Vec::new());
    for_children(table, &mut |part| {
        if !styles.look(part).is_shown() {
            return;
        }
        if part.is_html(name::tr) {
            body.push(part);
            return;
        }
        let target = if part.is_html(name::thead) {
            &mut head
        } else if part.is_html(name::tfoot) {
            &mut foot
        } else {
            &mut body
        };
        for_children(part, &mut |row| {
            if row.is_html(name::tr) && styles.look(row).is_shown() {
                target.push(row);
            }
        });
    });
    head.append(&mut body);
    head.append(&mut foot);
    head
}

/// Collects the cells of a row that are shown.
fn cells(row: NodeRef, styles: &dyn Styles) -> Vec<NodeRef> {
    let mut found = Vec::new();
    for_children(row, &mut |cell| {
        if (cell.is_html(name::td) || cell.is_html(name::th)) && styles.look(cell).is_shown() {
            found.push(cell);
        }
    });
    found
}

/// Returns how many rows or columns a cell covers.
fn span(cell: NodeRef, local: dom::Atom, most: usize) -> usize {
    let value = attribute(cell, local);
    value.trim().parse().unwrap_or(1).clamp(1, most)
}

/// Reads a table. A cell that covers several rows is repeated in each, one that
/// covers several columns is followed by empty cells.
pub(crate) fn grid(
    table: NodeRef,
    styles: &dyn Styles,
    read: &mut dyn FnMut(NodeRef) -> String,
) -> Grid {
    let source = rows(table, styles);
    let mut out: Vec<Vec<String>> = Vec::with_capacity(source.len());
    let mut below: Vec<(usize, String)> = Vec::new();
    let mut has_header = false;
    let mut total = 0;
    for (index, row) in source.iter().enumerate() {
        let mut line: Vec<String> = Vec::new();
        let fill = |line: &mut Vec<String>, below: &mut Vec<(usize, String)>| {
            while let Some((left, text)) = below.get_mut(line.len()).filter(|(left, _)| *left > 0) {
                *left -= 1;
                line.push(text.clone());
            }
        };
        let found = cells(*row, styles);
        if index == 0 {
            let in_head = row
                .parent()
                .is_some_and(|parent| parent.is_html(name::thead));
            let all = !found.is_empty() && found.iter().all(|cell| cell.is_html(name::th));
            has_header = in_head || all;
        }
        for cell in found {
            fill(&mut line, &mut below);
            let columns = span(cell, name::colspan, 1000);
            let down = span(cell, name::rowspan, source.len() - index);
            let text = read(cell);
            for column in 0..columns {
                let text = if column == 0 {
                    text.clone()
                } else {
                    String::new()
                };
                if down > 1 {
                    if below.len() <= line.len() {
                        below.resize(line.len() + 1, (0, String::new()));
                    }
                    below[line.len()] = (down - 1, text.clone());
                }
                line.push(text);
            }
        }
        fill(&mut line, &mut below);
        total += line.len();
        out.push(line);
        if total > MOST_CELLS {
            break;
        }
    }
    let width = out.iter().map(Vec::len).max().unwrap_or(0);
    if width * out.len() <= MOST_CELLS {
        for line in &mut out {
            line.resize(width, String::new());
        }
    }
    Grid {
        rows: out,
        has_header,
    }
}

/// Reports whether a table only arranges the page.
pub(crate) fn is_layout(table: NodeRef, styles: &dyn Styles) -> bool {
    let role = attribute(table, name::role);
    if matches!(role.as_str(), "presentation" | "none") {
        return true;
    }
    if matches!(role.as_str(), "table" | "grid" | "treegrid") {
        return false;
    }
    let mut nested = false;
    let mut marked = false;
    for node in table.descendants() {
        nested |= node.is_html(name::table);
        marked |=
            node.is_html(name::th) || node.is_html(name::caption) || node.is_html(name::thead);
    }
    if nested {
        return true;
    }
    if marked {
        return false;
    }
    let rows = rows(table, styles);
    let widest = rows.iter().map(|row| cells(*row, styles).len()).max();
    widest.unwrap_or(0) < 2
}

/// Reads all tables below `root` that hold data.
fn all(root: NodeRef, styles: &dyn Styles) -> Vec<Grid> {
    let mut found = Vec::new();
    visit(root, &mut |node| {
        let look = styles.look(node);
        if look.display == Display::Table && node.is_html(name::table) && !is_layout(node, styles) {
            let grid = grid(node, styles, &mut |cell| line_of(cell, styles));
            if grid.rows.iter().any(|row| !row.is_empty()) {
                found.push(grid);
            }
            return false;
        }
        look.is_shown()
    });
    found
}

/// Returns the tables below `root` as JSON: a list of tables, each a list of
/// rows, each a list of texts.
pub fn tables_json(root: NodeRef, styles: &dyn Styles) -> Json {
    let tables = all(root, styles).into_iter().map(|grid| grid.rows);
    Json::from(tables.collect::<Vec<_>>())
}

/// Returns the tables below `root` as comma separated values, with an empty
/// line between tables.
pub fn tables_csv(root: NodeRef, styles: &dyn Styles) -> String {
    let mut out = String::new();
    for (index, grid) in all(root, styles).into_iter().enumerate() {
        if index > 0 {
            out.push_str("\r\n");
        }
        for row in grid.rows {
            for (column, cell) in row.iter().enumerate() {
                if column > 0 {
                    out.push(',');
                }
                if cell.contains(['"', ',', '\r', '\n']) {
                    out.push('"');
                    out.push_str(&cell.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(cell);
                }
            }
            out.push_str("\r\n");
        }
    }
    out
}
