//! Shadow trees and slots.

use crate::bind::{Class, both, call};
use crate::info::info;
use crate::node::is_text;
use crate::web::Web;
use dom::{Atom, Kind, Namespace, Node, NodeRef, ShadowOptions, Tree, name};
use js::object::Obj;
use js::value::{Result, Value};

/// Returns the name of the slot a node asks for.
fn wanted_slot(node: NodeRef) -> Atom {
    let name = node.as_element().and_then(|element| {
        let name = element.attribute(name::slot)?;
        Some(Atom::new(&name))
    });
    name.unwrap_or(Atom::EMPTY)
}

/// Returns the name of a slot.
fn slot_name(slot: NodeRef) -> Atom {
    let name = slot.as_element().and_then(|element| {
        let name = element.attribute(name::name)?;
        Some(Atom::new(&name))
    });
    name.unwrap_or(Atom::EMPTY)
}

/// Reports whether a node can be assigned to a slot.
fn is_slottable(node: NodeRef) -> bool {
    node.kind() == Kind::Element || is_text(node)
}

/// Returns the first slot of a shadow tree with a name.
fn find_slot(root: NodeRef, wanted: Atom) -> Option<NodeRef> {
    root.descendants()
        .find(|node| node.is_html(name::slot) && slot_name(*node) == wanted)
}

/// Returns the slot a node is assigned to.
pub fn assigned_slot(node: NodeRef) -> Option<NodeRef> {
    if !is_slottable(node) {
        return None;
    }
    let root = node.parent()?.shadow()?;
    if root.as_shadow()?.options.get().manual_slots {
        return root.descendants().find(|slot| {
            slot.is_html(name::slot)
                && info(*slot).is_some_and(|info| info.assigned.borrow().contains(&node))
        });
    }
    find_slot(root, wanted_slot(node))
}

/// Returns the nodes assigned to a slot.
pub fn assigned_nodes(slot: NodeRef) -> Vec<NodeRef> {
    let root = crate::node::root(slot);
    let Some(shadow) = root.as_shadow() else {
        return Vec::new();
    };
    if shadow.options.get().manual_slots {
        let Some(info) = info(slot) else {
            return Vec::new();
        };
        let assigned = info.assigned.borrow();
        let is_there = |node: &&NodeRef| node.parent() == Some(shadow.host);
        return assigned.iter().filter(is_there).copied().collect();
    }
    let name = slot_name(slot);
    if find_slot(root, name) != Some(slot) {
        return Vec::new();
    }
    let children = shadow.host.children();
    children
        .filter(|node| is_slottable(*node) && wanted_slot(*node) == name)
        .collect()
}

/// Adds the nodes assigned to a slot, or what it holds otherwise, to a list.
fn flatten(slot: NodeRef, list: &mut Vec<NodeRef>) {
    if crate::node::root(slot).as_shadow().is_none() {
        return;
    }
    let mut nodes = assigned_nodes(slot);
    if nodes.is_empty() {
        nodes = slot.children().filter(|node| is_slottable(*node)).collect();
    }
    for node in nodes {
        if node.is_html(name::slot) && crate::node::root(node).as_shadow().is_some() {
            flatten(node, list);
        } else {
            list.push(node);
        }
    }
}

/// Lists what is assigned to a slot.
fn assigned(web: &Web, this: Obj, options: Value, only_elements: bool) -> Result {
    let slot = web.node(this);
    let mut nodes = Vec::new();
    if web.flag(options, "flatten") {
        flatten(slot, &mut nodes);
    } else {
        nodes = assigned_nodes(slot);
    }
    let list = web.new_array(&[]);
    for node in nodes {
        if !only_elements || node.kind() == Kind::Element {
            web.push(list, web.wrap(node));
        }
    }
    Ok(list.into())
}

/// Assigns nodes to a slot by hand.
fn assign(web: &Web, this: Obj, args: &[Value]) -> Result {
    let slot = web.node(this);
    let mut nodes: Vec<NodeRef> = Vec::new();
    for value in args {
        if let Some(node) = web.as_node(*value)
            && !nodes.contains(&node)
        {
            nodes.push(node);
        }
    }
    let info = web.info(slot);
    for node in &nodes {
        if let Some(old) = assigned_slot(*node)
            && old != slot
        {
            web.info(old)
                .assigned
                .borrow_mut()
                .retain(|known| known != node);
            web.slot_changed(old);
        }
    }
    let before = info.assigned.replace(nodes);
    if *info.assigned.borrow() != before {
        web.slot_changed(slot);
    }
    Ok(Value::UNDEFINED)
}

impl Web {
    /// Tells a slot soon that its nodes changed.
    pub fn slot_changed(&self, slot: NodeRef) {
        let mut slots = self.roots.slots.borrow_mut();
        if !slots.contains(&slot) {
            slots.push(slot);
        }
        drop(slots);
        self.notify_observers_soon();
    }

    /// Follows a change of the children of an element that may have a shadow
    /// tree.
    pub fn child_moved(&self, parent: NodeRef, child: NodeRef) {
        if !self.has_shadows.get() || !is_slottable(child) {
            return;
        }
        let Some(root) = parent.shadow() else { return };
        let is_manual = root
            .as_shadow()
            .is_some_and(|shadow| shadow.options.get().manual_slots);
        let slot = if is_manual {
            root.descendants().find(|slot| {
                info(*slot).is_some_and(|info| info.assigned.borrow().contains(&child))
            })
        } else {
            find_slot(root, wanted_slot(child))
        };
        if let Some(slot) = slot {
            self.slot_changed(slot);
        }
    }

