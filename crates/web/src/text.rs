//! Nodes that hold characters.

use crate::bind::{Class, NEW, both, call};
use crate::exotic::fail_index;
use crate::node::{index_of, is_text, length_of};
use crate::tree::byte_at;
use crate::web::Web;
use dom::{Kind, Node, NodeRef};
use js::object::Obj;
use js::value::{Result, Value};

/// Returns a number of an argument.
fn number(value: Value) -> u32 {
    value.as_number().unwrap_or(0.0) as u32
}

/// Returns the characters of a node.
fn data_of(node: NodeRef) -> String {
    node.as_character()
        .map(|text| text.data().clone())
        .unwrap_or_default()
}

impl Web {
    /// Splits a text in two. Returns the second one.
    ///
    /// # Errors
    ///
    /// Fails when the place is behind the end.
    pub fn split_text(&self, node: NodeRef, offset: u32) -> Result<NodeRef> {
        let length = length_of(node);
        if offset > length {
            return Err(fail_index(self));
        }
        let data = data_of(node);
        let rest = &data[byte_at(&data, offset)..];
        let made = if node.kind() == Kind::CData {
            Node::cdata(&self.heap, node.owner(), rest)
        } else {
            Node::text(&self.heap, node.owner(), rest)
        };
        if let Some(parent) = node.parent() {
            self.insert(parent, made, node.next())?;
            self.split_ranges(node, made, offset, parent, index_of(node));
        }
        self.replace_data(node, offset, u32::MAX, "");
        Ok(made)
    }
}

/// Makes a node with characters that belongs to the window's document.
fn construct(web: &Web, proto: Obj, node: NodeRef) -> Result {
    let interface = crate::node::interface_of(node);
    Ok(web.wrap_with(node, interface, proto).into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "CharacterData",
        &[
            both(
                "data",
                |web, this, _| Ok(web.text(&data_of(web.node(this)))),
                |web, this, args| {
                    web.replace_data(web.node(this), 0, u32::MAX, &web.string(args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            call(
                "length",
                |web, this, _| Ok(length_of(web.node(this)).into()),
            ),
            call("substringData", |web, this, args| {
                let node = web.node(this);
                let (start, count) = (number(args[0]), number(args[1]));
                if start > length_of(node) {
                    return Err(fail_index(web));
                }
                let data = data_of(node);
                let (from, to) = (
                    byte_at(&data, start),
                    byte_at(&data, start.saturating_add(count)),
                );
                Ok(web.text(&data[from..to]))
            }),
            call("appendData", |web, this, args| {
                let node = web.node(this);
                web.replace_data(node, length_of(node), 0, &web.string(args[0]));
                Ok(Value::UNDEFINED)
            }),
            call("insertData", |web, this, args| {
                edit(web, this, number(args[0]), 0, &web.string(args[1]))
            }),
            call("deleteData", |web, this, args| {
                edit(web, this, number(args[0]), number(args[1]), "")
            }),
            call("replaceData", |web, this, args| {
                let text = web.string(args[2]);
                edit(web, this, number(args[0]), number(args[1]), &text)
            }),
        ],
    ),
    (
        "Text",
        &[
            call(NEW, |web, proto, args| {
                let made = Node::text(&web.heap, web.document(), web.string(args[0]));
                construct(web, proto, made)
            }),
            call("splitText", |web, this, args| {
                Ok(web.wrap(web.split_text(web.node(this), number(args[0]))?))
            }),
            call("wholeText", |web, this, _| {
                let node = web.node(this);
                let before = std::iter::successors(Some(node), |node| {
                    node.previous().filter(|node| is_text(*node))
                });
                let first = before.last().unwrap_or(node);
                let mut whole = String::new();
                let all = std::iter::successors(Some(first), |node| {
                    node.next().filter(|node| is_text(*node))
                });
                all.for_each(|node| whole.push_str(&data_of(node)));
                Ok(web.text(&whole))
            }),
        ],
    ),
    (
        "Comment",
        &[call(NEW, |web, proto, args| {
            let made = Node::comment(&web.heap, web.document(), web.string(args[0]));
            construct(web, proto, made)
        })],
    ),
    (
        "ProcessingInstruction",
        &[call("target", |web, this, _| {
            let node = web.node(this);
            Ok(web.text(node.as_character().map_or("", |text| text.name.as_str())))
        })],
    ),
    (
        "DocumentType",
        &[
            call("name", |web, this, _| {
                let node = web.node(this);
                Ok(web.text(node.as_character().map_or("", |text| text.name.as_str())))
            }),
            call("publicId", |web, this, _| {
                let node = web.node(this);
                let ids = node
                    .as_character()
                    .and_then(|text| text.identifiers.as_ref());
                Ok(web.text(ids.map_or("", |ids| &ids.0)))
            }),
            call("systemId", |web, this, _| {
                let node = web.node(this);
                let ids = node
                    .as_character()
                    .and_then(|text| text.identifiers.as_ref());
                Ok(web.text(ids.map_or("", |ids| &ids.1)))
            }),
        ],
    ),
    (
        "DocumentFragment",
        &[call(NEW, |web, proto, _| {
            construct(web, proto, Node::fragment(&web.heap, web.document()))
        })],
    ),
    (
        "Document DocumentFragment ShadowRoot",
        &[call("getElementById", |web, this, args| {
            let wanted = web.string(args[0]);
            Ok(web.wrap_or_null(by_id(web.node(this), &wanted)))
        })],
    ),
];

/// Changes a part of the characters.
fn edit(web: &Web, this: Obj, start: u32, count: u32, text: &str) -> Result {
    let node = web.node(this);
    if start > length_of(node) {
        return Err(fail_index(web));
    }
    web.replace_data(node, start, count, text);
    Ok(Value::UNDEFINED)
}

/// Returns the first element below a node with an `id`.
pub fn by_id(root: NodeRef, wanted: &str) -> Option<NodeRef> {
    if wanted.is_empty() {
        return None;
    }
    let wanted = dom::Atom::find(wanted)?;
    dom::Tree::descendants(root).find(|node| {
        node.as_element()
            .is_some_and(|element| element.id() == wanted)
    })
}
