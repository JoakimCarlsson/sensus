//! What changed in a document, for those who keep what they worked out from it.

use crate::{Atom, NodeRef};
use gc::{Marker, Trace};

/// How many changes are noted before a document counts as another one.
const MOST: usize = 4096;

/// What a name of an element is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Named {
    /// Its id.
    Id,
    /// One of its classes.
    Class,
}

/// One change of a document.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Change {
    /// An element got or lost an id or class.
    Name(NodeRef, Named, Atom),
    /// An attribute without a namespace has another value, was added or
    /// removed. The flag tells whether it was there before and is now.
    Attribute(NodeRef, Atom, bool),
    /// A node was added to another one or taken from it.
    Child {
        /// The other one.
        parent: NodeRef,
        /// The node.
        child: NodeRef,
        /// Whether nothing comes after it.
        is_last: bool,
    },
    /// A text is another one.
    Text(NodeRef),
    /// An element shows something else, such as a picture that arrived.
    Shown(NodeRef),
    /// An element of a page's own kind was defined, which makes it one.
    Defined(NodeRef),
    /// A state of an element that selectors can ask for is another one.
    State(NodeRef),
}

/// The changes of a document since somebody asked for them last.
#[derive(Default, Debug)]
pub struct Changes {
    /// The changes, in their order.
    pub list: Vec<Change>,
    /// Whether anything can have changed.
    pub is_whole: bool,
    /// Whether somebody wants to know.
    is_followed: bool,
}

unsafe impl Trace for Changes {
    fn trace(&self, marker: &mut Marker) {
        for change in &self.list {
            match change {
                Change::Name(node, ..)
                | Change::Attribute(node, ..)
                | Change::Text(node)
                | Change::Shown(node)
                | Change::Defined(node)
                | Change::State(node) => node.trace(marker),
                Change::Child { parent, child, .. } => {
                    parent.trace(marker);
                    child.trace(marker);
                }
            }
        }
    }
}

impl Changes {
    /// Reports whether single changes are noted.
    #[inline]
    pub(crate) fn wants_more(&self) -> bool {
        self.is_followed && !self.is_whole
    }

    /// Notes a change.
    pub(crate) fn add(&mut self, change: Change) {
        if self.list.last() == Some(&change) {
            return;
        }
        if self.list.len() == MOST {
            self.spread();
            return;
        }
        self.list.push(change);
    }

    /// Notes that anything can have changed.
    pub(crate) fn spread(&mut self) {
        self.is_whole = true;
        self.list.clear();
    }

    /// Returns the changes and starts anew.
    #[must_use]
    pub fn take(&mut self) -> Changes {
        let fresh = Changes {
            is_followed: true,
            ..Changes::default()
        };
        let mut taken = std::mem::replace(self, fresh);
        taken.is_whole |= !taken.is_followed;
        taken
    }

    /// Reports whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty() && !self.is_whole
    }
}
