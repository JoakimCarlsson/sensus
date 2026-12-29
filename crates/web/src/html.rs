//! What HTML elements can do beyond showing their attributes.

use crate::bind::{Class, both, call};
use crate::event::{self, Target, flag};
use crate::exotic::Rules;
use crate::form::attribute;
use crate::idl::Interface;
use crate::node::{is_connected, root};
use crate::object::data;
use crate::range::{Point, compare};
use crate::tree::byte_at;
use crate::web::Web;
use css::style::Style;
use css::{Property, Word};
use dom::{Atom, Namespace, Node, NodeRef, Tree, name};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cmp::Ordering;
use url::{Part, Url};

/// The data of a `DOMStringMap`: the element.
struct DatasetData(NodeRef);

unsafe impl Trace for DatasetData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the attribute behind a name of a data set.
fn data_attribute(name: &str) -> String {
    let mut out = String::from("data-");
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// Returns the name in a data set of an attribute, if it has one.
fn data_name(attribute: &str) -> Option<String> {
    let rest = attribute.strip_prefix("data-")?;
    if rest.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(next) if c == '-' && next.is_ascii_lowercase() => {
                out.push(next.to_ascii_uppercase());
                chars.next();
            }
            _ => out.push(c),
        }
    }
    Some(out)
}

/// Returns the element of a data set.
fn dataset_node(object: Obj) -> NodeRef {
    data::<DatasetData>(&object)
        .expect("the object is a data set")
        .0
}

/// The properties of a data set.
static DATASET: Rules = Rules {
    named: Some(|web, object, name| {
        let has_bad = name
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0] == b'-' && pair[1].is_ascii_lowercase());
        if has_bad {
            return None;
        }
        let value = attribute(dataset_node(object), Atom::new(&data_attribute(name)))?;
        Some(web.text(&value))
    }),
    names: Some(|_, object| {
        let node = dataset_node(object);
        let Some(element) = node.as_element() else {
            return Vec::new();
        };
        let attributes = element.attributes();
        attributes
            .iter()
            .filter(|attribute| attribute.namespace == Namespace::None)
            .filter_map(|attribute| data_name(attribute.local.as_str()))
            .collect()
    }),
    set_named: Some(|web, object, name, value| {
        let has_bad = name
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0] == b'-' && pair[1].is_ascii_lowercase());
        if has_bad {
            let message = format!("'{name}' is not a valid property name.");
            return Err(web.fail_dom("SyntaxError", &message));
        }
        let full = data_attribute(name);
        if full.contains(['\0', '\t', '\n', '\x0c', '\r', ' ', '/', '>', '=']) {
            let message = format!("'{full}' is not a valid attribute name.");
            return Err(web.fail_dom("InvalidCharacterError", &message));
        }
        let text = web.to_str(value)?.to_string();
        web.with_reactions(|| web.set_attribute(dataset_node(object), Atom::new(&full), &text));
        Ok(())
    }),
    delete_named: Some(|web, object, name| {
        let local = Atom::new(&data_attribute(name));
        web.with_reactions(|| web.drop_attribute(dataset_node(object), Namespace::None, local));
        Ok(())
    }),
    ..Rules::NONE
};

/// Returns whether an attribute with yes and no around an element says yes.
fn inherited(node: NodeRef, local: &str, yes: &[&str], no: &[&str]) -> Option<bool> {
    let local = Atom::new(local);
    std::iter::once(node)
        .chain(node.ancestors())
        .find_map(|node| {
            let value = attribute(node, local)?.to_ascii_lowercase();
            if yes.contains(&value.as_str()) {
                return Some(true);
            }
            no.contains(&value.as_str()).then_some(false)
        })
}

/// Reports whether the text of an element can be edited.
pub fn is_editable(node: NodeRef) -> bool {
    let by_document =
        crate::document::info(node.owner()).is_some_and(|info| info.is_editable.get());
    let own = inherited(
        node,
        "contenteditable",
        &["", "true", "plaintext-only"],
        &["false"],
    );
    is_connected(node) && own.unwrap_or(by_document)
}

/// Returns the number of an element in the order of the tab key.
pub fn tab_index(node: NodeRef) -> i32 {
    let own = attribute(node, name::tabindex).and_then(|text| crate::reflect::parse_integer(&text));
    if let Some(own) = own.and_then(|own| i32::try_from(own).ok()) {
        return own;
    }
    let is_natural = [
        name::button,
        name::frame,
        name::iframe,
        name::input,
        name::object,
        name::select,
        name::textarea,
    ];
    let is_natural = is_natural.iter().any(|local| node.is_html(*local));
    let is_link = (node.is_html(name::a) || node.is_html(name::area)) && {
        node.as_element()
            .is_some_and(|link| link.has_attribute(name::href))
    };
    let is_media = crate::media::is_media(node);
    if is_natural
        || is_link
        || is_media
        || crate::activation::is_first_summary(node)
        || is_host(node)
    {
        0
    } else {
        -1
    }
}

/// Reports whether an element is the top of what can be edited.
fn is_host(node: NodeRef) -> bool {
    attribute(node, name::contenteditable).is_some_and(|value| !value.eq_ignore_ascii_case("false"))
}

/// Reports whether an element can have the focus.
pub fn is_focusable(node: NodeRef) -> bool {
    if !is_connected(node) || css::is_disabled(node) {
        return false;
    }
    if node.is_html(name::input) && crate::form::control_type(node) == "hidden" {
        return false;
    }
    let is_hidden = |node: NodeRef| {
        node.as_element().is_some_and(|element| {
            element.has_attribute(name::inert) || element.has_attribute(name::hidden)
        })
    };
    if std::iter::once(node).chain(node.ancestors()).any(is_hidden) {
        return false;
    }
    let has_index = attribute(node, name::tabindex)
        .and_then(|text| crate::reflect::parse_integer(&text))
        .is_some();
    if crate::media::is_media(node) && !has_index {
        let info = crate::document::info(node.owner());
        let is_full = info.is_some_and(|info| info.fullscreen.get() == Some(node));
        return is_full || attribute(node, name::controls).is_some();
    }
    has_index || tab_index(node) >= 0
}

