//! Ranges, the selection and iterators over nodes.

use crate::bind::{Class, NEW, call};
use crate::exotic::fail_index;
use crate::idl::Interface;
use crate::node::{index_of, is_before, is_text, length_of, root};
use crate::object::data;
use crate::tree::byte_at;
use crate::web::Web;
use dom::{Kind, Node, NodeRef, Tree, name};
use gc::{Marker, Trace, Weak};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;

/// Objects that are forgotten once nobody else holds on to them.
#[derive(Default)]
pub struct WeakList(pub RefCell<Vec<Obj>>);

unsafe impl Trace for WeakList {
    fn trace(&self, marker: &mut Marker) {
        marker.defer_weak(self);
    }
}

impl Weak for WeakList {
    fn propagate(&self, _: &mut Marker) -> bool {
        false
    }

    fn clear(&self, marker: &Marker) {
        self.0
            .borrow_mut()
            .retain(|object| marker.is_marked(*object));
    }
}

/// A place in the tree: a node and how many children or units come before.
pub type Point = (NodeRef, u32);

/// The data of a range.
pub struct RangeData {
    /// Where it starts.
    pub start: Cell<Point>,
    /// Where it ends.
    pub end: Cell<Point>,
}

unsafe impl Trace for RangeData {
    fn trace(&self, marker: &mut Marker) {
        self.start.get().0.trace(marker);
        self.end.get().0.trace(marker);
    }
}

