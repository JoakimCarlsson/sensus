//! Tables.

use crate::bind::{Class, both, call};
use crate::collection::{self, Filter};
use crate::exotic::fail_index;
use crate::web::Web;
use dom::{Atom, Node, NodeRef, name};
use js::object::Obj;
use js::value::{Result, Value};

/// Reports whether a node is a part of a table that holds rows.
fn is_section(node: NodeRef) -> bool {
    [name::thead, name::tbody, name::tfoot]
        .iter()
        .any(|local| node.is_html(*local))
}

/// Returns the rows of a table in the order programs see: those of heads, of
/// bodies and the table itself, of feet.
fn table_rows(table: NodeRef) -> Vec<NodeRef> {
    let rows = |node: NodeRef| node.children().filter(|node| node.is_html(name::tr));
    let mut found = Vec::new();
    for head in table.children().filter(|node| node.is_html(name::thead)) {
        found.extend(rows(head));
    }
    for child in table.children() {
        if child.is_html(name::tr) {
            found.push(child);
        } else if child.is_html(name::tbody) {
            found.extend(rows(child));
        }
    }
    for foot in table.children().filter(|node| node.is_html(name::tfoot)) {
        found.extend(rows(foot));
    }
    found
}

/// Returns the rows of a table or section.
fn rows_of(node: NodeRef) -> Vec<NodeRef> {
    if node.is_html(name::table) {
        return table_rows(node);
    }
    node.children()
        .filter(|node| node.is_html(name::tr))
        .collect()
}

/// Returns the cells of a row.
fn cells_of(row: NodeRef) -> Vec<NodeRef> {
    row.children()
        .filter(|node| node.is_html(name::td) || node.is_html(name::th))
        .collect()
}

/// Returns the first child of a table with a name.
fn part(table: NodeRef, local: Atom) -> Option<NodeRef> {
    table.children().find(|node| node.is_html(local))
}

/// Inserts a node where the parts before a head go.
fn insert_head(web: &Web, table: NodeRef, made: NodeRef) -> Result<()> {
    let next = table.children().find(|node| {
        node.as_element().is_some() && !node.is_html(name::caption) && !node.is_html(name::colgroup)
    });
    web.insert(table, made, next)
}

/// Replaces the caption, head or foot of a table.
fn set_part(web: &Web, this: Obj, args: &[Value], local: Atom) -> Result {
    let table = web.node(this);
    let made = web.as_node(args[0]);
    if made.is_some_and(|made| !made.is_html(local)) {
        let message = "The element provided is not of the right kind";
        return Err(web.fail_dom("HierarchyRequestError", message));
    }
    if let Some(old) = part(table, local) {
        web.remove(old);
    }
    let Some(made) = made else {
        return Ok(Value::UNDEFINED);
    };
    match local {
        name::caption => web.insert(table, made, table.first())?,
        name::thead => insert_head(web, table, made)?,
        _ => web.insert(table, made, None)?,
    }
    Ok(Value::UNDEFINED)
}

/// Returns the caption, head or foot of a table and makes it if needed.
fn create_part(web: &Web, this: Obj, local: Atom) -> Result {
    let table = web.node(this);
    if let Some(known) = part(table, local) {
        return Ok(web.wrap(known));
    }
    let made = Node::html(&web.heap, table.owner(), local);
    match local {
        name::caption => web.insert(table, made, table.first())?,
        name::thead => insert_head(web, table, made)?,
        _ => web.insert(table, made, None)?,
    }
    Ok(web.wrap(made))
}

/// Removes the caption, head or foot of a table.
fn delete_part(web: &Web, this: Obj, local: Atom) -> Result {
    if let Some(known) = part(web.node(this), local) {
        web.remove(known);
    }
    Ok(Value::UNDEFINED)
}

/// Returns the index an argument asks for, where -1 stands for the end.
fn index_for(web: &Web, value: Value, count: usize) -> Result<usize> {
    let index = value.as_number().unwrap_or(-1.0);
    if index < -1.0 || index > count as f64 {
        return Err(fail_index(web));
    }
    Ok(if index < 0.0 { count } else { index as usize })
}

/// Adds a row to a table or section.
fn insert_row(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let rows = rows_of(node);
    let at = index_for(web, args[0], rows.len())?;
    let made = Node::html(&web.heap, node.owner(), name::tr);
    if !node.is_html(name::table) {
        web.insert(node, made, rows.get(at).copied())?;
        return Ok(web.wrap(made));
    }
    if let Some(next) = rows.get(at) {
        web.insert(next.parent().unwrap_or(node), made, Some(*next))?;
        return Ok(web.wrap(made));
    }
    let parent = match rows.last().and_then(|row| row.parent()) {
        Some(parent) => parent,
        None => match node
            .children()
            .filter(|node| node.is_html(name::tbody))
            .last()
        {
            Some(body) => body,
            None => {
                let body = Node::html(&web.heap, node.owner(), name::tbody);
                web.insert(node, body, None)?;
                body
            }
        },
    };
    web.insert(parent, made, None)?;
    Ok(web.wrap(made))
}