/// Returns the element that gets the focus when another is asked to have it.
fn focus_target(node: NodeRef) -> Option<NodeRef> {
    if let Some(root) = node.shadow()
        && root
            .as_shadow()
            .is_some_and(|shadow| shadow.options.get().delegates_focus)
        && is_connected(node)
    {
        let inside: Vec<NodeRef> = root.descendants().collect();
        let wanted = inside.iter().find(|node| {
            node.as_element()
                .is_some_and(|element| element.has_attribute(name::autofocus))
        });
        return wanted
            .into_iter()
            .chain(inside.iter())
            .find_map(|node| focus_target(*node));
    }
    is_focusable(node).then_some(node)
}

/// Says that an element got or lost the focus.
fn tell_focus(web: &Web, node: NodeRef, kind: &str, other: Option<NodeRef>) {
    let realm = web.realm_for(node);
    web.in_realm(realm, || {
        let bubbles = if kind.ends_with("in") || kind.ends_with("out") {
            flag::BUBBLES
        } else {
            0
        };
        let fields = [
            ("view", web.realm().this()),
            ("relatedTarget", web.wrap_or_null(other)),
        ];
        let interface = Interface::named("FocusEvent");
        let made = event::new_event(web, interface, kind, bubbles | flag::COMPOSED, &fields);
        event::dispatch_to(web, Target::Node(node), made, None);
    });
}

impl Web {
    /// Gives an element of a document the focus, or takes it from the one that
    /// has it.
    pub fn move_focus(&self, document: NodeRef, to: Option<NodeRef>) {
        let Some(info) = crate::document::info(document) else {
            return;
        };
        let from = info.focused.get();
        if from == to {
            return;
        }
        if let Some(from) = from {
            if let Some(inner) = crate::info::info(from).and_then(|info| info.window.get())
                && let Some(scope) = self.scope_of(inner)
            {
                self.move_focus(scope.document(), None);
            }
            crate::control::commit(self, from);
            self.reset_controls_focus(from, false);
            info.focused.set(None);
            document.touch();
            tell_focus(self, from, "blur", to);
            tell_focus(self, from, "focusout", to);
            if info.focused.get().is_some() {
                return;
            }
        }
        let Some(to) = to.filter(|to| is_connected(*to)) else {
            return;
        };
        self.reset_controls_focus(to, false);
        info.focused.set(Some(to));
        document.touch();
        self.note_focus();
        crate::control::note_value(self, to);
        if crate::caret::host_of(to) == Some(to)
            && !self
                .selected(document)
                .is_some_and(|(_, focus)| crate::node::contains_with_shadows(to, focus.0))
        {
            let start = first_position(to);
            self.select(document, (start, 0), (start, 0));
        }
        tell_focus(self, to, "focus", from);
        if info.focused.get() == Some(to) {
            tell_focus(self, to, "focusin", from);
        }
    }

    /// Asks for the focus for an element.
    pub fn focus(&self, node: NodeRef) {
        let Some(target) = focus_target(node) else {
            return;
        };
        let frame_around = |node: NodeRef| {
            let scope = self.scope_of(self.global_for(node.owner())?)?;
            scope.window().frame.get()
        };
        let around = std::iter::successors(frame_around(node), |frame| frame_around(*frame));
        let around = self.hold(around.collect());
        for frame in around.iter().rev() {
            self.move_focus(frame.owner(), Some(*frame));
        }
        self.move_focus(node.owner(), Some(target));
    }
}

/// Returns where the caret goes in an element that gets the focus: at the
/// start of the first text in it, going into the elements that begin it.
fn first_position(host: NodeRef) -> NodeRef {
    let mut at = host;
    loop {
        let is_space = |node: &NodeRef| {
            node.as_text()
                .is_some_and(|text| text.to_string().trim().is_empty())
        };
        let child = at.children().find(|child| !is_space(child));
        match child {
            Some(child) if child.as_text().is_some() => return child,
            Some(child) if child.first().is_some() => at = child,
            _ => return at,
        }
    }
}

/// Collects the text of a node as it is shown. `around` is the style of what it
/// is in.
fn collect_text(
    web: &Web,
    node: NodeRef,
    around: &Style,
    out: &mut Vec<Piece>,
    within: Option<(Point, Point)>,
) {
    if within.is_some_and(|within| is_outside(node, within)) {
        return;
    }
    if let Some(text) = node.as_text() {
        if around.word(Property::VISIBILITY) != Word::VISIBLE {
            return;
        }
        let text = match within {
            Some(within) => part_within(node, &text, within),
            None => text.to_string(),
        };
        let language = match around.get(Property::TEXT_TRANSFORM).is(Word::NONE) {
            true => String::new(),
            false => language_of(node),
        };
        let text = layout::inline::transformed(around, &language, text);
        out.push(match around.word(Property::WHITE_SPACE_COLLAPSE) {
            Word::COLLAPSE => Piece::Loose(text),
            Word::PRESERVE_BREAKS => Piece::Lines(text),
            _ => Piece::Text(text),
        });
        return;
    }
    const REPLACED: [Atom; 7] = [
        name::iframe,
        name::video,
        name::audio,
        name::canvas,
        name::textarea,
        name::object,
        name::noscript,
    ];
    let Some(element) = node.as_element() else {
        return;
    };
    if element.namespace == Namespace::Html && REPLACED.contains(&element.local) {
        return;
    }
    let style = web.style_of(node);
    let display = style.word(Property::DISPLAY);
    if display == Word::NONE {
        return;
    }
    if node.is_html(name::br) {
        out.push(Piece::Text("\n".to_owned()));
        return;
    }
    let is_block = matches!(
        display,
        Word::BLOCK
            | Word::FLOW_ROOT
            | Word::FLEX
            | Word::GRID
            | Word::LIST_ITEM
            | Word::TABLE
            | Word::TABLE_CAPTION
    );
    let breaks = match node.is_html(name::p) {
        true => 2,
        false => u8::from(is_block),
    };
    if breaks > 0 {
        out.push(Piece::Break(breaks));
    }
    for child in node.children() {
        collect_text(web, child, &style, out, within);
    }
    let next = std::iter::successors(node.next(), |node| node.next());
    let mut next = next.filter(|node| node.as_element().is_some());
    match display {
        Word::TABLE_CELL => {
            let is_cell = |node| web.style_of(node).word(Property::DISPLAY) == Word::TABLE_CELL;
            if next.any(is_cell) {
                out.push(Piece::Text("\t".to_owned()));
            }
        }
        Word::TABLE_ROW | Word::TABLE_ROW_GROUP | Word::TABLE_HEADER_GROUP => {
            out.push(Piece::Break(1));
        }
        _ => {}
    }
    if breaks > 0 {
        out.push(Piece::Break(breaks));
    }
}

