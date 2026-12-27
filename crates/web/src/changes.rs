//! Taking back what the user changed in elements that can be edited.

use crate::node::is_text;
use crate::range::Point;
use crate::web::Web;
use dom::{NodeRef, Tree};
use gc::{Marker, Trace};
use std::cell::{Cell, RefCell};

/// The most changes that can be taken back.
const MOST: usize = 100;

/// What a node held.
enum Held {
    /// Its children.
    Children(Vec<NodeRef>),
    /// Its text.
    Text(String),
}

/// An element that can be edited as it was.
struct Before {
    /// The element.
    host: NodeRef,
    /// What all nodes in it held.
    nodes: Vec<(NodeRef, Held)>,
    /// What was selected.
    selected: Option<(Point, Point)>,
}

unsafe impl Trace for Before {
    fn trace(&self, marker: &mut Marker) {
        self.host.trace(marker);
        for (node, held) in &self.nodes {
            node.trace(marker);
            if let Held::Children(children) = held {
                children.trace(marker);
            }
        }
        if let Some((anchor, focus)) = &self.selected {
            anchor.0.trace(marker);
            focus.0.trace(marker);
        }
    }
}

/// What the user changed in a document.
#[derive(Default)]
pub struct Changes {
    /// How elements were before changes.
    undo: RefCell<Vec<Before>>,
    /// How they were before those were taken back.
    redo: RefCell<Vec<Before>>,
    /// Where the caret is as long as letters are typed one after another.
    typed: Cell<Option<Point>>,
}

unsafe impl Trace for Changes {
    fn trace(&self, marker: &mut Marker) {
        self.undo.borrow().iter().for_each(|own| own.trace(marker));
        self.redo.borrow().iter().for_each(|own| own.trace(marker));
        if let Some((node, _)) = self.typed.get() {
            node.trace(marker);
        }
    }
}

impl Web {
    /// Returns how an element is now.
    fn state_now(&self, host: NodeRef) -> Before {
        let nodes = std::iter::once(host).chain(Tree::descendants(host));
        let nodes = nodes.map(|node| {
            let held = match node.as_text() {
                Some(text) if is_text(node) => Held::Text(text.to_string()),
                _ => Held::Children(node.children().collect()),
            };
            (node, held)
        });
        Before {
            host,
            nodes: nodes.collect(),
            selected: self.selected(host.owner()),
        }
    }

    /// Notes how an element is before the user changes it. Letters typed one
    /// after another are one change.
    pub fn note_change(&self, host: NodeRef, is_typed: bool) {
        let info = crate::document::info(host.owner()).expect("the document has data");
        let caret = self.selected(host.owner());
        let caret = caret.filter(|(a, b)| a == b).map(|(at, _)| at);
        let last = info.changes.typed.take();
        let goes_on = is_typed && last.is_some() && last == caret;
        if !goes_on {
            let now = self.state_now(host);
            let mut undo = info.changes.undo.borrow_mut();
            undo.push(now);
            let extra = undo.len().saturating_sub(MOST);
            undo.drain(..extra);
        }
        info.changes.redo.borrow_mut().clear();
    }

    /// Notes that letters were typed, so that the next ones belong to them.
    pub fn note_typed(&self, host: NodeRef) {
        let info = crate::document::info(host.owner()).expect("the document has data");
        let caret = self.selected(host.owner()).map(|(_, focus)| focus);
        info.changes.typed.set(caret);
    }

    /// Reports whether there is something to take back or to do again.
    pub fn has_changes(&self, host: NodeRef) -> bool {
        crate::document::info(host.owner()).is_some_and(|info| {
            !info.changes.undo.borrow().is_empty() || !info.changes.redo.borrow().is_empty()
        })
    }

    /// Takes back the last change of an element, or does it again.
    pub fn undo_content(&self, host: NodeRef, again: bool) -> bool {
        let info = crate::document::info(host.owner()).expect("the document has data");
        let (from, to) = match again {
            true => (&info.changes.redo, &info.changes.undo),
            false => (&info.changes.undo, &info.changes.redo),
        };
        if from.borrow().last().is_none_or(|own| own.host != host) {
            return false;
        }
        let kind = if again { "historyRedo" } else { "historyUndo" };
        if !self.tell_input(host, true, kind, None) {
            return false;
        }
        let Some(before) = from.borrow_mut().pop() else {
            return false;
        };
        info.changes.typed.set(None);
        let now = self.state_now(host);
        to.borrow_mut().push(now);
        for (node, held) in &before.nodes {
            match held {
                Held::Text(text) => {
                    if node.as_text().is_some_and(|own| *own != **text) {
                        self.replace_data(*node, 0, crate::node::length_of(*node), text);
                    }
                }
                Held::Children(children) => self.put_children(*node, children),
            }
        }
        if let Some((anchor, focus)) = before.selected {
            self.select(host.owner(), anchor, focus);
        }
        self.tell_input(host, false, kind, None);
        true
    }

    /// Gives a node the children it had.
    fn put_children(&self, node: NodeRef, children: &[NodeRef]) {
        let now: Vec<NodeRef> = node.children().collect();
        if now == children {
            return;
        }
        for child in now {
            if !children.contains(&child) {
                self.remove(child);
            }
        }
        for (at, child) in children.iter().enumerate() {
            let there = node.children().nth(at);
            if there != Some(*child) {
                let _ = self.insert(node, *child, there);
            }
        }
    }
}
