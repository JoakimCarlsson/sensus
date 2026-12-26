//! Tests of names, links and copies.

use crate::{Atom, Kind, Mode, Node, NodeRef, Tree, name};
use gc::Heap;

/// Describes a tree as nested names and text.
fn show(node: NodeRef) -> String {
    let inner: String = node.children().map(show).collect();
    match (node.as_element(), node.as_text()) {
        (Some(element), _) => format!("{}({inner})", element.local),
        (_, Some(text)) => format!("'{}'", *text),
        _ => format!("[{inner}]"),
    }
}

#[test]
fn atoms_are_shared() {
    assert_eq!(Atom::new("div"), name::div);
    assert_eq!(Atom::new("x-new"), Atom::new("x-new"));
    assert_eq!(Atom::new("x-new").as_str(), "x-new");
    assert_eq!(Atom::new("DIV").to_lowercase(), name::div);
    assert_eq!(name::empty, Atom::EMPTY);
    assert_eq!(name::xml.as_str(), "xml");
}

#[test]
fn nodes_move_between_parents() {
    let heap = Heap::new();
    let document = Node::document(&heap, Mode::Html);
    let div = Node::html(&heap, document, name::div);
    let first = Node::html(&heap, document, name::p);
    let second = Node::text(&heap, document, "two");
    document.append(div);
    div.append(second);
    div.insert(first, Some(second));
    assert_eq!(show(document), "[div(p()'two')]");
    first.append(second);
    assert_eq!(show(document), "[div(p('two'))]");
    assert_eq!(document.text_content(), "two");
    first.detach();
    assert_eq!(show(document), "[div()]");
    assert!(first.contains(second) && !div.contains(second));
}

#[test]
fn copies_include_template_contents() {
    let heap = Heap::new();
    let document = Node::document(&heap, Mode::Html);
    let template = Node::html(&heap, document, name::template);
    let element = template.as_element().unwrap();
    element.set_attribute(name::class, " one  two ");
    let contents = element.inner.get().unwrap();
    assert_eq!(contents.kind(), Kind::Fragment);
    assert!(contents.owner() != document);
    contents.append(Node::text(&heap, contents.owner(), "inside"));
    let copy = template.copy(&heap, document, true);
    let copied = copy.as_element().unwrap();
    assert_eq!(&*copied.classes(), [Atom::new("one"), Atom::new("two")]);
    assert_eq!(copied.inner.get().unwrap().text_content(), "inside");
    assert!(copied.inner.get().unwrap() != contents);
}

#[test]
fn descendants_come_in_order() {
    let heap = Heap::new();
    let document = Node::document(&heap, Mode::Html);
    let outer = Node::html(&heap, document, name::ul);
    document.append(outer);
    for local in [name::li, name::p] {
        let item = Node::html(&heap, document, local);
        item.append(Node::html(&heap, document, name::b));
        outer.append(item);
    }
    let names: Vec<_> = document
        .descendants()
        .map(|node| node.as_element().unwrap().local.as_str())
        .collect();
    assert_eq!(names, ["ul", "li", "b", "p", "b"]);
}
