//! The HTML parser and serializer.

mod entity;
mod foreign;
mod marker;
pub mod names;
mod quirks;
mod sanitize;
mod serialize;
mod token;
mod tree;

pub use entity::{decode_text, entities};
pub use marker::instruction_attributes;
pub use sanitize::{Action, Allowed, Name, Sanitizer};
pub use serialize::{
    escape_attribute, escape_text, inner_html, inner_html_with, outer_html, outer_html_with,
};
pub use token::{Doctype, State, Tag, Token, Tokenizer};
pub use tree::{Options, Parser, Step};

use dom::{Mode, Node, NodeRef, Tree};
use gc::Heap;
use std::rc::Rc;

/// Parses a complete document.
pub fn parse(heap: &Heap, text: &str, options: Options) -> NodeRef {
    heap.pause(|| {
        let document = Node::document(heap, Mode::Html);
        let mut parser = Parser::new(document, options);
        parser.feed(text);
        parser.finish();
        parser.run_through(heap);
        document
    })
}

/// Parses markup as the contents of `context` and returns them in a fragment
/// that belongs to the context's document, without what a configuration does
/// not allow, and the script the markup ended inside of, which does not run.
///
/// # Panics
///
/// Panics when `context` is not an element.
pub fn parse_fragment(
    heap: &Heap,
    context: NodeRef,
    text: &str,
    options: Options,
    filter: Option<Rc<Sanitizer>>,
) -> (NodeRef, Option<NodeRef>) {
    heap.pause(|| {
        let mut parser = Parser::fragment(heap, context, options);
        parser.sanitize(filter);
        parser.feed(text);
        parser.finish();
        parser.run_through(heap);
        let owner = context.owner();
        let fragment = Node::fragment(heap, owner);
        let root = parser.document().first().expect("a fragment has a root");
        while let Some(child) = root.first() {
            adopt(heap, child, owner);
            fragment.append(child);
        }
        (fragment, parser.unfinished())
    })
}

/// Moves a node with everything inside, shadow trees too, to a document.
fn adopt(heap: &Heap, node: NodeRef, owner: NodeRef) {
    node.adopt(heap, owner);
    for inner in std::iter::once(node).chain(node.descendants()) {
        if let Some(root) = inner.shadow() {
            adopt(heap, root, owner);
        }
    }
}
