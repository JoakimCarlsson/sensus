//! Changing text the way a user does: in controls and in elements that can be
//! edited.

use crate::caret::{self, Unit, host_of};
use crate::control::{select_range as set_selection, selection};
use crate::document::info;
use crate::event::{self, Target, flag};
use crate::form::{attribute, control_type, value_of};
use crate::idl::Interface;
use crate::node::{index_of, is_text, length_of, unit_count};
use crate::range::{Point, compare, delete_contents, insert_node, range};
use crate::tree::byte_at;
use crate::web::Web;
use dom::{Node, NodeRef, Tree, name};
use js::object::Obj;
use std::cmp::Ordering;

/// The most changes of a control that can be undone.
const MOST_CHANGES: usize = 100;

/// Where a user types.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// A text control.
    Control(NodeRef),
    /// An element that can be edited.
    Content(NodeRef),
}

/// Reports whether a control holds text the user types.
pub fn is_field(node: NodeRef) -> bool {
    node.is_html(name::textarea)
        || node.is_html(name::input)
            && matches!(
                control_type(node).as_str(),
                "text" | "search" | "url" | "tel" | "password" | "email" | "number"
            )
}

/// Reports whether a control can be changed by the user.
fn is_open(node: NodeRef) -> bool {
    !css::is_disabled(node) && attribute(node, name::readonly).is_none()
}

/// Returns what is selected in a control, if it is a text control.
pub fn selected_in_control(node: NodeRef) -> Option<String> {
    if !is_field(node) {
        return None;
    }
    let own = selection(node);
    let value = value_of(node);
    let (start, end) = (byte_at(&value, own.start), byte_at(&value, own.end));
    Some(value[start..end].to_owned())
}

/// Returns the shown text of a control and what is not selected around the
/// selected part.
fn parts_of(node: NodeRef) -> (String, u32, u32) {
    let own = selection(node);
    (value_of(node), own.start, own.end)
}

impl Web {
    /// Returns where the user types in a document.
    pub fn editing_place(&self, document: NodeRef) -> Option<Place> {
        let own = info(document)?;
        if let Some(focused) = own.focused.get() {
            if is_field(focused) {
                return Some(Place::Control(focused));
            }
            if let Some(host) = host_of(focused) {
                return Some(Place::Content(host));
            }
        }
        let (_, focus) = self.selected(document)?;
        host_of(focus.0).map(Place::Content)
    }

    /// Asks a page whether an element that can be edited may be changed. If so,
    /// notes how it is now.
    fn may_change(&self, host: NodeRef, kind: &str, data: Option<&str>) -> bool {
        let may = self.tell_input(host, true, kind, data);
        if may {
            self.note_change(host, kind == "insertText");
        }
        may
    }

    /// Asks a page whether its text may be changed, or tells it that it was.
    pub fn tell_input(
        &self,
        node: NodeRef,
        is_before: bool,
        kind: &str,
        data: Option<&str>,
    ) -> bool {
        self.in_realm(self.realm_for(node), || {
            let fields = [
                ("view", self.realm().this()),
                ("data", self.optional(data)),
                ("inputType", self.text(kind)),
            ];
            let (name, flags) = match is_before {
                true => (
                    "beforeinput",
                    flag::BUBBLES | flag::COMPOSED | flag::CANCELABLE,
                ),
                false => ("input", flag::BUBBLES | flag::COMPOSED),
            };
            let interface = Interface::named("InputEvent");
            let made = event::new_event(self, interface, name, flags, &fields);
            event::dispatch_to(self, Target::Node(node), made, None)
        })
    }