    /// Follows slots that came into or left a shadow tree.
    pub fn slots_moved(&self, root: NodeRef, moved: NodeRef) {
        if !self.has_shadows.get() {
            return;
        }
        let Some(shadow) = root.as_shadow() else {
            return;
        };
        let slots: Vec<NodeRef> = std::iter::once(moved)
            .chain(moved.descendants())
            .filter(|node| node.is_html(name::slot))
            .collect();
        for slot in slots {
            let name = slot_name(slot);
            let mut children = shadow.host.children();
            if children.any(|node| is_slottable(node) && wanted_slot(node) == name) {
                self.slot_changed(slot);
            }
        }
    }

    /// Follows a change of the `slot` attribute.
    pub fn slot_wish_changed(&self, node: NodeRef, old: Option<&str>) {
        let Some(root) = node.parent().and_then(|parent| parent.shadow()) else {
            return;
        };
        for wanted in [Atom::new(old.unwrap_or("")), wanted_slot(node)] {
            if let Some(slot) = find_slot(root, wanted) {
                self.slot_changed(slot);
            }
        }
    }

    /// Gives an element a shadow root.
    ///
    /// # Errors
    ///
    /// Fails when the element cannot have one or already has.
    pub fn attach_shadow(&self, host: NodeRef, options: ShadowOptions) -> Result<NodeRef> {
        const HOSTS: [Atom; 18] = [
            name::article,
            name::aside,
            name::blockquote,
            name::body,
            name::div,
            name::footer,
            name::h1,
            name::h2,
            name::h3,
            name::h4,
            name::h5,
            name::h6,
            name::header,
            name::main,
            name::nav,
            name::p,
            name::section,
            name::span,
        ];
        let element = host.as_element().expect("the host is an element");
        let is_custom = crate::custom::is_valid_name(element.local.as_str());
        let fits =
            element.namespace == Namespace::Html && (HOSTS.contains(&element.local) || is_custom);
        let refuses = || {
            let message = "This element does not support attachShadow";
            self.fail_dom("NotSupportedError", message)
        };
        if !fits {
            return Err(refuses());
        }
        let is = info(host).map_or(Atom::EMPTY, |info| info.is.get());
        if (is_custom || !is.is_empty())
            && let Some(definition) = self
                .registry_of(host)
                .and_then(|registry| self.find_definition(registry, element.local, is))
            && definition.no_shadow
        {
            return Err(refuses());
        }
        if let Some(old) = host.shadow() {
            let shadow = old.as_shadow().expect("it is one");
            let known = shadow.options.get();
            if !known.declarative || known.open != options.open {
                let message = "Shadow root cannot be created on a host which already has one";
                return Err(self.fail_dom("NotSupportedError", message));
            }
            self.replace_all(old, None);
            shadow.options.set(ShadowOptions {
                declarative: false,
                ..known
            });
            return Ok(old);
        }
        self.has_shadows.set(true);
        Ok(Node::attach_shadow(&self.heap, host, options))
    }
}

/// Returns a switch of a shadow root.
fn option(web: &Web, this: Obj, read: fn(ShadowOptions) -> Value) -> Result {
    let node = web.node(this);
    let shadow = node.as_shadow().expect("the interface was checked");
    Ok(read(shadow.options.get()))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "ShadowRoot",
        &[
            call("mode", |web, this, _| {
                let open = option(web, this, |options| options.open.into())?;
                Ok(web.text(if open == Value::TRUE {
                    "open"
                } else {
                    "closed"
                }))
            }),
            call("delegatesFocus", |web, this, _| {
                option(web, this, |options| options.delegates_focus.into())
            }),
            call("clonable", |web, this, _| {
                option(web, this, |options| options.clonable.into())
            }),
            call("serializable", |web, this, _| {
                option(web, this, |options| options.serializable.into())
            }),
            call("slotAssignment", |web, this, _| {
                let manual = option(web, this, |options| options.manual_slots.into())?;
                Ok(web.text(if manual == Value::TRUE {
                    "manual"
                } else {
                    "named"
                }))
            }),
            call("host", |web, this, _| {
                let node = web.node(this);
                let shadow = node.as_shadow().expect("the interface was checked");
                Ok(web.wrap(shadow.host))
            }),
            both(
                "innerHTML",
                |web, this, _| {
                    let marks = |node: NodeRef| web.marks_registry(node);
                    let root = web.node(this);
                    let markup = html::inner_html_with(root, true, &|_| false, &|_| false, &marks);
                    Ok(web.text(&markup))
                },
                |web, this, args| {
                    let root = web.node(this);
                    let host = root.as_shadow().expect("the interface was checked").host;
                    let sink = "ShadowRoot innerHTML";
                    let markup =
                        web.compliant_for(root, args[0], crate::trusted::Trust::Html, sink)?;
                    let fragment = web.parse_fragment_in(host, root, &markup)?;
                    web.replace_all(root, Some(fragment));
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "HTMLSlotElement",
        &[
            call("assignedNodes", |web, this, args| {
                assigned(web, this, args[0], false)
            }),
            call("assignedElements", |web, this, args| {
                assigned(web, this, args[0], true)
            }),
            call("assign", assign),
        ],
    ),
    (
        "Element Text CDATASection",
        &[call("assignedSlot", |web, this, _| {
            let slot = assigned_slot(web.node(this)).filter(|slot| {
                let root = crate::node::root(*slot);
                root.as_shadow()
                    .is_some_and(|shadow| shadow.options.get().open)
            });
            Ok(web.wrap_or_null(slot))
        })],
    ),
];
