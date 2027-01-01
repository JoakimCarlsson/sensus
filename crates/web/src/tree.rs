//! Changes of the tree with everything that follows from them.

use crate::custom::{Callback, Registry};
use crate::info::info;
use crate::node::{index_of, is_connected, root, with_shadows};
use crate::observer::Change;
use crate::web::Web;
use dom::{Attribute, Kind, Node, NodeRef, Tree};
use gc::{Gc, List};
use js::value::{Result, Value};

/// Fails because a node cannot go where it should.
fn refuse(web: &Web, message: &str) -> js::value::Thrown {
    web.fail_dom("HierarchyRequestError", message)
}

/// Reports whether a node has an element after it, or is one.
fn has_after(node: Option<NodeRef>, kind: Kind) -> bool {
    std::iter::successors(node, |node| node.next()).any(|node| node.kind() == kind)
}

impl Web {
    /// Checks whether a node can be inserted before a child, or in its place.
    pub(crate) fn check_insert(
        &self,
        parent: NodeRef,
        node: NodeRef,
        child: Option<NodeRef>,
        replaces: bool,
    ) -> Result<()> {
        if !matches!(
            parent.kind(),
            Kind::Document | Kind::Fragment | Kind::Shadow | Kind::Element
        ) {
            return Err(refuse(self, "This node type does not support this method"));
        }
        if contains_host(node, parent) {
            return Err(refuse(self, "The new child element contains the parent"));
        }
        if child.is_some_and(|child| child.parent() != Some(parent)) {
            let message =
                "The node before which the new node is to be inserted is not a child of this node";
            return Err(self.fail_dom("NotFoundError", message));
        }
        let in_document = parent.kind() == Kind::Document;
        let fits = match node.kind() {
            Kind::Fragment | Kind::Shadow | Kind::Element | Kind::Comment | Kind::Instruction => {
                true
            }
            Kind::Text | Kind::CData => !in_document,
            Kind::Doctype => in_document,
            _ => false,
        };
        if !fits {
            return Err(refuse(self, "Nodes of this type may not be inserted here"));
        }
        if !in_document {
            return Ok(());
        }
        let other = |kind: Kind| {
            parent
                .children()
                .any(|known| known.kind() == kind && !(replaces && Some(known) == child))
        };
        let next = if replaces {
            child.and_then(|child| child.next())
        } else {
            child
        };
        let is_bad = match node.kind() {
            Kind::Fragment | Kind::Shadow => {
                let count = |kind| node.children().filter(|node| node.kind() == kind).count();
                let elements = count(Kind::Element);
                elements > 1
                    || count(Kind::Text) + count(Kind::CData) > 0
                    || (elements == 1 && (other(Kind::Element) || has_after(next, Kind::Doctype)))
            }
            Kind::Element => other(Kind::Element) || has_after(next, Kind::Doctype),
            Kind::Doctype => {
                let mut before = parent.children().take_while(|known| Some(*known) != child);
                other(Kind::Doctype) || before.any(|node| node.kind() == Kind::Element)
            }
            _ => false,
        };
        if is_bad {
            let message = "Only one element and one doctype are allowed on a document";
            return Err(refuse(self, message));
        }
        Ok(())
    }

    /// Inserts a node before a child, or last.
    ///
    /// # Errors
    ///
    /// Fails when the node cannot go there.
    pub fn insert(&self, parent: NodeRef, node: NodeRef, child: Option<NodeRef>) -> Result<()> {
        self.check_insert(parent, node, child, false)?;
        let child = if child == Some(node) {
            node.next()
        } else {
            child
        };
        self.insert_now(parent, node, child, true);
        Ok(())
    }