    /// Replaces a part of the value of a control as the user does.
    fn change_control(
        &self,
        node: NodeRef,
        (start, end): (u32, u32),
        text: &str,
        kind: &str,
        data: Option<&str>,
    ) -> bool {
        if !is_open(node) || !self.tell_input(node, true, kind, data) {
            return false;
        }
        let value = value_of(node);
        let (from, to) = (byte_at(&value, start), byte_at(&value, end));
        let mut text = if node.is_html(name::textarea) {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\r', '\n'], "")
        };
        if let Some(most) =
            attribute(node, name::maxlength).and_then(|most| most.trim().parse().ok())
        {
            let kept = unit_count(&value) - unit_count(&value[from..to]);
            let room: u32 = u32::saturating_sub(most, kept);
            text.truncate(byte_at(&text, room));
        }
        if from == to && text.is_empty() {
            return false;
        }
        let made = format!("{}{text}{}", &value[..from], &value[to..]);
        let caret = start + unit_count(&text);
        let own = self.info(node);
        {
            let mut before = own.undo.borrow_mut();
            before.push((value, selection(node)));
            let extra = before.len().saturating_sub(MOST_CHANGES);
            before.drain(..extra);
            own.redo.borrow_mut().clear();
        }
        self.put_value(node, made, (caret, caret));
        self.tell_input(node, false, kind, data);
        true
    }

    /// Gives a control a value the user typed.
    fn put_value(&self, node: NodeRef, value: String, selected: (u32, u32)) {
        let own = self.info(node);
        *own.value.borrow_mut() = Some(value);
        own.is_edited.set(true);
        crate::info::bump();
        node.touch();
        set_selection(self, node, selected.0, selected.1, 0);
    }

    /// Takes back the last change of a control, or does it again.
    fn undo_control(&self, node: NodeRef, again: bool) -> bool {
        let own = self.info(node);
        let (from, to) = match again {
            true => (&own.redo, &own.undo),
            false => (&own.undo, &own.redo),
        };
        let Some((value, selected)) = from.borrow_mut().pop() else {
            return false;
        };
        to.borrow_mut().push((value_of(node), selection(node)));
        let kind = if again { "historyRedo" } else { "historyUndo" };
        if !self.tell_input(node, true, kind, None) {
            return false;
        }
        self.put_value(node, value, (selected.start, selected.end));
        self.tell_input(node, false, kind, None);
        true
    }

    /// Types text where the user is. Returns whether anything changed.
    pub fn type_text(&self, document: NodeRef, text: &str, kind: &str) -> bool {
        match self.editing_place(document) {
            Some(Place::Control(node)) => {
                let (_, start, end) = parts_of(node);
                self.change_control(node, (start, end), text, kind, Some(text))
            }
            Some(Place::Content(host)) => {
                if !self.may_change(host, kind, Some(text)) {
                    return false;
                }
                for (at, line) in text.replace("\r\n", "\n").split('\n').enumerate() {
                    if at > 0 {
                        self.break_line(document, host, true);
                    }
                    self.put_text(document, host, line);
                }
                if kind == "insertText" {
                    self.note_typed(host);
                }
                self.tell_input(host, false, kind, Some(text));
                true
            }
            None => false,
        }
    }

    /// Takes out what is selected in an element that can be edited. Returns
    /// where that was.
    fn cut_selected(&self, document: NodeRef, host: NodeRef) -> Point {
        let Some((anchor, focus)) = self.selected(document) else {
            return (host, length_of(host));
        };
        if anchor == focus {
            return focus;
        }
        let (start, end) = match compare(anchor, focus) {
            Ordering::Greater => (focus, anchor),
            _ => (anchor, focus),
        };
        let first = caret::block_of(self, start.0);
        let last = caret::block_of(self, end.0);
        let made = self.in_realm(self.realm_for(document), || self.new_range(start, end));
        delete_contents(self, range(&made));
        let mut at = range(&made).start.get();
        if is_text(start.0) && crate::node::is_connected(start.0) {
            at = start;
        }
        if first != last && host.contains(last) && last != host && !last.contains(first) {
            self.join_blocks(first, last);
        }
        at
    }

    /// Moves what is in a block into the one before it.
    fn join_blocks(&self, first: NodeRef, last: NodeRef) {
        if let Some(child) = first.last()
            && child.is_html(name::br)
            && last.first().is_some()
        {
            self.remove(child);
        }
        while let Some(child) = last.first() {
            if self.insert(first, child, None).is_err() {
                return;
            }
        }
        self.remove(last);
    }

