//! Buttons that open and close other elements: `popovertarget`, and
//! `commandfor` with `command`.

use crate::bind::{Class, both};
use crate::event::{self, flag};
use crate::form::{attribute, control_type, owner_of};
use crate::front::{self, Hiding};
use crate::idl::Interface;
use crate::web::Web;
use dom::{Atom, Namespace, NodeRef, name};
use js::object::Obj;
use js::value::{Result, Value};

/// The commands the platform knows.
const COMMANDS: [&str; 6] = [
    "toggle-popover",
    "show-popover",
    "hide-popover",
    "close",
    "request-close",
    "show-modal",
];

/// Returns what the `command` attribute of a button asks for: a known command
/// in lower case, a custom one as written, or nothing.
fn command_of(node: NodeRef) -> String {
    let Some(value) = attribute(node, Atom::new("command")) else {
        return String::new();
    };
    if value.starts_with("--") {
        return value;
    }
    let lower = value.to_ascii_lowercase();
    if COMMANDS.contains(&lower.as_str()) {
        lower
    } else {
        String::new()
    }
}

/// Returns the element an attribute of a button leads to: one that a program
/// set, while the attribute is empty, or else the one with the ID it names.
fn target_of(web: &Web, node: NodeRef, local: Atom) -> Option<NodeRef> {
    let wanted = attribute(node, local)?;
    if !wanted.is_empty() {
        return crate::text::by_id(crate::node::root(node), &wanted);
    }
    let info = web.info(node);
    let set = info
        .invoked
        .get()
        .filter(|_| info.invoked_by.get() == Some(local))?;
    crate::node::contains_with_shadows(crate::node::root(set), node).then_some(set)
}

/// Sets the element an attribute of a button leads to, or removes both.
///
/// # Errors
///
/// Fails when the value is neither an element nor nothing.
fn set_target(web: &Web, node: NodeRef, local: Atom, value: Value) -> Result {
    let info = web.info(node);
    if value.is_nullish() {
        info.invoked.set(None);
        web.drop_attribute(node, Namespace::None, local);
        return Ok(Value::UNDEFINED);
    }
    let Some(target) = web
        .as_node(value)
        .filter(|node| node.as_element().is_some())
    else {
        return Err(web.fail(js::vm::ErrorKind::Type, "The value is not an Element."));
    };
    web.set_attribute(node, local, "");
    info.invoked.set(Some(target));
    info.invoked_by.set(Some(local));
    Ok(Value::UNDEFINED)
}

/// Does what a click on a button that opens or closes something is for.
/// `clicked` is the node the click was aimed at.
pub fn run(web: &Web, node: NodeRef, clicked: Option<NodeRef>) {
    if css::is_disabled(node) {
        return;
    }
    if node.is_html(name::button) {
        let is_auto = !attribute(node, name::type_).is_some_and(|kind| {
            ["button", "reset", "submit"]
                .iter()
                .any(|known| kind.eq_ignore_ascii_case(known))
        });
        let commands = attribute(node, Atom::new("command")).is_some()
            || attribute(node, Atom::new("commandfor")).is_some();
        if owner_of(node).is_some() && is_auto && commands {
            return;
        }
        if let Some(target) = target_of(web, node, Atom::new("commandfor")) {
            return command(web, node, target);
        }
    } else if !matches!(
        control_type(node).as_str(),
        "button" | "reset" | "submit" | "image"
    ) {
        return;
    }
    toggle(web, node, clicked);
}

