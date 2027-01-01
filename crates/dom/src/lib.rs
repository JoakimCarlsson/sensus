//! The document tree: nodes, attributes and the operations that link them.

mod atom;
mod changes;
mod names;
mod node;
mod walk;

pub use atom::{Atom, FastHasher, FastMap, FastSet};
pub use changes::{Change, Changes, Named};
pub use names::name;
pub use node::{
    Attr, Attribute, Document, Element, Kind, Mode, Namespace, Node, NodeRef, Quirks, STYLED,
    Shadow, ShadowOptions, Text, Tree,
};
pub use walk::{Ancestors, Children, Descendants};

#[cfg(test)]
mod tests;
