//! CSS: tokens and selectors.

mod matching;
mod selector;
mod token;

pub use matching::{Environment, Matcher, Plain, is_disabled, is_right_to_left};
pub use selector::{
    AttributeTest, CaseRule, Combinator, Comparison, Compound, Name, NamespaceRule, Namespaces,
    Nth, PseudoElement, Selector, SelectorList, Simple, Specificity, State,
};
pub use token::{Token, Tokenizer, preprocess};

use dom::NodeRef;

/// Returns the first element below `root` that matches a list.
pub fn query(root: NodeRef, list: &SelectorList) -> Option<NodeRef> {
    let matcher = Matcher::new(&Plain).with_scope(root);
    matcher.find(root, list).next()
}

/// Returns all elements below `root` that match a list, in document order.
pub fn query_all(root: NodeRef, list: &SelectorList) -> Vec<NodeRef> {
    let matcher = Matcher::new(&Plain).with_scope(root);
    matcher.find(root, list).collect()
}

#[cfg(test)]
mod tests;
