//! `content-visibility`: content that is laid out but not seen, some of it only
//! while it is far from the view.

use crate::document::info;
use crate::event::{self, Target, flag};
use crate::idl::Interface;
use crate::node::{contains_with_shadows, is_connected, length_of, root};
use crate::range::compare;
use crate::web::Web;
use css::style::Style;
use css::{Property, Word};
use dom::{Kind, Namespace, NodeRef, Tree, name};
use layout::tree::{BoxId, LayoutBox, flag as box_flag};
use std::cmp::Ordering;

/// How far from the view content is seen as near.
const MARGIN: &str = "150%";

/// How often the elements near the view are looked for before a picture, as those
/// that are not skipped anymore move others.
const MOST_ROUNDS: usize = 4;

/// The elements that are boxes even in lines.
const REPLACED: [dom::Atom; 7] = [
    name::canvas,
    name::embed,
    name::iframe,
    name::img,
    name::input,
    name::object,
    name::video,
];

/// Reports whether what an element with a style holds can be skipped: it is not
/// a part of lines or of a table.
fn can_skip(node: NodeRef, style: &Style) -> bool {
    let is_html = node
        .as_element()
        .is_some_and(|own| own.namespace == Namespace::Html);
    match style.word(Property::DISPLAY) {
        Word::INLINE => !is_html || REPLACED.iter().any(|local| node.is_html(*local)),
        Word::NONE
        | Word::CONTENTS
        | Word::TABLE_ROW
        | Word::TABLE_ROW_GROUP
        | Word::TABLE_HEADER_GROUP
        | Word::TABLE_FOOTER_GROUP
        | Word::TABLE_COLUMN
        | Word::TABLE_COLUMN_GROUP => false,
        _ => true,
    }
}

impl Web {
    /// Reports whether what is in an element is not seen because of its
    /// `content-visibility`.
    pub fn is_skipping(&self, node: NodeRef, style: &Style) -> bool {
        match style.word(Property::CONTENT_VISIBILITY) {
            Word::HIDDEN => can_skip(node, style),
            Word::AUTO => {
                let is_all = self.is_unseen.get()
                    || self.shows_all.get()
                    || self.device.get().is_print
                    || crate::info::info(node).and_then(|own| own.is_near.get()) == Some(true);
                !is_all && can_skip(node, style) && !self.is_minded(node)
            }
            _ => false,
        }
    }

    /// Reports whether the user or the page cares about something in an element:
    /// it has the focus, is selected or in front of the page.
    fn is_minded(&self, node: NodeRef) -> bool {
        let Some(own) = info(node.owner()) else {
            return false;
        };
        let has =
            |found: Option<NodeRef>| found.is_some_and(|found| contains_with_shadows(node, found));
        if has(own.focused.get()) || has(own.fullscreen.get()) {
            return true;
        }
        if let Some((anchor, focus)) = self.selected(node.owner())
            && anchor != focus
            && root(anchor.0) == root(node)
            && root(focus.0) == root(node)
        {
            let (start, end) = match compare(anchor, focus) {
                Ordering::Greater => (focus, anchor),
                _ => (anchor, focus),
            };
            let is_before = compare(end, (node, 0)) != Ordering::Greater;
            let is_after = compare(start, (node, length_of(node))) != Ordering::Less;
            if !is_before && !is_after {
                return true;
            }
        }
        std::iter::once(node)
            .chain(node.descendants())
            .any(|inside| {
                let own = crate::info::info(inside);
                own.is_some_and(|own| own.is_modal.get() || own.is_popover_open.get())
            })
    }

    /// Returns the nearest element around a node whose content is not seen
    /// because of its `content-visibility`.
    pub fn skipper_around(&self, node: NodeRef) -> Option<NodeRef> {
        let mut at = crate::scene::shown_parent(self, node);
        while let Some(around) = at.filter(|around| around.kind() == Kind::Element) {
            if self.is_skipping(around, &self.style_of(around)) {
                return Some(around);
            }
            at = crate::scene::shown_parent(self, around);
        }
        None
    }

    /// Reports whether an element is shown well enough to have the focus. What
    /// is only skipped for being far away is seen once it has it.
    pub fn may_focus(&self, node: NodeRef) -> bool {
        if !self.is_rendered(node) || self.is_inert(node) {
            return false;
        }
        let mut at = self.skipper_around(node);
        while let Some(around) = at {
            let style = self.style_of(around);
            if style.word(Property::CONTENT_VISIBILITY) == Word::HIDDEN {
                return false;
            }
            at = self.skipper_around(around);
        }
        true
    }

    /// Shows what is only skipped for being far away around a node, until the
    /// next picture. Returns whether nothing keeps the node from being seen.
    pub fn unskip_around(&self, node: NodeRef) -> bool {
        while let Some(around) = self.skipper_around(node) {
            let style = self.style_of(around);
            if style.word(Property::CONTENT_VISIBILITY) == Word::HIDDEN {
                return false;
            }
            self.info(around).is_near.set(Some(true));
            around.touch_shown();
        }
        true
    }

