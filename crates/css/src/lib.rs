//! CSS: tokens, selectors, values and styles.

pub mod animate;
pub mod areas;
pub mod asks;
pub mod block;
pub mod calc;
pub mod cascade;
pub mod color;
pub mod condition;
pub mod container;
pub mod counter;
pub mod descriptor;
pub mod easing;
pub mod function;
mod generated;
mod grammar;
pub mod hints;
mod marks;
mod matching;
pub mod media;
pub mod movement;
mod names;
pub mod parse;
pub mod position_area;
mod property;
mod raw;
mod reach;
pub mod register;
mod rules;
mod selector;
mod serialize;
pub mod sheet;
pub mod shorthand;
pub mod stage;
pub mod style;
pub mod substitute;
mod token;
pub mod transform;
pub mod value;
mod word;

pub use matching::{Environment, Matcher, Moved, Plain, is_disabled, is_right_to_left};
pub use matching::{language, language_parent, own_language, pragma_language};
pub use property::{Flow, Property};
pub use selector::{
    AttributeTest, CaseRule, Combinator, Comparison, Compound, Name, NamespaceRule, Namespaces,
    Nth, PseudoElement, Selector, SelectorList, Simple, Specificity, State,
};
pub use token::{Token, Tokenizer, preprocess};
pub use value::{Unit, Value};
pub use word::Word;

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
