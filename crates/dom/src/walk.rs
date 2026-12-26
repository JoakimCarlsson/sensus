//! Iterators over the tree.

use crate::NodeRef;

/// Iterates over siblings. The tree may change behind the iterator.
pub struct Children {
    /// The node to return next.
    next: Option<NodeRef>,
}

impl Children {
    /// Starts at `first`.
    pub(crate) fn new(first: Option<NodeRef>) -> Self {
        Children { next: first }
    }
}

impl Iterator for Children {
    type Item = NodeRef;

    #[inline]
    fn next(&mut self) -> Option<NodeRef> {
        let node = self.next?;
        self.next = node.next();
        Some(node)
    }
}

/// Iterates from a node towards the root.
pub struct Ancestors {
    /// The node to return next.
    next: Option<NodeRef>,
}

impl Ancestors {
    /// Starts at `first`.
    pub(crate) fn new(first: Option<NodeRef>) -> Self {
        Ancestors { next: first }
    }
}

impl Iterator for Ancestors {
    type Item = NodeRef;

    #[inline]
    fn next(&mut self) -> Option<NodeRef> {
        let node = self.next?;
        self.next = node.parent();
        Some(node)
    }
}

/// Iterates over everything below a node in document order.
pub struct Descendants {
    /// The node whose descendants are visited.
    top: NodeRef,
    /// The node to return next.
    next: Option<NodeRef>,
}

impl Descendants {
    /// Starts below `top`.
    pub(crate) fn new(top: NodeRef) -> Self {
        Descendants {
            top,
            next: top.first(),
        }
    }

    /// Leaves out what is below `node`, the one returned last.
    pub fn skip_children(&mut self, node: NodeRef) {
        self.next = after(node, self.top);
    }
}

/// Returns the node that follows `node` and everything below it, within `top`.
fn after(node: NodeRef, top: NodeRef) -> Option<NodeRef> {
    let mut at = node;
    while at != top {
        if let Some(next) = at.next() {
            return Some(next);
        }
        at = at.parent()?;
    }
    None
}

impl Iterator for Descendants {
    type Item = NodeRef;

    #[inline]
    fn next(&mut self) -> Option<NodeRef> {
        let node = self.next?;
        self.next = node.first().or_else(|| after(node, self.top));
        Some(node)
    }
}
