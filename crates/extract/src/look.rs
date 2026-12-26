//! What is visible, and how it is arranged.

use dom::{Element, Kind, Namespace, NodeRef, name};

/// How an element is arranged, as far as reading needs to know.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Display {
    /// Not at all.
    None,
    /// Within a line.
    Inline,
    /// On lines of its own.
    Block,
    /// As a table.
    Table,
    /// As a row of a table.
    Row,
    /// As a cell of a table.
    Cell,
}

/// How an element looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Look {
    /// How it is arranged.
    pub display: Display,
    /// Whether its own text can be seen.
    pub visible: bool,
    /// Whether spaces and line ends in it are kept.
    pub preserve: bool,
}

impl Look {
    /// Reports whether the element takes part in the page.
    pub fn is_shown(self) -> bool {
        self.display != Display::None
    }

    /// Reports whether the element interrupts the line around it.
    pub fn is_block(self) -> bool {
        !matches!(self.display, Display::Inline | Display::None)
    }
}

/// Knows how elements look.
pub trait Styles {
    /// Returns the look of an element.
    fn look(&self, node: NodeRef) -> Look;
}

/// Guesses the look from names and attributes, without style sheets.
pub struct Defaults;

/// Reports whether an inline style hides an element.
fn is_hidden_by_style(element: &Element) -> bool {
    let Some(style) = element.attribute(name::style) else {
        return false;
    };
    style.split(';').any(|declaration| {
        declaration.split_once(':').is_some_and(|(key, value)| {
            let value = value.trim();
            let hides = |name: &str, hidden: &str| {
                key.trim().eq_ignore_ascii_case(name)
                    && value
                        .get(..hidden.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(hidden))
            };
            hides("display", "none") || hides("visibility", "hidden")
        })
    })
}

impl Styles for Defaults {
    fn look(&self, node: NodeRef) -> Look {
        let look = |display| Look {
            display,
            visible: true,
            preserve: false,
        };
        let Some(element) = node.as_element() else {
            return look(Display::Inline);
        };
        if element.namespace != Namespace::Html {
            return look(Display::Inline);
        }
        let hidden = matches!(
            element.local,
            name::area
                | name::base
                | name::basefont
                | name::datalist
                | name::head
                | name::link
                | name::meta
                | name::noembed
                | name::noframes
                | name::noscript
                | name::param
                | name::rp
                | name::script
                | name::style
                | name::template
                | name::title
        );
        if hidden || element.has_attribute(name::hidden) || is_hidden_by_style(element) {
            return look(Display::None);
        }
        match element.local {
            name::address
            | name::article
            | name::aside
            | name::blockquote
            | name::body
            | name::caption
            | name::center
            | name::dd
            | name::details
            | name::dialog
            | name::dir
            | name::div
            | name::dl
            | name::dt
            | name::fieldset
            | name::figcaption
            | name::figure
            | name::footer
            | name::form
            | name::frameset
            | name::h1
            | name::h2
            | name::h3
            | name::h4
            | name::h5
            | name::h6
            | name::header
            | name::hgroup
            | name::hr
            | name::html
            | name::legend
            | name::li
            | name::main
            | name::menu
            | name::nav
            | name::ol
            | name::optgroup
            | name::option
            | name::p
            | name::search
            | name::section
            | name::summary
            | name::tbody
            | name::tfoot
            | name::thead
            | name::ul => look(Display::Block),
            name::pre | name::listing | name::plaintext | name::xmp => Look {
                preserve: true,
                ..look(Display::Block)
            },
            name::table => look(Display::Table),
            name::tr => look(Display::Row),
            name::td | name::th => look(Display::Cell),
            _ => look(Display::Inline),
        }
    }
}

/// Calls `action` for the children of a node as they are shown: through shadow
/// trees and slots.
pub(crate) fn for_children(node: NodeRef, action: &mut dyn FnMut(NodeRef)) {
    if let Some(shadow) = node.shadow() {
        shadow.children().for_each(action);
        return;
    }
    if node.is_html(name::slot)
        && let Some(host) = node
            .ancestors()
            .last()
            .and_then(|root| root.as_shadow().map(|shadow| shadow.host))
    {
        let wanted = attribute(node, name::name);
        let assigned: Vec<NodeRef> = host
            .children()
            .filter(|child| match child.kind() {
                Kind::Element => attribute(*child, name::slot) == wanted,
                Kind::Text => wanted.is_empty(),
                _ => false,
            })
            .collect();
        if !assigned.is_empty() {
            assigned.into_iter().for_each(action);
            return;
        }
    }
    node.children().for_each(action);
}

/// Returns the value of an attribute, empty if it is missing.
pub(crate) fn attribute(node: NodeRef, local: dom::Atom) -> String {
    node.as_element()
        .and_then(|element| element.attribute(local).map(|value| value.to_string()))
        .unwrap_or_default()
}

/// Visits a node and everything below it as shown. `enter` returns whether to
/// go on below a node.
pub(crate) fn visit(node: NodeRef, enter: &mut dyn FnMut(NodeRef) -> bool) {
    if enter(node) {
        for_children(node, &mut |child| visit(child, enter));
    }
}
