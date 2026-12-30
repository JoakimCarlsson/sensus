//! The `details` element: what happens when it opens and closes.

use crate::form::attribute;
use crate::node::root;
use crate::web::Web;
use dom::{Namespace, NodeRef, Tree, name};

/// Reports whether a node is a `details` element that is open.
fn is_open(node: NodeRef) -> bool {
    node.is_html(name::details) && attribute(node, name::open).is_some()
}

/// Returns the other open elements of the group of a `details` element, which
/// are those of the same name in its tree.
fn open_in_group(node: NodeRef) -> Vec<NodeRef> {
    let Some(wanted) = attribute(node, name::name).filter(|wanted| !wanted.is_empty()) else {
        return Vec::new();
    };
    let is_other = |other: &NodeRef| {
        *other != node && is_open(*other) && attribute(*other, name::name).as_ref() == Some(&wanted)
    };
    let top = root(node);
    let all = std::iter::once(top).chain(top.descendants());
    all.filter(is_other).collect()
}

/// Closes a `details` element.
fn close(web: &Web, node: NodeRef) {
    web.drop_attribute(node, Namespace::None, name::open);
}

/// Follows a `details` element that a program or the user opened or closed.
/// Only one of a group stays open.
pub fn follow_open(web: &Web, node: NodeRef, is_open: bool) {
    crate::front::queue_toggle(web, node, 2, !is_open, is_open, None);
    if is_open {
        let others = web.hold(open_in_group(node));
        others.iter().for_each(|other| close(web, *other));
    }
}

/// Follows a `details` element that came to another group.
pub fn follow_name(web: &Web, node: NodeRef) {
    if is_open(node) && !open_in_group(node).is_empty() {
        close(web, node);
    }
}

/// Follows elements that were inserted, in the order of the tree: those of a
/// group of which one is open already are closed.
pub fn settle_inserted(web: &Web, nodes: &[NodeRef]) {
    let waiting: Vec<NodeRef> = nodes
        .iter()
        .copied()
        .filter(|node| is_open(*node))
        .collect();
    let waiting = web.hold(waiting);
    for (at, node) in waiting.iter().enumerate() {
        let mut others = open_in_group(*node).into_iter();
        if others.any(|other| !waiting[at..].contains(&other)) {
            close(web, *node);
        }
    }
}

/// Follows an element that a parser made.
pub fn note_parsed(web: &Web, node: NodeRef) {
    if is_open(node) {
        crate::front::queue_toggle(web, node, 2, false, true, None);
    }
}

/// Opens everything around a node that keeps it from being seen.
pub fn open_around(web: &Web, node: NodeRef) {
    let mut inside = node;
    while let Some(around) = crate::scene::shown_parent(web, inside) {
        let is_closed = around.is_html(name::details) && !is_open(around);
        let is_summary =
            inside.is_html(name::summary) && crate::activation::is_first_summary(inside);
        if is_closed && !is_summary {
            web.set_attribute(around, name::open, "");
        }
        inside = around;
    }
}