/// Returns the language of a node, from the attributes around it.
fn language_of(node: NodeRef) -> String {
    let mut around = node.ancestors();
    let found = around.find_map(|node| attribute(node, name::lang));
    found.map(|text| text.to_string()).unwrap_or_default()
}

/// A part of the text of an element as it is shown.
enum Piece {
    /// Text as it is.
    Text(String),
    /// Text whose spaces are joined.
    Loose(String),
    /// Text whose spaces are joined, but not its line breaks.
    Lines(String),
    /// That many line breaks at least.
    Break(u8),
}

/// Returns the text of an element as it is shown.
pub fn inner_text(web: &Web, node: NodeRef) -> String {
    if !web.is_rendered(node) {
        return node.text_content();
    }
    let mut pieces = Vec::new();
    let style = web.style_of(node);
    for child in node.children() {
        collect_text(web, child, &style, &mut pieces, None);
    }
    join_pieces(pieces)
}

/// Returns the text between two places as it is shown.
pub fn text_between(web: &Web, start: Point, end: Point) -> String {
    let mut around = std::iter::once(start.0).chain(start.0.ancestors());
    let Some(top) = around.find(|node| node.contains(end.0) && node.as_element().is_some()) else {
        return String::new();
    };
    let mut pieces = Vec::new();
    let style = web.style_of(top);
    collect_text(web, top, &style, &mut pieces, Some((start, end)));
    join_pieces(pieces)
}

/// Reports whether nothing of a node is between two places.
fn is_outside(node: NodeRef, (start, end): (Point, Point)) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    let index = crate::node::index_of(node);
    compare((parent, index + 1), start) != Ordering::Greater
        || compare((parent, index), end) != Ordering::Less
}

/// Returns the part of a text that is between two places.
fn part_within(node: NodeRef, text: &str, (start, end): (Point, Point)) -> String {
    let from = if start.0 == node {
        byte_at(text, start.1)
    } else {
        0
    };
    let to = if end.0 == node {
        byte_at(text, end.1)
    } else {
        text.len()
    };
    text.get(from..to).unwrap_or_default().to_owned()
}

/// Joins pieces of text with the breaks between them.
fn join_pieces(pieces: Vec<Piece>) -> String {
    let mut out = String::new();
    let (mut breaks, mut space) = (0, false);
    for piece in pieces {
        match piece {
            Piece::Break(count) => {
                breaks = breaks.max(count);
                space = false;
            }
            Piece::Text(text) => {
                if text.is_empty() {
                    continue;
                }
                flush(&mut out, &mut breaks, space && !text.starts_with('\n'));
                space = false;
                out.push_str(&text);
            }
            Piece::Lines(text) => {
                for (at, line) in text.split('\n').enumerate() {
                    if at > 0 {
                        flush(&mut out, &mut breaks, false);
                        out.push('\n');
                        space = false;
                    }
                    for word in line.split_ascii_whitespace() {
                        flush(&mut out, &mut breaks, space);
                        out.push_str(word);
                        space = true;
                    }
                    space = line.ends_with([' ', '\t']);
                }
            }
            Piece::Loose(text) => {
                for c in text.chars() {
                    if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                        space = true;
                        continue;
                    }
                    flush(&mut out, &mut breaks, space);
                    space = false;
                    out.push(c);
                }
            }
        }
    }
    out
}

/// Writes line breaks or a space that come before more text.
fn flush(out: &mut String, breaks: &mut u8, space: bool) {
    let is_start = out.is_empty();
    if *breaks > 0 {
        if !is_start {
            (0..*breaks).for_each(|_| out.push('\n'));
        }
        *breaks = 0;
    } else if space && !is_start && !out.ends_with(['\n', '\t', ' ']) {
        out.push(' ');
    }
}

/// Returns nodes for a text with line breaks.
fn rendered(web: &Web, document: NodeRef, text: &str) -> NodeRef {
    let fragment = Node::fragment(&web.heap, document);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    for (at, line) in text.split('\n').enumerate() {
        if at > 0 {
            fragment.append(Node::html(&web.heap, document, name::br));
        }
        if !line.is_empty() {
            fragment.append(Node::text(&web.heap, document, line));
        }
    }
    fragment
}

/// Replaces an element by text.
fn set_outer_text(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let Some(parent) = node.parent() else {
        let message = "The element has no parent node.";
        return Err(web.fail_dom("NoModificationAllowedError", message));
    };
    let (previous, next) = (node.previous(), node.next());
    let text = web.string(args[0]);
    let made = rendered(web, node.owner(), &text);
    if made.first().is_none() {
        made.append(Node::text(&web.heap, node.owner(), ""));
    }
    web.replace(parent, made, node)?;
    let join = |left: NodeRef| {
        let Some(right) = left.next() else { return };
        if left.as_text().is_none() || right.as_text().is_none() {
            return;
        }
        let more = right
            .as_text()
            .map(|text| text.to_string())
            .unwrap_or_default();
        let length = crate::node::length_of(left);
        web.replace_data(left, length, 0, &more);
        web.remove(right);
    };
    if let Some(last) = next.and_then(|next| next.previous()) {
        join(last);
    }
    if let Some(previous) = previous {
        join(previous);
    }
    Ok(Value::UNDEFINED)
}