    /// Puts a node in the place of a child.
    ///
    /// # Errors
    ///
    /// Fails when the node cannot go there.
    pub fn replace(&self, parent: NodeRef, node: NodeRef, child: NodeRef) -> Result<()> {
        self.check_insert(parent, node, Some(child), true)?;
        let mut next = child.next();
        if next == Some(node) {
            next = node.next();
        }
        let previous = child.previous();
        let mut removed = Vec::new();
        if child.parent().is_some() {
            removed.push(child);
            self.remove_quietly(child);
        }
        let added = self.insert_now(parent, node, next, false);
        self.record_children(parent, &added, &removed, previous, next);
        Ok(())
    }

    /// Replaces all children by a node, or by nothing.
    pub fn replace_all(&self, parent: NodeRef, node: Option<NodeRef>) {
        let removed = List::from_vec(&self.heap, parent.children().collect());
        for child in removed.iter() {
            self.remove_quietly(*child);
        }
        let added = match node {
            Some(node) => self.insert_now(parent, node, None, false),
            None => List::new(&self.heap),
        };
        self.record_children(parent, &added, &removed, None, None);
    }

    /// Tells observers about children that came or went.
    pub(crate) fn record_children(
        &self,
        parent: NodeRef,
        added: &[NodeRef],
        removed: &[NodeRef],
        previous: Option<NodeRef>,
        next: Option<NodeRef>,
    ) {
        if added.is_empty() && removed.is_empty() {
            return;
        }
        let change = Change::Children {
            added,
            removed,
            previous,
            next,
        };
        self.record(parent, change);
    }

