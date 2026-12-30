//! What a document waits for before it is drawn.

use crate::document::{DocumentInfo, Moment, info};
use crate::form::attribute;
use crate::node::is_connected;
use crate::web::Web;
use css::media::MediaList;
use dom::{Atom, NodeRef, name};

/// How many milliseconds a document may keep frames waiting.
const PATIENCE: f64 = 10_000.0;

/// Reports whether an element says that its document is not drawn before what
/// it asks for is there.
pub fn wishes_to_hold(node: NodeRef) -> bool {
    let named = attribute(node, Atom::new("blocking")).unwrap_or_default();
    let mut named = named.split_ascii_whitespace();
    named.any(|word| word.eq_ignore_ascii_case("render"))
}

/// Reports whether a `link` element waits for a part of its document.
fn is_expecting(node: NodeRef) -> bool {
    let rel = attribute(node, name::rel).unwrap_or_default();
    let mut words = rel.split_ascii_whitespace();
    node.is_html(name::link) && words.any(|word| word.eq_ignore_ascii_case("expect"))
}

/// Adds an element to those a document waits for.
fn add(own: &DocumentInfo, node: NodeRef) {
    let mut holders = own.holders.borrow_mut();
    if !holders.contains(&node) {
        holders.push(node);
    }
}

impl Web {
    /// Notes that a document is not drawn before the script or style sheet of
    /// an element is there.
    pub fn hold_frames(&self, node: NodeRef) {
        if let Some(own) = info(node.owner()) {
            add(&own, node);
        }
    }

    /// Notes that a script or style sheet a document may have waited for is
    /// there.
    pub fn release_frames(&self, document: NodeRef, node: NodeRef) {
        if let Some(own) = info(document) {
            own.holders.borrow_mut().retain(|holder| *holder != node);
        }
    }

    /// Follows a change of the `blocking` attribute of an element: a document
    /// waits no longer for one that does not wish so, unless the parser does.
    pub fn follow_blocking(&self, node: NodeRef) {
        let document = node.owner();
        let Some(own) = info(document) else { return };
        if is_expecting(node) {
            return self.follow_expectation(node);
        }
        let blocking = own.blocking.borrow();
        let is_awaited = blocking.as_ref().is_some_and(|script| script.node == node);
        let is_usual = is_awaited || self.info(node).holds_scripts.get();
        if !is_usual && !wishes_to_hold(node) {
            self.release_frames(document, node);
        }
    }

    /// Forgets the elements that wait for a part of a document that was read.
    pub fn settle_expectations(&self, document: NodeRef) {
        let Some(own) = info(document) else { return };
        if own.holders.borrow().is_empty() {
            return;
        }
        let mut holders = own.holders.take();
        holders.retain(|node| self.is_missing(&own, *node));
        own.holders.replace(holders);
    }

    /// Follows a `link` element that came, left or changed: whether its
    /// document waits for the part it names. Only those that come before
    /// the body can begin that.
    pub fn follow_expectation(&self, node: NodeRef) {
        let document = node.owner();
        let Some(own) = info(document) else { return };
        let is_held = own.holders.borrow().contains(&node);
        if !is_expecting(node) && !is_held {
            return;
        }
        let media = MediaList::parse(&attribute(node, name::media).unwrap_or_default());
        let is_asking = is_connected(node)
            && is_expecting(node)
            && wishes_to_hold(node)
            && media.matches(&self.device_for(self.global_for(document)))
            && self.expected_name(node).is_some();
        let body = crate::document::body_of(document);
        let is_early = body.is_none()
            || own.is_following.get() && !node.ancestors().any(|around| Some(around) == body);
        if !is_asking {
            self.release_frames(document, node);
        } else if is_early {
            add(&own, node);
        }
    }

    /// Returns the name of the part of its document a `link` element points at.
    fn expected_name(&self, node: NodeRef) -> Option<String> {
        let href = attribute(node, name::href)?;
        let url = self.resolve_url(node.owner(), &href)?;
        let own = info(node.owner())?.url.borrow().without_fragment();
        let name = url.fragment()?.to_owned();
        (url.without_fragment().to_string() == own.to_string()).then_some(name)
    }

    /// Reports whether what an element holds its document for is not there yet.
    fn is_missing(&self, own: &DocumentInfo, node: NodeRef) -> bool {
        if !is_expecting(node) {
            return true;
        }
        let parser = own.parser.borrow();
        let Some(parser) = &*parser else {
            return false;
        };
        let Some(name) = self.expected_name(node) else {
            return false;
        };
        let target = self.part_named(node.owner(), &name);
        target.is_none_or(|target| parser.is_open(target))
    }

    /// Reports whether a document must not be drawn yet, which also keeps its
    /// animation frames waiting.
    pub fn is_holding_frames(&self, document: NodeRef) -> bool {
        let Some(own) = info(document) else {
            return false;
        };
        let is_reading = own.parser.borrow().is_some() && !own.is_open.get();
        if !is_reading && own.holders.borrow().is_empty() {
            return false;
        }
        let begun = own.moments.get()[Moment::Loading as usize];
        let scope = self.global_for(document).and_then(|own| self.scope_of(own));
        let now = scope.map_or(0.0, |scope| scope.now());
        if begun > 0.0 && now - begun > PATIENCE {
            return false;
        }
        if is_reading && crate::document::body_of(document).is_none() {
            return true;
        }
        let holders = own.holders.borrow().clone();
        holders.into_iter().any(|node| self.is_missing(&own, node))
    }
}
