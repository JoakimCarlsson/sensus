//! Scroll anchoring: when a page is laid out again, scroll containers are
//! moved so that what was seen in them stays where it was.

use crate::boxes::{SCROLL_PADDINGS, Scroller, sides_of};
use crate::document::root_element;
use crate::scene::Scene;
use crate::web::Web;
use css::{Property, Word};
use dom::{Kind, NodeRef};
use layout::View;
use layout::view::pixels;

/// The properties that, changed on the way from the anchor to its scroll
/// container, keep the container where it is.
const DECIDING: [Property; 20] = [
    Property::MARGIN_TOP,
    Property::MARGIN_RIGHT,
    Property::MARGIN_BOTTOM,
    Property::MARGIN_LEFT,
    Property::PADDING_TOP,
    Property::PADDING_RIGHT,
    Property::PADDING_BOTTOM,
    Property::PADDING_LEFT,
    Property::TOP,
    Property::RIGHT,
    Property::BOTTOM,
    Property::LEFT,
    Property::POSITION,
    Property::TRANSFORM,
    Property::WIDTH,
    Property::HEIGHT,
    Property::MIN_WIDTH,
    Property::MIN_HEIGHT,
    Property::MAX_WIDTH,
    Property::MAX_HEIGHT,
];

/// A scroll container as it was laid out, with what of it was seen.
struct Seen<'v> {
    /// The layout.
    view: &'v View,
    /// The spot of the container.
    port: u32,
    /// The axis blocks follow each other on: 0 across, 1 down.
    axis: usize,
    /// Whether they follow each other towards the low end of the axis.
    is_reversed: bool,
    /// The first and last place on the axis that was seen.
    window: (f64, f64),
}

impl Seen<'_> {
    /// Returns where a box starts and ends on the axis, from the corner of what
    /// the container shows if nothing is scrolled.
    fn span(&self, number: u32) -> (f64, f64) {
        let mut at = number;
        let mut start = 0.0;
        while at != self.port && at != 0 {
            let offset = &self.view.spot(at).at;
            start += match self.axis {
                0 => offset.x.to_f64(),
                _ => offset.y.to_f64(),
            };
            at = self.view.spot(at).parent;
        }
        let port = pixels(&self.view.spot(self.port).fragment.padding_box());
        start -= port[self.axis];
        let size = self.view.spot(number).fragment.size;
        let length = match self.axis {
            0 => size.width.to_f64(),
            _ => size.height.to_f64(),
        };
        (start, start + length)
    }

    /// Returns the side of a box that comes first where blocks follow each
    /// other.
    fn edge(&self, number: u32) -> f64 {
        let (start, end) = self.span(number);
        if self.is_reversed { end } else { start }
    }

    /// Reports whether an element that is an ancestor of the node of a box
    /// opted out of anchoring below the container, which text of inline boxes
    /// need as their boxes are not inside the boxes of those elements.
    fn is_opted_out(&self, number: u32) -> bool {
        let port = self.node(self.port);
        let mut node = self.node(number).and_then(|node| node.parent());
        while let Some(parent) = node.filter(|parent| Some(*parent) != port) {
            if let Some(at) = self.view.first_spot(parent)
                && self
                    .view
                    .style(at)
                    .get(Property::OVERFLOW_ANCHOR)
                    .is(Word::NONE)
            {
                return true;
            }
            node = parent.parent();
        }
        false
    }

    /// Returns the node of a box.
    fn node(&self, number: u32) -> Option<NodeRef> {
        self.view.tree[self.view.spot(number).fragment.id].node
    }

    /// Finds the box to hold on to among those inside of another one: the first
    /// that is seen as a whole, or the deepest of the first that is seen in
    /// part. Only nodes that are still shown in `now` are taken.
    fn choose(&self, around: u32, now: &View) -> Option<u32> {
        let mut number = around + 1;
        while number < self.view.spot(around).end {
            let next = self.view.spot(number).end.max(number + 1);
            let style = self.view.style(number);
            let is_excluded = style.get(Property::OVERFLOW_ANCHOR).is(Word::NONE)
                || matches!(style.word(Property::POSITION), Word::FIXED | Word::STICKY)
                || self.is_opted_out(number);
            let is_passing = self.view.spot(number).end > number + 1 && self.node(number).is_none();
            if is_passing && !is_excluded {
                if let Some(found) = self.choose(number, now) {
                    return Some(found);
                }
            } else if !is_excluded {
                let (start, end) = self.span(number);
                let is_seen = end > self.window.0 && start < self.window.1;
                let is_whole = start >= self.window.0 && end <= self.window.1;
                let is_known = self
                    .node(number)
                    .is_some_and(|node| now.first_spot(node).is_some());
                let size = self.view.spot(number).fragment.size;
                let is_collapsed = self
                    .node(number)
                    .is_some_and(|node| node.kind() == Kind::Text)
                    && (size.width.to_f64() <= 0.0 || size.height.to_f64() <= 0.0);
                let occupies = end > start && !is_collapsed;
                if is_seen && is_whole && is_known && occupies {
                    return Some(number);
                }
                let spills = self.view.spot(number).fragment.spill.size;
                if (is_seen || [spills.width, spills.height][self.axis].to_f64() > end - start)
                    && !self.view.is_scroller(number)
                    && let Some(found) = self.choose(number, now)
                {
                    return Some(found);
                }
                if is_seen && is_known && occupies {
                    return Some(number);
                }
            }
            number = next;
        }
        None
    }

    /// Reports whether styles that decide about anchoring changed between a
    /// box and the container.
    fn has_changed(&self, anchor: u32, now: &View) -> bool {
        let mut at = anchor;
        loop {
            if let Some(number) = self.node(at).and_then(|node| now.first_spot(node)) {
                let (before, after) = (self.view.style(at), now.style(number));
                if DECIDING
                    .iter()
                    .any(|property| before.get(*property) != after.get(*property))
                {
                    return true;
                }
            }
            if at == self.port || at == 0 {
                return false;
            }
            at = self.view.spot(at).parent;
        }
    }
}

