//! Nodes of documents as clients see them.

use dom::{Kind, NodeRef};

/// Returns the name of a node as the DOM writes it.
pub fn node_name(node: NodeRef) -> String {
    match node.kind() {
        Kind::Element => {
            let element = node.as_element().expect("it is an element");
            element.local.as_str().to_owned()
        }
        Kind::Text => "#text".to_owned(),
        Kind::Comment => "#comment".to_owned(),
        Kind::Document => "#document".to_owned(),
        _ => "#document-fragment".to_owned(),
    }
}
