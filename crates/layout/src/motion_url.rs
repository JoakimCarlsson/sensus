//! Paths of `offset-path` that are the shapes of elements.

use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::{Atom, NodeRef, Tree, name};
use std::rc::Rc;

/// Returns the style of an element with the shape its `offset-path` refers to
/// written into it, as a function named `url` with the data of a path. A style
/// that refers to no shape is returned as it is.
pub(crate) fn resolved(node: NodeRef, mut style: Rc<Style>) -> Rc<Style> {
    let value = style.get(Property::OFFSET_PATH);
    let items = match value {
        Value::List(items) => &items[..],
        value => std::slice::from_ref(value),
    };
    let Some(Value::Url(address)) = items.first() else {
        return style;
    };
    let Some(data) = target(node, &address.text).and_then(data_of) else {
        return style;
    };
    let shape = Value::function(Word::URL, vec![Value::Text(data.into())]);
    let rest = items[1..].iter().cloned();
    let value = Value::List(Rc::new(std::iter::once(shape).chain(rest).collect()));
    Rc::make_mut(&mut style).set(Property::OFFSET_PATH, value);
    style
}

/// Returns the element of the document of `node` that an address such as `#a`
/// names.
fn target(node: NodeRef, address: &str) -> Option<NodeRef> {
    let id = address.strip_prefix('#')?;
    let mut top = node;
    while let Some(parent) = top.parent() {
        top = parent;
    }
    Tree::descendants(top).find(|node| {
        let element = node.as_element();
        let own = element.and_then(|own| own.attribute(name::id));
        own.is_some_and(|own| &*own == id)
    })
}

/// Returns an attribute of an element.
fn attribute(node: NodeRef, name: &str) -> Option<String> {
    let element = node.as_element()?;
    let value = element.attribute(Atom::new(name))?;
    Some(value.to_string())
}

/// Returns the outline of a shape element as path data.
fn data_of(node: NodeRef) -> Option<String> {
    let number = |name: &str| -> f64 {
        let text = attribute(node, name).unwrap_or_default();
        text.trim().trim_end_matches("px").parse().unwrap_or(0.0)
    };
    match node.as_element()?.local.as_str() {
        "path" => attribute(node, "d"),
        "rect" => {
            let (x, y) = (number("x"), number("y"));
            let (width, height) = (number("width"), number("height"));
            let (right, bottom) = (x + width, y + height);
            Some(format!("M {x} {y} H {right} V {bottom} H {x} Z"))
        }
        "circle" => Some(oval(number("cx"), number("cy"), number("r"), number("r"))),
        "ellipse" => Some(oval(number("cx"), number("cy"), number("rx"), number("ry"))),
        "line" => Some(format!(
            "M {} {} L {} {}",
            number("x1"),
            number("y1"),
            number("x2"),
            number("y2")
        )),
        "polyline" => Some(format!("M {}", attribute(node, "points")?)),
        "polygon" => Some(format!("M {} Z", attribute(node, "points")?)),
        _ => None,
    }
}

/// Returns path data of an ellipse, which starts at its rightmost point and
/// goes clockwise.
fn oval(x: f64, y: f64, across: f64, down: f64) -> String {
    let (right, left) = (x + across, x - across);
    format!(
        "M {right} {y} A {across} {down} 0 1 1 {left} {y} A {across} {down} 0 1 1 {right} {y} Z"
    )
}
