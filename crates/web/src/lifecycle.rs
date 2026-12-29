//! What elements do when they come, go or change.

use crate::bind::Func;
use crate::event;
use crate::info::info;
use crate::node::is_connected;
use crate::web::Web;
use dom::{Atom, NodeRef, Tree, name};
use js::value::Value;

/// A function that does nothing, for members without effect here.
pub const NOTHING: Func = |_, _, _| Ok(Value::UNDEFINED);

impl Web {
    /// Follows an element that came into a document.
    pub fn element_connected(&self, node: NodeRef) {
        if !is_connected(node) {
            return;
        }
        if crate::script::is_script(node) {
            self.prepare_script(node);
        } else if node.is_html(name::iframe) || node.is_html(name::frame) {
            self.load_frame(node);
        } else {
            if node.is_html(name::body) || node.is_html(name::frameset) {
                event::note_body(self, node);
            }
            if node.is_html(name::meta) {
                self.meta_policy(node);
            }
            self.update_sheet(node);
            if crate::media::is_media(node) {
                self.media_connected(node);
            } else if (node.is_html(name::source) || node.is_html(name::track))
                && let Some(parent) = node.parent()
                && crate::media::is_media(parent)
            {
                self.media_children_changed(parent);
            }
            if node.is_html(name::link) {
                self.load_ahead(node);
            }
            if node.is_html(name::meta) {
                self.note_refresh(node);
                self.follow_policy(node);
            }
            let wants_focus = |own: &dom::Element| own.has_attribute(name::autofocus);
            if node.as_element().is_some_and(wants_focus) {
                self.queue_task(vec![node.erase()], |web, held| {
                    let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
                    let info = crate::document::info(node.owner());
                    if info.is_some_and(|info| info.focused.get().is_none()) {
                        web.focus(node);
                    }
                });
            }
            let is_new = info(node).is_none_or(|info| info.picture.borrow().is_none());
            if is_new && crate::picture::is_picture(node) {
                self.update_picture(node);
            } else if let Some(parent) = node.parent()
                && parent.is_html(Atom::new("picture"))
            {
                self.picture_moved(node, Some(parent));
            }
        }
    }

    /// Loads what a `link` element says will be needed soon.
    fn load_ahead(&self, node: NodeRef) {
        let read = |name| crate::form::attribute(node, name);
        let rel = read(name::rel).unwrap_or_default().to_ascii_lowercase();
        let has = |word: &str| rel.split_ascii_whitespace().any(|own| own == word);
        let kind = read(Atom::new("as")).unwrap_or_default();
        let kind = match kind.to_ascii_lowercase().as_str() {
            _ if has("modulepreload") => "script",
            "script" => "script",
            "style" => "style",
            "image" => "image",
            "font" => "font",
            "fetch" => "",
            _ if has("prefetch") => "",
            _ => return,
        };
        if !has("preload") && !has("prefetch") && !has("modulepreload") {
            return;
        }
        let href = read(name::href).filter(|href| !href.is_empty());
        let Some(url) = href.and_then(|href| self.resolve_url(node.owner(), &href)) else {
            return;
        };
        let request = self.request(node.owner(), url, kind);
        let is_followed = crate::document::info(node.owner());
        let is_followed = is_followed.is_some_and(|info| info.is_following.get());
        let request = request.made_by(match has("modulepreload") {
            true if is_followed => "other",
            true => "script",
            false => "link",
        });
        let shared = read(name::crossorigin);
        let shared = match has("modulepreload") {
            true => shared.or(Some(String::new())),
            false => shared,
        };
        let mut request = request.shared_with(shared.as_deref());
        self.guard(&mut request, node.owner(), Some(node));
        self.fetch(request, vec![node.erase()], |web, held, outcome| {
            let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
            let is_there = outcome.is_ok_and(|response| response.is_ok());
            event::fire_at(web, node, if is_there { "load" } else { "error" }, 0);
        });
    }

    /// Follows an element that left a document.
    pub fn element_disconnected(&self, node: NodeRef, parent: NodeRef) {
        self.leave_motion(node);
        crate::invoker::hide_removed(node);
        if let Some(document) = crate::document::info(node.owner())
            && document.focused.get() == Some(node)
        {
            document.focused.set(None);
        }
        if node.is_html(name::iframe) || node.is_html(name::frame) {
            self.unload_frame(node);
        } else {
            if crate::media::is_media(node) {
                self.media_disconnected(node);
            }
            self.update_sheet(node);
            if parent.is_html(Atom::new("picture")) {
                self.picture_moved(node, Some(parent));
            }
        }
    }

    /// Follows a change of the children of a node.
    pub fn children_changed(&self, parent: NodeRef) {
        if parent.is_html(name::select)
            && let Some(info) = info(parent)
        {
            info.is_dirty.set(false);
        }
        if crate::script::is_script(parent) {
            self.info(parent).is_tampered.set(true);
        }
        if crate::script::is_script(parent) && is_connected(parent) && parent.first().is_some() {
            self.prepare_script(parent);
        }
        if !parent.is_html(name::link) {
            self.update_sheet(parent);
        }
        if crate::media::is_media(parent) {
            self.media_children_changed(parent);
        }
    }

