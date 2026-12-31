//! What the platform knows about elements beyond their attributes.

use crate::custom::{Binding, CustomState, Definition, Reaction};
use crate::sheets::Owned;
use crate::web::Web;
use css::block::LazyBlock;
use dom::{Atom, NodeRef};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

thread_local! {
    static VERSION: Cell<u64> = const { Cell::new(0) };
}

/// Returns a number that grows whenever a state of an element changes that
/// selectors can ask for.
pub fn version() -> u64 {
    VERSION.get()
}

/// Says that such a state changed.
pub fn bump() {
    VERSION.set(VERSION.get() + 1);
}

/// A state of an element that selectors can ask for.
#[derive(Default)]
pub struct Noted<T>(Cell<T>);

impl<T: Copy + PartialEq> Noted<T> {
    /// Keeps a first value.
    pub fn new(value: T) -> Noted<T> {
        Noted(Cell::new(value))
    }

    /// Returns the value.
    #[inline]
    pub fn get(&self) -> T {
        self.0.get()
    }

    /// Changes the value.
    pub fn set(&self, value: T) {
        self.replace(value);
    }

    /// Changes the value and returns the one before.
    pub fn replace(&self, value: T) -> T {
        let before = self.0.replace(value);
        if before != value {
            bump();
        }
        before
    }
}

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
    pub custom: Noted<CustomState>,
    /// What defines the custom element.
    pub definition: Cell<Option<Gc<Definition>>>,
    /// The registry of custom elements it has.
    pub binding: Cell<Binding>,
    /// The name given with `is`.
    pub is: Cell<Atom>,
    /// Whether the parser made it for a name that was defined, so that the
    /// programs its construction runs must not write into its document.
    pub bars_markup: Cell<bool>,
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
    pub checked: Noted<Option<bool>>,
    /// The number of the last time a form was sent.
    pub sending: Cell<u32>,
    /// Whether a list is about to copy what is in its chosen option.
    pub is_copying: Cell<bool>,
    /// Whether a form is asking its controls and listeners if it may be sent.
    pub is_asking: Cell<bool>,
    /// The form the parser gave a control that is not inside of it.
    pub parsed_form: Cell<Option<NodeRef>>,
    /// The controls the parser gave a form that are not inside of it.
    pub parsed_controls: RefCell<Vec<NodeRef>>,
    /// Whether the user or a program changed that.
    pub is_dirty: Cell<bool>,
    /// Whether a box is neither checked nor unchecked.
    pub indeterminate: Noted<bool>,
    /// The selected part of a text control.
    pub selected: Cell<Selected>,
    /// Whether the user changed the value.
    pub is_edited: Cell<bool>,
    /// The values before the changes of the user, with what was selected.
    pub undo: RefCell<Vec<(String, Selected)>>,
    /// The values before changes that were taken back.
    pub redo: RefCell<Vec<(String, Selected)>>,
    /// The value when the control got the focus.
    pub noted: RefCell<Option<String>>,
    /// What a custom element said is wrong with it, as bits.
    pub problems: Cell<u16>,
    /// Whether a custom element has its `ElementInternals`.
    pub has_internals: Cell<bool>,
    /// The secret of the element for policies.
    pub nonce: RefCell<Option<String>>,
    /// Whether a dialog blocks the rest of the page.
    pub is_modal: Noted<bool>,
    /// Whether a popover is shown.
    pub is_popover_open: Noted<bool>,
    /// How a popover that is shown behaved when it was opened.
    pub opened_as: Cell<&'static str>,
    /// Whether a popover is just being shown or hidden.
    pub is_toggling: Cell<bool>,
    /// Whether a dialog is just being asked whether it may close.
    pub is_closing: Cell<bool>,
    /// A number that grows with each element that was last put in front of the
    /// page, or 0 if this never was.
    pub front: Noted<u32>,
    /// The element that had the focus before a dialog or popover.
    pub focus_before: Cell<Option<NodeRef>>,
    /// The element a program set as what a button opens or closes.
    pub invoked: Cell<Option<NodeRef>>,
    /// The element that opened a popover, as far as it was last told.
    pub opened_by: Cell<Option<NodeRef>>,
    /// The attribute of the button it was set for.
    pub invoked_by: Cell<Option<dom::Atom>>,
    /// How many `toggle` events wait, for a dialog and for a popover.
    pub toggles: [Cell<u32>; 3],
    /// Whether it was open before the first of those.
    pub was_open: [Cell<bool>; 3],
    /// Whether what a form sends is being collected.
    pub is_collecting: Cell<bool>,
    /// What a custom element adds to what a form sends.
    pub submission: Cell<Option<Value>>,
    /// The form a form-associated custom element was last told of.
    pub face_form: Cell<Option<NodeRef>>,
    /// Whether it was last told that it is disabled.
    pub face_disabled: Cell<bool>,
    /// The set behind the custom states of an element, if it has one.
    pub states: Cell<Option<Obj>>,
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
    /// The document a script was in when it was prepared.
    pub prepared_in: Cell<Option<NodeRef>>,
    /// What reads the stream a script came from.
    pub flow: Cell<Option<Obj>>,
    /// How much the server of a frame is told about the page, as it was said
    /// when the frame was to be loaded.
    pub frame_policy: RefCell<String>,
    /// The address of a frame that waits for the view.
    pub frame_url: RefCell<Option<url::Url>>,
    /// The text of a script element as it was set through a trusted sink or
    /// read by the parser.
    pub script_text: RefCell<Option<String>>,
    /// Whether a program changed the children of a script element.
    pub is_tampered: Cell<bool>,
    /// The window inside of a frame.
    pub window: Cell<Option<Obj>>,
    /// How far the content is scrolled.
    pub scroll: Cell<(f64, f64)>,
    /// The sides it was scrolled towards last, clockwise from the top.
    pub scrolled_to: Cell<[bool; 4]>,
    /// How often the content of the element was asked for.
    pub ticket: Cell<u32>,
    /// The style sheet of the element.
    pub sheet: RefCell<Option<Rc<Owned>>>,
    /// The object that stands for it.
    pub sheet_object: Cell<Option<Obj>>,
    /// How many parts of it are being loaded.
    pub sheet_wait: Cell<u32>,
    /// Whether one of them is missing.
    pub has_failed: Cell<bool>,
    /// Whether scripts wait for it.
    pub holds_scripts: Cell<bool>,
    /// Whether the page is not drawn before its sheet is there.
    pub is_blocking: Cell<bool>,
    /// Whether a program chose the sheet among others, by enabling its `link`.
    pub is_chosen: Cell<bool>,
    /// The picture it shows.
    pub picture: RefCell<Option<Box<crate::picture::Shown>>>,
    /// What programs draw on.
    pub canvas: RefCell<Option<Rc<crate::canvas::Canvas>>>,
    /// The state of an element that plays sound or video.
    pub media: Cell<Option<Gc<crate::media::Media>>>,
    /// The text track of a `track` element.
    pub track: Cell<Option<Obj>>,
    /// The declarations in the `style` attribute.
    pub style: RefCell<Option<Rc<LazyBlock>>>,
    /// Whether it is near the view, once that was found out for an element with
    /// `content-visibility: auto`.
    pub is_near: Noted<Option<bool>>,
    /// Whether its content was skipped when programs were told last.
    pub was_skipping: Cell<Option<bool>>,
    /// The sizes along and across lines its content had when it was seen last.
    pub remembered: Cell<(Option<f64>, Option<f64>)>,
    /// The number in the names view transitions make for it, or 0.
    pub number: Cell<u32>,
}

unsafe impl Trace for ElementInfo {
    fn trace(&self, marker: &mut Marker) {
        self.definition.trace(marker);
        self.binding.get().trace(marker);
        for reaction in &*self.reactions.borrow() {
            reaction.trace(marker);
        }
        self.attrs.borrow().trace(marker);
        for (_, nodes) in &*self.linked.borrow() {
            nodes.trace(marker);
        }
        self.assigned.borrow().trace(marker);
        self.manual_slot.trace(marker);
        self.parsed_form.trace(marker);
        self.parsed_controls.borrow().trace(marker);
        self.window.trace(marker);
        self.prepared_in.trace(marker);
        self.flow.trace(marker);
        self.focus_before.trace(marker);
        self.invoked.trace(marker);
        self.opened_by.trace(marker);
        self.submission.trace(marker);
        self.face_form.trace(marker);
        self.states.trace(marker);
        self.files.trace(marker);
        self.sheet_object.trace(marker);
        self.media.trace(marker);
        self.track.trace(marker);
        if let Some(picture) = &*self.picture.borrow() {
            picture.trace(marker);
        }
        if let Some(canvas) = &*self.canvas.borrow() {
            canvas.trace(marker);
        }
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
