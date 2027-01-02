//! What is shown in front of a page: dialogs and popovers, how they open and
//! close, and where the focus goes when they do.

use crate::event::{self, Target, flag};
use crate::form::attribute;
use crate::html::{is_focusable, tab_index};
use crate::idl::Interface;
use crate::node::{contains_with_shadows, is_connected};
use crate::scene::shown_parent;
use crate::web::Web;
use css::{Property, Word};
use dom::{Atom, Namespace, NodeRef, Tree, name};
use js::value::{Result, Value};

/// How a popover is hidden.
#[derive(Clone, Copy)]
pub struct Hiding {
    /// Whether the element that had the focus before gets it back.
    pub focuses: bool,
    /// Whether the popover hears of it.
    pub tells: bool,
    /// What asked for it.
    pub source: Option<NodeRef>,
}

impl Hiding {
    /// What a program or the user asks for.
    pub const ASKED: Hiding = Hiding {
        focuses: true,
        tells: true,
        source: None,
    };
    /// What makes room for something else.
    const YIELDING: Hiding = Hiding {
        focuses: false,
        tells: true,
        source: None,
    };
}

/// Which of the two lists of popovers one is in.
#[derive(Clone, Copy, PartialEq)]
enum Stack {
    /// Those that close each other.
    Auto,
    /// Those that only close other hints.
    Hint,
}