/// Sends the command of a button to its target and carries it out unless
/// somebody objects.
fn command(web: &Web, button: NodeRef, target: NodeRef) {
    let command = command_of(button);
    if command.is_empty() {
        return;
    }
    let supports = match command.as_str() {
        "toggle-popover" | "show-popover" | "hide-popover" => front::popover_kind(target).is_some(),
        "close" | "request-close" | "show-modal" => target.is_html(name::dialog),
        _ => true,
    };
    if !supports {
        return;
    }
    let realm = web.realm_for(target);
    let is_fine = web.in_realm(realm, || {
        let fields = [
            ("command", web.text(&command)),
            ("source", web.wrap(button)),
        ];
        let flags = flag::CANCELABLE | flag::COMPOSED;
        let interface = Interface::named("CommandEvent");
        let made = event::new_event(web, interface, "command", flags, &fields);
        event::event(&made).put(flag::TRUSTED, true);
        event::dispatch_to(web, event::Target::Node(target), made, None)
    });
    if !is_fine || !crate::node::is_connected(target) {
        return;
    }
    if front::popover_kind(target).is_some() {
        let is_open = web.info(target).is_popover_open.get();
        match command.as_str() {
            "toggle-popover" | "hide-popover" if is_open => {
                let how = Hiding {
                    source: Some(button),
                    ..Hiding::ASKED
                };
                front::conceal(web, target, how);
                return;
            }
            "toggle-popover" | "show-popover" if !is_open => {
                if front::show_popover(web, target, Some(button)).is_err() {
                    web.take_exception();
                }
                return;
            }
            _ => {}
        }
    }
    if !target.is_html(name::dialog) {
        return;
    }
    let value = attribute(button, name::value);
    let is_open = attribute(target, name::open).is_some();
    match command.as_str() {
        "close" if is_open => front::close_dialog(web, target, value, Some(button)),
        "request-close" if is_open => front::request_close(web, target, value, Some(button)),
        "show-modal" if !is_open && !web.info(target).is_popover_open.get() => {
            if front::show_dialog(web, target, true, Some(button)).is_err() {
                web.take_exception();
            }
        }
        _ => {}
    }
}

/// Returns the popover that a button opens and closes, if a node is one.
pub fn popover_of(web: &Web, node: NodeRef) -> Option<NodeRef> {
    let is_button = node.is_html(name::button) || node.is_html(name::input);
    if !is_button {
        return None;
    }
    let command = target_of(web, node, Atom::new("commandfor"))
        .filter(|_| command_of(node).ends_with("-popover"));
    command.or_else(|| target_of(web, node, name::popovertarget))
}

/// Shows or hides the popover a button names with `popovertarget`.
fn toggle(web: &Web, button: NodeRef, clicked: Option<NodeRef>) {
    let Some(popover) = target_of(web, button, name::popovertarget) else {
        return;
    };
    if front::popover_kind(popover).is_none() {
        return;
    }
    let is_submit = matches!(control_type(button).as_str(), "submit" | "image");
    if is_submit && owner_of(button).is_some() {
        return;
    }
    if clicked.is_some_and(|clicked| {
        crate::node::contains_with_shadows(popover, clicked)
            && crate::node::contains_with_shadows(button, popover)
    }) {
        return;
    }
    let action = attribute(button, Atom::new("popovertargetaction"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_open = web.info(popover).is_popover_open.get();
    if is_open && action != "show" {
        let how = Hiding {
            source: Some(button),
            ..Hiding::ASKED
        };
        front::conceal(web, popover, how);
    } else if !is_open
        && action != "hide"
        && front::show_popover(web, popover, Some(button)).is_err()
    {
        web.take_exception();
    }
}

/// Returns the `command` of a button.
fn command_value(web: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(web.text(&command_of(web.node(this))))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLButtonElement",
        &[
            both("command", command_value, |web, this, args| {
                let text = web.string(args[0]);
                web.set_attribute(web.node(this), Atom::new("command"), &text);
                Ok(Value::UNDEFINED)
            }),
            both(
                "commandForElement",
                |web, this, _| {
                    let target = target_of(web, web.node(this), Atom::new("commandfor"));
                    Ok(web.wrap_or_null(target))
                },
                |web, this, args| set_target(web, web.node(this), Atom::new("commandfor"), args[0]),
            ),
        ],
    ),
    (
        "HTMLButtonElement HTMLInputElement",
        &[both(
            "popoverTargetElement",
            |web, this, _| {
                let target = target_of(web, web.node(this), name::popovertarget);
                Ok(web.wrap_or_null(target))
            },
            |web, this, args| set_target(web, web.node(this), name::popovertarget, args[0]),
        )],
    ),
];