/// Removes one of some nodes by its index.
fn delete_at(web: &Web, nodes: &[NodeRef], value: Value) -> Result {
    let index = value.as_number().unwrap_or(0.0);
    if index == -1.0 {
        if let Some(last) = nodes.last() {
            web.remove(*last);
        }
        return Ok(Value::UNDEFINED);
    }
    let found = (index >= 0.0).then(|| nodes.get(index as usize)).flatten();
    let Some(found) = found else {
        return Err(fail_index(web));
    };
    web.remove(*found);
    Ok(Value::UNDEFINED)
}

/// Returns the index of a node among others as a value, or -1.
fn place(nodes: &[NodeRef], node: NodeRef) -> Value {
    let at = nodes.iter().position(|known| *known == node);
    Value::int(at.map_or(-1, |at| at as i32))
}

/// Returns the table a row belongs to.
fn table_of(row: NodeRef) -> Option<NodeRef> {
    let parent = row.parent()?;
    if parent.is_html(name::table) {
        return Some(parent);
    }
    let table = parent.parent().filter(|table| table.is_html(name::table));
    table.filter(|_| is_section(parent))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLTableElement",
        &[
            both(
                "caption",
                |web, this, _| Ok(web.wrap_or_null(part(web.node(this), name::caption))),
                |web, this, args| set_part(web, this, args, name::caption),
            ),
            call("createCaption", |web, this, _| {
                create_part(web, this, name::caption)
            }),
            call("deleteCaption", |web, this, _| {
                delete_part(web, this, name::caption)
            }),
            both(
                "tHead",
                |web, this, _| Ok(web.wrap_or_null(part(web.node(this), name::thead))),
                |web, this, args| set_part(web, this, args, name::thead),
            ),
            call("createTHead", |web, this, _| {
                create_part(web, this, name::thead)
            }),
            call("deleteTHead", |web, this, _| {
                delete_part(web, this, name::thead)
            }),
            both(
                "tFoot",
                |web, this, _| Ok(web.wrap_or_null(part(web.node(this), name::tfoot))),
                |web, this, args| set_part(web, this, args, name::tfoot),
            ),
            call("createTFoot", |web, this, _| {
                create_part(web, this, name::tfoot)
            }),
            call("deleteTFoot", |web, this, _| {
                delete_part(web, this, name::tfoot)
            }),
            call("tBodies", |web, this, _| {
                web.kept(this, "tBodies", || {
                    let filter = Filter::Picked(|table, node| {
                        node.parent() == Some(table) && node.is_html(name::tbody)
                    });
                    Ok(collection::elements(web, web.node(this), filter))
                })
            }),
            call("createTBody", |web, this, _| {
                let table = web.node(this);
                let made = Node::html(&web.heap, table.owner(), name::tbody);
                let bodies = table.children().filter(|node| node.is_html(name::tbody));
                let next = bodies.last().and_then(|last| last.next());
                web.insert(table, made, next)?;
                Ok(web.wrap(made))
            }),
        ],
    ),
    (
        "HTMLTableElement HTMLTableSectionElement",
        &[
            call("rows", |web, this, _| {
                web.kept(this, "rows", || {
                    Ok(collection::elements(
                        web,
                        web.node(this),
                        Filter::Listed(rows_of),
                    ))
                })
            }),
            call("insertRow", insert_row),
            call("deleteRow", |web, this, args| {
                delete_at(web, &rows_of(web.node(this)), args[0])
            }),
        ],
    ),
    (
        "HTMLTableRowElement",
        &[
            call("rowIndex", |web, this, _| {
                let row = web.node(this);
                let rows = table_of(row).map(table_rows).unwrap_or_default();
                Ok(place(&rows, row))
            }),
            call("sectionRowIndex", |web, this, _| {
                let row = web.node(this);
                let around = row
                    .parent()
                    .filter(|parent| is_section(*parent) || parent.is_html(name::table));
                Ok(place(&around.map(rows_of).unwrap_or_default(), row))
            }),
            call("cells", |web, this, _| {
                web.kept(this, "cells", || {
                    Ok(collection::elements(
                        web,
                        web.node(this),
                        Filter::Listed(cells_of),
                    ))
                })
            }),
            call("insertCell", |web, this, args| {
                let row = web.node(this);
                let cells = cells_of(row);
                let at = index_for(web, args[0], cells.len())?;
                let made = Node::html(&web.heap, row.owner(), name::td);
                web.insert(row, made, cells.get(at).copied())?;
                Ok(web.wrap(made))
            }),
            call("deleteCell", |web, this, args| {
                delete_at(web, &cells_of(web.node(this)), args[0])
            }),
        ],
    ),
    (
        "HTMLTableCellElement",
        &[call("cellIndex", |web, this, _| {
            let cell = web.node(this);
            let row = cell.parent().filter(|parent| parent.is_html(name::tr));
            Ok(place(&row.map(cells_of).unwrap_or_default(), cell))
        })],
    ),
];