impl Web {
    /// Moves the scroll containers of a document that was laid out anew by as
    /// much as what was seen in them moved since it was laid out before.
    pub fn anchor_scrolls(&self, scene: &Scene, before: &View, now: &View) {
        let info = scene.info();
        let mut ports = Vec::new();
        if info.scroll.get() != (0.0, 0.0) {
            ports.push(Scroller::Window(scene.document));
        }
        ports.extend(
            info.scrolled
                .borrow()
                .iter()
                .map(|node| Scroller::Element(*node)),
        );
        let focused = info.focused.get();
        for what in ports {
            let (target, old_port, new_port, scroll) = match what {
                Scroller::Window(document) => (document, Some(0), Some(0), info.scroll.get()),
                Scroller::Element(node) => (
                    node,
                    before.first_spot(node).filter(|at| before.is_scroller(*at)),
                    now.first_spot(node).filter(|at| now.is_scroller(*at)),
                    self.info(node).scroll.get(),
                ),
            };
            let (Some(old_port), Some(new_port)) = (old_port, new_port) else {
                continue;
            };
            let root = match what {
                Scroller::Window(document) => root_element(document),
                Scroller::Element(node) => Some(node),
            };
            let Some(style) = root
                .and_then(|root| now.first_spot(root))
                .map(|number| now.style(number))
            else {
                continue;
            };
            if style.get(Property::OVERFLOW_ANCHOR).is(Word::NONE) {
                continue;
            }
            let flow = style.flow();
            let axis = usize::from(!flow.is_vertical);
            let offset = [scroll.0, scroll.1][axis];
            if offset == 0.0 {
                continue;
            }
            let port = pixels(&before.spot(old_port).fragment.padding_box());
            let paddings = sides_of(style, &SCROLL_PADDINGS, (port[2], port[3]));
            let (low, high) = match axis {
                0 => (paddings[3], paddings[1]),
                _ => (paddings[0], paddings[2]),
            };
            let seen = Seen {
                view: before,
                port: old_port,
                axis,
                is_reversed: flow.side(0) == 1,
                window: (offset + low, offset + port[axis + 2] - high),
            };
            let held = focused
                .filter(|node| now.first_spot(*node).is_some())
                .and_then(|node| before.first_spot(node))
                .filter(|at| *at > old_port && *at < before.spot(old_port).end)
                .filter(|at| {
                    let up = |at: &u32| Some(before.spot(*at).parent).filter(|at| *at > old_port);
                    !std::iter::successors(Some(*at), up)
                        .any(|at| before.style(at).word(Property::POSITION) == Word::FIXED)
                })
                .filter(|at| {
                    let (start, end) = seen.span(*at);
                    end > seen.window.0 && start < seen.window.1
                });
            let Some(anchor) = held.or_else(|| seen.choose(old_port, now)) else {
                continue;
            };
            let Some((first, found)) = seen
                .node(anchor)
                .and_then(|node| Some((before.first_spot(node)?, now.first_spot(node)?)))
            else {
                continue;
            };
            if seen.has_changed(anchor, now) {
                continue;
            }
            let after = Seen {
                view: now,
                port: new_port,
                ..seen
            };
            let moved = after.edge(found) - seen.edge(first);
            if moved.abs() < 0.5 {
                continue;
            }
            let mut to = scroll;
            match axis {
                0 => to.0 += moved.round(),
                _ => to.1 += moved.round(),
            }
            self.put_scroll(what, to);
            let mut waiting = info.scroll_events.borrow_mut();
            if !waiting.contains(&target) {
                waiting.push(target);
            }
            self.want_frame();
        }
    }
}
