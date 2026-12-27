//! What the platform knows about elements beyond their attributes.

use crate::custom::{CustomState, Definition, Reaction};
use crate::web::Web;
use dom::{Atom, NodeRef};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// The part of a text control that is selected.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Selected {
    /// Where it starts, in units of UTF-16.
    pub start: u32,
    /// Where it ends.
    pub end: u32,
    /// 0 without a direction, 1 forward, 2 backward.
    pub direction: u8,
}

/// What is rarely known about an element.
#[derive(Default)]
pub struct ElementInfo {
    /// Whether it is a custom element.
    pub custom: Cell<CustomState>,
    /// What defines the custom element.
    pub definition: Cell<Option<Gc<Definition>>>,
    /// The name given with `is`.
    pub is: Cell<Atom>,
    /// Reactions of the custom element that wait.
    pub reactions: RefCell<VecDeque<Reaction>>,
    /// Attributes programs saw as nodes.
    pub attrs: RefCell<Vec<NodeRef>>,
    /// Elements given to attributes such as `ariaOwnsElements`.
    pub linked: RefCell<Vec<(Atom, Vec<NodeRef>)>>,
    /// Nodes a program assigned to the slot.
    pub assigned: RefCell<Vec<NodeRef>>,
    /// The slot a program assigned the element to.
    pub manual_slot: Cell<Option<NodeRef>>,
    /// The value of a control once it is not that of the attribute.
    pub value: RefCell<Option<String>>,
    /// Whether a box is checked or an option selected once it is not as the
    /// attribute says.
    pub checked: Cell<Option<bool>>,
    /// The number of the last time a form was sent.
    pub sending: Cell<u32>,
    /// Whether the user or a program changed that.
    pub is_dirty: Cell<bool>,
    /// Whether a box is neither checked nor unchecked.
    pub indeterminate: Cell<bool>,
    /// The selected part of a text control.
    pub selected: Cell<Selected>,
    /// Whether the user changed the value.
    pub is_edited: Cell<bool>,
    /// The value when the control got the focus.
    pub noted: RefCell<Option<String>>,
    /// What a custom element said is wrong with it, as bits.
    pub problems: Cell<u16>,
    /// Whether a custom element has its `ElementInternals`.
    pub has_internals: Cell<bool>,
    /// The secret of the element for policies.
    pub nonce: RefCell<Option<String>>,
    /// Whether a dialog blocks the rest of the page.
    pub is_modal: Cell<bool>,
    /// Whether a popover is shown.
    pub is_popover_open: Cell<bool>,
    /// The element that had the focus before a dialog or popover.
    pub focus_before: Cell<Option<NodeRef>>,
    /// How many `toggle` events wait.
    pub toggles: Cell<u32>,
    /// Whether it was open before the first of those.
    pub was_open: Cell<bool>,
    /// Whether what a form sends is being collected.
    pub is_collecting: Cell<bool>,
    /// What a custom element adds to what a form sends.
    pub submission: Cell<Option<Value>>,
    /// The chosen files as a `FileList`.
    pub files: Cell<Option<Obj>>,
    /// What a program said is wrong with the control.
    pub complaint: RefCell<String>,
    /// Whether a script already started.
    pub is_started: Cell<bool>,
    /// Whether the parser inserted a script.
    pub is_parsed: Cell<bool>,
    /// Whether a script made by a program waits for its turn.
    pub is_ordered: Cell<bool>,
    /// The window inside of a frame.
    pub window: Cell<Option<Obj>>,
    /// How far the content is scrolled.
    pub scroll: Cell<(f64, f64)>,
    /// How often the content of the element was asked for.
    pub ticket: Cell<u32>,
}

unsafe impl Trace for ElementInfo {
    fn trace(&self, marker: &mut Marker) {
        self.definition.trace(marker);
        for reaction in &*self.reactions.borrow() {
            reaction.trace(marker);
        }
        self.attrs.borrow().trace(marker);
        for (_, nodes) in &*self.linked.borrow() {
            nodes.trace(marker);
        }
        self.assigned.borrow().trace(marker);
        self.manual_slot.trace(marker);
        self.window.trace(marker);
        self.focus_before.trace(marker);
        self.submission.trace(marker);
        self.files.trace(marker);
    }
}

/// Returns what is known about an element, if anything is.
#[inline]
pub fn info(node: NodeRef) -> Option<Gc<ElementInfo>> {
    let info = node.as_element()?.info.get()?;
    Some(unsafe { Gc::from_ptr(info.as_ptr().cast()) })
}

impl Web {
    /// Returns what is known about an element.
    ///
    /// # Panics
    ///
    /// Panics if the node is no element.
    pub fn info(&self, node: NodeRef) -> Gc<ElementInfo> {
        if let Some(info) = info(node) {
            return info;
        }
        let made = self.heap.alloc(ElementInfo::default());
        let element = node.as_element().expect("only elements have such data");
        element.info.set(Some(made.erase()));
        made
    }
}