/// Shows whether an attribute is one of several words, or a fallback.
fn set_word(web: &Web, this: Obj, local: &str, value: bool) -> Result {
    let text = if value { "true" } else { "false" };
    web.set_attribute(web.node(this), Atom::new(local), text);
    Ok(Value::UNDEFINED)
}

/// Returns the address of a link.
fn link_url(web: &Web, node: NodeRef) -> Option<Url> {
    let href = attribute(node, name::href)?;
    web.resolve_url(node.owner(), &href)
}

/// Returns a part of the address of a link.
fn link_part(web: &Web, this: Obj, part: Part) -> Result {
    let url = link_url(web, web.node(this));
    let fallback = if part == Part::Protocol { ":" } else { "" };
    Ok(match url {
        Some(url) => web.text(&crate::address::part_of(&url, part)),
        None => web.text(fallback),
    })
}

/// Changes a part of the address of a link.
fn set_link_part(web: &Web, this: Obj, part: Part, value: Value) -> Result {
    let node = web.node(this);
    if let Some(mut url) = link_url(web, node) {
        url.set(part, &web.string(value));
        web.set_attribute(node, name::href, &url.to_string());
    }
    Ok(Value::UNDEFINED)
}

/// Shows a dialog.
///
/// # Errors
///
/// Fails when the dialog is open another way or has no document.
pub fn show_dialog(web: &Web, node: NodeRef, is_modal: bool) -> Result {
    let is_open = attribute(node, name::open).is_some();
    let info = web.info(node);
    if is_open && info.is_modal.get() == is_modal {
        return Ok(Value::UNDEFINED);
    }
    if is_open || (is_modal && !is_connected(node)) {
        let message = if is_open {
            "The dialog is already open."
        } else {
            "The element is not in a Document."
        };
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if info.is_popover_open.get() {
        let message = "The dialog is already open as a popover.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if !tell_toggle(web, node, "beforetoggle", false, true, None) {
        return Ok(Value::UNDEFINED);
    }
    if attribute(node, name::open).is_some() {
        return Ok(Value::UNDEFINED);
    }
    queue_toggle(web, node, false, true, None);
    web.set_attribute(node, name::open, "");
    info.is_modal.set(is_modal);
    let before = crate::document::info(node.owner()).and_then(|info| info.focused.get());
    info.focus_before.set(before);
    let mut inside = node.descendants();
    let wanted = node
        .descendants()
        .find(|node| attribute(*node, name::autofocus).is_some() && is_focusable(*node));
    let target = wanted.or_else(|| inside.find(|node| is_focusable(*node)));
    web.move_focus(node.owner(), target.or(is_focusable(node).then_some(node)));
    Ok(Value::UNDEFINED)
}

/// Closes a dialog.
pub fn close_dialog(web: &Web, node: NodeRef, value: Option<String>) {
    if attribute(node, name::open).is_none() {
        return;
    }
    tell_toggle(web, node, "beforetoggle", true, false, None);
    if attribute(node, name::open).is_none() {
        return;
    }
    queue_toggle(web, node, true, false, None);
    web.drop_attribute(node, Namespace::None, name::open);
    let info = web.info(node);
    info.is_modal.set(false);
    if let Some(value) = value {
        *info.value.borrow_mut() = Some(value);
    }
    if let Some(before) = info.focus_before.take() {
        web.focus(before);
    }
    web.queue_task(vec![node.erase()], |web, held| {
        let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
        event::fire_at(web, node, "close", 0);
    });
}

/// Closes an open dialog unless a listener to its `cancel` event objects.
pub fn request_close(web: &Web, node: NodeRef, value: Option<String>) {
    if attribute(node, name::open).is_some()
        && event::fire_at(web, node, "cancel", flag::CANCELABLE)
    {
        close_dialog(web, node, value);
    }
}

/// Tells an element that it is about to open or close, or did. Returns whether
/// that is fine.
fn tell_toggle(
    web: &Web,
    node: NodeRef,
    kind: &str,
    was_open: bool,
    is_open: bool,
    source: Option<NodeRef>,
) -> bool {
    let realm = web.realm_for(node);
    web.in_realm(realm, || {
        let name = |is_open: bool| web.text(if is_open { "open" } else { "closed" });
        let fields = [
            ("oldState", name(was_open)),
            ("newState", name(is_open)),
            ("source", web.wrap_or_null(source)),
        ];
        let flags = if kind == "beforetoggle" && is_open {
            flag::CANCELABLE
        } else {
            0
        };
        let interface = Interface::named("ToggleEvent");
        let made = event::new_event(web, interface, kind, flags, &fields);
        event::dispatch_to(web, Target::Node(node), made, None)
    })
}

/// Tells an element later that it opened or closed.
pub fn queue_toggle(
    web: &Web,
    node: NodeRef,
    was_open: bool,
    is_open: bool,
    source: Option<NodeRef>,
) {
    let info = web.info(node);
    let count = info.toggles.get() + 1;
    info.toggles.set(count);
    if count == 1 {
        info.was_open.set(was_open);
    }
    let mut held = vec![node.erase()];
    held.extend(source.map(|source| source.erase()));
    web.queue_task(held, move |web, held| {
        let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
        let source = held
            .get(1)
            .map(|cell| -> NodeRef { unsafe { gc::Gc::from_ptr(cell.as_ptr().cast()) } });
        let info = web.info(node);
        if info.toggles.get() == count {
            info.toggles.set(0);
            tell_toggle(web, node, "toggle", info.was_open.get(), is_open, source);
        }
    });
}

/// Returns how a popover behaves, if an element is one.
pub fn popover_kind(node: NodeRef) -> Option<&'static str> {
    let value = attribute(node, name::popover)?.to_ascii_lowercase();
    Some(match value.as_str() {
        "" | "auto" => "auto",
        "hint" => "hint",
        _ => "manual",
    })
}