    /// Follows a change of an attribute without a namespace.
    pub fn attribute_follows(
        &self,
        node: NodeRef,
        local: Atom,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if local.as_str().starts_with("on") {
            event::handler_changed(self, node, local, new.is_some());
            return;
        }
        if let Some(info) = info(node) {
            info.linked
                .borrow_mut()
                .retain(|(known, _)| *known != local);
        }
        match local {
            name::style => {
                if let Some(new) = new
                    && let Some(info) = crate::document::info(node.owner())
                {
                    info.motion.read(new);
                }
                if let Some(info) = info(node)
                    && !self.is_writing_style.get()
                {
                    info.style.take();
                    if let Some(new) = new {
                        let wanted = crate::csp::Use::Inline {
                            kind: crate::csp::Inline::StyleAttribute,
                            nonce: "",
                            text: new,
                        };
                        self.allows(node.owner(), Some(node), wanted);
                    }
                }
            }
            name::selected if node.is_html(name::option) && old.is_none() && new.is_some() => {
                crate::select::follow_selected(self, node);
            }
            name::rel | name::href | name::disabled if node.is_html(name::link) => {
                self.update_sheet(node);
            }
            name::type_ if node.is_html(name::link) || node.is_html(name::style) => {
                self.update_sheet(node);
            }
            name::media if !node.is_html(name::source) => {
                if let Some(owned) = crate::sheets::owned(node) {
                    *owned.sheet.media.borrow_mut() =
                        css::media::MediaList::parse(new.unwrap_or(""));
                    self.sheets_changed(node.owner());
                } else {
                    self.update_sheet(node);
                }
            }
            name::slot if self.has_shadows.get() => self.slot_wish_changed(node, old),
            name::name if node.is_html(name::slot) && self.has_shadows.get() => {
                let top = crate::node::root(node);
                self.slots_moved(top, node);
            }
            name::src if crate::media::is_media(node) => {
                if new.is_some() {
                    self.load_media(node);
                }
            }
            name::loading
                if node.is_html(name::img)
                    || node.is_html(name::iframe)
                    || crate::media::is_media(node) =>
            {
                self.lazy_changed(node);
            }
            name::preload | name::autoplay if crate::media::is_media(node) => {
                self.media_wishes_changed(node);
            }
            name::src if node.is_html(name::track) => self.track_source_changed(node),
            name::href | name::crossorigin if crate::picture::is_svg_image(node) => {
                self.update_picture(node);
            }
            name::src | name::type_
                if crate::picture::is_picture(node) && !node.is_html(name::img) =>
            {
                self.update_picture(node);
            }
            _ if local.as_str() == "data" && node.is_html(name::object) => {
                self.update_picture(node);
            }
            name::src
            | name::srcset
            | name::sizes
            | name::crossorigin
            | name::referrerpolicy
            | name::media
            | name::type_
                if node.is_html(name::img) || node.is_html(name::source) =>
            {
                let has_changed = old != new || local == name::src;
                if has_changed {
                    self.picture_moved(node, node.parent());
                }
            }
            name::width | name::height if node.is_html(name::canvas) => self.canvas_resized(node),
            name::src | name::srcdoc
                if (node.is_html(name::iframe) || node.is_html(name::frame))
                    && is_connected(node) =>
            {
                self.load_frame(node);
            }
            name::src if node.is_html(name::script) && old.is_none() && is_connected(node) => {
                self.prepare_script(node);
            }
            _ => {}
        }
    }

    /// Tells a media element that a `source` element was moved into or out of
    /// it.
    fn source_moved(&self, parent: NodeRef, node: NodeRef) {
        if node.is_html(name::source) && crate::media::is_media(parent) {
            self.media_children_changed(parent);
        }
    }

    /// Moves a node without taking it out of its tree.
    pub fn move_now(&self, parent: NodeRef, node: NodeRef, child: Option<NodeRef>) {
        let Some(old) = node.parent() else { return };
        let (previous, next) = (node.previous(), node.next());
        self.cut_ranges(node, old);
        self.child_moved(old, node);
        node.detach();
        self.source_moved(old, node);
        self.record(
            old,
            crate::observer::Change::Children {
                added: &[],
                removed: &[node],
                previous,
                next,
            },
        );
        if let Some(child) = child {
            self.shift_ranges(parent, crate::node::index_of(child), 1);
        }
        let previous = match child {
            Some(child) => child.previous(),
            None => parent.last(),
        };
        parent.insert(node, child);
        self.child_moved(parent, node);
        self.source_moved(parent, node);
        self.record(
            parent,
            crate::observer::Change::Children {
                added: &[node],
                removed: &[],
                previous,
                next: child,
            },
        );
        if is_connected(parent) {
            for inner in self.hold(crate::node::with_shadows(node).collect()).iter() {
                self.tell_custom(*inner, crate::custom::Callback::Moved, &[]);
            }
        }
    }
}
