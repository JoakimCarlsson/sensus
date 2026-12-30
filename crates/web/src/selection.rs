//! What the user or a program selected in a document.

use crate::bind::{Class, call};
use crate::caret::{self, Unit};
use crate::document::info;
use crate::event::{self, flag};
use crate::exotic::fail_index;
use crate::idl::Interface;
use crate::node::{index_of, length_of, root};
use crate::object::data;
use crate::range::{Point, check_point, compare, delete_contents, range};
use crate::web::Web;
use dom::{Kind, NodeRef};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::Cell;
use std::cmp::Ordering;

/// The data of a `Selection`.
pub struct SelectionData {
    /// The document.
    document: NodeRef,
    /// The range, if anything is selected.
    range: Cell<Option<Obj>>,
    /// 0 without a direction, 1 forward, 2 backward.
    direction: Cell<u8>,
    /// Whether programs will be told about a change.
    is_told: Cell<bool>,
}

unsafe impl Trace for SelectionData {
    fn trace(&self, marker: &mut Marker) {
        self.document.trace(marker);
        self.range.trace(marker);
    }
}

/// Returns the data of a selection.
fn selection(object: &Obj) -> &SelectionData {
    data::<SelectionData>(object).expect("the interface was checked")
}

/// Returns the range of a selection, if it is still in the document.
fn live(own: &SelectionData) -> Option<Obj> {
    let found = own.range.get()?;
    let is_there = |point: Point| crate::node::is_connected(point.0);
    let ends = range(&found);
    let is_own = ends.start.get().0.owner() == own.document;
    (is_own && is_there(ends.start.get()) && is_there(ends.end.get())).then_some(found)
}

/// Returns where a selection began and where it ends.
fn ends(own: &SelectionData) -> Option<(Point, Point)> {
    let found = live(own)?;
    let (start, end) = (range(&found).start.get(), range(&found).end.get());
    Some(match own.direction.get() {
        2 => (end, start),
        _ => (start, end),
    })
}

impl Web {
    /// Returns the selection of a document a window shows.
    pub fn selection(&self, document: NodeRef) -> Option<Obj> {
        let own = info(document)?;
        own.global.get()?;
        if let Some(known) = own.selection.get() {
            return Some(known);
        }
        let made = SelectionData {
            document,
            range: Cell::new(None),
            direction: Cell::new(0),
            is_told: Cell::new(false),
        };
        let made = self.in_realm(self.realm_for(document), || {
            self.new_platform(Interface::named("Selection"), made)
        });
        own.selection.set(Some(made));
        Some(made)
    }

    /// Returns where what is selected in a document begins and ends, in the
    /// order in which it was selected.
    pub fn selected(&self, document: NodeRef) -> Option<(Point, Point)> {
        let known = info(document)?.selection.get()?;
        ends(selection(&known))
    }

    /// Selects a part of a document.
    pub fn select(&self, document: NodeRef, anchor: Point, focus: Point) {
        let Some(object) = self.selection(document) else {
            return;
        };
        let own = selection(&object);
        if ends(own) == Some((anchor, focus)) {
            return;
        }
        let is_back =
            root(anchor.0) == root(focus.0) && compare(anchor, focus) == Ordering::Greater;
        let (start, end) = if is_back {
            (focus, anchor)
        } else {
            (anchor, focus)
        };
        let made = self.in_realm(self.realm_for(document), || self.new_range(start, end));
        own.range.set(Some(made));
        own.direction.set(if anchor == focus {
            0
        } else {
            1 + u8::from(is_back)
        });
        self.selection_changed(object);
    }

    /// Selects nothing in a document.
    pub fn deselect(&self, document: NodeRef) {
        let known = info(document).and_then(|info| info.selection.get());
        if let Some(object) = known
            && selection(&object).range.take().is_some()
        {
            selection(&object).direction.set(0);
            self.selection_changed(object);
        }
    }