    /// Puts text at the caret of an element that can be edited.
    fn put_text(&self, document: NodeRef, host: NodeRef, text: &str) {
        let (node, offset) = self.cut_selected(document, host);
        if text.is_empty() {
            return self.select(document, (node, offset), (node, offset));
        }
        let (node, offset) = if is_text(node) {
            (node, offset)
        } else {
            let next = node.children().nth(offset as usize);
            if let Some(next) = next.filter(|next| next.is_html(name::br) && next.next().is_none())
            {
                self.remove(next);
            }
            let before = next.filter(|next| next.parent().is_some());
            let previous = match before {
                Some(before) => before.previous(),
                None => node.last(),
            };
            match previous.filter(|previous| is_text(*previous)) {
                Some(previous) => (previous, length_of(previous)),
                None => {
                    let made = Node::text(&self.heap, document, "");
                    if self.insert(node, made, before).is_err() {
                        return;
                    }
                    (made, 0)
                }
            }
        };
        self.replace_data(node, offset, 0, text);
        self.keep_spaces(node, offset, unit_count(text));
        let at = (node, offset + unit_count(text));
        self.select(document, at, at);
    }

    /// Makes sure that spaces around new text are seen.
    fn keep_spaces(&self, node: NodeRef, start: u32, count: u32) {
        use layout::tree::Page;
        let Some(parent) = node.parent() else { return };
        let Some((scene, _)) = self.view_of(node.owner()) else {
            return;
        };
        let collapse = scene
            .style(parent)
            .word(css::Property::WHITE_SPACE_COLLAPSE);
        if collapse != css::Word::COLLAPSE {
            return;
        }
        let Some(text) = node.as_text().map(|text| text.to_string()) else {
            return;
        };
        let letters: Vec<char> = text.chars().collect();
        let is_plain = text.is_ascii() || letters.iter().all(|c| c.len_utf16() == 1);
        if !is_plain {
            return;
        }
        let is_space = |at: usize| matches!(letters.get(at), Some(' ' | '\u{a0}'));
        let (start, end) = (start as usize, (start + count) as usize);
        for at in start.saturating_sub(1)..(end + 1).min(letters.len()) {
            if !is_space(at) {
                continue;
            }
            let is_edge = at == 0 || at + 1 == letters.len();
            let after_plain = at > 0 && is_space(at - 1) && (at - start.min(at)) % 2 == 1;
            let wanted = if is_edge || after_plain {
                "\u{a0}"
            } else {
                " "
            };
            if letters[at].to_string() != wanted {
                self.replace_data(node, at as u32, 1, wanted);
            }
        }
    }

    /// Begins a new line, or a new paragraph if asked to.
    fn break_line(&self, document: NodeRef, host: NodeRef, is_paragraph: bool) {
        let (node, offset) = self.cut_selected(document, host);
        let made = self.in_realm(self.realm_for(document), || {
            self.new_range((node, offset), (node, offset))
        });
        if !is_paragraph {
            let line = Node::html(&self.heap, document, name::br);
            if insert_node(self, range(&made), line).is_err() {
                return;
            }
            let Some(parent) = line.parent() else { return };
            let is_last = line
                .next()
                .is_none_or(|next| length_of(next) == 0 && is_text(next));
            if is_last {
                let extra = Node::html(&self.heap, document, name::br);
                let _ = self.insert(parent, extra, line.next());
            }
            let at = (parent, index_of(line) + 1);
            return self.select(document, at, at);
        }
        let mut block = caret::block_of(self, node);
        if block == host || !host.contains(block) {
            let first = std::iter::once(node)
                .chain(node.ancestors())
                .find(|node| node.parent() == Some(host));
            block = Node::html(&self.heap, document, name::div);
            let rest = first.or_else(|| host.children().nth(offset as usize));
            let after = first.map_or(rest, |first| first.next());
            if self.insert(host, block, after).is_err() {
                return;
            }
            if first.is_none() {
                while let Some(next) = block.next() {
                    let _ = self.insert(block, next, None);
                }
                self.fill_empty(block);
                let at = (block, 0);
                return self.select(document, at, at);
            }
            let end = (block, 0);
            let tail = self.in_realm(self.realm_for(document), || {
                self.new_range((node, offset), (host, index_of(block)))
            });
            if let Ok(rest) = crate::range::copy_contents(self, range(&tail), true) {
                let _ = self.insert(block, rest, None);
            }
            while let Some(next) = block.next().filter(|next| !caret::is_block(self, *next)) {
                let _ = self.insert(block, next, None);
            }
            self.fill_empty(block);
            if let Some(first) = first {
                self.fill_empty(first);
            }
            return self.select(document, end, end);
        }
        let Some(parent) = block.parent() else { return };
        let tail = self.in_realm(self.realm_for(document), || {
            self.new_range((node, offset), (block, length_of(block)))
        });
        let rest = crate::range::copy_contents(self, range(&tail), true);
        let next = self.clone_tree(block, document, false);
        if self.insert(parent, next, block.next()).is_err() {
            return;
        }
        if let Ok(rest) = rest {
            let _ = self.insert(next, rest, None);
        }
        self.fill_empty(block);
        self.fill_empty(next);
        let first = next.first().filter(|first| is_text(*first));
        let at = (first.unwrap_or(next), 0);
        self.select(document, at, at);
    }