    /// Finds out which elements with `content-visibility: auto` are near the
    /// view, and tells programs what changed.
    pub fn settle_skipping(&self, document: NodeRef) {
        if self.is_unseen.get() {
            return;
        }
        let Some(own) = info(document) else { return };
        if own.view.borrow().is_none() {
            let _ = self.view_of(document);
        }
        if !css::parse::may_skip() {
            return;
        }
        let mut found = Vec::new();
        for _ in 0..MOST_ROUNDS {
            let Some((_, view)) = self.view_of(document) else {
                return;
            };
            let is_asked =
                |own: &&LayoutBox| own.style.word(Property::CONTENT_VISIBILITY) == Word::AUTO;
            let boxes = view.tree.boxes.iter().filter(is_asked);
            let nodes = boxes.filter_map(|own| own.node);
            found = nodes.filter(|node| node.kind() == Kind::Element).collect();
            let mut decided = Vec::new();
            for node in &found {
                if self.skipper_around(*node).is_some() {
                    continue;
                }
                let style = self.style_of(*node);
                let items = style.get(Property::OVERFLOW_CLIP_MARGIN).items();
                let more = items.iter().find_map(|item| item.resolve(0.0));
                let more = more.filter(|more| *more > 0.0);
                let is_near = self.is_around_view(*node, MARGIN)
                    || more.is_some_and(|more| self.is_around_view(*node, &format!("{more}px")));
                if self.info(*node).is_near.get() != Some(is_near) {
                    decided.push((*node, is_near));
                }
            }
            for (node, is_near) in &decided {
                self.info(*node).is_near.set(Some(*is_near));
                node.touch_shown();
            }
            if decided.is_empty() {
                break;
            }
        }
        for node in &found {
            if self.info(*node).is_near.get().is_some() {
                self.tell_skipping(*node);
            }
        }
        let mut known = own.skipping.borrow_mut();
        for node in known.iter().filter(|node| !found.contains(node)) {
            let own = self.info(*node);
            if own.is_near.replace(None).is_some() {
                node.touch_shown();
            }
            own.was_skipping.set(None);
        }
        known.retain(|node| {
            is_connected(*node) && self.info(*node).remembered.get() != (None, None)
        });
        known.extend(found);
    }

    /// Tells an element in a task that its content is skipped or not anymore, if
    /// it was not told so before.
    fn tell_skipping(&self, node: NodeRef) {
        let is_skipping = self.is_skipping(node, &self.style_of(node));
        let before = self.info(node).was_skipping.replace(Some(is_skipping));
        if before == Some(is_skipping) {
            return;
        }
        self.queue_task(vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
            if !is_connected(node) {
                return;
            }
            web.in_realm(web.realm_for(node), || {
                let interface = Interface::named("ContentVisibilityAutoStateChangeEvent");
                let kind = "contentvisibilityautostatechange";
                let fields = [("skipped", is_skipping.into())];
                let made = event::new_event(web, interface, kind, flag::BUBBLES, &fields);
                event::dispatch_to(web, Target::Node(node), made, None);
            });
        });
    }

    /// Remembers the sizes of the content of elements that is seen now, for when
    /// it is skipped, if their styles ask for that.
    pub fn remember_sizes(&self) {
        if !css::parse::may_skip() || self.is_unseen.get() {
            return;
        }
        for global in self.all_globals().iter().copied() {
            let scope = self.scope_of(global);
            if let Some(scope) = scope.filter(|scope| scope.window.is_some()) {
                self.heap.pause(|| self.remember_sizes_in(scope.document()));
            }
        }
    }

    /// Does that for a document, while the heap must not be collected.
    fn remember_sizes_in(&self, document: NodeRef) {
        let Some((_, view)) = self.view_of(document) else {
            return;
        };
        let Some(own) = info(document) else { return };
        let mut known = own.skipping.borrow_mut();
        for node in known.iter().filter(|node| !is_connected(**node)) {
            self.info(*node).remembered.set((None, None));
        }
        for (number, own) in view.tree.boxes.iter().enumerate() {
            let asks = |property: Property| {
                let items = own.style.get(property).items();
                items.iter().any(|item| item.is(Word::AUTO))
            };
            let asks = (
                asks(Property::CONTAIN_INTRINSIC_WIDTH),
                asks(Property::CONTAIN_INTRINSIC_HEIGHT),
            );
            let is_own = own.pseudo.is_none() && !own.is(box_flag::ANONYMOUS);
            let node = own.node.filter(|node| node.kind() == Kind::Element);
            let Some(node) = node.filter(|_| is_own) else {
                continue;
            };
            let has_some = || {
                let known = crate::info::info(node).map(|own| own.remembered.get());
                known.is_some_and(|known| known != (None, None))
            };
            let is_wanted = asks.0 || asks.1 || has_some();
            if !is_wanted || own.is(box_flag::SKIPS) || own.is_inline_box() {
                continue;
            }
            if self.skipper_around(node).is_some() {
                continue;
            }
            let (mut width, mut height) = (0.0_f64, 0.0_f64);
            for spot in view.spots_of(BoxId(number as u32)) {
                let fragment = &view.spot(spot).fragment;
                let size = fragment.content_box().size;
                let (own_width, own_height) = (size.width.to_f64(), size.height.to_f64());
                match fragment.axes.is_vertical {
                    true => (width, height) = (width + own_width, height.max(own_height)),
                    false => (width, height) = (width.max(own_width), height + own_height),
                }
            }
            let sizes = (asks.0.then_some(width), asks.1.then_some(height));
            let is_vertical = matches!(
                own.style.word(Property::WRITING_MODE),
                Word::VERTICAL_LR | Word::VERTICAL_RL | Word::SIDEWAYS_LR | Word::SIDEWAYS_RL
            );
            let sizes = if is_vertical {
                (sizes.1, sizes.0)
            } else {
                sizes
            };
            self.info(node).remembered.set(sizes);
            if !known.contains(&node) {
                known.push(node);
            }
        }
    }
}