    /// Inserts a node, or what a fragment holds, that may go there. Returns what
    /// was inserted.
    fn insert_now(
        &self,
        parent: NodeRef,
        node: NodeRef,
        child: Option<NodeRef>,
        records: bool,
    ) -> List<'_, NodeRef> {
        let is_fragment = matches!(node.kind(), Kind::Fragment | Kind::Shadow);
        let nodes = if is_fragment {
            node.children().collect()
        } else {
            vec![node]
        };
        let nodes = List::from_vec(&self.heap, nodes);
        if nodes.is_empty() {
            return nodes;
        }
        if is_fragment {
            for child in nodes.iter() {
                self.remove_quietly(*child);
            }
            self.record_children(node, &[], &nodes, None, None);
        }
        if let Some(child) = child {
            self.shift_ranges(parent, index_of(child), nodes.len() as u32);
        }
        let previous = match child {
            Some(child) => child.previous(),
            None => parent.last(),
        };
        for node in nodes.iter() {
            self.adopt(*node, parent.owner());
            parent.insert(*node, child);
            self.child_moved(parent, *node);
            self.tell(|watcher| watcher.node_added(self, *node));
        }
        if self.has_shadows.get() {
            let top = root(parent);
            nodes.iter().for_each(|node| self.slots_moved(top, *node));
        }
        let previous = previous.filter(|previous| *previous != node);
        if records {
            self.record_children(parent, &nodes, &[], previous, child);
        }
        self.children_changed(parent);
        if !is_connected(parent) {
            crate::form::settle_inserted(self, parent, &nodes);
        }
        if is_connected(parent) {
            let mut all = List::new(&self.heap);
            for node in nodes.iter() {
                for inner in with_shadows(*node) {
                    if inner.kind() == Kind::Element {
                        all.push(inner);
                    }
                }
            }
            for node in all.iter() {
                match info(*node).and_then(|info| info.definition.get()) {
                    Some(_) => self.tell_custom(*node, Callback::Connected, &[]),
                    None => self.try_upgrade(*node),
                }
            }
            for node in all.iter() {
                self.element_connected(*node);
            }
            crate::form::settle_checked(self, &all);
            crate::details::settle_inserted(self, &all);
        }
        self.settle_faces();
        nodes
    }

    /// Takes a node out of its parent.
    pub fn remove(&self, node: NodeRef) {
        let Some(parent) = node.parent() else { return };
        let (previous, next) = (node.previous(), node.next());
        self.remove_quietly(node);
        self.record_children(parent, &[], &[node], previous, next);
    }

    /// Takes a node out without telling observers of the parent.
    fn remove_quietly(&self, node: NodeRef) {
        let Some(parent) = node.parent() else { return };
        self.cut_ranges(node, parent);
        self.move_iterators(node);
        let was_connected = is_connected(parent);
        self.keep_watching(node, parent);
        self.child_moved(parent, node);
        let top = self.has_shadows.get().then(|| root(parent));
        node.detach();
        if self.has_parsed_owners.get() {
            crate::form::leave_owners(node);
        }
        if let Some(top) = top {
            self.slots_moved(top, node);
        }
        self.tell(|watcher| watcher.node_removed(self, node, parent));
        self.children_changed(parent);
        if !was_connected {
            self.settle_faces();
            return;
        }
        let all: Vec<NodeRef> = with_shadows(node)
            .filter(|node| node.kind() == Kind::Element)
            .collect();
        let all = List::from_vec(&self.heap, all);
        for node in all.iter() {
            self.element_disconnected(*node, parent);
            self.tell_custom(*node, Callback::Disconnected, &[]);
        }
        self.settle_faces();
    }

    /// Makes the objects of a node, its descendants and their attributes in the
    /// realm they were made in, which they keep when they move to a document of
    /// another one.
    fn keep_realms(&self, node: NodeRef) {
        let moved = List::from_vec(&self.heap, with_shadows(node).collect());
        for inner in moved.iter().copied() {
            self.wrapper(inner);
            let Some(element) = inner.as_element() else {
                continue;
            };
            let attributes = element.attributes().clone();
            for attribute in &attributes {
                self.wrapper(self.attr_node(inner, attribute));
            }
        }
    }

    /// Moves a node into a document and out of its parent.
    pub fn adopt(&self, node: NodeRef, document: NodeRef) {
        let old = node.owner();
        self.remove(node);
        if old == document {
            return;
        }
        if self.realm_for(old).global != self.realm_for(document).global {
            self.keep_realms(node);
        }
        for inner in with_shadows(node) {
            if let Some(shadow) = inner.any_shadow() {
                shadow.adopt(&self.heap, document);
            }
        }
        node.adopt(&self.heap, document);
        let was_shown = self.global_for(old).is_some();
        let moved = List::from_vec(&self.heap, with_shadows(node).collect());
        for inner in moved.iter() {
            self.rebind_adopted(*inner, was_shown);
        }
        let all: Vec<NodeRef> = with_shadows(node)
            .filter(|node| info(*node).is_some())
            .collect();
        let all = List::from_vec(&self.heap, all);
        let documents = [self.wrap(old), self.wrap(document)];
        for node in all.iter() {
            for attr in &*self.info(*node).attrs.borrow() {
                attr.adopt(&self.heap, document);
            }
            self.tell_custom(*node, Callback::Adopted, &documents);
        }
    }

    /// Copies a node the way programs do.
    pub fn clone_tree(&self, node: NodeRef, document: NodeRef, deep: bool) -> NodeRef {
        self.clone_into_registry(node, document, deep, None)
    }

    /// Copies a node, giving `fallback` to the copies of elements that have no
    /// registry of custom elements.
    pub fn clone_into_registry(
        &self,
        node: NodeRef,
        document: NodeRef,
        deep: bool,
        fallback: Option<Gc<Registry>>,
    ) -> NodeRef {
        let copy = self.clone_one(node, document, fallback);
        let owner = if copy.kind() == Kind::Document {
            copy
        } else {
            document
        };
        let mut stack = List::new(&self.heap);
        stack.push((node, copy));
        let mut fallbacks = vec![fallback];
        while let Some((from, to)) = stack.pop() {
            let fallback = fallbacks.pop().flatten();
            if deep || from != node {
                for child in from.children() {
                    let made = self.clone_one(child, owner, fallback);
                    to.append(made);
                    stack.push((child, made));
                    fallbacks.push(fallback);
                }
            }
            let inner = from.as_element().and_then(|element| element.inner.get());
            let Some(inner) = inner else { continue };
            if let Some(shadow) = inner.as_shadow() {
                if shadow.options.get().clonable {
                    let made = Node::attach_shadow(&self.heap, to, shadow.options.get());
                    let registry = self.copy_shadow_registry(inner, made);
                    for child in inner.children() {
                        let copy = self.clone_one(child, owner, registry);
                        made.append(copy);
                        stack.push((child, copy));
                        fallbacks.push(registry);
                    }
                }
            } else if deep
                && let Some(target) = to.as_element().and_then(|element| element.inner.get())
            {
                for child in inner.children() {
                    let copy = self.clone_one(child, target.owner(), None);
                    target.append(copy);
                    stack.push((child, copy));
                    fallbacks.push(None);
                }
            }
        }
        copy
    }

    /// Gives the copy of a shadow root the registry of the original, and
    /// returns the one the copies of its content fall back to.
    fn copy_shadow_registry(&self, from: NodeRef, to: NodeRef) -> Option<Gc<Registry>> {
        let registry = self.registry_of(from);
        match registry {
            Some(registry) if registry.is_scoped() => {
                self.bind_shadow(to, Some(Some(registry)));
                Some(registry)
            }
            Some(_) => self
                .document_registry(to.owner())
                .filter(|registry| !registry.is_scoped()),
            None => {
                let is_kept = to
                    .as_shadow()
                    .is_some_and(|shadow| shadow.options.get().null_registry);
                if !is_kept && self.global_for(to.owner()).is_some() {
                    self.bind_shadow(to, Some(None));
                }
                None
            }
        }
    }

    /// Copies a node without what is below it.
    fn clone_one(
        &self,
        node: NodeRef,
        document: NodeRef,
        fallback: Option<Gc<Registry>>,
    ) -> NodeRef {
        let Some(element) = node.as_element() else {
            let copy = node.copy(&self.heap, document, false);
            if copy.kind() == Kind::Document {
                self.copy_document_info(node, copy);
            }
            return copy;
        };
        let old = info(node);
        let is = old.map_or(dom::Atom::EMPTY, |info| info.is.get());
        let registry = match self.registry_of(node) {
            Some(registry) if registry.is_scoped() => Some(registry),
            Some(_) => self
                .document_registry(document)
                .filter(|registry| !registry.is_scoped()),
            None => fallback,
        };
        let copy = self.create_element_in(
            registry,
            document,
            element.namespace,
            element.prefix.get(),
            element.local,
            is,
            false,
        );
        let target = copy.as_element().expect("just made");
        target.init_attributes(element.attributes().clone());
        if let Some(old) = old {
            let new = self.info(copy);
            *new.value.borrow_mut() = old.value.borrow().clone();
            new.checked.set(old.checked.get());
            new.is_dirty.set(old.is_dirty.get());
            new.indeterminate.set(old.indeterminate.get());
            new.is_started.set(old.is_started.get());
        }
        if copy.is_html(dom::name::img) {
            self.update_picture(copy);
        }
        if crate::media::is_media(copy) {
            self.media_connected(copy);
        }
        copy
    }

    /// Follows a change of an attribute that was made already.
    pub fn attribute_changed(
        &self,
        node: NodeRef,
        attribute: &Attribute,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        let (local, namespace) = (attribute.local, attribute.namespace);
        if (local == dom::name::popovertarget || local == dom::Atom::new("commandfor"))
            && let Some(info) = info(node)
        {
            info.invoked.set(None);
        }
        if local == dom::name::nonce
            && let Some(info) = info(node)
        {
            info.nonce.take();
        }
        let change = Change::Attribute {
            name: local,
            namespace,
            old,
        };
        if !self.roots.observers.borrow().is_empty() {
            self.record(node, change);
        }
        if info(node).is_some_and(|info| info.definition.get().is_some()) {
            let url = namespace.url();
            let list = [
                self.text(local.as_str()),
                self.optional(old),
                self.optional(new),
                self.optional(Some(url).filter(|url| !url.is_empty())),
            ];
            self.tell_custom(node, Callback::Attribute, &list);
        }
        let moves_faces = [dom::name::disabled, dom::name::form, dom::name::id];
        if namespace == dom::Namespace::None && moves_faces.contains(&local) {
            self.settle_faces();
        }
        if local == dom::name::popover && namespace == dom::Namespace::None {
            crate::front::popover_changed(self, node);
        }
        self.tell(|watcher| watcher.attribute_changed(self, node, local.as_str(), new));
        if namespace == dom::Namespace::None {
            self.attribute_follows(node, local, old, new);
        }
    }

    /// Changes or adds an attribute of an element.
    pub fn put_attribute(&self, node: NodeRef, attribute: Attribute) {
        let element = node.as_element().expect("only elements have attributes");
        let new = attribute.value.clone();
        let named = Attribute {
            value: Box::from(""),
            ..attribute.clone()
        };
        let old = element.put_attribute(attribute);
        self.attribute_changed(node, &named, old.as_deref(), Some(&new));
    }

    /// Changes an attribute without a namespace.
    pub fn set_attribute(&self, node: NodeRef, local: dom::Atom, value: &str) {
        self.put_attribute(node, Attribute::new(local, value));
    }

    /// Takes an attribute from an element. Returns whether there was one.
    pub fn drop_attribute(
        &self,
        node: NodeRef,
        namespace: dom::Namespace,
        local: dom::Atom,
    ) -> bool {
        let element = node.as_element().expect("only elements have attributes");
        let Some(removed) = element.remove_attribute(namespace, local) else {
            return false;
        };
        self.forget_attr(node, &removed);
        self.attribute_changed(node, &removed, Some(&removed.value), None);
        true
    }

    /// Changes a part of the characters of a node, given in units of UTF-16.
    pub fn replace_data(&self, node: NodeRef, start: u32, count: u32, data: &str) {
        let text = node.as_character().expect("the node has characters");
        let old = text.data().clone();
        let from = byte_at(&old, start);
        let to = byte_at(&old, start.saturating_add(count));
        let removed = crate::node::unit_count(&old[from..to]);
        let mut new = String::with_capacity(old.len() - (to - from) + data.len());
        new.push_str(&old[..from]);
        new.push_str(data);
        new.push_str(&old[to..]);
        text.set_data(new);
        self.record(node, Change::Data { old: &old });
        self.edit_ranges(node, start, removed, crate::node::unit_count(data));
        if let Some(parent) = node.parent() {
            self.children_changed(parent);
        }
    }

    /// Returns a value for a name, which is the same string for the same name.
    pub fn name_value(&self, name: &str) -> Value {
        self.key_from(name).to_value(&self.heap)
    }
}