    /// Gives an element without text a line, so that it can be seen.
    fn fill_empty(&self, node: NodeRef) {
        if node.as_element().is_none() {
            return;
        }
        let has_text = node.descendants().any(|inner| {
            is_text(inner) && length_of(inner) > 0
                || inner.is_html(name::br)
                || inner.is_html(name::img)
        });
        if !has_text {
            let empty: Vec<NodeRef> = node.children().filter(|child| is_text(*child)).collect();
            for child in empty {
                self.remove(child);
            }
            let line = Node::html(&self.heap, node.owner(), name::br);
            let _ = self.insert(node, line, None);
        }
    }

    /// Does what the key for a new line is for. Returns whether anything
    /// changed.
    pub fn type_line(&self, document: NodeRef, is_soft: bool) -> bool {
        match self.editing_place(document) {
            Some(Place::Control(node)) if node.is_html(name::textarea) => {
                let (_, start, end) = parts_of(node);
                self.change_control(node, (start, end), "\n", "insertLineBreak", None)
            }
            Some(Place::Content(host)) => {
                let kind = if is_soft {
                    "insertLineBreak"
                } else {
                    "insertParagraph"
                };
                if !self.may_change(host, kind, None) {
                    return false;
                }
                self.break_line(document, host, !is_soft);
                self.tell_input(host, false, kind, None);
                true
            }
            _ => false,
        }
    }

    /// Takes out what is selected, or what is next to the caret. Returns whether
    /// anything changed.
    pub fn erase(&self, document: NodeRef, forward: bool, unit: Unit) -> bool {
        let kind = match (unit, forward) {
            (Unit::Word, true) => "deleteWordForward",
            (Unit::Word, false) => "deleteWordBackward",
            (Unit::Letter, true) => "deleteContentForward",
            (Unit::Letter, false) => "deleteContentBackward",
            (_, true) => "deleteSoftLineForward",
            (_, false) => "deleteSoftLineBackward",
        };
        match self.editing_place(document) {
            Some(Place::Control(node)) => {
                let (value, start, end) = parts_of(node);
                let kind = match start == end {
                    true => kind,
                    false if forward => "deleteContentForward",
                    false => "deleteContentBackward",
                };
                let (start, end) = match start == end {
                    false => (start, end),
                    true => {
                        let to = caret::step_in(&value, start, forward, unit);
                        (start.min(to), start.max(to))
                    }
                };
                start != end && self.change_control(node, (start, end), "", kind, None)
            }
            Some(Place::Content(host)) => {
                if !self.may_change(host, kind, None) {
                    return false;
                }
                self.erase_content(document, host, forward, unit);
                self.tell_input(host, false, kind, None);
                true
            }
            None => false,
        }
    }

