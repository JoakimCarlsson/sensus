//! The document tree: nodes, attributes and the operations that link them.

mod atom;
mod names;
mod node;
mod walk;

pub use atom::{Atom, FastHasher, FastMap, FastSet};
pub use names::name;
pub use node::{
    Attr, Attribute, Document, Element, Kind, Mode, Namespace, Node, NodeRef, Quirks, Shadow,
    ShadowOptions, Text, Tree,
};
pub use walk::{Ancestors, Children, Descendants};

#[cfg(test)]
mod tests;