/// Fails unless an element is a popover in a state in which it can be changed.
fn check_popover(web: &Web, node: NodeRef) -> Result<()> {
    if popover_kind(node).is_none() {
        let message =
            "Not supported on elements that do not have a valid value for the 'popover' attribute.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    if !is_connected(node) {
        let message = "Invalid on popover elements which are not connected.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    Ok(())
}

/// Shows a popover.
///
/// # Errors
///
/// Fails when the element is none or cannot be shown.
pub fn show_popover(web: &Web, node: NodeRef, source: Option<NodeRef>) -> Result<()> {
    check_popover(web, node)?;
    let info = web.info(node);
    if info.is_popover_open.get() {
        return Ok(());
    }
    if node.is_html(name::dialog) && attribute(node, name::open).is_some() {
        let message = "The dialog is already open.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if !tell_toggle(web, node, "beforetoggle", false, true, source) {
        return Ok(());
    }
    check_popover(web, node)?;
    if info.is_popover_open.get() {
        return Ok(());
    }
    if popover_kind(node) == Some("auto") {
        let open: Vec<NodeRef> = root(node)
            .descendants()
            .filter(|other| {
                *other != node
                    && popover_kind(*other).is_some_and(|kind| kind != "manual")
                    && crate::info::info(*other).is_some_and(|info| info.is_popover_open.get())
                    && !other.contains(node)
                    && source.is_none_or(|source| !other.contains(source))
            })
            .collect();
        for other in open {
            hide_popover(web, other, true)?;
        }
    }
    info.is_popover_open.set(true);
    node.touch();
    queue_toggle(web, node, false, true, source);
    let mut inside = std::iter::once(node).chain(node.descendants());
    let target =
        inside.find(|node| attribute(*node, name::autofocus).is_some() && is_focusable(*node));
    if let Some(target) = target {
        let before = crate::document::info(node.owner()).and_then(|info| info.focused.get());
        info.focus_before.set(before);
        web.focus(target);
    }
    Ok(())
}

/// Hides a popover.
///
/// # Errors
///
/// Fails when the element is none.
pub fn hide_popover(web: &Web, node: NodeRef, tells: bool) -> Result<()> {
    if tells {
        check_popover(web, node)?;
    }
    let info = web.info(node);
    if !info.is_popover_open.get() {
        return Ok(());
    }
    let inside: Vec<NodeRef> = node
        .descendants()
        .filter(|node| crate::info::info(*node).is_some_and(|info| info.is_popover_open.get()))
        .collect();
    for inner in inside {
        hide_popover(web, inner, tells)?;
    }
    if tells {
        tell_toggle(web, node, "beforetoggle", true, false, None);
        if !info.is_popover_open.get() {
            return Ok(());
        }
        queue_toggle(web, node, true, false, None);
    }
    info.is_popover_open.set(false);
    node.touch();
    if let Some(before) = info.focus_before.take()
        && tells
    {
        web.focus(before);
    }
    Ok(())
}

/// Shows or hides a popover.
fn toggle_popover(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let force = args[0]
        .as_bool()
        .or_else(|| web.field(args[0], "force").as_bool());
    let source = web.as_node(web.field(args[0], "source"));
    let is_open = web.info(node).is_popover_open.get();
    if is_open && force != Some(true) {
        hide_popover(web, node, true)?;
    } else if !is_open && force != Some(false) {
        show_popover(web, node, source)?;
    } else {
        check_popover(web, node)?;
    }
    Ok(web.info(node).is_popover_open.get().into())
}

/// Makes the object `new Image()` returns.
fn new_image(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let image = Node::html(&web.heap, web.document(), name::img);
    let object = web.wrap_with(image, Interface::named("HTMLImageElement"), proto);
    for (value, local) in args.iter().zip([name::width, name::height]) {
        if let Some(number) = value.as_number() {
            web.set_attribute(image, local, &format!("{number}"));
        }
    }
    Ok(object.into())
}

/// Makes the object `new Audio()` returns.
fn new_audio(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let audio = Node::html(&web.heap, web.document(), name::audio);
    let object = web.wrap_with(audio, Interface::named("HTMLAudioElement"), proto);
    web.set_attribute(audio, name::preload, "auto");
    if !args[0].is_undefined() {
        web.set_attribute(audio, name::src, &web.string(args[0]));
    }
    Ok(object.into())
}

/// Returns the text directly inside of an element.
fn get_own_text(web: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(web.text(&crate::form::own_text(web.node(this))))
}

/// Replaces the content of an element by text.
pub fn set_all_text(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    if node.is_html(name::script) {
        return set_script_text(web, node, args[0], "text");
    }
    crate::node::set_text(web, node, &web.string(args[0]));
    Ok(Value::UNDEFINED)
}

/// Replaces the text of a script element through the property with a name,
/// which makes the text one that may run.
///
/// # Errors
///
/// Fails when a trusted value is required and there is none.
pub fn set_script_text(web: &Web, node: NodeRef, value: Value, property: &str) -> Result {
    let value = if value.is_nullish() {
        web.text("")
    } else {
        value
    };
    let sink = format!("HTMLScriptElement {property}");
    let text = web.compliant_for(node, value, crate::trusted::Trust::Script, &sink)?;
    *web.info(node).script_text.borrow_mut() = Some(text.clone());
    crate::node::set_text(web, node, &text);
    Ok(Value::UNDEFINED)
}

/// Checks the size of something numbered such as the steps of a meter.
fn read_number(node: NodeRef, local: Atom) -> Option<f64> {
    crate::reflect::parse_double(&attribute(node, local)?)
}

/// Returns the numbers of a meter: least, most, low, high, best, value.
pub fn meter(node: NodeRef) -> [f64; 6] {
    let read = |local| read_number(node, local);
    let min = read(name::min).unwrap_or(0.0);
    let max = read(name::max).unwrap_or(1.0).max(min);
    let low = read(name::low).unwrap_or(min).clamp(min, max);
    let high = read(name::high).unwrap_or(max).clamp(low, max);
    let optimum = read(name::optimum)
        .unwrap_or(f64::midpoint(min, max))
        .clamp(min, max);
    let value = read(name::value).unwrap_or(0.0).clamp(min, max);
    [min, max, low, high, optimum, value]
}

/// Returns the value and length of a progress bar.
pub fn progress(node: NodeRef) -> (Option<f64>, f64) {
    let max = read_number(node, name::max)
        .filter(|max| *max > 0.0)
        .unwrap_or(1.0);
    let value = attribute(node, name::value).map(|text| {
        crate::reflect::parse_double(&text)
            .unwrap_or(0.0)
            .clamp(0.0, max)
    });
    (value, max)
}

/// Stores a number in an attribute.
fn set_number(web: &Web, this: Obj, local: Atom, value: Value) -> Result {
    let text = web.to_str(value)?.to_string();
    web.set_attribute(web.node(this), local, &text);
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLElement SVGElement MathMLElement",
        &[
            call("dataset", |web, this, _| {
                web.kept(this, "dataset", || {
                    let made = DatasetData(web.node(this));
                    Ok(web.new_exotic(Interface::named("DOMStringMap"), &DATASET, made))
                })
            }),
            both(
                "nonce",
                |web, this, _| {
                    let node = web.node(this);
                    let kept = crate::info::info(node).and_then(|info| info.nonce.borrow().clone());
                    let nonce = kept.or_else(|| attribute(node, name::nonce));
                    Ok(web.text(&nonce.unwrap_or_default()))
                },
                |web, this, args| {
                    *web.info(web.node(this)).nonce.borrow_mut() = Some(web.string(args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "tabIndex",
                |web, this, _| Ok(Value::int(tab_index(web.node(this)))),
                |web, this, args| set_number(web, this, name::tabindex, args[0]),
            ),
            call("focus", |web, this, _| {
                web.focus(web.node(this));
                Ok(Value::UNDEFINED)
            }),
            call("blur", |web, this, _| {
                let node = web.node(this);
                let has = crate::document::info(node.owner())
                    .is_some_and(|info| info.focused.get() == Some(node));
                if has {
                    web.move_focus(node.owner(), None);
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "DOMStringMap HTMLUnknownElement XMLDocument NodeFilter",
        &[],
    ),
    (
        "HTMLElement",
        &[
            both(
                "translate",
                |web, this, _| {
                    let own = inherited(web.node(this), "translate", &["", "yes"], &["no"]);
                    Ok(own.unwrap_or(true).into())
                },
                |web, this, args| {
                    let text = if args[0] == Value::TRUE { "yes" } else { "no" };
                    web.set_attribute(web.node(this), name::translate, text);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "hidden",
                |web, this, _| {
                    let value = attribute(web.node(this), name::hidden);
                    Ok(match value {
                        Some(value) if value.eq_ignore_ascii_case("until-found") => {
                            web.text("until-found")
                        }
                        value => value.is_some().into(),
                    })
                },
                |web, this, args| {
                    let node = web.node(this);
                    let text = web.string(args[0]);
                    if text.eq_ignore_ascii_case("until-found") {
                        web.set_attribute(node, name::hidden, "until-found");
                    } else if args[0] == Value::FALSE
                        || args[0].is_nullish()
                        || args[0]
                            .as_number()
                            .is_some_and(|number| number == 0.0 || number.is_nan())
                        || (args[0].is_string() && text.is_empty())
                    {
                        web.drop_attribute(node, Namespace::None, name::hidden);
                    } else {
                        web.set_attribute(node, name::hidden, "");
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("accessKeyLabel", |web, _, _| Ok(web.text(""))),
            both(
                "draggable",
                |web, this, _| {
                    let node = web.node(this);
                    let value =
                        attribute(node, name::draggable).map(|value| value.to_ascii_lowercase());
                    let natural = node.is_html(name::img)
                        || (node.is_html(name::a) && attribute(node, name::href).is_some());
                    Ok(match value.as_deref() {
                        Some("true") => Value::TRUE,
                        Some("false") => Value::FALSE,
                        _ => natural.into(),
                    })
                },
                |web, this, args| set_word(web, this, "draggable", args[0] == Value::TRUE),
            ),
            both(
                "spellcheck",
                |web, this, _| {
                    let own = inherited(web.node(this), "spellcheck", &["", "true"], &["false"]);
                    Ok(own.unwrap_or(true).into())
                },
                |web, this, args| set_word(web, this, "spellcheck", args[0] == Value::TRUE),
            ),
            call("writingSuggestions", |web, this, _| {
                let own = inherited(
                    web.node(this),
                    "writingsuggestions",
                    &["", "true"],
                    &["false"],
                );
                Ok(web.text(if own.unwrap_or(true) { "true" } else { "false" }))
            }),
            both(
                "autocorrect",
                |web, this, _| {
                    let own = attribute(web.node(this), Atom::new("autocorrect"));
                    Ok((!own.is_some_and(|value| value.eq_ignore_ascii_case("off"))).into())
                },
                |web, this, args| {
                    let text = if args[0] == Value::TRUE { "on" } else { "off" };
                    web.set_attribute(web.node(this), Atom::new("autocorrect"), text);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "innerText",
                |web, this, _| Ok(web.text(&inner_text(web, web.node(this)))),
                |web, this, args| {
                    let node = web.node(this);
                    let made = rendered(web, node.owner(), &web.string(args[0]));
                    web.replace_all(node, Some(made));
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "outerText",
                |web, this, _| Ok(web.text(&inner_text(web, web.node(this)))),
                set_outer_text,
            ),
            both(
                "contentEditable",
                |web, this, _| {
                    let value = attribute(web.node(this), name::contenteditable)
                        .map(|value| value.to_ascii_lowercase());
                    Ok(web.text(match value.as_deref() {
                        Some("" | "true") => "true",
                        Some("false") => "false",
                        Some("plaintext-only") => "plaintext-only",
                        _ => "inherit",
                    }))
                },
                |web, this, args| {
                    let node = web.node(this);
                    let value = web.string(args[0]).to_ascii_lowercase();
                    match value.as_str() {
                        "inherit" => {
                            web.drop_attribute(node, Namespace::None, name::contenteditable);
                        }
                        "true" | "false" | "plaintext-only" => {
                            web.set_attribute(node, name::contenteditable, &value);
                        }
                        _ => {
                            let message = format!(
                                "The value provided ('{value}') is not one of 'true', 'false', 'plaintext-only', or 'inherit'."
                            );
                            return Err(web.fail_dom("SyntaxError", &message));
                        }
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("isContentEditable", |web, this, _| {
                Ok(is_editable(web.node(this)).into())
            }),
            both(
                "popover",
                |web, this, _| Ok(web.optional(popover_kind(web.node(this)))),
                |web, this, args| {
                    let node = web.node(this);
                    if args[0].is_nullish() {
                        web.drop_attribute(node, Namespace::None, name::popover);
                    } else {
                        web.set_attribute(node, name::popover, &web.string(args[0]));
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("showPopover", |web, this, args| {
                let source = web.as_node(web.field(args[0], "source"));
                show_popover(web, web.node(this), source)?;
                Ok(Value::UNDEFINED)
            }),
            call("hidePopover", |web, this, _| {
                hide_popover(web, web.node(this), true)?;
                Ok(Value::UNDEFINED)
            }),
            call("togglePopover", toggle_popover),
        ],
    ),
    (
        "HTMLAnchorElement HTMLAreaElement",
        &[
            both(
                "href",
                |web, this, _| {
                    let node = web.node(this);
                    let text = match link_url(web, node) {
                        Some(url) => url.to_string(),
                        None => attribute(node, name::href).unwrap_or_default(),
                    };
                    Ok(web.text(&text))
                },
                |web, this, args| {
                    web.set_attribute(web.node(this), name::href, &web.string(args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("toString", |web, this, _| {
                let node = web.node(this);
                let text = match link_url(web, node) {
                    Some(url) => url.to_string(),
                    None => attribute(node, name::href).unwrap_or_default(),
                };
                Ok(web.text(&text))
            }),
            call("origin", |web, this, _| {
                let url = link_url(web, web.node(this));
                Ok(web.text(&url.map(|url| url.origin()).unwrap_or_default()))
            }),
            both(
                "protocol",
                |web, this, _| link_part(web, this, Part::Protocol),
                |web, this, args| set_link_part(web, this, Part::Protocol, args[0]),
            ),
            both(
                "username",
                |web, this, _| link_part(web, this, Part::Username),
                |web, this, args| set_link_part(web, this, Part::Username, args[0]),
            ),
            both(
                "password",
                |web, this, _| link_part(web, this, Part::Password),
                |web, this, args| set_link_part(web, this, Part::Password, args[0]),
            ),
            both(
                "host",
                |web, this, _| link_part(web, this, Part::Host),
                |web, this, args| set_link_part(web, this, Part::Host, args[0]),
            ),
            both(
                "hostname",
                |web, this, _| link_part(web, this, Part::Hostname),
                |web, this, args| set_link_part(web, this, Part::Hostname, args[0]),
            ),
            both(
                "port",
                |web, this, _| link_part(web, this, Part::Port),
                |web, this, args| set_link_part(web, this, Part::Port, args[0]),
            ),
            both(
                "pathname",
                |web, this, _| link_part(web, this, Part::Pathname),
                |web, this, args| set_link_part(web, this, Part::Pathname, args[0]),
            ),
            both(
                "search",
                |web, this, _| link_part(web, this, Part::Search),
                |web, this, args| set_link_part(web, this, Part::Search, args[0]),
            ),
            both(
                "hash",
                |web, this, _| link_part(web, this, Part::Hash),
                |web, this, args| set_link_part(web, this, Part::Hash, args[0]),
            ),
        ],
    ),
    (
        "HTMLAnchorElement",
        &[both(
            "text",
            |web, this, _| Ok(web.text(&web.node(this).text_content())),
            set_all_text,
        )],
    ),
    (
        "HTMLBaseElement",
        &[both(
            "href",
            |web, this, _| {
                let node = web.node(this);
                let href = attribute(node, name::href).unwrap_or_default();
                let info = crate::document::info(node.owner());
                let base = info.map(|info| info.url.borrow().clone());
                let url = Url::parse(&href, base.as_ref());
                Ok(web.text(&url.map_or(href, |url| url.to_string())))
            },
            |web, this, args| {
                web.set_attribute(web.node(this), name::href, &web.string(args[0]));
                Ok(Value::UNDEFINED)
            },
        )],
    ),
    (
        "HTMLTitleElement HTMLScriptElement",
        &[both("text", get_own_text, set_all_text)],
    ),
    (
        "HTMLScriptElement",
        &[
            both(
                "async",
                |web, this, _| {
                    let node = web.node(this);
                    let is_ordered = web.info(node).is_ordered.get();
                    let is_forced = !web.info(node).is_parsed.get() && !is_ordered;
                    let has = attribute(node, name::async_).is_some();
                    Ok((has || is_forced && crate::script::is_loose(web, node)).into())
                },
                |web, this, args| {
                    let node = web.node(this);
                    web.info(node).is_ordered.set(true);
                    if args[0] == Value::TRUE {
                        web.set_attribute(node, name::async_, "");
                    } else {
                        web.drop_attribute(node, Namespace::None, name::async_);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("supports", |web, _, args| {
                let kind = web.string(args[0]);
                Ok(["classic", "module", "importmap"]
                    .contains(&kind.as_str())
                    .into())
            }),
        ],
    ),
    (
        "HTMLDialogElement",
        &[
            both(
                "returnValue",
                |web, this, _| {
                    let value = web.info(web.node(this)).value.borrow().clone();
                    Ok(web.text(&value.unwrap_or_default()))
                },
                |web, this, args| {
                    *web.info(web.node(this)).value.borrow_mut() = Some(web.string(args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("show", |web, this, _| {
                show_dialog(web, web.node(this), false)
            }),
            call("showModal", |web, this, _| {
                show_dialog(web, web.node(this), true)
            }),
            call("close", |web, this, args| {
                let value = args[0].as_string().map(|text| text.to_string());
                close_dialog(web, web.node(this), value);
                Ok(Value::UNDEFINED)
            }),
            call("requestClose", |web, this, args| {
                let value = args[0].as_string().map(|text| text.to_string());
                request_close(web, web.node(this), value);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    ("HTMLImageElement", &[call("Image", new_image)]),
    ("HTMLAudioElement", &[call("Audio", new_audio)]),
    (
        "HTMLMeterElement",
        &[
            both(
                "min",
                |web, this, _| Ok(Value::number(meter(web.node(this))[0])),
                |web, this, args| set_number(web, this, name::min, args[0]),
            ),
            both(
                "max",
                |web, this, _| Ok(Value::number(meter(web.node(this))[1])),
                |web, this, args| set_number(web, this, name::max, args[0]),
            ),
            both(
                "low",
                |web, this, _| Ok(Value::number(meter(web.node(this))[2])),
                |web, this, args| set_number(web, this, name::low, args[0]),
            ),
            both(
                "high",
                |web, this, _| Ok(Value::number(meter(web.node(this))[3])),
                |web, this, args| set_number(web, this, name::high, args[0]),
            ),
            both(
                "optimum",
                |web, this, _| Ok(Value::number(meter(web.node(this))[4])),
                |web, this, args| set_number(web, this, name::optimum, args[0]),
            ),
            both(
                "value",
                |web, this, _| Ok(Value::number(meter(web.node(this))[5])),
                |web, this, args| set_number(web, this, name::value, args[0]),
            ),
        ],
    ),
    (
        "HTMLProgressElement",
        &[
            both(
                "value",
                |web, this, _| Ok(Value::number(progress(web.node(this)).0.unwrap_or(0.0))),
                |web, this, args| set_number(web, this, name::value, args[0]),
            ),
            call("position", |web, this, _| {
                let (value, max) = progress(web.node(this));
                Ok(Value::number(value.map_or(-1.0, |value| value / max)))
            }),
        ],
    ),
    (
        "ProcessingInstruction",
        &[
            call("hasAttributes", |web, this, _| {
                Ok((!instruction_attributes(web.node(this)).is_empty()).into())
            }),
            call("getAttributeNames", |web, this, _| {
                let list = web.new_array(&[]);
                for (name, _) in instruction_attributes(web.node(this)) {
                    web.push(list, web.text(&name));
                }
                Ok(list.into())
            }),
            call("getAttribute", |web, this, args| {
                let wanted = web.string(args[0]);
                let attributes = instruction_attributes(web.node(this));
                let found = attributes.iter().find(|(name, _)| *name == wanted);
                Ok(web.optional(found.map(|(_, value)| value.as_str())))
            }),
            call("hasAttribute", |web, this, args| {
                let wanted = web.string(args[0]);
                let mut attributes = instruction_attributes(web.node(this)).into_iter();
                Ok(attributes.any(|(name, _)| name == wanted).into())
            }),
            call("setAttribute", |web, this, args| {
                let (name, value) = (web.string(args[0]), web.string(args[1]));
                change_instruction(web, web.node(this), &name, Some(value))?;
                Ok(Value::UNDEFINED)
            }),
            call("removeAttribute", |web, this, args| {
                change_instruction(web, web.node(this), &web.string(args[0]), None)?;
                Ok(Value::UNDEFINED)
            }),
            call("toggleAttribute", |web, this, args| {
                let node = web.node(this);
                let wanted = web.string(args[0]);
                let mut attributes = instruction_attributes(node).into_iter();
                let has = attributes.any(|(name, _)| name == wanted);
                let wants = args[1].as_bool().unwrap_or(!has);
                if wants != has {
                    change_instruction(web, node, &wanted, wants.then(String::new))?;
                }
                Ok(wants.into())
            }),
        ],
    ),
];

/// Reads the data of a processing instruction as attributes, or nothing if it
/// is something else.
fn instruction_attributes(node: NodeRef) -> Vec<(String, String)> {
    let data = crate::node::value_of(node).unwrap_or_default();
    let mut rest = data.trim_start_matches(['\t', '\n', '\r', ' ']);
    let mut found: Vec<(String, String)> = Vec::new();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once('=') else {
            return Vec::new();
        };
        let name = name.trim_end();
        let after = after.trim_start();
        let Some(quote) = after.chars().next().filter(|c| "\"'".contains(*c)) else {
            return Vec::new();
        };
        let Some((value, more)) = after[1..].split_once(quote) else {
            return Vec::new();
        };
        if !crate::xml::is_name(name) || found.iter().any(|(known, _)| known == name) {
            return Vec::new();
        }
        let value = value
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&");
        found.push((name.to_owned(), value));
        rest = more.trim_start_matches(['\t', '\n', '\r', ' ']);
    }
    found
}

/// Changes or removes an attribute in the data of a processing instruction.
fn change_instruction(web: &Web, node: NodeRef, name: &str, value: Option<String>) -> Result<()> {
    if value.is_some() && !crate::xml::is_name(name) {
        let message = format!("'{name}' is not a valid attribute name.");
        return Err(web.fail_dom("InvalidCharacterError", &message));
    }
    let mut attributes = instruction_attributes(node);
    match (
        attributes.iter_mut().find(|(known, _)| known == name),
        value,
    ) {
        (Some(known), Some(value)) => known.1 = value,
        (None, Some(value)) => attributes.push((name.to_owned(), value)),
        (Some(_), None) => attributes.retain(|(known, _)| known != name),
        (None, None) => return Ok(()),
    }
    let written: Vec<String> = attributes
        .iter()
        .map(|(name, value)| {
            let value = value
                .replace('&', "&amp;")
                .replace('"', "&quot;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!("{name}=\"{value}\"")
        })
        .collect();
    web.replace_data(node, 0, u32::MAX, &written.join(" "));
    Ok(())
}