/// Returns the element that had the focus in the document of a node.
fn focused_in(node: NodeRef) -> Option<NodeRef> {
    crate::document::info(node.owner())?.focused.get()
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

/// Reports whether an element is a popover that is shown.
fn is_shown(node: NodeRef) -> bool {
    crate::info::info(node).is_some_and(|own| own.is_popover_open.get())
}

/// Reports whether the document of a node is one that a window shows.
fn is_active(web: &Web, node: NodeRef) -> bool {
    let global = crate::document::info(node.owner()).and_then(|own| own.global.get());
    global
        .and_then(|global| web.scope_of(global))
        .is_some_and(|scope| scope.document() == node.owner())
}

/// Reports whether an element can have the focus now.
fn can_focus(web: &Web, node: NodeRef) -> bool {
    is_focusable(node) && web.may_focus(node)
}

/// Returns what in an element gets the focus because of `autofocus`.
pub fn autofocus_in(web: &Web, top: NodeRef) -> Option<NodeRef> {
    let wanted: Vec<NodeRef> = top
        .descendants()
        .filter(|node| attribute(*node, name::autofocus).is_some())
        .collect();
    wanted.into_iter().find_map(|node| {
        if can_focus(web, node) {
            Some(node)
        } else {
            delegate(web, node)
        }
    })
}

/// Returns what gets the focus instead of an element that cannot have it: the
/// first in it that can, or in a dialog the first that the keyboard reaches.
fn delegate(web: &Web, top: NodeRef) -> Option<NodeRef> {
    let shadow = top.shadow();
    let delegates = |root: &NodeRef| {
        let own = root.as_shadow();
        own.is_some_and(|own| own.options.get().delegates_focus)
    };
    let is_dialog = top.is_html(name::dialog);
    let place = match shadow {
        Some(root) if delegates(&root) => root,
        Some(_) => return None,
        None => top,
    };
    if let Some(wanted) = autofocus_in(web, place) {
        return Some(wanted);
    }
    let inside: Vec<NodeRef> = place
        .descendants()
        .filter(|node| node.as_element().is_some())
        .collect();
    inside.into_iter().find_map(|node| {
        let is_wanted = !is_dialog || tab_index(node) >= 0;
        if is_wanted && can_focus(web, node) {
            return Some(node);
        }
        node.shadow().and_then(|_| delegate(web, node))
    })
}

/// Notes that the page chose what has the focus, so that no `autofocus` of the
/// document takes it later.
fn choose_focus(node: NodeRef) {
    if let Some(info) = crate::document::info(node.owner()) {
        info.is_focus_chosen.set(true);
    }
}

/// Moves the focus into a dialog that was opened.
fn focus_dialog(web: &Web, node: NodeRef) {
    let wanted = if attribute(node, name::autofocus).is_some() {
        node
    } else {
        delegate(web, node).unwrap_or(node)
    };
    if can_focus(web, wanted) {
        web.focus(wanted);
    } else if web.info(node).is_modal.get() {
        web.move_focus(node.owner(), None);
    }
    choose_focus(node);
}

/// Moves the focus into a popover that was opened, if it asks for that.
fn focus_popover(web: &Web, node: NodeRef) {
    if node.is_html(name::dialog) {
        return focus_dialog(web, node);
    }
    let wanted = if attribute(node, name::autofocus).is_some() {
        Some(node)
    } else {
        autofocus_in(web, node)
    };
    if let Some(wanted) = wanted {
        web.focus(wanted);
        choose_focus(node);
    }
}

/// Fails with an `InvalidStateError`.
fn fail_state<T>(web: &Web, message: &str) -> Result<T> {
    Err(web.fail_dom("InvalidStateError", message))
}

/// Shows a dialog, for a button if one asked for it.
///
/// # Errors
///
/// Fails when the dialog is open another way or cannot be shown.
pub fn show_dialog(
    web: &Web,
    node: NodeRef,
    is_modal: bool,
    source: Option<NodeRef>,
) -> Result<()> {
    let is_open = || attribute(node, name::open).is_some();
    let info = web.info(node);
    if is_open() {
        if info.is_modal.get() == is_modal {
            return Ok(());
        }
        return fail_state(web, "The dialog is already open.");
    }
    if is_modal {
        if !is_active(web, node) {
            return fail_state(web, "The document of the dialog is not active.");
        }
        if !is_connected(node) {
            return fail_state(web, "The element is not in a Document.");
        }
        if is_shown(node) {
            return fail_state(web, "The dialog is already open as a popover.");
        }
    }
    if !tell_toggle(web, node, "beforetoggle", false, true, source) || is_open() {
        return Ok(());
    }
    if is_modal && (!is_connected(node) || is_shown(node)) {
        return Ok(());
    }
    queue_toggle(web, node, 0, false, true, source);
    web.set_attribute(node, name::open, "");
    info.is_modal.set(is_modal);
    if is_modal {
        if let Some(own) = crate::document::info(node.owner()) {
            own.modals.borrow_mut().push(node);
        }
        web.put_in_front(node);
    }
    info.focus_before.set(focused_in(node));
    let around = [Stack::Auto, Stack::Hint]
        .into_iter()
        .find_map(|stack| popover_around(web, node, stack, None));
    hide_until(web, node.owner(), around, Hiding::YIELDING);
    focus_dialog(web, node);
    Ok(())
}

/// Lets a dialog not block the rest of its document anymore.
fn forget_modal(node: NodeRef) {
    if let Some(own) = crate::document::info(node.owner()) {
        own.modals.borrow_mut().retain(|own| *own != node);
    }
}

/// Closes a dialog with the value it returns, for a button if one asked for it.
pub fn close_dialog(web: &Web, node: NodeRef, value: Option<String>, source: Option<NodeRef>) {
    if attribute(node, name::open).is_none() {
        return;
    }
    tell_toggle(web, node, "beforetoggle", true, false, source);
    if attribute(node, name::open).is_none() {
        return;
    }
    queue_toggle(web, node, 0, true, false, source);
    web.drop_attribute(node, Namespace::None, name::open);
    let info = web.info(node);
    let was_modal = info.is_modal.replace(false);
    forget_modal(node);
    if let Some(value) = value {
        *info.value.borrow_mut() = Some(value);
    }
    let before = info.focus_before.take();
    let is_inside = holds_focus(web, node);
    if let Some(before) = before
        && (is_inside || was_modal)
    {
        web.focus(before);
    }
    web.queue_task(vec![node.erase()], |web, held| {
        let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
        event::fire_at(web, node, "close", 0);
    });
}

/// Reports whether what has the focus is in an element as the page is shown.
fn holds_focus(web: &Web, node: NodeRef) -> bool {
    let start = focused_in(node);
    std::iter::successors(start, |at| shown_parent(web, *at)).any(|at| at == node)
        || start.is_some_and(|own| contains_with_shadows(node, own))
}

/// Closes an open dialog unless a listener to its `cancel` event objects.
pub fn request_close(web: &Web, node: NodeRef, value: Option<String>, source: Option<NodeRef>) {
    let info = web.info(node);
    if attribute(node, name::open).is_none() || info.is_closing.replace(true) {
        return;
    }
    let is_fine = event::fire_at(web, node, "cancel", flag::CANCELABLE);
    info.is_closing.set(false);
    if is_fine {
        close_dialog(web, node, value, source);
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

/// Tells an element later that it opened or closed: as a dialog if `of` is 0, as
/// a popover if it is 1, and as a `details` element if it is 2.
pub fn queue_toggle(
    web: &Web,
    node: NodeRef,
    of: usize,
    was_open: bool,
    is_open: bool,
    source: Option<NodeRef>,
) {
    let info = web.info(node);
    let count = info.toggles[of].get() + 1;
    info.toggles[of].set(count);
    if count == 1 {
        info.was_open[of].set(was_open);
    }
    let mut held = vec![node.erase()];
    held.extend(source.map(|source| source.erase()));
    web.queue_task(held, move |web, held| {
        let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
        let source = held
            .get(1)
            .map(|cell| -> NodeRef { unsafe { gc::Gc::from_ptr(cell.as_ptr().cast()) } });
        let info = web.info(node);
        if info.toggles[of].get() == count {
            info.toggles[of].set(0);
            tell_toggle(
                web,
                node,
                "toggle",
                info.was_open[of].get(),
                is_open,
                source,
            );
        }
    });
}

/// Fails unless an element is a popover that can be shown or hidden. `document`
/// is the one it has to be in.
fn check_popover(web: &Web, node: NodeRef, document: NodeRef) -> Result<()> {
    if popover_kind(node).is_none() {
        let message =
            "Not supported on elements that do not have a valid value for the 'popover' attribute.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    if !is_connected(node) {
        return fail_state(web, "Invalid on popover elements which are not connected.");
    }
    if node.owner() != document || !is_active(web, node) {
        return fail_state(web, "Invalid for popovers whose document is not active.");
    }
    if web.info(node).is_modal.get() {
        return fail_state(web, "The dialog is already open as a modal one.");
    }
    if web.fullscreen_in(document) == Some(node) {
        return fail_state(web, "The element already fills the screen.");
    }
    Ok(())
}

/// Returns the popovers of a list that are shown, the last one on top.
fn shown(document: NodeRef, stack: Stack) -> Vec<NodeRef> {
    crate::document::info(document).map_or_else(Vec::new, |own| {
        let all = own.popovers.borrow();
        let is_hint = stack == Stack::Hint;
        all.iter()
            .filter(|each| each.1 == is_hint)
            .map(|each| each.0)
            .collect()
    })
}

/// Returns the topmost popover of a list that something is in as the page is
/// shown, or that what asked for it is in.
fn popover_around(
    web: &Web,
    node: NodeRef,
    stack: Stack,
    source: Option<NodeRef>,
) -> Option<NodeRef> {
    let all = shown(node.owner(), stack);
    let find = |start: Option<NodeRef>| {
        std::iter::successors(start, |at| shown_parent(web, *at))
            .find_map(|at| all.iter().position(|own| *own == at && at != node))
    };
    let place = find(shown_parent(web, node)).max(find(source));
    place.map(|place| all[place])
}

/// Hides the popovers of a list from the last one to the one after `end`, or
/// all of them.
fn hide_stack(web: &Web, document: NodeRef, stack: Stack, end: Option<NodeRef>, how: Hiding) {
    let mut how = how;
    loop {
        let all = shown(document, stack);
        let kept = end.map_or(0, |end| {
            let place = all.iter().position(|own| *own == end);
            place.map_or(0, |place| place + 1)
        });
        let Some(first) = all.get(kept).copied() else {
            return;
        };
        while is_shown(first) {
            let Some(last) = shown(document, stack).last().copied() else {
                return;
            };
            conceal(web, last, how);
            if is_shown(last) {
                return;
            }
        }
        how.tells = false;
    }
}

/// Hides the popovers of a document that are above one of them, or all.
pub fn hide_until(web: &Web, document: NodeRef, end: Option<NodeRef>, how: Hiding) {
    if let Some(end) = end
        && shown(document, Stack::Hint).contains(&end)
    {
        return hide_stack(web, document, Stack::Hint, Some(end), how);
    }
    hide_stack(web, document, Stack::Hint, None, how);
    if end.is_none_or(|end| shown(document, Stack::Auto).contains(&end)) {
        hide_stack(web, document, Stack::Auto, end, how);
    }
}

/// Shows a popover, for an element if one asked for it.
///
/// # Errors
///
/// Fails when the element is none or cannot be shown.
pub fn show_popover(web: &Web, node: NodeRef, source: Option<NodeRef>) -> Result<()> {
    let document = node.owner();
    if popover_kind(node).is_some() && is_shown(node) {
        return Ok(());
    }
    check_popover(web, node, document)?;
    let info = web.info(node);
    let is_nested = info.is_toggling.replace(true);
    let result = open_popover(web, node, source, !is_nested);
    info.is_toggling.set(is_nested);
    result
}

/// Shows a popover that can be shown. `tells` is whether those it closes hear
/// of that.
///
/// # Errors
///
/// Fails when listeners change the element so that it cannot be shown.
fn open_popover(web: &Web, node: NodeRef, source: Option<NodeRef>, tells: bool) -> Result<()> {
    let document = node.owner();
    let info = web.info(node);
    if !tell_toggle(web, node, "beforetoggle", false, true, source) {
        return Ok(());
    }
    if popover_kind(node).is_some() && is_shown(node) {
        return Ok(());
    }
    check_popover(web, node, document)?;
    let kind = popover_kind(node);
    let mut restores = false;
    if let Some("auto" | "hint") = kind {
        let how = Hiding {
            tells,
            ..Hiding::YIELDING
        };
        let auto = popover_around(web, node, Stack::Auto, source);
        let hint = popover_around(web, node, Stack::Hint, source);
        let stack = if kind == Some("auto") && hint.is_none() {
            hide_stack(web, document, Stack::Hint, None, how);
            hide_until(web, document, auto, how);
            Stack::Auto
        } else {
            hide_stack(web, document, Stack::Hint, hint, how);
            if hint.is_none() && auto.is_some() {
                hide_until(web, document, auto, how);
                Stack::Auto
            } else {
                Stack::Hint
            }
        };
        if popover_kind(node) != kind {
            return fail_state(web, "The popover attribute changed while it opened.");
        }
        if is_shown(node) {
            return Ok(());
        }
        check_popover(web, node, document)?;
        if let Some(own) = crate::document::info(document) {
            let mut all = own.popovers.borrow_mut();
            restores = all.is_empty();
            all.push((node, stack == Stack::Hint));
        }
    }
    info.opened_as.set(kind.unwrap_or_default());
    info.focus_before.set(None);
    info.opened_by.set(source);
    let before = focused_in(node);
    info.is_popover_open.set(true);
    web.put_in_front(node);
    node.touch();
    focus_popover(web, node);
    if restores && popover_kind(node).is_some() {
        info.focus_before.set(before);
    }
    queue_toggle(web, node, 1, false, true, source);
    Ok(())
}

/// Hides a popover.
///
/// # Errors
///
/// Fails when the element is none.
pub fn hide_popover(web: &Web, node: NodeRef, how: Hiding) -> Result<()> {
    if popover_kind(node).is_none() || is_shown(node) {
        check_popover(web, node, node.owner())?;
    } else if !is_connected(node) {
        return check_popover(web, node, node.owner());
    }
    conceal(web, node, how);
    Ok(())
}

/// Hides a popover if it is shown, whatever became of the element.
pub fn conceal(web: &Web, node: NodeRef, how: Hiding) {
    if !is_shown(node) {
        return;
    }
    let info = web.info(node);
    let is_nested = info.is_toggling.replace(true);
    let how = Hiding {
        tells: how.tells && !is_nested,
        ..how
    };
    close_popover(web, node, how);
    info.is_toggling.set(is_nested);
}

/// Hides a popover that is shown, after those above it.
fn close_popover(web: &Web, node: NodeRef, how: Hiding) {
    let info = web.info(node);
    let document = node.owner();
    let is_listed = matches!(info.opened_as.get(), "auto" | "hint");
    let above = Hiding {
        source: None,
        ..how
    };
    if is_listed {
        hide_until(web, document, Some(node), above);
        if !is_shown(node) {
            return;
        }
    }
    if how.tells {
        tell_toggle(web, node, "beforetoggle", true, false, how.source);
        if is_listed && is_shown(node) {
            let quiet = Hiding {
                tells: false,
                ..above
            };
            hide_until(web, document, Some(node), quiet);
        }
        if !is_shown(node) {
            return;
        }
    }
    if let Some(own) = crate::document::info(document) {
        own.popovers.borrow_mut().retain(|each| each.0 != node);
    }
    info.opened_as.set("");
    info.is_popover_open.set(false);
    node.touch();
    if how.tells {
        queue_toggle(web, node, 1, true, false, how.source);
    }
    if let Some(before) = info.focus_before.take()
        && how.focuses
        && holds_focus(web, node)
    {
        web.focus(before);
    }
}

/// Hides a popover whose `popover` attribute changed to another kind.
pub fn popover_changed(web: &Web, node: NodeRef) {
    if is_shown(node) && popover_kind(node).unwrap_or_default() != web.info(node).opened_as.get() {
        conceal(web, node, Hiding::ASKED);
    }
}

/// Forgets that an element is shown in front of the page, as it leaves its
/// document.
pub fn hide_removed(web: &Web, node: NodeRef) {
    let Some(info) = crate::info::info(node) else {
        return;
    };
    let how = Hiding {
        focuses: false,
        tells: false,
        source: None,
    };
    conceal(web, node, how);
    if info.is_modal.get() {
        info.is_modal.set(false);
        forget_modal(node);
        node.touch();
    }
}

/// Returns the popover that is on top of those a press on a node is in or that
/// a button around it opens.
fn pressed_popover(web: &Web, node: NodeRef) -> Option<NodeRef> {
    let mut all = shown(node.owner(), Stack::Auto);
    all.extend(shown(node.owner(), Stack::Hint));
    let place = |wanted: NodeRef| all.iter().position(|own| *own == wanted);
    let around = || std::iter::successors(Some(node), |at| shown_parent(web, *at));
    let inside = around().find_map(place);
    let opened = around().find_map(|at| {
        let own = crate::invoker::popover_of(web, at)?;
        place(own)
    });
    inside.max(opened).map(|place| all[place])
}

impl Web {
    /// Reports whether an element takes no part in what the user does, because
    /// its style says so or a dialog is in front of it.
    pub fn is_inert(&self, node: NodeRef) -> bool {
        let up = |start: NodeRef| std::iter::successors(Some(start), |at| shown_parent(self, *at));
        let styled = up(node).find(|at| at.as_element().is_some());
        let says_so =
            |own: NodeRef| self.style_of(own).word(Property::INTERACTIVITY) == Word::INERT;
        if styled.is_some_and(says_so) {
            return true;
        }
        let front =
            crate::document::info(node.owner()).and_then(|own| own.modals.borrow().last().copied());
        front.is_some_and(|front| !up(node).any(|at| at == front))
    }

    /// Takes the focus from an element that cannot have it anymore, without
    /// telling anybody.
    pub fn fix_focus(&self, document: NodeRef) {
        let Some(info) = crate::document::info(document) else {
            return;
        };
        let Some(focused) = info.focused.get() else {
            return;
        };
        if focused.browsers_host().is_none() && !can_focus(self, focused) {
            info.focused.set(None);
            document.touch();
        }
    }

    /// Notes which popover a press starts on.
    pub fn press_popover(&self, target: NodeRef) {
        let hand = &self.roots.hand;
        hand.popover.set(pressed_popover(self, target));
    }

    /// Closes the popovers something outside of which was pressed and released.
    pub fn dismiss_popovers(&self, target: NodeRef) {
        let own = pressed_popover(self, target);
        if self.roots.hand.popover.take() == own {
            hide_until(self, target.owner(), own, Hiding::YIELDING);
        }
    }

    /// Closes the popover or dialog of a document that was opened last, as the
    /// escape key does.
    pub fn close_front(&self, document: NodeRef) {
        let mut open = crate::node::with_shadows(document).filter(|node| {
            let own = crate::info::info(*node);
            own.is_some_and(|own| {
                own.is_modal.get() || matches!(own.opened_as.get(), "auto" | "hint")
            })
        });
        let first = open.next();
        let front = |node: &NodeRef| self.info(*node).front.get();
        let Some(last) = first.into_iter().chain(open).max_by_key(front) else {
            return;
        };
        if is_shown(last) {
            conceal(self, last, Hiding::ASKED);
        } else if attribute(last, Atom::new("closedby")).as_deref() != Some("none") {
            request_close(self, last, None, None);
        }
    }
}

/// Shows or hides a popover as a program asks for with `togglePopover`. Returns
/// whether it is shown then.
///
/// # Errors
///
/// Fails when the element is none or cannot be shown.
pub fn toggle_popover(web: &Web, node: NodeRef, options: Value) -> Result {
    let force = options
        .as_bool()
        .or_else(|| web.field(options, "force").as_bool());
    let source = web.as_node(web.field(options, "source"));
    let is_open = is_shown(node);
    if is_open && force != Some(true) {
        hide_popover(
            web,
            node,
            Hiding {
                source,
                ..Hiding::ASKED
            },
        )?;
    } else if !is_open && force != Some(false) {
        show_popover(web, node, source)?;
    } else {
        check_popover(web, node, node.owner())?;
    }
    Ok(is_shown(node).into())
}
