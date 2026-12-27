//! The HTML parser and serializer.

mod entity;
mod foreign;
mod quirks;
mod serialize;
mod token;
mod tree;

pub use entity::entities;
pub use serialize::{escape_attribute, escape_text, inner_html, outer_html};
pub use token::{Doctype, State, Tag, Token, Tokenizer};
pub use tree::{Options, Parser, Step};

use dom::{Mode, Node, NodeRef, Tree};
use gc::Heap;

/// Parses a complete document.
pub fn parse(heap: &Heap, text: &str, options: Options) -> NodeRef {
    heap.pause(|| {
        let document = Node::document(heap, Mode::Html);
        let mut parser = Parser::new(document, options);
        parser.feed(text);
        parser.finish();
        while !matches!(parser.run(heap), Step::Done) {}
        document
    })
}

/// Parses markup as the contents of `context` and returns them in a fragment
/// that belongs to the context's document.
///
/// # Panics
///
/// Panics when `context` is not an element.
pub fn parse_fragment(heap: &Heap, context: NodeRef, text: &str, options: Options) -> NodeRef {
    heap.pause(|| {
        let mut parser = Parser::fragment(heap, context, options);
        parser.feed(text);
        parser.finish();
        while !matches!(parser.run(heap), Step::Done) {}
        let owner = context.owner();
        let fragment = Node::fragment(heap, owner);
        let root = parser.document().first().expect("a fragment has a root");
        while let Some(child) = root.first() {
            child.adopt(heap, owner);
            fragment.append(child);
        }
        fragment
    })
}