    /// Takes something out of an element that can be edited.
    fn erase_content(&self, document: NodeRef, host: NodeRef, forward: bool, unit: Unit) {
        let Some((anchor, focus)) = self.selected(document) else {
            return;
        };
        if anchor == focus {
            let line = match (forward, is_text(focus.0)) {
                (false, false) if focus.1 > 0 => focus.0.children().nth(focus.1 as usize - 1),
                (true, false) => focus.0.children().nth(focus.1 as usize),
                _ => None,
            };
            if let Some(line) = line.filter(|line| line.is_html(name::br)) {
                let at = (focus.0, index_of(line));
                self.remove(line);
                return self.select(document, at, at);
            }
            let block = caret::block_of(self, focus.0);
            let is_empty = block != host
                && host.contains(block)
                && !block
                    .descendants()
                    .any(|node| length_of(node) > 0 && is_text(node));
            if is_empty && !forward {
                let before = block.previous();
                self.remove(block);
                let at = match before {
                    Some(before) if is_text(before) => (before, length_of(before)),
                    Some(before) => {
                        let last = Tree::descendants(before)
                            .filter(|node| is_text(*node))
                            .last();
                        last.map_or((before, length_of(before)), |last| (last, length_of(last)))
                    }
                    None => (host, 0),
                };
                return self.select(document, at, at);
            }
            let to = caret::step(self, focus, forward, unit);
            if to == focus {
                return;
            }
            self.select(document, focus, to);
        }
        let at = self.cut_selected(document, host);
        let block = match crate::node::is_connected(at.0) {
            true => caret::block_of(self, at.0),
            false => host,
        };
        self.fill_empty(if host.contains(block) { block } else { host });
        let at = if crate::node::is_connected(at.0) {
            at
        } else {
            (block, 0)
        };
        self.select(document, at, at);
    }

    /// Selects everything where the user is.
    pub fn select_all(&self, document: NodeRef) {
        match self.editing_place(document) {
            Some(Place::Control(node)) => {
                let count = unit_count(&value_of(node));
                set_selection(self, node, 0, count, 0);
            }
            Some(Place::Content(host)) => {
                self.select(document, (host, 0), (host, length_of(host)));
            }
            None => {
                let body = crate::document::body_of(document);
                if let Some(body) = body {
                    self.select(document, (body, 0), (body, length_of(body)));
                }
            }
        }
    }

    /// Moves the caret of a control or element, or the end of what is selected.
    /// Returns whether there is a caret.
    pub fn move_caret(&self, document: NodeRef, forward: bool, unit: Unit, extends: bool) -> bool {
        match self.editing_place(document) {
            Some(Place::Control(node)) => {
                let (value, start, end) = parts_of(node);
                let is_back = selection(node).direction == 2;
                let (anchor, focus) = if is_back { (end, start) } else { (start, end) };
                let to = if !extends && start != end && unit == Unit::Letter {
                    if forward { end } else { start }
                } else if unit == Unit::Line {
                    line_in(&value, focus, forward, node.is_html(name::textarea))
                } else {
                    caret::step_in(&value, focus, forward, unit)
                };
                if extends {
                    let direction = if to < anchor { 2 } else { 1 };
                    set_selection(self, node, anchor.min(to), anchor.max(to), direction);
                } else {
                    set_selection(self, node, to, to, 0);
                }
                true
            }
            Some(Place::Content(_)) => {
                self.move_selection(document, forward, unit, extends);
                true
            }
            None => {
                if extends {
                    self.move_selection(document, forward, unit, true);
                }
                extends && self.selected(document).is_some()
            }
        }
    }

    /// Tells the page that something is copied, cut or pasted. Returns whether
    /// that is still to be done.
    fn tell_clipboard(&self, document: NodeRef, kind: &str, transfer: Obj) -> bool {
        let own = info(document);
        let focused = own.and_then(|info| info.focused.get());
        let selected = self.selected(document).map(|(_, focus)| focus.0);
        let selected = selected.map(|node| match is_text(node) {
            true => node.parent().unwrap_or(node),
            false => node,
        });
        let target = focused.or(selected);
        let target = target.or_else(|| crate::document::body_of(document));
        let Some(target) = target else { return false };
        self.in_realm(self.realm_for(document), || {
            let fields = [("clipboardData", transfer.into())];
            let interface = Interface::named("ClipboardEvent");
            let flags = flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED;
            let made = event::new_event(self, interface, kind, flags, &fields);
            event::dispatch_to(self, Target::Node(target), made, None)
        })
    }

