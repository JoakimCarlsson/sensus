//! What clicks do.

use crate::event::{self, EventData, flag};
use crate::form::{self, control_type, is_checked, owner_of};
use crate::web::Web;
use dom::{NodeRef, Tree, name};
use js::object::Obj;

/// What a click changed before anybody was told.
#[derive(Default)]
pub struct Before {
    /// Whether the box was checked.
    checked: bool,
    /// Whether it was neither.
    indeterminate: bool,
    /// The button that was checked in the group.
    other: Option<NodeRef>,
}

/// Reports whether something inside a label is or is in an element that does
/// something by itself when it is clicked.
fn is_in_interactive(label: NodeRef, target: NodeRef) -> bool {
    let mut inside = std::iter::once(target)
        .chain(target.ancestors())
        .take_while(|node| *node != label);
    inside.any(|node| {
        let Some(element) = node.as_element() else {
            return false;
        };
        element.namespace == dom::Namespace::Html
            && match element.local {
                name::a => element.has_attribute(name::href),
                name::audio | name::video => element.has_attribute(name::controls),
                name::img | name::object => element.has_attribute(name::usemap),
                name::input => control_type(node) != "hidden",
                name::button
                | name::details
                | name::embed
                | name::iframe
                | name::label
                | name::select
                | name::textarea => true,
                _ => false,
            }
    })
}

/// Returns the address a link leads to, if an element is one.
pub fn address_of(node: NodeRef) -> Option<String> {
    let element = node.as_element()?;
    let own = || element.attribute(name::href);
    let address = match element.namespace {
        dom::Namespace::Html if matches!(element.local, name::a | name::area) => own(),
        dom::Namespace::Svg if element.local == name::a => {
            own().or_else(|| element.attribute_ns(dom::Namespace::XLink, name::href))
        }
        _ => None,
    };
    address.map(|address| address.to_string())
}

/// Reports whether a click on an element does something.
pub fn has_behavior(node: NodeRef) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    if element.namespace == dom::Namespace::Svg {
        return address_of(node).is_some();
    }
    if element.namespace != dom::Namespace::Html {
        return false;
    }
    match element.local {
        name::a | name::area => element.has_attribute(name::href),
        name::input | name::button | name::label => true,
        name::summary => is_first_summary(node),
        _ => false,
    }
}

/// Reports whether a `summary` is the one its `details` shows.
pub fn is_first_summary(node: NodeRef) -> bool {
    let Some(parent) = node.parent().filter(|parent| parent.is_html(name::details)) else {
        return false;
    };
    parent.children().find(|child| child.is_html(name::summary)) == Some(node)
}

/// Changes what a click changes at once.
pub fn before(web: &Web, node: NodeRef) -> Before {
    if !node.is_html(name::input) {
        return Before::default();
    }
    let info = web.info(node);
    let mut before = Before {
        checked: is_checked(node),
        indeterminate: info.indeterminate.get(),
        other: None,
    };
    match control_type(node).as_str() {
        "checkbox" => {
            form::set_checked(web, node, !before.checked);
            info.indeterminate.set(false);
        }
        "radio" => {
            before.other = form::checked_in_group(node);
            form::set_checked(web, node, true);
        }
        _ => {}
    }
    before
}

/// Undoes [`before`] because somebody stopped the click.
pub fn undo(web: &Web, node: NodeRef, before: Before) {
    if !node.is_html(name::input) {
        return;
    }
    match control_type(node).as_str() {
        "checkbox" => {
            form::set_checked(web, node, before.checked);
            web.info(node).indeterminate.set(before.indeterminate);
        }
        "radio" => {
            form::set_checked(web, node, before.checked);
            if let Some(other) = before.other {
                form::set_checked(web, other, true);
            }
        }
        _ => {}
    }
}

/// Does what a click on an element is for, given what [`before`] found.
pub fn run(web: &Web, node: NodeRef, object: Obj, before: Before) {
    let data: &EventData = event::event(&object);
    let Some(element) = node.as_element() else {
        return;
    };
    match element.local {
        name::a | name::area => {
            let fields = data.fields.get();
            let is_held = |key| data.has(flag::TRUSTED) && web.flag(fields, key);
            let is_apart = is_held("ctrlKey") || is_held("metaKey") || is_held("shiftKey");
            let is_users = data.has(flag::TRUSTED);
            web.follow_link(node, is_apart, is_held("altKey") && !is_apart, is_users);
        }
        name::summary => {
            if let Some(details) = node.parent() {
                let is_open = details
                    .as_element()
                    .is_some_and(|details| details.has_attribute(name::open));
                if is_open {
                    web.drop_attribute(details, dom::Namespace::None, name::open);
                } else {
                    web.set_attribute(details, name::open, "");
                }
            }
        }
        name::label => {
            let target = data.target.get().and_then(event::Target::node);
            let control = form::labeled(node);
            if let Some(control) = control
                && target.is_none_or(|target| {
                    !control.contains(target) && !is_in_interactive(node, target)
                })
                && !css::is_disabled(control)
            {
                click(web, control);
            }
        }
        name::input | name::button if !css::is_disabled(node) => {
            let clicked = data.target.get().and_then(event::Target::node);
            if control_type(node) != "radio" || !before.checked {
                run_control(web, node, clicked);
            }
        }
        _ => {}
    }
}

/// Does what a click on a control is for; `clicked` is what was clicked.
fn run_control(web: &Web, node: NodeRef, clicked: Option<NodeRef>) {
    let kind = control_type(node);
    match kind.as_str() {
        "checkbox" | "radio" if crate::node::is_connected(node) => {
            event::fire_at(web, node, "input", flag::BUBBLES | flag::COMPOSED);
            event::fire_at(web, node, "change", flag::BUBBLES);
        }
        "submit" | "image" if owner_of(node).is_some() => {
            if let Some(form) = owner_of(node) {
                form::submit(web, form, Some(node));
            }
        }
        "file" if web.use_activation() => {
            web.ask_watcher(|watcher| watcher.chooses_files(web, node));
        }
        "reset" if owner_of(node).is_some() => {
            if let Some(form) = owner_of(node) {
                form::reset(web, form);
            }
        }
        _ => crate::invoker::run(web, node, clicked),
    }
}

/// Clicks an element the way programs do.
pub fn click(web: &Web, node: NodeRef) {
    click_as(web, node, false);
}

/// Clicks an element because the user pressed a key.
pub fn press(web: &Web, node: NodeRef) {
    click_as(web, node, true);
}

/// Clicks an element, for the user or for a program.
fn click_as(web: &Web, node: NodeRef, is_trusted: bool) {
    let realm = web.realm_for(node);
    web.in_realm(realm, || {
        let flags = flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED;
        let interface = crate::idl::Interface::named("PointerEvent");
        let window = web.realm().this();
        let fields = [("view", window)];
        let made = event::new_event(web, interface, "click", flags, &fields);
        event::event(&made).put(flag::TRUSTED, is_trusted);
        event::dispatch_to(web, event::Target::Node(node), made, None);
    });
}