/// Reports whether a node is around another one, looking from the contents of
/// templates and shadow trees to their hosts.
fn contains_host(node: NodeRef, inner: NodeRef) -> bool {
    if node.first().is_none()
        && node
            .as_element()
            .is_none_or(|node| node.inner.get().is_none())
    {
        return node == inner;
    }
    let mut next = Some(inner);
    while let Some(at) = next {
        if at == node {
            return true;
        }
        next = at
            .parent()
            .or_else(|| at.as_shadow().map(|shadow| shadow.host))
            .or_else(|| template_of(at, node));
    }
    false
}

/// Returns the template inside of a node whose contents a fragment is.
fn template_of(fragment: NodeRef, node: NodeRef) -> Option<NodeRef> {
    if fragment.kind() != Kind::Fragment {
        return None;
    }
    std::iter::once(node)
        .chain(node.descendants())
        .find(|node| {
            node.as_element()
                .is_some_and(|element| element.inner.get() == Some(fragment))
        })
}

/// Returns where a unit of UTF-16 starts in a text, or its end.
pub fn byte_at(text: &str, unit: u32) -> usize {
    if text.is_ascii() {
        return (unit as usize).min(text.len());
    }
    let mut units = 0;
    for (at, char) in text.char_indices() {
        if units >= unit {
            return at;
        }
        units += char.len_utf16() as u32;
    }
    text.len()
}