    /// Copies what is selected, and takes it out if asked to.
    pub fn copy(&self, document: NodeRef, cuts: bool) -> bool {
        let realm = self.realm_for(document);
        let transfer = self.in_realm(realm, || crate::transfer::new_transfer(self, Vec::new()));
        let kind = if cuts { "cut" } else { "copy" };
        if !self.tell_clipboard(document, kind, transfer) {
            let given = crate::transfer::texts_of(&transfer);
            *self.clipboard.borrow_mut() = given;
            return true;
        }
        let text = self.selected_text(document);
        if text.is_empty() {
            return false;
        }
        *self.clipboard.borrow_mut() = vec![("text/plain".to_owned(), text)];
        if cuts {
            match self.editing_place(document) {
                Some(Place::Control(node)) => {
                    let (_, start, end) = parts_of(node);
                    self.change_control(node, (start, end), "", "deleteByCut", None);
                }
                Some(Place::Content(host)) => {
                    if self.may_change(host, "deleteByCut", None) {
                        self.erase_content(document, host, false, Unit::Letter);
                        self.tell_input(host, false, "deleteByCut", None);
                    }
                }
                None => {}
            }
        }
        true
    }

    /// Puts what was copied where the user is.
    pub fn paste(&self, document: NodeRef) -> bool {
        let given = self.clipboard.borrow().clone();
        let text = given.iter().find(|(kind, _)| kind == "text/plain");
        let text = text.map(|(_, text)| text.clone()).unwrap_or_default();
        let realm = self.realm_for(document);
        let transfer = self.in_realm(realm, || crate::transfer::new_transfer(self, given));
        if !self.tell_clipboard(document, "paste", transfer) || text.is_empty() {
            return false;
        }
        self.type_text(document, &text, "insertFromPaste")
    }
}

/// Returns the unit on the line above or below another one in a text.
fn line_in(value: &str, from: u32, forward: bool, has_lines: bool) -> u32 {
    let all = unit_count(value);
    if !has_lines {
        return if forward { all } else { 0 };
    }
    let at = byte_at(value, from);
    let start = value[..at].rfind('\n').map_or(0, |start| start + 1);
    let column = value[start..at].chars().count();
    let line = if forward {
        match value[at..].find('\n') {
            Some(end) => at + end + 1,
            None => return all,
        }
    } else {
        match start.checked_sub(1) {
            Some(end) => value[..end].rfind('\n').map_or(0, |start| start + 1),
            None => return 0,
        }
    };
    let rest = value[line..].split('\n').next().unwrap_or("");
    let within = rest.char_indices().nth(column);
    let within = within.map_or(rest.len(), |(at, _)| at);
    unit_count(&value[..line + within])
}

/// The commands that are known, with the tags of those that wrap text.
const COMMANDS: [(&str, &str); 22] = [
    ("backcolor", ""),
    ("bold", "b"),
    ("copy", ""),
    ("cut", ""),
    ("createlink", ""),
    ("delete", ""),
    ("defaultparagraphseparator", ""),
    ("forwarddelete", ""),
    ("inserthtml", ""),
    ("insertlinebreak", ""),
    ("insertparagraph", ""),
    ("inserttext", ""),
    ("italic", "i"),
    ("paste", ""),
    ("redo", ""),
    ("selectall", ""),
    ("strikethrough", "strike"),
    ("stylewithcss", ""),
    ("subscript", "sub"),
    ("superscript", "sup"),
    ("underline", "u"),
    ("undo", ""),
];

/// Reports whether a command is known.
pub fn knows(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "unselect" || COMMANDS.iter().any(|(known, _)| *known == name)
}

/// Reports whether a command would do something now.
pub fn can_run(web: &Web, document: NodeRef, name: &str) -> bool {
    let place = web.editing_place(document);
    match name.to_ascii_lowercase().as_str() {
        "selectall" | "unselect" => true,
        "copy" => !web.selected_text(document).is_empty(),
        "cut" => place.is_some() && !web.selected_text(document).is_empty(),
        "undo" | "redo" => match place {
            Some(Place::Control(node)) => {
                let own = web.info(node);
                !own.undo.borrow().is_empty() || !own.redo.borrow().is_empty()
            }
            Some(Place::Content(host)) => web.has_changes(host),
            None => false,
        },
        name => knows(name) && place.is_some(),
    }
}