/// Compares two places in the same tree.
pub fn compare(a: Point, b: Point) -> Ordering {
    if a.0 == b.0 {
        return a.1.cmp(&b.1);
    }
    if a.0.contains(b.0) {
        let inner = std::iter::once(b.0)
            .chain(b.0.ancestors())
            .find(|node| node.parent() == Some(a.0));
        let before = inner.map_or(0, index_of);
        return if before < a.1 {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }
    if b.0.contains(a.0) {
        return compare(b, a).reverse();
    }
    if is_before(a.0, b.0) {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

/// Returns the data of a range.
pub fn range(object: &Obj) -> &RangeData {
    data::<RangeData>(object).expect("the object is a range")
}

impl Web {
    /// Calls a function with each range that follows changes.
    fn each_range(&self, visit: impl Fn(&RangeData)) {
        for object in &*self.roots.ranges.0.borrow() {
            visit(range(object));
        }
    }

    /// Changes the places of ranges.
    fn map_ranges(&self, map: impl Fn(Point) -> Point) {
        self.each_range(|range| {
            range.start.set(map(range.start.get()));
            range.end.set(map(range.end.get()));
        });
    }

    /// Follows children inserted at an index.
    pub fn shift_ranges(&self, parent: NodeRef, index: u32, count: u32) {
        self.map_ranges(|(node, offset)| {
            let moves = node == parent && offset > index;
            (node, if moves { offset + count } else { offset })
        });
    }

    /// Follows a child that is about to be removed.
    pub fn cut_ranges(&self, node: NodeRef, parent: NodeRef) {
        if self.roots.ranges.0.borrow().is_empty() {
            return;
        }
        let index = index_of(node);
        self.map_ranges(|(at, offset)| {
            if node.contains(at) {
                (parent, index)
            } else if at == parent && offset > index {
                (at, offset - 1)
            } else {
                (at, offset)
            }
        });
    }

    /// Follows a change of characters.
    pub fn edit_ranges(&self, node: NodeRef, start: u32, removed: u32, added: u32) {
        self.map_ranges(|(at, offset)| {
            if at != node || offset <= start {
                (at, offset)
            } else if offset <= start + removed {
                (at, start)
            } else {
                (at, offset - removed + added)
            }
        });
    }

    /// Moves places from a text that is joined with another.
    pub fn move_ranges(&self, from: NodeRef, to: NodeRef, start: u32) {
        if self.roots.ranges.0.borrow().is_empty() {
            return;
        }
        let place = from.parent().map(|parent| (parent, index_of(from)));
        self.map_ranges(|(at, offset)| {
            if at == from {
                (to, start + offset)
            } else if Some((at, offset)) == place {
                (to, start)
            } else {
                (at, offset)
            }
        });
    }

    /// Follows a text that was split.
    pub fn split_ranges(
        &self,
        node: NodeRef,
        made: NodeRef,
        offset: u32,
        parent: NodeRef,
        index: u32,
    ) {
        self.map_ranges(|(at, place)| {
            if at == node && place > offset {
                (made, place - offset)
            } else if at == parent && place == index + 1 {
                (at, place + 1)
            } else {
                (at, place)
            }
        });
    }

    /// Follows a node that is about to be removed.
    pub fn move_iterators(&self, node: NodeRef) {
        for object in &*self.roots.iterators.0.borrow() {
            let Some(data) = data::<WalkData>(object) else {
                continue;
            };
            let current = data.current.get();
            if !node.contains(current) || node.contains(data.root) {
                continue;
            }
            if data.is_before.get() {
                let after = following(node, data.root);
                if let Some(after) = after {
                    data.current.set(after);
                    continue;
                }
                data.is_before.set(false);
            }
            let previous = node.previous().map(last_inside);
            if let Some(previous) = previous.or_else(|| node.parent()) {
                data.current.set(previous);
            }
        }
    }

    /// Makes a range.
    pub fn new_range(&self, start: Point, end: Point) -> Obj {
        let made = RangeData {
            start: Cell::new(start),
            end: Cell::new(end),
        };
        let object = self.new_platform(Interface::named("Range"), made);
        self.roots.ranges.0.borrow_mut().push(object);
        object
    }
}

/// Returns the last node inside of a node, or itself.
fn last_inside(node: NodeRef) -> NodeRef {
    std::iter::successors(Some(node), |node| node.last())
        .last()
        .unwrap_or(node)
}

/// Returns the node after a node and all inside of it.
fn following(node: NodeRef, top: NodeRef) -> Option<NodeRef> {
    let mut at = node;
    while at != top {
        if let Some(next) = at.next() {
            return Some(next);
        }
        at = at.parent()?;
    }
    None
}

/// Checks a place.
///
/// # Errors
///
/// Fails when there is no such place.
pub fn check_point(web: &Web, node: NodeRef, offset: u32) -> Result<Point> {
    if node.kind() == Kind::Doctype {
        let message = "The node provided is of type 'DocumentType'";
        return Err(web.fail_dom("InvalidNodeTypeError", message));
    }
    if offset > length_of(node) {
        return Err(fail_index(web));
    }
    Ok((node, offset))
}

/// Moves the start of a range, and the end if it would be before.
pub fn set_start(range: &RangeData, point: Point) {
    let end = range.end.get();
    if root(point.0) != root(end.0) || compare(point, end) == Ordering::Greater {
        range.end.set(point);
    }
    range.start.set(point);
}

/// Moves the end of a range, and the start if it would be behind.
pub fn set_end(range: &RangeData, point: Point) {
    let start = range.start.get();
    if root(point.0) != root(start.0) || compare(point, start) == Ordering::Less {
        range.start.set(point);
    }
    range.end.set(point);
}

/// Returns the node of an argument.
fn node_of(web: &Web, value: Value) -> NodeRef {
    web.as_node(value).expect("the argument was converted")
}

/// Returns the number of an argument.
fn number(value: Value) -> u32 {
    value.as_number().unwrap_or(0.0) as u32
}

/// Returns the parent of an argument, which must have one.
fn parent_of(web: &Web, node: NodeRef) -> Result<NodeRef> {
    node.parent().ok_or_else(|| {
        let message = "the given Node has no parent.";
        web.fail_dom("InvalidNodeTypeError", message)
    })
}

/// Returns the innermost node both ends of a range are in.
fn common(range: &RangeData) -> NodeRef {
    let (start, end) = (range.start.get().0, range.end.get().0);
    std::iter::once(start)
        .chain(start.ancestors())
        .find(|node| node.contains(end))
        .unwrap_or(start)
}

/// Reports whether a node is completely inside of a range.
fn is_contained(range: &RangeData, node: NodeRef) -> bool {
    root(node) == root(range.start.get().0)
        && compare((node, 0), range.start.get()) == Ordering::Greater
        && compare((node, length_of(node)), range.end.get()) == Ordering::Less
}

/// Reports whether only one end of a range is inside of a node.
fn is_partly(range: &RangeData, node: NodeRef) -> bool {
    node.contains(range.start.get().0) != node.contains(range.end.get().0)
}

/// Returns the part of a node's characters.
fn slice(node: NodeRef, start: u32, end: u32) -> String {
    let Some(text) = node.as_character() else {
        return String::new();
    };
    let data = text.data();
    data[byte_at(&data, start)..byte_at(&data, end)].to_owned()
}

/// Copies a node with characters with only a part of them.
fn copy_part(web: &Web, node: NodeRef, start: u32, end: u32) -> NodeRef {
    let copy = web.clone_tree(node, node.owner(), false);
    if let Some(text) = copy.as_character() {
        text.set_data(slice(node, start, end));
    }
    copy
}

/// Reports whether a node has characters that ranges count.
fn has_data(node: NodeRef) -> bool {
    node.as_character().is_some() && node.kind() != Kind::Doctype
}

/// Copies what is in a range into a fragment and takes it out if asked to.
///
/// # Errors
///
/// Fails when a part of it cannot be in a fragment.
pub fn copy_contents(web: &Web, range: &RangeData, takes: bool) -> Result<NodeRef> {
    let ((start, from), (end, to)) = (range.start.get(), range.end.get());
    let fragment = Node::fragment(&web.heap, start.owner());
    if range.start.get() == range.end.get() {
        return Ok(fragment);
    }
    if start == end && has_data(start) {
        let copy = copy_part(web, start, from, to);
        fragment.append(copy);
        if takes {
            web.replace_data(start, from, to - from, "");
        }
        return Ok(fragment);
    }
    let around = common(range);
    let first = (!start.contains(end))
        .then(|| around.children().find(|node| is_partly(range, *node)))
        .flatten();
    let last = (!end.contains(start))
        .then(|| {
            std::iter::successors(around.last(), |node| node.previous())
                .find(|node| is_partly(range, *node))
        })
        .flatten();
    let inside = web.hold(
        around
            .children()
            .filter(|node| is_contained(range, *node))
            .collect(),
    );
    if inside.iter().any(|node| node.kind() == Kind::Doctype) {
        let message = "The Range contains a doctype";
        return Err(web.fail_dom("HierarchyRequestError", message));
    }
    let after = if start.contains(end) {
        (start, from)
    } else {
        let mut top = start;
        while let Some(parent) = top.parent().filter(|parent| !parent.contains(end)) {
            top = parent;
        }
        match top.parent() {
            Some(parent) => (parent, index_of(top) + 1),
            None => (start, from),
        }
    };
    let partial = |node: NodeRef, from: Point, to: Point| -> Result<()> {
        if has_data(node) {
            let (low, high) = (
                if node == from.0 { from.1 } else { 0 },
                if node == to.0 { to.1 } else { length_of(node) },
            );
            fragment.append(copy_part(web, node, low, high));
            if takes {
                web.replace_data(node, low, high - low, "");
            }
            return Ok(());
        }
        let copy = web.clone_tree(node, node.owner(), false);
        fragment.append(copy);
        let inner = RangeData {
            start: Cell::new(from),
            end: Cell::new(to),
        };
        let contents = copy_contents(web, &inner, takes)?;
        web.insert(copy, contents, None)
    };
    if let Some(first) = first {
        partial(first, (start, from), (first, length_of(first)))?;
    }
    for node in inside.iter() {
        if takes {
            web.insert(fragment, *node, None)?;
        } else {
            fragment.append(web.clone_tree(*node, node.owner(), true));
        }
    }
    if let Some(last) = last {
        partial(last, (last, 0), (end, to))?;
    }
    if takes {
        range.start.set(after);
        range.end.set(after);
    }
    Ok(fragment)
}

/// Takes out what is in a range.
pub fn delete_contents(web: &Web, range: &RangeData) {
    let ((start, from), (end, to)) = (range.start.get(), range.end.get());
    if range.start.get() == range.end.get() {
        return;
    }
    if start == end && has_data(start) {
        web.replace_data(start, from, to - from, "");
        return;
    }
    let around = common(range);
    let inside = around.descendants().filter(|node| {
        is_contained(range, *node)
            && node
                .parent()
                .is_none_or(|parent| !is_contained(range, parent))
    });
    let inside = web.hold(inside.collect());
    let after = if start.contains(end) {
        (start, from)
    } else {
        let mut top = start;
        while let Some(parent) = top.parent().filter(|parent| !parent.contains(end)) {
            top = parent;
        }
        match top.parent() {
            Some(parent) => (parent, index_of(top) + 1),
            None => (start, from),
        }
    };
    if has_data(start) {
        web.replace_data(start, from, u32::MAX, "");
    }
    for node in inside.iter() {
        web.remove(*node);
    }
    if has_data(end) {
        web.replace_data(end, 0, to, "");
    }
    range.start.set(after);
    range.end.set(after);
}

/// Inserts a node at the start of a range.
///
/// # Errors
///
/// Fails when the node cannot go there.
pub fn insert_node(web: &Web, range: &RangeData, node: NodeRef) -> Result<()> {
    let (start, offset) = range.start.get();
    let is_bad = matches!(start.kind(), Kind::Instruction | Kind::Comment)
        || (is_text(start) && start.parent().is_none())
        || start == node;
    if is_bad {
        let message = "This Range's start container cannot take the node";
        return Err(web.fail_dom("HierarchyRequestError", message));
    }
    let mut next = if is_text(start) {
        Some(start)
    } else {
        start.children().nth(offset as usize)
    };
    let parent = match next {
        Some(next) => next.parent().unwrap_or(start),
        None => start,
    };
    web.check_insert(parent, node, next, false)?;
    if is_text(start) {
        next = Some(web.split_text(start, offset)?);
    }
    if next == Some(node) {
        next = node.next();
    }
    web.remove(node);
    let mut place = match next {
        Some(next) => index_of(next),
        None => length_of(parent),
    };
    place += if matches!(node.kind(), Kind::Fragment | Kind::Shadow) {
        length_of(node)
    } else {
        1
    };
    let is_empty = range.start.get() == range.end.get();
    web.insert(parent, node, next)?;
    if is_empty {
        range.end.set((parent, place));
    }
    Ok(())
}

/// Puts a node around what is in a range.
fn surround(web: &Web, range: &RangeData, node: NodeRef) -> Result<()> {
    let around = common(range);
    let mut inside = around.descendants();
    if inside.any(|node| !is_text(node) && is_partly(range, node)) {
        let message = "The Range has partially selected a non-Text node.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if matches!(node.kind(), Kind::Document | Kind::Doctype | Kind::Fragment) {
        let message = "The node provided cannot surround contents";
        return Err(web.fail_dom("InvalidNodeTypeError", message));
    }
    let contents = copy_contents(web, range, true)?;
    if node.first().is_some() {
        web.replace_all(node, None);
    }
    insert_node(web, range, node)?;
    web.insert(node, contents, None)?;
    let parent = parent_of(web, node)?;
    range.start.set((parent, index_of(node)));
    range.end.set((parent, index_of(node) + 1));
    Ok(())
}

/// Returns the text in a range.
pub fn text_in(range: &RangeData) -> String {
    let ((start, from), (end, to)) = (range.start.get(), range.end.get());
    if start == end && is_text(start) {
        return slice(start, from, to);
    }
    let mut out = String::new();
    if is_text(start) {
        out.push_str(&slice(start, from, u32::MAX));
    }
    for node in common(range).descendants() {
        if is_text(node) && is_contained(range, node) {
            out.push_str(&slice(node, 0, u32::MAX));
        }
    }
    if is_text(end) {
        out.push_str(&slice(end, 0, to));
    }
    out
}

/// Compares a place with a range: before, in or behind it.
fn place_in(web: &Web, this: Obj, args: &[Value]) -> Result<Ordering> {
    let range = range(&this);
    let node = node_of(web, args[0]);
    if root(node) != root(range.start.get().0) {
        let message = "The node provided and the Range are not in the same tree.";
        return Err(web.fail_dom("WrongDocumentError", message));
    }
    let point = check_point(web, node, number(args[1]))?;
    Ok(if compare(point, range.start.get()) == Ordering::Less {
        Ordering::Less
    } else if compare(point, range.end.get()) == Ordering::Greater {
        Ordering::Greater
    } else {
        Ordering::Equal
    })
}

/// Turns markup into nodes as if it was at the start of a range.
fn contextual_fragment(web: &Web, this: Obj, args: &[Value]) -> Result {
    let start = range(&this).start.get().0;
    let element = std::iter::once(start)
        .chain(start.ancestors())
        .find(|node| node.kind() == Kind::Element);
    let context = match element {
        Some(element) if !(element.is_html(name::html) && crate::element::is_html(element)) => {
            element
        }
        _ => Node::html(&web.heap, start.owner(), name::body),
    };
    let around = element.unwrap_or(start);
    let sink = "Range createContextualFragment";
    let markup = web.compliant_for(start, args[0], crate::trusted::Trust::Html, sink)?;
    let made = web.parse_fragment_in(context, around, &markup)?;
    for node in made.descendants() {
        if node.is_html(name::script) {
            web.info(node).is_started.set(false);
        }
    }
    Ok(web.wrap(made))
}

/// The data of an iterator or walker.
struct WalkData {
    /// The node it stays below.
    root: NodeRef,
    /// Where it is.
    current: Cell<NodeRef>,
    /// Whether an iterator is before that node.
    is_before: Cell<bool>,
    /// The kinds of nodes it shows, as bits.
    shows: u32,
    /// The function that picks nodes, or `null`.
    filter: Value,
    /// Whether that function runs.
    is_active: Cell<bool>,
}

unsafe impl Trace for WalkData {
    fn trace(&self, marker: &mut Marker) {
        self.root.trace(marker);
        self.current.trace(marker);
        self.filter.trace(marker);
    }
}

/// What a filter says about a node.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The node is shown.
    Accept,
    /// The node and all inside of it are left out.
    Reject,
    /// Only the node is left out.
    Skip,
}

/// Asks the filter about a node.
fn judge(web: &Web, walk: &WalkData, node: NodeRef) -> Result<Verdict> {
    if walk.is_active.get() {
        let message = "Recursive node filtering";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let kind = match node.kind() {
        Kind::Element => 1,
        Kind::Attr => 2,
        Kind::Text => 3,
        Kind::CData => 4,
        Kind::Instruction => 7,
        Kind::Comment => 8,
        Kind::Document => 9,
        Kind::Doctype => 10,
        Kind::Fragment | Kind::Shadow => 11,
    };
    if walk.shows & (1 << (kind - 1)) == 0 {
        return Ok(Verdict::Skip);
    }
    if walk.filter.is_nullish() {
        return Ok(Verdict::Accept);
    }
    walk.is_active.set(true);
    let result = web.call_object(
        walk.filter,
        "acceptNode",
        Value::UNDEFINED,
        &[web.wrap(node)],
    );
    walk.is_active.set(false);
    let number = web.to_number(result?)?;
    Ok(match number as i64 & 0xffff {
        1 => Verdict::Accept,
        2 => Verdict::Reject,
        _ => Verdict::Skip,
    })
}

/// Returns the data of an iterator or walker.
fn walk(object: &Obj) -> &WalkData {
    data::<WalkData>(object).expect("the object is a walker")
}

/// Makes an iterator or walker.
pub fn new_walk(web: &Web, interface: Interface, args: &[Value]) -> Obj {
    let root = node_of(web, args[0]);
    let made = WalkData {
        root,
        current: Cell::new(root),
        is_before: Cell::new(true),
        shows: args[1].as_number().unwrap_or(f64::from(u32::MAX)) as u32,
        filter: args[2],
        is_active: Cell::new(false),
    };
    let object = web.new_platform(interface, made);
    if interface == Interface::named("NodeIterator") {
        web.roots.iterators.0.borrow_mut().push(object);
    }
    object
}

/// Moves an iterator.
fn iterate(web: &Web, this: Obj, forward: bool) -> Result {
    let walk = walk(&this);
    let mut node = walk.current.get();
    let mut is_before = walk.is_before.get();
    loop {
        if forward {
            if is_before {
                is_before = false;
            } else {
                match node.first().or_else(|| following(node, walk.root)) {
                    Some(next) => node = next,
                    None => return Ok(Value::NULL),
                }
            }
        } else if !is_before {
            is_before = true;
        } else {
            if node == walk.root {
                return Ok(Value::NULL);
            }
            match node.previous().map(last_inside).or_else(|| node.parent()) {
                Some(next) => node = next,
                None => return Ok(Value::NULL),
            }
        }
        if judge(web, walk, node)? == Verdict::Accept {
            break;
        }
    }
    walk.current.set(node);
    walk.is_before.set(is_before);
    Ok(web.wrap(node))
}

/// Moves a walker to a child.
fn walk_child(web: &Web, this: Obj, first: bool) -> Result {
    let walk = walk(&this);
    let down = |node: NodeRef| if first { node.first() } else { node.last() };
    let side = |node: NodeRef| if first { node.next() } else { node.previous() };
    let current = walk.current.get();
    let mut next = down(current);
    while let Some(node) = next {
        match judge(web, walk, node)? {
            Verdict::Accept => {
                walk.current.set(node);
                return Ok(web.wrap(node));
            }
            Verdict::Skip if down(node).is_some() => {
                next = down(node);
                continue;
            }
            _ => {}
        }
        let mut at = node;
        next = loop {
            if let Some(sibling) = side(at) {
                break Some(sibling);
            }
            match at.parent() {
                Some(parent) if parent != walk.root && parent != current => at = parent,
                _ => return Ok(Value::NULL),
            }
        };
    }
    Ok(Value::NULL)
}

/// Moves a walker to a sibling.
fn walk_sibling(web: &Web, this: Obj, forward: bool) -> Result {
    let walk = walk(&this);
    let side = |node: NodeRef| {
        if forward {
            node.next()
        } else {
            node.previous()
        }
    };
    let down = |node: NodeRef| if forward { node.first() } else { node.last() };
    let mut node = walk.current.get();
    if node == walk.root {
        return Ok(Value::NULL);
    }
    loop {
        let mut next = side(node);
        while let Some(at) = next {
            node = at;
            let verdict = judge(web, walk, node)?;
            if verdict == Verdict::Accept {
                walk.current.set(node);
                return Ok(web.wrap(node));
            }
            next = down(node);
            if verdict == Verdict::Reject || next.is_none() {
                next = side(node);
            }
        }
        match node.parent() {
            Some(parent) if parent != walk.root => node = parent,
            _ => return Ok(Value::NULL),
        }
        if judge(web, walk, node)? == Verdict::Accept {
            return Ok(Value::NULL);
        }
    }
}

/// Moves a walker to the node before.
fn walk_back(web: &Web, this: Obj) -> Result {
    let walk = walk(&this);
    let mut node = walk.current.get();
    while node != walk.root {
        let mut next = node.previous();
        while let Some(at) = next {
            node = at;
            let mut verdict = judge(web, walk, node)?;
            while verdict != Verdict::Reject
                && let Some(last) = node.last()
            {
                node = last;
                verdict = judge(web, walk, node)?;
            }
            if verdict == Verdict::Accept {
                walk.current.set(node);
                return Ok(web.wrap(node));
            }
            next = node.previous();
        }
        let Some(parent) = node.parent().filter(|_| node != walk.root) else {
            return Ok(Value::NULL);
        };
        node = parent;
        if judge(web, walk, node)? == Verdict::Accept {
            walk.current.set(node);
            return Ok(web.wrap(node));
        }
    }
    Ok(Value::NULL)
}

/// Moves a walker to the node after.
fn walk_on(web: &Web, this: Obj) -> Result {
    let walk = walk(&this);
    let mut node = walk.current.get();
    let mut verdict = Verdict::Accept;
    loop {
        while verdict != Verdict::Reject
            && let Some(first) = node.first()
        {
            node = first;
            verdict = judge(web, walk, node)?;
            if verdict == Verdict::Accept {
                walk.current.set(node);
                return Ok(web.wrap(node));
            }
        }
        let Some(next) = following(node, walk.root) else {
            return Ok(Value::NULL);
        };
        node = next;
        verdict = judge(web, walk, node)?;
        if verdict == Verdict::Accept {
            walk.current.set(node);
            return Ok(web.wrap(node));
        }
    }
}

/// Returns the document both ends of a new range start in.
fn whole(web: &Web) -> Point {
    (web.document(), 0)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "AbstractRange NodeRange",
        &[
            call("startContainer", |web, this, _| {
                Ok(web.wrap(range(&this).start.get().0))
            }),
            call("startOffset", |_, this, _| {
                Ok(range(&this).start.get().1.into())
            }),
            call("endContainer", |web, this, _| {
                Ok(web.wrap(range(&this).end.get().0))
            }),
            call("endOffset", |_, this, _| {
                Ok(range(&this).end.get().1.into())
            }),
            call("collapsed", |_, this, _| {
                Ok((range(&this).start.get() == range(&this).end.get()).into())
            }),
        ],
    ),
    (
        "StaticRange",
        &[call(NEW, |web, proto, args| {
            let field = |name: &str| web.field(args[0], name);
            let start = node_of(web, field("startContainer"));
            let end = node_of(web, field("endContainer"));
            for node in [start, end] {
                if matches!(node.kind(), Kind::Doctype | Kind::Attr) {
                    let message = "The node cannot be the end of a range";
                    return Err(web.fail_dom("InvalidNodeTypeError", message));
                }
            }
            let made = RangeData {
                start: Cell::new((start, number(field("startOffset")))),
                end: Cell::new((end, number(field("endOffset")))),
            };
            let interface = Interface::named("StaticRange");
            Ok(web.new_platform_with(proto, interface, made).into())
        })],
    ),
    (
        "Range",
        &[
            call(NEW, |web, proto, _| {
                let made = web.new_range(whole(web), whole(web));
                made.set_proto(web, Some(proto));
                Ok(made.into())
            }),
            call("commonAncestorContainer", |web, this, _| {
                Ok(web.wrap(common(range(&this))))
            }),
            call("setStart", |web, this, args| {
                let point = check_point(web, node_of(web, args[0]), number(args[1]))?;
                set_start(range(&this), point);
                Ok(Value::UNDEFINED)
            }),
            call("setEnd", |web, this, args| {
                let point = check_point(web, node_of(web, args[0]), number(args[1]))?;
                set_end(range(&this), point);
                Ok(Value::UNDEFINED)
            }),
            call("setStartBefore", |web, this, args| {
                let node = node_of(web, args[0]);
                set_start(range(&this), (parent_of(web, node)?, index_of(node)));
                Ok(Value::UNDEFINED)
            }),
            call("setStartAfter", |web, this, args| {
                let node = node_of(web, args[0]);
                set_start(range(&this), (parent_of(web, node)?, index_of(node) + 1));
                Ok(Value::UNDEFINED)
            }),
            call("setEndBefore", |web, this, args| {
                let node = node_of(web, args[0]);
                set_end(range(&this), (parent_of(web, node)?, index_of(node)));
                Ok(Value::UNDEFINED)
            }),
            call("setEndAfter", |web, this, args| {
                let node = node_of(web, args[0]);
                set_end(range(&this), (parent_of(web, node)?, index_of(node) + 1));
                Ok(Value::UNDEFINED)
            }),
            call("collapse", |_, this, args| {
                let range = range(&this);
                if args[0] == Value::TRUE {
                    range.end.set(range.start.get());
                } else {
                    range.start.set(range.end.get());
                }
                Ok(Value::UNDEFINED)
            }),
            call("selectNode", |web, this, args| {
                let node = node_of(web, args[0]);
                let (parent, index) = (parent_of(web, node)?, index_of(node));
                range(&this).start.set((parent, index));
                range(&this).end.set((parent, index + 1));
                Ok(Value::UNDEFINED)
            }),
            call("selectNodeContents", |web, this, args| {
                let node = node_of(web, args[0]);
                check_point(web, node, 0)?;
                range(&this).start.set((node, 0));
                range(&this).end.set((node, length_of(node)));
                Ok(Value::UNDEFINED)
            }),
            call("compareBoundaryPoints", |web, this, args| {
                let how = number(args[0]);
                if how > 3 {
                    let message = "The comparison method provided is not known";
                    return Err(web.fail_dom("NotSupportedError", message));
                }
                let other = web.to_object(args[1])?;
                let (own, other) = (range(&this), range(&other));
                if root(own.start.get().0) != root(other.start.get().0) {
                    let message = "The two Ranges are not in the same tree.";
                    return Err(web.fail_dom("WrongDocumentError", message));
                }
                let (a, b) = match how {
                    0 => (own.start.get(), other.start.get()),
                    1 => (own.end.get(), other.start.get()),
                    2 => (own.end.get(), other.end.get()),
                    _ => (own.start.get(), other.end.get()),
                };
                Ok(Value::int(compare(a, b) as i32))
            }),
            call("deleteContents", |web, this, _| {
                delete_contents(web, range(&this));
                Ok(Value::UNDEFINED)
            }),
            call("extractContents", |web, this, _| {
                Ok(web.wrap(copy_contents(web, range(&this), true)?))
            }),
            call("cloneContents", |web, this, _| {
                Ok(web.wrap(copy_contents(web, range(&this), false)?))
            }),
            call("insertNode", |web, this, args| {
                insert_node(web, range(&this), node_of(web, args[0]))?;
                Ok(Value::UNDEFINED)
            }),
            call("surroundContents", |web, this, args| {
                surround(web, range(&this), node_of(web, args[0]))?;
                Ok(Value::UNDEFINED)
            }),
            call("cloneRange", |web, this, _| {
                let range = range(&this);
                Ok(web.new_range(range.start.get(), range.end.get()).into())
            }),
            call("detach", |_, _, _| Ok(Value::UNDEFINED)),
            call("isPointInRange", |web, this, args| {
                let node = node_of(web, args[0]);
                if root(node) != root(range(&this).start.get().0) {
                    return Ok(Value::FALSE);
                }
                Ok((place_in(web, this, args)? == Ordering::Equal).into())
            }),
            call("comparePoint", |web, this, args| {
                Ok(Value::int(place_in(web, this, args)? as i32))
            }),
            call("intersectsNode", |web, this, args| {
                let node = node_of(web, args[0]);
                let range = range(&this);
                if root(node) != root(range.start.get().0) {
                    return Ok(Value::FALSE);
                }
                let Some(parent) = node.parent() else {
                    return Ok(Value::TRUE);
                };
                let index = index_of(node);
                let is_in = compare((parent, index), range.end.get()) == Ordering::Less
                    && compare((parent, index + 1), range.start.get()) == Ordering::Greater;
                Ok(is_in.into())
            }),
            call("toString", |web, this, _| {
                Ok(web.text(&text_in(range(&this))))
            }),
            call("createContextualFragment", contextual_fragment),
        ],
    ),
    (
        "NodeIterator TreeWalker",
        &[
            call("root", |web, this, _| Ok(web.wrap(walk(&this).root))),
            call("whatToShow", |_, this, _| Ok(walk(&this).shows.into())),
            call("filter", |_, this, _| Ok(walk(&this).filter)),
        ],
    ),
    (
        "NodeIterator",
        &[
            call("referenceNode", |web, this, _| {
                Ok(web.wrap(walk(&this).current.get()))
            }),
            call("pointerBeforeReferenceNode", |_, this, _| {
                Ok(walk(&this).is_before.get().into())
            }),
            call("nextNode", |web, this, _| iterate(web, this, true)),
            call("previousNode", |web, this, _| iterate(web, this, false)),
            call("detach", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
    (
        "TreeWalker",
        &[
            crate::bind::both(
                "currentNode",
                |web, this, _| Ok(web.wrap(walk(&this).current.get())),
                |web, this, args| {
                    walk(&this).current.set(node_of(web, args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("parentNode", |web, this, _| {
                let walk = walk(&this);
                let mut node = walk.current.get();
                while node != walk.root {
                    let Some(parent) = node.parent() else { break };
                    node = parent;
                    if judge(web, walk, node)? == Verdict::Accept {
                        walk.current.set(node);
                        return Ok(web.wrap(node));
                    }
                }
                Ok(Value::NULL)
            }),
            call("firstChild", |web, this, _| walk_child(web, this, true)),
            call("lastChild", |web, this, _| walk_child(web, this, false)),
            call("previousSibling", |web, this, _| {
                walk_sibling(web, this, false)
            }),
            call("nextSibling", |web, this, _| walk_sibling(web, this, true)),
            call("previousNode", |web, this, _| walk_back(web, this)),
            call("nextNode", |web, this, _| walk_on(web, this)),
        ],
    ),
];