    /// Tells programs soon that something else is selected.
    fn selection_changed(&self, object: Obj) {
        if css::parse::may_skip() {
            crate::info::bump();
        }
        if selection(&object).is_told.replace(true) {
            return;
        }
        self.queue_task(vec![object.erase()], |web, held| {
            let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let own = selection(&object);
            own.is_told.set(false);
            event::fire_at(web, own.document, "selectionchange", 0);
        });
    }

    /// Returns the text that is selected in a document, as it is shown.
    pub fn selected_text(&self, document: NodeRef) -> String {
        if let Some(focused) = info(document).and_then(|info| info.focused.get())
            && let Some(text) = crate::editing::selected_in_control(focused)
        {
            return text;
        }
        let Some((anchor, focus)) = self.selected(document) else {
            return String::new();
        };
        let (start, end) = match compare(anchor, focus) {
            Ordering::Greater => (focus, anchor),
            _ => (anchor, focus),
        };
        if start == end {
            return String::new();
        }
        crate::html::text_between(self, start, end)
    }

    /// Moves the end of what is selected, or all of it.
    pub fn move_selection(&self, document: NodeRef, forward: bool, unit: Unit, extends: bool) {
        let Some((anchor, focus)) = self.selected(document) else {
            return;
        };
        if !extends && anchor != focus && unit == Unit::Letter {
            let is_first = compare(anchor, focus) == Ordering::Less;
            let to = if is_first == forward { focus } else { anchor };
            return self.select(document, to, to);
        }
        let to = caret::step(self, focus, forward, unit);
        self.select(document, if extends { anchor } else { to }, to);
    }
}

/// Reads a node and an offset.
fn point(web: &Web, args: &[Value], at: usize) -> Result<Point> {
    let node = web.as_node(args[at]).expect("the argument was converted");
    let offset = args.get(at + 1).and_then(|offset| offset.as_number());
    check_point(web, node, offset.unwrap_or(0.0) as u32)
}

/// Reports whether a node is in the document of a selection.
fn is_own(own: &SelectionData, node: NodeRef) -> bool {
    node.owner() == own.document && crate::node::is_connected(node)
}

/// Fails because nothing is selected.
#[cold]
fn fail_empty(web: &Web) -> js::value::Thrown {
    web.fail_dom(
        "InvalidStateError",
        "This Selection object doesn't have any Ranges.",
    )
}

/// Selects a single place.
fn collapse(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = selection(&this);
    if web.as_node(args[0]).is_none() {
        web.deselect(own.document);
        return Ok(Value::UNDEFINED);
    }
    let to = point(web, args, 0)?;
    if is_own(own, to.0) {
        web.select(own.document, to, to);
    }
    Ok(Value::UNDEFINED)
}

/// Selects the start or end of what is selected.
fn collapse_to(web: &Web, this: Obj, to_end: bool) -> Result {
    let own = selection(&this);
    let Some(found) = live(own) else {
        return Err(fail_empty(web));
    };
    let ends = range(&found);
    let to = if to_end { &ends.end } else { &ends.start }.get();
    web.select(own.document, to, to);
    Ok(Value::UNDEFINED)
}

/// Reports whether a node is selected.
fn contains(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = selection(&this);
    let node = web.as_node(args[0]).expect("the argument was converted");
    let Some(found) = live(own).filter(|_| is_own(own, node)) else {
        return Ok(Value::FALSE);
    };
    let (start, end) = (range(&found).start.get(), range(&found).end.get());
    let (before, after) = match node.parent() {
        Some(parent) => ((parent, index_of(node)), (parent, index_of(node) + 1)),
        None => ((node, 0), (node, length_of(node))),
    };
    let is_in = if args.get(1) == Some(&Value::TRUE) {
        compare(before, end) == Ordering::Less && compare(after, start) == Ordering::Greater
    } else {
        compare(before, start) != Ordering::Less && compare(after, end) != Ordering::Greater
    };
    Ok(is_in.into())
}