/// Reports whether what is selected already is as a command would make it.
pub fn state_of(web: &Web, document: NodeRef, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let found = COMMANDS.iter().find(|(known, _)| *known == name);
    let Some((_, tag)) = found.filter(|(_, tag)| !tag.is_empty()) else {
        return false;
    };
    let Some((_, focus)) = web.selected(document) else {
        return false;
    };
    let tag = dom::Atom::new(tag);
    focus.0.ancestors().any(|node| node.is_html(tag))
}

/// Runs a command as `document.execCommand` does. Returns whether it did
/// anything.
pub fn run_command(web: &Web, document: NodeRef, name: &str, value: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if !can_run(web, document, &name) {
        return false;
    }
    match name.as_str() {
        "selectall" => web.select_all(document),
        "unselect" => web.deselect(document),
        "copy" | "cut" if !web.is_activated() => return false,
        "copy" => return web.copy(document, false),
        "cut" => return web.copy(document, true),
        "paste" => return web.paste(document),
        "undo" | "redo" => {
            return undo(web, document, name == "redo");
        }
        "inserttext" => return web.type_text(document, value, "insertText"),
        "insertparagraph" => return web.type_line(document, false),
        "insertlinebreak" => return web.type_line(document, true),
        "delete" => return web.erase(document, false, Unit::Letter),
        "forwarddelete" => return web.erase(document, true, Unit::Letter),
        "inserthtml" => return insert_html(web, document, value),
        "createlink" => return wrap(web, document, name::a, Some(value)),
        _ => {
            let found = COMMANDS.iter().find(|(known, _)| *known == name);
            let Some((_, tag)) = found.filter(|(_, tag)| !tag.is_empty()) else {
                return true;
            };
            return wrap(web, document, dom::Atom::new(tag), None);
        }
    }
    true
}

/// Puts elements at the caret.
fn insert_html(web: &Web, document: NodeRef, source: &str) -> bool {
    let Some(Place::Content(host)) = web.editing_place(document) else {
        return web.type_text(document, source, "insertText");
    };
    if !web.may_change(host, "insertHTML", None) {
        return false;
    }
    let at = web.cut_selected(document, host);
    let made = web.in_realm(web.realm_for(document), || web.new_range(at, at));
    let fragment = crate::markup::fragment_of(web, host, source);
    let last = fragment.last();
    if insert_node(web, range(&made), fragment).is_err() {
        return false;
    }
    if let Some(last) = last {
        let at = match is_text(last) {
            true => (last, length_of(last)),
            false => (last.parent().unwrap_or(last), index_of(last) + 1),
        };
        web.select(document, at, at);
    }
    web.tell_input(host, false, "insertHTML", None);
    true
}

/// Puts an element around what is selected.
fn wrap(web: &Web, document: NodeRef, tag: dom::Atom, address: Option<&str>) -> bool {
    let Some(Place::Content(host)) = web.editing_place(document) else {
        return false;
    };
    let Some((anchor, focus)) = web.selected(document).filter(|(a, b)| a != b) else {
        return false;
    };
    let (start, end) = match compare(anchor, focus) {
        Ordering::Greater => (focus, anchor),
        _ => (anchor, focus),
    };
    web.note_change(host, false);
    let around = web.in_realm(web.realm_for(document), || web.new_range(start, end));
    let Ok(contents) = crate::range::copy_contents(web, range(&around), true) else {
        return false;
    };
    let made = Node::html(&web.heap, document, tag);
    if let Some(address) = address {
        web.set_attribute(made, name::href, address);
    }
    let _ = web.insert(made, contents, None);
    if insert_node(web, range(&around), made).is_err() {
        return false;
    }
    web.select(document, (made, 0), (made, length_of(made)));
    web.tell_input(host, false, "formatBold", None);
    true
}

/// Undoes or does again what the user changed last.
pub fn undo(web: &Web, document: NodeRef, again: bool) -> bool {
    match web.editing_place(document) {
        Some(Place::Control(node)) => web.undo_control(node, again),
        Some(Place::Content(host)) => web.undo_content(host, again),
        None => false,
    }
}