/// Moves what is selected as a program asks for.
fn modify(web: &Web, this: Obj, args: &[Value]) -> Result {
    let read = |at: usize| {
        let given = args.get(at).map(|value| web.string(*value));
        given.unwrap_or_default().to_ascii_lowercase()
    };
    let extends = match read(0).as_str() {
        "extend" => true,
        "move" => false,
        _ => return Ok(Value::UNDEFINED),
    };
    let forward = match read(1).as_str() {
        "forward" | "right" => true,
        "backward" | "left" => false,
        _ => return Ok(Value::UNDEFINED),
    };
    let unit = match read(2).as_str() {
        "character" => Unit::Letter,
        "word" => Unit::Word,
        "line" => Unit::Line,
        "lineboundary" => Unit::Edge,
        "sentence" | "sentenceboundary" | "paragraph" | "paragraphboundary" => Unit::Block,
        "documentboundary" => Unit::All,
        _ => return Ok(Value::UNDEFINED),
    };
    web.move_selection(selection(&this).document, forward, unit, extends);
    Ok(Value::UNDEFINED)
}

/// Returns the selection of the document of a window or document.
fn of_document(web: &Web, document: NodeRef) -> Result {
    Ok(web
        .selection(document)
        .map_or(Value::NULL, |found| found.into()))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window",
        &[call("getSelection", |web, this, _| {
            let scope = web.scope_of(this).expect("the interface was checked");
            of_document(web, scope.document())
        })],
    ),
    (
        "Document",
        &[call("getSelection", |web, this, _| {
            of_document(web, web.node(this))
        })],
    ),
    (
        "Selection",
        &[
            call("anchorNode", |web, this, _| {
                let found = ends(selection(&this));
                Ok(web.wrap_or_null(found.map(|(anchor, _)| anchor.0)))
            }),
            call("anchorOffset", |_, this, _| {
                Ok(ends(selection(&this))
                    .map_or(0, |(anchor, _)| anchor.1)
                    .into())
            }),
            call("focusNode", |web, this, _| {
                let found = ends(selection(&this));
                Ok(web.wrap_or_null(found.map(|(_, focus)| focus.0)))
            }),
            call("focusOffset", |_, this, _| {
                Ok(ends(selection(&this))
                    .map_or(0, |(_, focus)| focus.1)
                    .into())
            }),
            call("isCollapsed", |_, this, _| {
                let found = ends(selection(&this));
                Ok(found.is_none_or(|(anchor, focus)| anchor == focus).into())
            }),
            call("rangeCount", |_, this, _| {
                Ok(u32::from(live(selection(&this)).is_some()).into())
            }),
            call("type", |web, this, _| {
                Ok(web.text(match ends(selection(&this)) {
                    None => "None",
                    Some((anchor, focus)) if anchor == focus => "Caret",
                    Some(_) => "Range",
                }))
            }),
            call("direction", |web, this, _| {
                let own = selection(&this);
                Ok(web.text(match own.direction.get() {
                    _ if live(own).is_none() => "none",
                    1 => "forward",
                    2 => "backward",
                    _ => "none",
                }))
            }),
            call("getRangeAt", |web, this, args| {
                let found = live(selection(&this)).filter(|_| args[0].as_number() == Some(0.0));
                found.map(Value::from).ok_or_else(|| fail_index(web))
            }),
            call("addRange", |web, this, args| {
                let own = selection(&this);
                let given = args[0].as_object().expect("the argument was converted");
                let is_fitting = is_own(own, range(&given).start.get().0);
                if is_fitting && live(own).is_none() {
                    own.range.set(Some(given));
                    own.direction.set(1);
                    web.selection_changed(this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("removeRange", |web, this, args| {
                let own = selection(&this);
                if own.range.get() != args[0].as_object() {
                    let message = "The given range isn't in document.";
                    return Err(web.fail_dom("NotFoundError", message));
                }
                web.deselect(own.document);
                Ok(Value::UNDEFINED)
            }),
            call("removeAllRanges", |web, this, _| {
                web.deselect(selection(&this).document);
                Ok(Value::UNDEFINED)
            }),
            call("empty", |web, this, _| {
                web.deselect(selection(&this).document);
                Ok(Value::UNDEFINED)
            }),
            call("getComposedRanges", |web, this, _| {
                let list = web.new_array(&[]);
                if let Some(found) = live(selection(&this)) {
                    let interface = Interface::named("StaticRange");
                    let made = crate::range::RangeData {
                        start: Cell::new(range(&found).start.get()),
                        end: Cell::new(range(&found).end.get()),
                    };
                    web.push(list, web.new_platform(interface, made).into());
                }
                Ok(list.into())
            }),
            call("collapse", collapse),
            call("setPosition", collapse),
            call("collapseToStart", |web, this, _| {
                collapse_to(web, this, false)
            }),
            call("collapseToEnd", |web, this, _| collapse_to(web, this, true)),
            call("extend", |web, this, args| {
                let own = selection(&this);
                let node = web.as_node(args[0]).expect("the argument was converted");
                if !is_own(own, node) {
                    return Ok(Value::UNDEFINED);
                }
                let to = point(web, args, 0)?;
                let Some((anchor, _)) = ends(own) else {
                    return Err(fail_empty(web));
                };
                own.range.set(None);
                web.select(own.document, anchor, to);
                Ok(Value::UNDEFINED)
            }),
            call("setBaseAndExtent", |web, this, args| {
                let own = selection(&this);
                let (anchor, focus) = (point(web, args, 0)?, point(web, args, 2)?);
                if is_own(own, anchor.0) && is_own(own, focus.0) {
                    web.select(own.document, anchor, focus);
                }
                Ok(Value::UNDEFINED)
            }),
            call("selectAllChildren", |web, this, args| {
                let own = selection(&this);
                let node = web.as_node(args[0]).expect("the argument was converted");
                if node.kind() == Kind::Doctype {
                    let message = "The node provided is of type 'DocumentType'.";
                    return Err(web.fail_dom("InvalidNodeTypeError", message));
                }
                if is_own(own, node) {
                    let count = node.children().count() as u32;
                    web.select(own.document, (node, 0), (node, count));
                }
                Ok(Value::UNDEFINED)
            }),
            call("modify", modify),
            call("deleteFromDocument", |web, this, _| {
                if let Some(found) = live(selection(&this)) {
                    delete_contents(web, range(&found));
                }
                Ok(Value::UNDEFINED)
            }),
            call("containsNode", contains),
            call("toString", |web, this, _| {
                Ok(web.text(&web.selected_text(selection(&this).document)))
            }),
        ],
    ),
    (
        "Document",
        &[
            call("execCommand", |web, this, args| {
                let name = web.string(args[0]);
                let value = if name.eq_ignore_ascii_case("insertHTML") {
                    let trust = crate::trusted::Trust::Html;
                    web.compliant_for(web.node(this), args[2], trust, "Document execCommand")?
                } else {
                    web.string(args[2])
                };
                Ok(crate::editing::run_command(web, web.node(this), &name, &value).into())
            }),
            call("queryCommandEnabled", |web, this, args| {
                let name = web.string(args[0]);
                Ok(crate::editing::can_run(web, web.node(this), &name).into())
            }),
            call("queryCommandSupported", |web, _, args| {
                Ok(crate::editing::knows(&web.string(args[0])).into())
            }),
            call("queryCommandIndeterm", |_, _, _| Ok(Value::FALSE)),
            call("queryCommandState", |web, this, args| {
                let name = web.string(args[0]);
                Ok(crate::editing::state_of(web, web.node(this), &name).into())
            }),
            call("queryCommandValue", |web, _, _| Ok(web.text(""))),
        ],
    ),
];

/// Selects all in the document of an event that selects something.
pub fn starts(web: &Web, node: NodeRef) -> bool {
    event::fire_at(web, node, "selectstart", flag::BUBBLES | flag::CANCELABLE)
}
