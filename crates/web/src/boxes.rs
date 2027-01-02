//! Where elements are in the window, how large they are and how far they are
//! scrolled.

use crate::bind::{Class, both, call};
use crate::document::{Aim, body_of, info, root_element};
use crate::event::{self, Target, flag as event_flag};
use crate::idl::Interface;
use crate::node::is_text;
use crate::range::{compare, range};
use crate::scene::{Scene, shown_parent};
use crate::sheets::{Seen, is_quirky};
use crate::snap::Way;
use crate::tree::byte_at;
use crate::web::Web;
use css::cascade::PseudoKey;
use css::container::ScrollState;
use css::style::Style;
use css::{Property, Word};
use dom::{FastMap, Kind, NodeRef, Tree, name};
use js::object::Obj;
use js::value::{Result, Value};
use layout::tree::{Kind as BoxKind, Page, flag};
use layout::view::{origin, own_transform, pixels};
use layout::{Shape, View};
use std::cmp::Ordering;
use std::rc::Rc;

/// A rectangle: its place, width and height.
pub type Rect = [f64; 4];

/// Returns the smallest rectangle around those that are not empty, or the first
/// one if all are.
pub fn union(rects: &[Rect]) -> Rect {
    let mut full = rects.iter().filter(|rect| rect[2] != 0.0 || rect[3] != 0.0);
    let Some(first) = full.next() else {
        return rects.first().copied().unwrap_or([0.0; 4]);
    };
    full.fold(*first, |all, own| {
        let (x, y) = (all[0].min(own[0]), all[1].min(own[1]));
        let right = (all[0] + all[2]).max(own[0] + own[2]);
        let bottom = (all[1] + all[3]).max(own[1] + own[3]);
        [x, y, right - x, bottom - y]
    })
}

/// Returns the rectangles of an element in the window.
pub fn element_rects(scene: &Scene, view: &View, node: NodeRef) -> Vec<Rect> {
    let Some(id) = view.box_of(node) else {
        let shape = crate::shapes::rect_of(scene, view, node);
        return shape.into_iter().collect();
    };
    let mut rects = Vec::new();
    for number in view.spots_of(id).chain(view.blocks_in(id)) {
        let fragment = &view.spot(number).fragment;
        if !matches!(fragment.shape, Shape::Block | Shape::Inline(..)) {
            continue;
        }
        let place = view.place(scene, number);
        let whole = layout::Bounds::new(layout::Offset::default(), fragment.size);
        rects.push(place.bounds(pixels(&whole)));
    }
    rects
}

/// Returns the rectangles of an element in the window, or of what is in it if it
/// has no box.
fn shown_rects(scene: &Scene, view: &View, node: NodeRef) -> Vec<Rect> {
    let own = match node.as_text() {
        Some(_) => text_rects(scene, view, node, 0, crate::node::length_of(node)),
        None => element_rects(scene, view, node),
    };
    if !own.is_empty() || node.as_element().is_none() {
        return own;
    }
    let children = crate::scene::shown_children(scene.web, node);
    children
        .into_iter()
        .flat_map(|child| shown_rects(scene, view, child))
        .collect()
}

/// Returns the rectangles of a part of a text in the window.
pub fn text_rects(scene: &Scene, view: &View, node: NodeRef, from: u32, to: u32) -> Vec<Rect> {
    let Some(text) = node.as_text() else {
        return Vec::new();
    };
    let (from, to) = (byte_at(&text, from), byte_at(&text, to));
    let found = view.text_rects(node, from as u32, to as u32);
    let place = |(number, rect): (u32, Rect)| view.place(scene, number).bounds(rect);
    found.into_iter().map(place).collect()
}

/// Returns the rectangles of what is in a range.
fn range_rects(web: &Web, this: Obj) -> Vec<Rect> {
    let own = range(&this);
    let (start, end) = (own.start.get(), own.end.get());
    let Some((scene, view)) = web.view_of(start.0.owner()) else {
        return Vec::new();
    };
    if start.0 == end.0 && is_text(start.0) {
        return text_rects(&scene, &view, start.0, start.1, end.1);
    }
    let is_inside = |node: NodeRef| {
        let index = crate::node::index_of(node);
        let Some(parent) = node.parent() else {
            return false;
        };
        compare((parent, index), start) != Ordering::Less
            && compare((parent, index + 1), end) != Ordering::Greater
    };
    let mut rects = Vec::new();
    let top = if start.0.contains(end.0) {
        start.0
    } else {
        let mut around = start.0.ancestors();
        around.find(|node| node.contains(end.0)).unwrap_or(start.0)
    };
    for node in top.descendants() {
        if is_text(node) {
            let first = if node == start.0 { start.1 } else { 0 };
            let length = crate::node::length_of(node);
            let last = if node == end.0 { end.1 } else { length };
            if node == start.0 || node == end.0 || is_inside(node) {
                rects.extend(text_rects(&scene, &view, node, first, last));
            }
        } else if node.as_element().is_some()
            && is_inside(node)
            && node.parent().is_none_or(|parent| !is_inside(parent))
        {
            rects.extend(element_rects(&scene, &view, node));
        }
    }
    rects
}

/// Makes a list of rectangles.
fn rect_list(web: &Web, rects: &[Rect]) -> Result {
    let made = web.new_array(&[]);
    for [x, y, width, height] in rects {
        web.push(made, web.new_rect(*x, *y, *width, *height).into());
    }
    let rects = made.dense().iter().filter_map(|rect| rect.as_object());
    Ok(web.new_rect_list(rects.collect()).into())
}

/// Makes a rectangle around others.
fn rect_around(web: &Web, rects: &[Rect]) -> Result {
    let [x, y, width, height] = union(rects);
    Ok(web.new_rect(x, y, width, height).into())
}

/// The corners of a rectangle that may be turned.
pub type Quad = [(f64, f64); 4];

impl Web {
    /// Returns where a quad in the window of a document is in the outermost
    /// window.
    pub fn to_outer(&self, document: NodeRef, quad: Quad) -> Quad {
        let (mut document, mut quad) = (document, quad);
        while let Some(scope) = self.global_for(document).and_then(|own| self.scope_of(own))
            && let Some(frame) = scope.window.as_ref().and_then(|own| own.shown_frame())
        {
            document = frame.owner();
            let Some((scene, view)) = self.view_of(document) else {
                return quad;
            };
            let Some(number) = view.first_spot(frame) else {
                return quad;
            };
            let inner = view.spot(number).fragment.content_box().at;
            let (x, y) = (inner.x.to_f64(), inner.y.to_f64());
            let place = view.place(&scene, number);
            quad = quad.map(|own| place.corners([x + own.0, y + own.1, 0.0, 0.0])[0]);
        }
        quad
    }

    /// Returns the outer edges of the boxes of a node in the outermost window.
    pub fn quads_of(&self, node: NodeRef) -> Vec<Quad> {
        let Some((scene, view)) = self.view_of(node.owner()) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        if let Some(text) = node.as_text() {
            for (number, rect) in view.text_rects(node, 0, text.len() as u32) {
                found.push(view.place(&scene, number).corners(rect));
            }
        } else if let Some(id) = view.box_of(node) {
            for number in view.spots_of(id).chain(view.blocks_in(id)) {
                let fragment = &view.spot(number).fragment;
                if !matches!(fragment.shape, Shape::Block | Shape::Inline(..)) {
                    continue;
                }
                let whole = layout::Bounds::new(layout::Offset::default(), fragment.size);
                let place = view.place(&scene, number);
                found.push(place.corners(pixels(&whole)));
            }
        } else if let Some(quad) = crate::shapes::quad_of(&scene, &view, node) {
            found.push(quad);
        } else if scene.style(node).get(Property::DISPLAY).is(Word::CONTENTS) {
            let children = crate::scene::shown_children(self, node);
            return children
                .into_iter()
                .flat_map(|child| self.quads_of(child))
                .collect();
        }
        if found.is_empty() && node.is_html(dom::name::br) && node.parent().is_some() {
            found.push([(0.0, 0.0); 4]);
        }
        let outer = found.into_iter();
        outer
            .map(|quad| self.to_outer(node.owner(), quad))
            .collect()
    }

    /// Returns the edges of the content, padding, border and margin of a node
    /// in the outermost window, and its size.
    pub fn model_of(&self, node: NodeRef) -> Option<([Quad; 4], (f64, f64))> {
        let (scene, view) = self.view_of(node.owner())?;
        let Some(number) = view.first_spot(node) else {
            let quad = crate::shapes::quad_of(&scene, &view, node)?;
            let [_, _, width, height] = crate::shapes::rect_of(&scene, &view, node)?;
            let quad = self.to_outer(node.owner(), quad);
            return Some(([quad; 4], (width, height)));
        };
        let fragment = &view.spot(number).fragment;
        let place = view.place(&scene, number);
        let whole = layout::Bounds::new(layout::Offset::default(), fragment.size);
        let border = pixels(&whole);
        let style = view.style(number);
        let margins = sides_of(style, &MARGINS, (view.size.width.to_f64(), 0.0));
        let rects = [
            pixels(&fragment.content_box()),
            pixels(&fragment.padding_box()),
            border,
            grow(border, margins),
        ];
        let quads = rects.map(|rect| self.to_outer(node.owner(), place.corners(rect)));
        Some((quads, (border[2], border[3])))
    }

    /// Returns the size of all of a document that can be scrolled to.
    pub fn content_size(&self, document: NodeRef) -> (f64, f64) {
        let Some((_, view)) = self.view_of(document) else {
            return (0.0, 0.0);
        };
        let fragment = &view.spot(0).fragment;
        let all = fragment.padding_box().joined(&fragment.spill);
        (
            all.size.width.to_f64().ceil(),
            all.size.height.to_f64().ceil(),
        )
    }

    /// Returns how far the window of a document is scrolled.
    pub fn scrolled(&self, document: NodeRef) -> (f64, f64) {
        let _ = self.view_of(document);
        info(document).map_or((0.0, 0.0), |info| info.scroll.get())
    }
}

/// The outer sides of a box.
const MARGINS: [Property; 4] = [
    Property::MARGIN_TOP,
    Property::MARGIN_RIGHT,
    Property::MARGIN_BOTTOM,
    Property::MARGIN_LEFT,
];

/// Something that can be scrolled.
#[derive(Clone, Copy, PartialEq)]
pub enum Scroller {
    /// The window of a document.
    Window(NodeRef),
    /// The content of an element.
    Element(NodeRef),
}

/// Returns what the members for scrolling of an element are about.
fn scroller_of(node: NodeRef, view: &View) -> Option<Scroller> {
    let document = node.owner();
    let is_window = if is_quirky(document) {
        let is_body = body_of(document) == Some(node);
        is_body
            && !view
                .first_spot(node)
                .is_some_and(|number| view.is_scroller(number))
    } else {
        root_element(document) == Some(node)
    };
    if is_window {
        return Some(Scroller::Window(document));
    }
    if root_element(document) == Some(node) {
        return None;
    }
    Some(Scroller::Element(node))
}

/// Returns how far something can be scrolled at least and at most.
pub fn limits(view: &View, number: u32) -> [(f64, f64); 2] {
    let fragment = &view.spot(number).fragment;
    let port = fragment.padding_box();
    let spill = &fragment.spill;
    let range = |low: layout::Len, high: layout::Len| {
        (
            low.to_f64().min(0.0).round(),
            high.to_f64().max(0.0).round(),
        )
    };
    let is_cut = |property: Property| {
        number != 0 && !view.is_field(number) && view.style(number).word(property) == Word::CLIP
    };
    [
        if is_cut(Property::OVERFLOW_X) {
            (0.0, 0.0)
        } else {
            range(spill.at.x - port.at.x, spill.right() - port.right())
        },
        if is_cut(Property::OVERFLOW_Y) {
            (0.0, 0.0)
        } else {
            range(spill.at.y - port.at.y, spill.bottom() - port.bottom())
        },
    ]
}

/// Returns the place nearest to another one that something can be scrolled to.
pub fn limited(view: &View, number: u32, to: (f64, f64)) -> (f64, f64) {
    let [across, down] = limits(view, number);
    let finite = |own: f64| if own.is_finite() { own } else { 0.0 };
    (
        finite(to.0).clamp(across.0, across.1),
        finite(to.1).clamp(down.0, down.1),
    )
}

/// Reports whether the size of a box can be kept apart from what is in it.
fn can_contain(own: &layout::tree::LayoutBox) -> bool {
    !matches!(own.kind, BoxKind::Inline | BoxKind::Cell)
        && !matches!(
            own.style.word(Property::DISPLAY),
            Word::TABLE | Word::INLINE_TABLE
        )
}

impl Web {
    /// Returns how the containers of a document were laid out.
    pub fn measure_containers(&self, scene: &Scene, view: &View) -> FastMap<NodeRef, Seen> {
        let mut found = FastMap::default();
        for own in &view.tree.boxes {
            let kind = own.style.get(Property::CONTAINER_TYPE);
            let is_asked = |node: &NodeRef| node.kind() == Kind::Element && !kind.is(Word::NORMAL);
            let Some(node) = own.node.filter(is_asked) else {
                continue;
            };
            let number = view.first_spot(node);
            let Some(number) = number.filter(|_| can_contain(own)) else {
                continue;
            };
            if found.contains_key(&node) {
                continue;
            }
            let [_, _, width, height] = pixels(&view.spot(number).fragment.content_box());
            let mut scroll = ScrollState::default();
            if kind.items().iter().any(|item| item.is(Word::SCROLL_STATE)) {
                let is_root = root_element(scene.document) == Some(node);
                let port = if is_root { 0 } else { number };
                let can_scroll =
                    |axis: Property| matches!(own.style.word(axis), Word::AUTO | Word::SCROLL);
                let is_moved = can_scroll(Property::OVERFLOW_X) || can_scroll(Property::OVERFLOW_Y);
                let is_still = matches!(
                    own.style.word(Property::OVERFLOW_Y),
                    Word::HIDDEN | Word::CLIP
                );
                if is_root && !is_still || is_moved && view.is_scroller(port) {
                    let (x, y) = view.scroll(scene, port);
                    let [across, down] = limits(view, port);
                    let is_open = |axis: Property| !is_root && !can_scroll(axis);
                    let [across, down] = [
                        if is_open(Property::OVERFLOW_X) {
                            (x, x)
                        } else {
                            across
                        },
                        if is_open(Property::OVERFLOW_Y) {
                            (y, y)
                        } else {
                            down
                        },
                    ];
                    scroll.scrollable = [y > down.0, x < across.1, y < down.1, x > across.0];
                }
                scroll.stuck = view.stuck(scene, number);
                scroll.snapped = self.is_snapped(node);
                scroll.scrolled = match is_root {
                    true => scene.info().scrolled_to.get(),
                    false => self.info(node).scrolled_to.get(),
                };
            }
            let size = (width, height);
            let is_anchored = kind.items().iter().any(|item| item.is(Word::ANCHORED));
            let anchored = is_anchored.then(|| {
                let id = view.spot(number).fragment.id;
                let choice = view.chosen.get(&id.0);
                css::container::Anchored {
                    entry: choice.map_or(0, |choice| choice.entry),
                    around: choice.map_or(HORIZONTAL, |choice| choice.around),
                }
            });
            let seen = Seen {
                size,
                scroll,
                anchored,
            };
            found.insert(node, seen);
        }
        found
    }

    /// Notes which fallbacks the boxes placed by anchors in a document have as
    /// it is shown, to be tried first from now on.
    pub fn note_options(&self, document: NodeRef) {
        let looks = info(document).and_then(|info| info.looks.borrow().clone());
        if !looks.is_some_and(|looks| looks.has_options.get()) {
            return;
        }
        let Some((scene, view)) = self.view_of(document) else {
            return;
        };
        let chosen = view.chosen.iter().filter_map(|(id, choice)| {
            let own = &view.tree[layout::tree::BoxId(*id)];
            Some(((own.node?, own.pseudo), choice.clone()))
        });
        *scene.looks.options.borrow_mut() = chosen.collect();
    }
}

/// How lines run that go from left to right and follow each other down.
const HORIZONTAL: css::Flow = css::Flow {
    is_vertical: false,
    is_flipped: false,
    is_reversed: false,
};

impl Web {
    /// Brings everything that is scrolled further than it can be back.
    pub fn limit_scrolls(&self, scene: &Scene, view: &View) {
        let info = scene.info();
        let own = info.scroll.get();
        if own != (0.0, 0.0) {
            info.scroll.set(limited(view, 0, own));
        }
        info.scrolled.borrow_mut().retain(|node| {
            let own = self.info(*node);
            let number = view.first_spot(*node);
            let number = number.filter(|number| view.is_scroller(*number));
            let to = number.map_or((0.0, 0.0), |number| limited(view, number, own.scroll.get()));
            own.scroll.set(to);
            to != (0.0, 0.0)
        });
    }

    /// Notes how far something is scrolled now. Returns how far it was.
    pub fn put_scroll(&self, what: Scroller, to: (f64, f64)) -> (f64, f64) {
        let note = |document: NodeRef, before: (f64, f64)| {
            if let Some(info) = info(document).filter(|_| before != to) {
                info.scrolls.set(info.scrolls.get() + 1);
            }
        };
        match what {
            Scroller::Window(document) => {
                let before = info(document).map_or(to, |info| info.scroll.replace(to));
                note(document, before);
                before
            }
            Scroller::Element(node) => {
                if let Some(info) = info(node.owner()) {
                    let mut scrolled = info.scrolled.borrow_mut();
                    if to != (0.0, 0.0) && !scrolled.contains(&node) {
                        scrolled.push(node);
                    }
                }
                let before = self.info(node).scroll.replace(to);
                note(node.owner(), before);
                before
            }
        }
    }

    /// Scrolls something to a place, at once or smoothly. Returns whether that
    /// changes anything.
    fn scroll_to(
        &self,
        scene: &Scene,
        view: &View,
        what: Scroller,
        to: (f64, f64),
        way: Way,
        behavior: Option<bool>,
    ) -> bool {
        let (target, number) = match what {
            Scroller::Window(document) => (document, 0),
            Scroller::Element(node) => {
                let number = view.first_spot(node);
                let Some(number) = number.filter(|number| view.is_scroller(*number)) else {
                    return false;
                };
                (node, number)
            }
        };
        let to = self.snap(scene, view, number, what, limited(view, number, to), way);
        let is_smooth = behavior.unwrap_or_else(|| is_styled_smooth(scene, view, number));
        if is_smooth && self.glide_end(what) == Some(to) {
            return true;
        }
        self.stop_glide(what);
        let from = if is_smooth {
            scroll_place(self, what)
        } else {
            self.put_scroll(what, to)
        };
        if from == to {
            return false;
        }
        if is_smooth {
            self.start_glide(what, from, to);
        }
        let info = scene.info();
        if way == Way::By {
            let sides = match what {
                Scroller::Window(_) => &info.scrolled_to,
                Scroller::Element(node) => &self.info(node).scrolled_to,
            };
            let mut now = sides.get();
            if to.0 != from.0 {
                (now[1], now[3]) = (to.0 > from.0, to.0 < from.0);
            }
            if to.1 != from.1 {
                (now[0], now[2]) = (to.1 < from.1, to.1 > from.1);
            }
            sides.set(now);
        }
        let looks = info.looks.borrow().clone();
        if let Some(looks) = looks.filter(|looks| looks.asks.get()) {
            looks.fitted.set(std::ptr::null());
            info.motion.look_again();
        }
        let mut waiting = info.scroll_events.borrow_mut();
        if !waiting.contains(&target) {
            waiting.push(target);
        }
        self.want_frame();
        true
    }

    /// Scrolls what is around a node by a distance, as the user does. Returns
    /// whether anything moved.
    pub fn scroll_from(&self, node: NodeRef, by: (f64, f64)) -> bool {
        let Some((scene, view)) = self.view_of(node.owner()) else {
            return false;
        };
        let mut around = std::iter::successors(Some(node), |node| shown_parent(self, *node));
        let first = around.find_map(|node| view.first_spot(node));
        let mut at = first.unwrap_or(0);
        loop {
            let what = match view.tree[view.spot(at).fragment.id].node {
                _ if at == 0 => Some(Scroller::Window(node.owner())),
                Some(own) if view.is_scroller(at) => Some(Scroller::Element(own)),
                _ => None,
            };
            let style = view.style(at);
            let is_open =
                |axis: Property| at == 0 || matches!(style.word(axis), Word::AUTO | Word::SCROLL);
            let own_by = (
                if is_open(Property::OVERFLOW_X) {
                    by.0
                } else {
                    0.0
                },
                if is_open(Property::OVERFLOW_Y) {
                    by.1
                } else {
                    0.0
                },
            );
            if let Some(what) = what {
                let now = view.scroll(&scene, at);
                if self.scroll_to(
                    &scene,
                    &view,
                    what,
                    (now.0 + own_by.0, now.1 + own_by.1),
                    Way::By,
                    Some(false),
                ) {
                    return true;
                }
            }
            if at == 0 {
                return false;
            }
            at = view.spot(at).parent;
        }
    }

    /// Tells programs what was scrolled since the last picture.
    pub fn tell_scrolls(&self, document: NodeRef) {
        let Some(info) = info(document) else {
            return;
        };
        let targets = std::mem::take(&mut *info.scroll_events.borrow_mut());
        if targets.is_empty() {
            return;
        }
        let targets = self.hold(targets);
        for kind in ["scroll", "scrollend"] {
            for target in targets.iter() {
                if kind == "scrollend" && self.is_gliding_node(*target) {
                    continue;
                }
                let flags = if target.kind() == Kind::Document {
                    event_flag::BUBBLES
                } else {
                    0
                };
                event::fire_at(self, *target, kind, flags);
            }
            if kind == "scroll" {
                for target in targets.iter() {
                    if !self.is_gliding_node(*target) {
                        self.tell_snap(*target);
                    }
                }
            }
        }
    }

    /// Scrolls to the part of a document that its address indicates: the
    /// target element, or the top if the fragment is empty or says `top`.
    pub fn scroll_to_fragment(&self, document: NodeRef) {
        let Some(own) = info(document) else { return };
        let is_top = own.url.borrow().fragment().is_some_and(|name| {
            let name = url::percent_decode(name.as_bytes());
            name.is_empty() || name.eq_ignore_ascii_case(b"top")
        });
        if let Some(target) = own.target.get() {
            crate::details::open_around(self, target);
            self.show_element(target, Position::Nearest, Position::Start);
        } else if is_top && let Some((scene, view)) = self.view_of(document) {
            let what = Scroller::Window(document);
            self.scroll_to(&scene, &view, what, (0.0, 0.0), Way::To, None);
        }
    }

    /// Scrolls a document to a place at once.
    pub fn scroll_document(&self, document: NodeRef, to: (f64, f64)) {
        if let Some((scene, view)) = self.view_of(document) {
            let what = Scroller::Window(document);
            self.scroll_to(&scene, &view, what, to, Way::To, Some(false));
        }
    }

    /// Scrolls everything around an element so that it is seen. The positions
    /// say where it should be along lines and along blocks, as each scroll
    /// container writes them.
    pub fn show_element(&self, node: NodeRef, inline: Position, block: Position) {
        self.show_element_as(node, inline, block, None, false);
    }

    /// Scrolls everything around an element so that it is seen, smoothly or at
    /// once if `behavior` says so and else as each container asks for. With
    /// `is_nearest_only`, only the nearest scroll container is scrolled.
    fn show_element_as(
        &self,
        node: NodeRef,
        inline: Position,
        block: Position,
        behavior: Option<bool>,
        is_nearest_only: bool,
    ) {
        if !self.unskip_around(node) {
            return;
        }
        let document = node.owner();
        let Some((scene, view)) = self.view_of(document) else {
            return;
        };
        let first = view
            .first_spot(node)
            .or_else(|| {
                let length = node.as_text()?.len() as u32;
                let (number, _) = view.text_rects(node, 0, length).into_iter().next()?;
                Some(number)
            })
            .or_else(|| match crate::shapes::root_of(&view, node) {
                Some(root) => view.first_spot(root),
                None => {
                    let mut inner = Tree::descendants(node);
                    inner.find_map(|child| view.first_spot(child))
                }
            });
        let Some(first) = first else {
            return;
        };
        let mut chain = Vec::new();
        let mut at = first;
        let mut is_held = false;
        while at != 0 {
            let own = &view.tree[view.spot(at).fragment.id];
            is_held |= own.is(flag::OUT)
                && own.style.word(Property::POSITION) == Word::FIXED
                && view.spot(at).parent == 0;
            at = view.spot(at).parent;
            if at == 0 && !is_held || at != 0 && view.is_scroller(at) {
                chain.push(at);
            }
        }
        if is_nearest_only {
            chain.truncate(1);
        }
        let margins = sides_of(view.style(first), &SCROLL_MARGINS, (0.0, 0.0));
        let mut ahead = (0.0, 0.0);
        for number in chain {
            let mut own = union(&shown_rects(&scene, &view, node));
            own[0] -= ahead.0;
            own[1] -= ahead.1;
            let own = grow(own, margins);
            let fragment = &view.spot(number).fragment;
            let port = pixels(&fragment.padding_box());
            let seen = if number == 0 {
                port
            } else {
                view.place(&scene, number).bounds(port)
            };
            let style = view.style(number);
            let paddings = sides_of(style, &SCROLL_PADDINGS, (seen[2], seen[3]));
            let seen = grow(seen, paddings.map(|side| -side));
            let styled = match number {
                0 => root_element(document).and_then(|root| view.first_spot(root)),
                _ => Some(number),
            };
            let flow = view.style(styled.unwrap_or(number)).flow();
            let [across, down] = match flow.is_vertical {
                true => [(block, 0), (inline, 2)],
                false => [(inline, 2), (block, 0)],
            }
            .map(|(position, part)| match flow.side(part) {
                1 | 2 => position.reversed(),
                _ => position,
            });
            let move_by = (
                across.distance((own[0], own[2]), (seen[0], seen[2])),
                down.distance((own[1], own[3]), (seen[1], seen[3])),
            );
            let what = match view.tree[fragment.id].node {
                Some(node) if number != 0 => Scroller::Element(node),
                _ => Scroller::Window(document),
            };
            let now = view.scroll(&scene, number);
            if move_by == (0.0, 0.0) && self.is_gliding(what) {
                continue;
            }
            let to = (now.0 + move_by.0, now.1 + move_by.1);
            let to = self.aligned_place(&scene, &view, number, node, to);
            self.scroll_to(&scene, &view, what, to, Way::To, behavior);
            let end = self.glide_end(what);
            if let Some(end) = end {
                ahead = (ahead.0 + end.0 - now.0, ahead.1 + end.1 - now.1);
            }
            let scroller = match what {
                Scroller::Window(own) | Scroller::Element(own) => own,
            };
            let aim = Aim {
                scroller,
                target: node,
                scroll: end.unwrap_or_else(|| view.scroll(&scene, number)),
            };
            let mut aims = scene.info().aims.borrow_mut();
            aims.retain(|own| own.scroller != scroller);
            aims.push(aim);
            let looks = scene.info().looks.borrow().clone();
            if looks.is_some_and(|looks| looks.asks.get()) {
                crate::info::bump();
            }
        }
    }
}

/// The properties that keep things away from the edges of what is seen.
pub const SCROLL_MARGINS: [Property; 4] = [
    Property::SCROLL_MARGIN_TOP,
    Property::SCROLL_MARGIN_RIGHT,
    Property::SCROLL_MARGIN_BOTTOM,
    Property::SCROLL_MARGIN_LEFT,
];

/// The properties that make what is seen smaller.
pub const SCROLL_PADDINGS: [Property; 4] = [
    Property::SCROLL_PADDING_TOP,
    Property::SCROLL_PADDING_RIGHT,
    Property::SCROLL_PADDING_BOTTOM,
    Property::SCROLL_PADDING_LEFT,
];

/// Returns lengths for all sides, clockwise from the top.
pub fn sides_of(style: &Style, names: &[Property; 4], whole: (f64, f64)) -> [f64; 4] {
    let read = |at: usize| {
        let whole = if at % 2 == 0 { whole.1 } else { whole.0 };
        style.get(names[at]).resolve(whole).unwrap_or(0.0)
    };
    [read(0), read(1), read(2), read(3)]
}

/// Returns a rectangle with its sides moved out.
pub fn grow(rect: Rect, sides: [f64; 4]) -> Rect {
    let [top, right, bottom, left] = sides;
    [
        rect[0] - left,
        rect[1] - top,
        rect[2] + left + right,
        rect[3] + top + bottom,
    ]
}

/// Where something should be once it is scrolled into view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Position {
    /// At the start.
    Start,
    /// In the middle.
    Center,
    /// At the end.
    End,
    /// Where the way is shortest.
    Nearest,
}

impl Position {
    /// Reads a position.
    fn read(text: Option<&str>, missing: Position) -> Position {
        match text {
            Some("start") => Position::Start,
            Some("center") => Position::Center,
            Some("end") => Position::End,
            Some("nearest") => Position::Nearest,
            _ => missing,
        }
    }

    /// Returns the position seen from the other side.
    fn reversed(self) -> Position {
        match self {
            Position::Start => Position::End,
            Position::End => Position::Start,
            own => own,
        }
    }

    /// Returns how far to scroll something with a place and size in a part that
    /// is seen.
    fn distance(self, own: (f64, f64), seen: (f64, f64)) -> f64 {
        let start = own.0 - seen.0;
        let end = own.0 + own.1 - seen.0 - seen.1;
        match self {
            Position::Start => start,
            Position::Center => f64::midpoint(start, end),
            Position::End => end,
            Position::Nearest => {
                let is_seen = start >= 0.0 && end <= 0.0 || start <= 0.0 && end >= 0.0;
                if is_seen {
                    0.0
                } else if start.abs() < end.abs() {
                    start
                } else {
                    end
                }
            }
        }
    }
}

/// Scrolls an element into view as a program asks for.
fn scroll_into_view(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let (across, down) = if args[0] == Value::FALSE {
        (Position::Nearest, Position::End)
    } else {
        let read = |name: &str, missing: Position| {
            Position::read(web.string_field(args[0], name).as_deref(), missing)
        };
        (
            read("inline", Position::Nearest),
            read("block", Position::Start),
        )
    };
    let behavior = behavior_of(web, args[0]);
    let is_nearest_only = args[0].as_object().is_some()
        && web.string_field(args[0], "container").as_deref() == Some("nearest");
    web.show_element_as(node, across, down, behavior, is_nearest_only);
    Ok(web.scroll_promise(None).into())
}

/// Returns whether the options of a scroll ask for it to be smooth, or nothing
/// if the style of what is scrolled decides.
fn behavior_of(web: &Web, options: Value) -> Option<bool> {
    options.as_object()?;
    match web.string_field(options, "behavior").as_deref() {
        Some("smooth") => Some(true),
        Some("instant") => Some(false),
        _ => None,
    }
}

/// Reports whether the style of a scroll container asks for smooth scrolling.
/// That of the window is the style of the root element.
fn is_styled_smooth(scene: &Scene, view: &View, number: u32) -> bool {
    let root = root_element(scene.document).filter(|_| number == 0);
    let styled = root
        .and_then(|root| view.first_spot(root))
        .unwrap_or(number);
    view.style(styled)
        .get(Property::SCROLL_BEHAVIOR)
        .is(Word::SMOOTH)
}

/// Returns the place a program wants to scroll to, given where it is now.
fn wanted(web: &Web, args: &[Value], now: (f64, f64), is_relative: bool) -> (f64, f64) {
    let (x, y) = match args[0].as_number() {
        Some(x) => (Some(x), args.get(1).and_then(|y| y.as_number())),
        None => (
            web.field(args[0], "left").as_number(),
            web.field(args[0], "top").as_number(),
        ),
    };
    let settle = |own: Option<f64>, now: f64| match own {
        Some(own) => {
            let own = if own.is_finite() { own } else { 0.0 };
            if is_relative { now + own } else { own }
        }
        None => now,
    };
    (settle(x, now.0), settle(y, now.1))
}

/// Returns whether a program scrolls to a place or by a distance.
fn way_of(is_relative: bool) -> Way {
    match is_relative {
        true => Way::By,
        false => Way::To,
    }
}

/// Scrolls an element to a place, or by a distance.
fn scroll_element(web: &Web, this: Obj, args: &[Value], is_relative: bool) -> Result {
    let node = web.node(this);
    let mut scrolled = None;
    if let Some((scene, view)) = web.view_of(node.owner())
        && let Some(what) = scroller_of(node, &view)
    {
        let zoom = zoom_of(&view, what);
        let (x, y) = scroll_place(web, what);
        let (x, y) = wanted(web, args, (x / zoom, y / zoom), is_relative);
        web.scroll_to(
            &scene,
            &view,
            what,
            (x * zoom, y * zoom),
            way_of(is_relative),
            behavior_of(web, args[0]),
        );
        scrolled = Some(what);
    }
    Ok(match scrolled {
        Some(what) => web.scroll_promise(Some(what)).into(),
        None => web.resolved(Value::UNDEFINED).into(),
    })
}

/// Scrolls a window to a place, or by a distance.
fn scroll_window(web: &Web, this: Obj, args: &[Value], is_relative: bool) -> Result {
    let document = web.scope_of(this).expect("it is a window").document();
    let what = Scroller::Window(document);
    if let Some((scene, view)) = web.view_of(document) {
        let now = scroll_place(web, what);
        let to = wanted(web, args, now, is_relative);
        let behavior = behavior_of(web, args[0]);
        web.scroll_to(&scene, &view, what, to, way_of(is_relative), behavior);
    }
    Ok(web.scroll_promise(Some(what)).into())
}

/// Returns how far something is scrolled.
fn scroll_place(web: &Web, what: Scroller) -> (f64, f64) {
    match what {
        Scroller::Window(document) => info(document).map_or((0.0, 0.0), |info| info.scroll.get()),
        Scroller::Element(node) => web.info(node).scroll.get(),
    }
}

/// Returns how many times as large as written what something scrolls is: its
/// places are given to scripts without that.
fn zoom_of(view: &View, what: Scroller) -> f64 {
    let node = match what {
        Scroller::Window(_) => None,
        Scroller::Element(node) => view.box_of(node),
    };
    node.map_or(1.0, |id| view.tree[id].style.zoom)
}

/// Returns how far an element is scrolled.
fn element_scroll(web: &Web, this: Obj) -> (f64, f64) {
    let node = web.node(this);
    let Some((_, view)) = web.view_of(node.owner()) else {
        return (0.0, 0.0);
    };
    scroller_of(node, &view).map_or((0.0, 0.0), |what| {
        let ((x, y), zoom) = (scroll_place(web, what), zoom_of(&view, what));
        (x / zoom, y / zoom)
    })
}

/// Scrolls an element along one axis.
fn set_element_scroll(web: &Web, this: Obj, value: Value, is_down: bool) -> Result {
    let node = web.node(this);
    if let Some((scene, view)) = web.view_of(node.owner())
        && let Some(what) = scroller_of(node, &view)
    {
        let mut to = scroll_place(web, what);
        let own = value.as_number().unwrap_or(0.0) * zoom_of(&view, what);
        *(if is_down { &mut to.1 } else { &mut to.0 }) = own;
        web.scroll_to(&scene, &view, what, to, Way::To, None);
    }
    Ok(Value::UNDEFINED)
}

/// Returns how far a window is scrolled.
fn window_scroll(web: &Web, this: Obj) -> (f64, f64) {
    let document = web.scope_of(this).expect("it is a window").document();
    let _ = web.view_of(document);
    scroll_place(web, Scroller::Window(document))
}

/// Returns the size of all that can be scrolled to in an element.
fn scroll_size(web: &Web, this: Obj) -> (f64, f64) {
    let node = web.node(this);
    let Some((_, view)) = web.view_of(node.owner()) else {
        return (0.0, 0.0);
    };
    let whole = |number: u32| {
        let fragment = &view.spot(number).fragment;
        let port = fragment.padding_box();
        if matches!(view.tree[fragment.id].kind, BoxKind::Table) {
            let all = fragment.size;
            let spilled = port.joined(&fragment.spill).size;
            let width = all.width.max(spilled.width);
            let height = all.height.max(spilled.height);
            return (width.round(), height.round());
        }
        if view.is_scroller(number) || number == 0 {
            let all = port.joined(&fragment.spill);
            return (all.size.width.round(), all.size.height.round());
        }
        let all = view.content_spill(number);
        let width = all.right() - port.at.x;
        let height = all.bottom() - port.at.y;
        (width.round(), height.round())
    };
    let (width, height) = match scroller_of(node, &view) {
        Some(Scroller::Window(_)) => whole(0),
        _ => match view.first_spot(node) {
            Some(number) if matches!(view.spot(number).fragment.shape, Shape::Block) => {
                whole(number)
            }
            _ => (0, 0),
        },
    };
    (width.into(), height.into())
}

/// Returns the rectangle inside of the borders of an element, as programs see
/// it.
pub(crate) fn client_rect(web: &Web, this: Obj) -> [f64; 4] {
    let node = web.node(this);
    let document = node.owner();
    let Some((_, view)) = web.view_of(document) else {
        return [0.0; 4];
    };
    let Some(number) = view.first_spot(node) else {
        return [0.0; 4];
    };
    let fragment = &view.spot(number).fragment;
    if !matches!(fragment.shape, Shape::Block) {
        return [0.0; 4];
    }
    let port = fragment.padding_box();
    let is_window = if is_quirky(document) {
        body_of(document) == Some(node)
    } else {
        root_element(document) == Some(node)
    };
    let is_table = view
        .box_of(node)
        .is_some_and(|id| matches!(view.tree[id].kind, BoxKind::Table));
    let size = if is_window {
        view.size
    } else if is_table {
        fragment.size
    } else {
        port.size
    };
    [
        port.at.x.round().into(),
        port.at.y.round().into(),
        size.width.round().into(),
        size.height.round().into(),
    ]
}

/// Returns the element others are placed in, as programs see it.
fn offset_parent(web: &Web, view: &View, node: NodeRef) -> Option<NodeRef> {
    let id = view.box_of(node)?;
    let document = node.owner();
    let body = body_of(document);
    if Some(node) == body || Some(node) == root_element(document) {
        return None;
    }
    let own = &view.tree[id];
    let position = own.style.word(Property::POSITION);
    let is_fixed = position == Word::FIXED;
    let is_static = position == Word::STATIC;
    let mut at = shown_parent(web, node);
    while let Some(around) = at {
        at = shown_parent(web, around);
        let Some(id) = view.box_of(around) else {
            continue;
        };
        if around.as_element().is_none() {
            continue;
        }
        let outer = &view.tree[id];
        if is_fixed {
            if outer.is(flag::HOLDS_FIXED) {
                return Some(around);
            }
            continue;
        }
        let is_placed =
            outer.style.word(Property::POSITION) != Word::STATIC || outer.is(flag::HOLDS_FIXED);
        let is_cell = [name::td, name::th, name::table]
            .iter()
            .any(|local| around.is_html(*local));
        if is_placed || Some(around) == body || is_static && is_cell {
            return Some(around);
        }
    }
    None
}

/// Returns the offset parent a program may see.
fn seen_offset_parent(web: &Web, view: &View, node: NodeRef) -> Option<NodeRef> {
    let mut found = offset_parent(web, view, node);
    while let Some(own) = found {
        let root = crate::node::root(own);
        if root.as_shadow().is_none() || crate::node::contains_with_shadows(root, node) {
            break;
        }
        found = offset_parent(web, view, own);
    }
    found
}

/// Returns the rectangle of an element in the one it is placed in.
fn offset_rect(web: &Web, this: Obj) -> Rect {
    let node = web.node(this);
    let Some((scene, view)) = web.view_of(node.owner()) else {
        return [0.0; 4];
    };
    let Some(id) = view.box_of(node) else {
        return [0.0; 4];
    };
    let mut rects = Vec::new();
    for number in view.spots_of(id) {
        let fragment = &view.spot(number).fragment;
        if matches!(fragment.shape, Shape::Block | Shape::Inline(..)) {
            let (x, y) = view.held_place(&scene, number);
            rects.push([
                x,
                y,
                fragment.size.width.to_f64(),
                fragment.size.height.to_f64(),
            ]);
        }
    }
    let own = union(&rects);
    let mut start = (0.0, 0.0);
    if let Some(parent) = seen_offset_parent(web, &view, node)
        && let Some(number) = view.first_spot(parent)
    {
        let is_plain_body = body_of(node.owner()) == Some(parent)
            && view.style(number).word(Property::POSITION) == Word::STATIC;
        if !is_plain_body {
            let fragment = &view.spot(number).fragment;
            let border = match fragment.shape {
                Shape::Inline(..) => layout::Offset::default(),
                _ => fragment.padding_box().at,
            };
            let (x, y) = view.held_place(&scene, number);
            start = (x + border.x.to_f64(), y + border.y.to_f64());
        }
    }
    let zoom = view.tree[id].style.zoom;
    let snap = |own: f64| (own / zoom + 0.5).floor();
    [
        snap(own[0] - start.0),
        snap(own[1] - start.1),
        snap(own[2]),
        snap(own[3]),
    ]
}

/// Returns the elements at a place in the window, the one in front first, as a
/// tree may see them.
fn elements_at(web: &Web, this: Obj, args: &[Value], most: usize) -> Vec<NodeRef> {
    let top = web.node(this);
    let document = top.owner();
    let (Some(x), Some(y)) = (args[0].as_number(), args[1].as_number()) else {
        return Vec::new();
    };
    let Some((scene, view)) = web.view_of(document) else {
        return Vec::new();
    };
    let (width, height) = (view.size.width.to_f64(), view.size.height.to_f64());
    if x < 0.0 || y < 0.0 || x > width || y > height {
        return Vec::new();
    }
    let mut found: Vec<NodeRef> = Vec::new();
    for node in crate::shapes::nodes_at(&scene, &view, x, y) {
        let node = node.browsers_host().unwrap_or(node);
        let seen = event::retarget(web, Target::Node(node), Target::Node(top));
        let Some(seen) = seen.node() else { continue };
        if !found.contains(&seen) {
            found.push(seen);
        }
        if found.len() == most {
            return found;
        }
    }
    if let Some(root) = root_element(document)
        && !found.contains(&root)
        && top.as_shadow().is_none()
    {
        found.push(root);
    }
    found
}

/// Reports whether an element is seen, as a program defines it.
fn check_visibility(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let Some((scene, view)) = web.view_of(node.owner()) else {
        return Ok(Value::FALSE);
    };
    if view.box_of(node).is_none() && crate::shapes::traced(&scene, &view, node).is_none() {
        return Ok(Value::FALSE);
    }
    if let Some(around) = web.skipper_around(node) {
        let is_hidden = scene.style(around).word(Property::CONTENT_VISIBILITY) == Word::HIDDEN;
        if is_hidden || web.flag(args[0], "contentVisibilityAuto") {
            return Ok(Value::FALSE);
        }
    }
    let is = |names: [&str; 2]| names.iter().any(|name| web.flag(args[0], name));
    let checks_visibility = is(["visibilityProperty", "checkVisibilityCSS"]);
    if checks_visibility && scene.style(node).word(Property::VISIBILITY) != Word::VISIBLE {
        return Ok(Value::FALSE);
    }
    if is(["opacityProperty", "checkOpacity"]) {
        let mut at = Some(node);
        while let Some(own) = at.filter(|own| own.as_element().is_some()) {
            if scene.style(own).number(Property::OPACITY) == 0.0 {
                return Ok(Value::FALSE);
            }
            at = shown_parent(web, own);
        }
    }
    Ok(Value::TRUE)
}

/// Returns the point a mouse event is at, in the padding box of its target.
pub fn offset_in(web: &Web, node: NodeRef, x: f64, y: f64) -> (f64, f64) {
    let Some((scene, view)) = web.view_of(node.owner()) else {
        return (x, y);
    };
    let Some(number) = view.first_spot(node) else {
        return (x, y);
    };
    let place = view.place(&scene, number);
    let border = view.spot(number).fragment.padding_box().at;
    let own = View::point_in(&place, x, y).unwrap_or((x, y));
    (own.0 - border.x.to_f64(), own.1 - border.y.to_f64())
}

/// Returns the value of a list of rows or columns that are borrowed: the
/// names of each of their `lines`.
fn line_names(value: &css::Value, lines: usize) -> css::Value {
    let mut made = vec![css::Value::Word(css::Word::SUBGRID)];
    for names in layout::own_names(value, Some(lines)) {
        made.push(css::Value::Mark('['));
        made.extend(names.into_iter().map(css::Value::Name));
        made.push(css::Value::Mark(']'));
    }
    css::Value::List(Rc::new(made))
}

/// Returns the sizes of the rows or columns of a grid as they are used, without
/// the names of their lines.
fn used_tracks(view: &View, number: u32, is_down: bool) -> Option<&layout::Rules> {
    let fragment = &view.spot(number).fragment;
    let Some(layout::Extra::Grid(rules, _)) = fragment.extra.as_deref() else {
        return None;
    };
    let tracks = if is_down { &rules.down } else { &rules.across };
    (!tracks.is_empty()).then_some(rules)
}

/// Returns the names of the lines of a grid between the sizes of its rows or
/// columns as they are used.
fn track_list(rules: &layout::Rules, is_down: bool) -> css::Value {
    let (tracks, names) = if is_down {
        (&rules.down, &rules.names.block)
    } else {
        (&rules.across, &rules.names.inline)
    };
    let mut made = Vec::with_capacity(tracks.len());
    for at in 0..=tracks.len() {
        if let Some(names) = names.get(at).filter(|names| !names.is_empty()) {
            made.push(css::Value::Mark('['));
            made.extend(names.iter().copied().map(css::Value::Name));
            made.push(css::Value::Mark(']'));
        }
        if let Some((_, size)) = tracks.get(at) {
            made.push(css::Value::px(size.to_f64()));
        }
    }
    css::Value::list(made)
}

impl Web {
    /// Returns the value a property has because of where the box of an element
    /// is and how large it is.
    pub fn laid_value(
        &self,
        node: NodeRef,
        pseudo: Option<PseudoKey>,
        style: &Style,
        property: Property,
    ) -> Option<css::Value> {
        const SIZES: [Property; 2] = [Property::WIDTH, Property::HEIGHT];
        let find = |names: &[Property]| names.iter().position(|name| *name == property);
        let margin = find(&layout::engine::MARGINS);
        let padding = find(&layout::engine::PADDINGS);
        let inset = find(&layout::engine::INSETS);
        let size = find(&SIZES);
        let is_transform = property == Property::TRANSFORM;
        let is_origin =
            property == Property::TRANSFORM_ORIGIN || property == Property::PERSPECTIVE_ORIGIN;
        let is_tracks =
            property == Property::GRID_TEMPLATE_COLUMNS || property == Property::GRID_TEMPLATE_ROWS;
        let value = style.get(property);
        let is_settled = matches!(value, css::Value::Size(..))
            && (margin.is_some() || padding.is_some() || inset.is_some());
        let is_any = margin.or(padding).or(inset).or(size).is_some()
            || is_transform && !value.is(Word::NONE)
            || is_origin
            || is_tracks;
        if !is_any || is_settled {
            return None;
        }
        let (scene, view) = self.view_of(node.owner())?;
        let id = match pseudo {
            None => view.box_of(node)?,
            Some(key) => {
                let key = key.settled(self.style_of(node).flow());
                *view.tree.by_pseudo.get(&(node, key))?
            }
        };
        let number = view.spots_of(id).next()?;
        let own = &view.tree[id];
        let fragment = &view.spot(number).fragment;
        let is_line_part = own.is_inline_box();
        let px = |length: layout::Len| Some(css::Value::px(length.to_f64()));
        if let Some(side) = margin {
            let is_free = value.is(Word::AUTO) && side % 2 == 1 && own.is_in_flow();
            if !is_free {
                return px(fragment.margin[side]);
            }
            let spot = view.spot(number);
            let room = view.spot(spot.parent).fragment.content_box();
            return px(if side == 3 {
                spot.at.x - room.at.x
            } else {
                room.right() - spot.at.x - fragment.size.width
            });
        }
        if let Some(side) = padding {
            return px(fragment.padding[side]);
        }
        if let Some(axis) = size {
            let is_part = matches!(own.kind, BoxKind::Column | BoxKind::ColumnGroup);
            if is_line_part || is_part {
                return None;
            }
            let is_whole = style.word(Property::BOX_SIZING) == Word::BORDER_BOX;
            let size = if is_whole {
                fragment.size
            } else {
                fragment.content_box().size
            };
            return px(if axis == 0 { size.width } else { size.height });
        }
        if let Some(side) = inset {
            return self.used_inset(&scene, &view, number, side);
        }
        if is_tracks {
            let is_down = (property == Property::GRID_TEMPLATE_ROWS) != fragment.axes.is_vertical;
            let is_down = is_down != fragment.axes.is_vertical;
            let is_subgrid = value
                .items()
                .first()
                .is_some_and(|item| item.is(css::Word::SUBGRID));
            let around = view.spot(number).parent;
            let around_axes = view.spot(around).fragment.axes;
            let is_parallel = around_axes.is_vertical == fragment.axes.is_vertical;
            let is_lent = used_tracks(&view, around, is_down == is_parallel).is_some();
            let is_in_grid = matches!(
                view.spot(around).fragment.extra.as_deref(),
                Some(layout::Extra::Grid(..))
            );
            let rules = used_tracks(&view, number, is_down);
            if is_subgrid && is_in_grid && !is_lent {
                return Some(Word::NONE.into());
            }
            if is_subgrid && is_in_grid {
                let count = rules.map_or(0, |rules| match is_down {
                    true => rules.down.len(),
                    false => rules.across.len(),
                });
                return Some(line_names(value, count + 1));
            }
            let is_grid = matches!(fragment.extra.as_deref(), Some(layout::Extra::Grid(..)));
            let none = (is_subgrid && is_grid).then(|| Word::NONE.into());
            return rules.map(|rules| track_list(rules, is_down)).or(none);
        }
        if is_line_part {
            return None;
        }
        let size = (fragment.size.width.to_f64(), fragment.size.height.to_f64());
        if is_origin {
            let (x, y, z) = origin(value, size);
            let mut items = vec![css::Value::px(x), css::Value::px(y)];
            if z != 0.0 {
                items.push(css::Value::px(z));
            }
            return Some(css::Value::List(Rc::new(items)));
        }
        let mut plain = style.clone();
        for other in [Property::TRANSLATE, Property::ROTATE, Property::SCALE] {
            plain.set(other, Word::NONE.into());
        }
        let map = own_transform(&plain, size, None).0;
        let flat = [map[0], map[1], map[4], map[5], map[12], map[13]];
        let is_flat = css::transform::Matrix::flat(flat).0 == map;
        let (name, numbers) = if is_flat {
            ("matrix", &flat[..])
        } else {
            ("matrix3d", &map[..])
        };
        let numbers: Vec<String> = numbers.iter().map(f64::to_string).collect();
        css::parse::parse_longhand(property, &format!("{name}({})", numbers.join(", ")))
    }

    /// Returns how far a placed box is from the edge of the one that holds it.
    fn used_inset(&self, _: &Scene, view: &View, number: u32, side: usize) -> Option<css::Value> {
        let spot = view.spot(number);
        let own = &view.tree[spot.fragment.id];
        let read = |side: usize, whole: f64| {
            let value = own.style.get(layout::engine::INSETS[side]);
            value.resolve(whole)
        };
        let holder = &view.spot(spot.parent).fragment;
        match own.style.word(Property::POSITION) {
            Word::RELATIVE => {
                let room = holder.content_box().size;
                let whole = if side % 2 == 0 {
                    room.height
                } else {
                    room.width
                };
                let near = read(side, whole.to_f64());
                let far = read((side + 2) % 4, whole.to_f64());
                Some(css::Value::px(near.unwrap_or(-far.unwrap_or(0.0))))
            }
            Word::STICKY => {
                let mut port = spot.parent;
                while port != 0 && !view.is_scroller(port) {
                    port = view.spot(port).parent;
                }
                let room = if port == 0 {
                    let (width, height) = window_size(self);
                    if side % 2 == 0 { height } else { width }
                } else {
                    let room = view.spot(port).fragment.content_box().size;
                    if side % 2 == 0 {
                        room.height.to_f64()
                    } else {
                        room.width.to_f64()
                    }
                };
                read(side, room).map(css::Value::px)
            }
            Word::ABSOLUTE | Word::FIXED => {
                let port = holder.padding_box();
                let margin = spot.fragment.margin;
                let size = spot.fragment.size;
                let whole = if side % 2 == 0 {
                    port.size.height
                } else {
                    port.size.width
                };
                if let Some(own) = read(side, whole.to_f64()) {
                    return Some(css::Value::px(own));
                }
                let distance = match side {
                    0 => spot.at.y - port.at.y - margin.top,
                    1 => port.right() - spot.at.x - size.width - margin.right,
                    2 => port.bottom() - spot.at.y - size.height - margin.bottom,
                    _ => spot.at.x - port.at.x - margin.left,
                };
                Some(css::Value::px(distance.to_f64()))
            }
            _ => None,
        }
    }

    /// Returns the size of the frame a window is in, or nothing if it is in
    /// none.
    pub fn frame_size(&self, global: Obj) -> Option<(f64, f64)> {
        let frame = self.scope_of(global)?.window.as_ref()?.shown_frame()?;
        let Some((_, view)) = self.view_of(frame.owner()) else {
            return Some((0.0, 0.0));
        };
        let Some(number) = view.first_spot(frame) else {
            return Some((0.0, 0.0));
        };
        let size = view.spot(number).fragment.content_box().size;
        Some((size.width.to_f64(), size.height.to_f64()))
    }
}

/// Returns the object of a window there is only one of.
fn single(web: &Web, this: Obj, name: &'static str, interface: Interface) -> Result {
    web.kept(this, name, || {
        web.in_realm(web.realm_of_window(this), || {
            Ok(web.new_platform(interface, ()))
        })
    })
}

/// Returns the size of the current window.
fn window_size(web: &Web) -> (f64, f64) {
    let device = web.device_for(Some(web.scope().global()));
    (device.width, device.height)
}

/// Returns how far a window is from the left and top of the screen: where the
/// device says it is, or else where it was opened.
fn corner(web: &Web, this: Obj) -> (Value, Value) {
    let device = web.device.get();
    if (device.left, device.top) != (0.0, 0.0) {
        return (device.left.into(), device.top.into());
    }
    let [_, _, left, top] = web.bounds_of(this);
    (left.into(), top.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Element",
        &[
            call("getClientRects", |web, this, _| {
                let node = web.node(this);
                let rects = web
                    .view_of(node.owner())
                    .map(|(scene, view)| element_rects(&scene, &view, node));
                rect_list(web, &rects.unwrap_or_default())
            }),
            call("getBoundingClientRect", |web, this, _| {
                let node = web.node(this);
                let rects = web
                    .view_of(node.owner())
                    .map(|(scene, view)| element_rects(&scene, &view, node));
                rect_around(web, &rects.unwrap_or_default())
            }),
            call("checkVisibility", check_visibility),
            call("scrollIntoView", scroll_into_view),
            call("scroll", |web, this, args| {
                scroll_element(web, this, args, false)
            }),
            call("scrollTo", |web, this, args| {
                scroll_element(web, this, args, false)
            }),
            call("scrollBy", |web, this, args| {
                scroll_element(web, this, args, true)
            }),
            both(
                "scrollTop",
                |web, this, _| Ok(element_scroll(web, this).1.into()),
                |web, this, args| set_element_scroll(web, this, args[0], true),
            ),
            both(
                "scrollLeft",
                |web, this, _| Ok(element_scroll(web, this).0.into()),
                |web, this, args| set_element_scroll(web, this, args[0], false),
            ),
            call("scrollWidth", |web, this, _| {
                Ok(scroll_size(web, this).0.into())
            }),
            call("scrollHeight", |web, this, _| {
                Ok(scroll_size(web, this).1.into())
            }),
            call("clientTop", |web, this, _| {
                Ok(client_rect(web, this)[1].into())
            }),
            call("clientLeft", |web, this, _| {
                Ok(client_rect(web, this)[0].into())
            }),
            call("clientWidth", |web, this, _| {
                Ok(client_rect(web, this)[2].into())
            }),
            call("clientHeight", |web, this, _| {
                Ok(client_rect(web, this)[3].into())
            }),
            call("currentCSSZoom", |_, _, _| Ok(Value::int(1))),
        ],
    ),
    (
        "HTMLElement",
        &[
            call("offsetParent", |web, this, _| {
                let node = web.node(this);
                let found = web
                    .view_of(node.owner())
                    .and_then(|(_, view)| seen_offset_parent(web, &view, node));
                Ok(web.wrap_or_null(found))
            }),
            call("offsetTop", |web, this, _| {
                Ok(offset_rect(web, this)[1].into())
            }),
            call("offsetLeft", |web, this, _| {
                Ok(offset_rect(web, this)[0].into())
            }),
            call("offsetWidth", |web, this, _| {
                Ok(offset_rect(web, this)[2].into())
            }),
            call("offsetHeight", |web, this, _| {
                Ok(offset_rect(web, this)[3].into())
            }),
        ],
    ),
    (
        "Range",
        &[
            call("getClientRects", |web, this, _| {
                rect_list(web, &range_rects(web, this))
            }),
            call("getBoundingClientRect", |web, this, _| {
                rect_around(web, &range_rects(web, this))
            }),
        ],
    ),
    (
        "Document ShadowRoot",
        &[
            call("elementFromPoint", |web, this, args| {
                let found = elements_at(web, this, args, 1);
                Ok(web.wrap_or_null(found.first().copied()))
            }),
            call("elementsFromPoint", |web, this, args| {
                let list = web.new_array(&[]);
                for node in elements_at(web, this, args, usize::MAX) {
                    web.push(list, web.wrap(node));
                }
                Ok(list.into())
            }),
        ],
    ),
    (
        "Window",
        &[
            call("scrollX", |web, this, _| {
                Ok(window_scroll(web, this).0.into())
            }),
            call("pageXOffset", |web, this, _| {
                Ok(window_scroll(web, this).0.into())
            }),
            call("scrollY", |web, this, _| {
                Ok(window_scroll(web, this).1.into())
            }),
            call("pageYOffset", |web, this, _| {
                Ok(window_scroll(web, this).1.into())
            }),
            call("scroll", |web, this, args| {
                scroll_window(web, this, args, false)
            }),
            call("scrollTo", |web, this, args| {
                scroll_window(web, this, args, false)
            }),
            call("scrollBy", |web, this, args| {
                scroll_window(web, this, args, true)
            }),
            call("moveTo", |_, _, _| Ok(Value::UNDEFINED)),
            call("moveBy", |_, _, _| Ok(Value::UNDEFINED)),
            call("resizeTo", |_, _, _| Ok(Value::UNDEFINED)),
            call("resizeBy", |_, _, _| Ok(Value::UNDEFINED)),
            call("screenX", |web, this, _| Ok(corner(web, this).0)),
            call("screenLeft", |web, this, _| Ok(corner(web, this).0)),
            call("screenY", |web, this, _| Ok(corner(web, this).1)),
            call("screenTop", |web, this, _| Ok(corner(web, this).1)),
            call("screen", |web, this, _| {
                single(web, this, "screen", Interface::named("Screen"))
            }),
            call("visualViewport", |web, this, _| {
                let interface = Interface::named("VisualViewport");
                single(web, this, "visualViewport", interface)
            }),
        ],
    ),
    (
        "Screen",
        &[
            call("width", |web, _, _| {
                Ok(web.device.get().screen_width.into())
            }),
            call("height", |web, _, _| {
                Ok(web.device.get().screen_height.into())
            }),
            call("availWidth", |web, _, _| {
                Ok(web.device.get().screen_width.into())
            }),
            call("availHeight", |web, _, _| {
                Ok(web.device.get().screen_height.into())
            }),
            call("availLeft", |_, _, _| Ok(Value::ZERO)),
            call("availTop", |_, _, _| Ok(Value::ZERO)),
            call("colorDepth", |_, _, _| Ok(Value::int(24))),
            call("pixelDepth", |_, _, _| Ok(Value::int(24))),
            call("orientation", |web, this, _| {
                web.kept(this, "orientation", || {
                    Ok(web.new_platform(Interface::named("ScreenOrientation"), ()))
                })
            }),
        ],
    ),
    (
        "ScreenOrientation",
        &[
            call("type", |web, _, _| {
                let (name, _) = crate::device::turn_of(&web.device.get());
                Ok(web.text(name))
            }),
            call("angle", |web, _, _| {
                let (_, angle) = crate::device::turn_of(&web.device.get());
                Ok(Value::int(angle))
            }),
            call("unlock", |_, _, _| Ok(Value::UNDEFINED)),
            call("lock", |web, _, _| {
                let message = "screen.orientation.lock() is not available on this device.";
                Err(web.fail_dom("NotSupportedError", message))
            }),
        ],
    ),
    (
        "VisualViewport",
        &[
            call("offsetLeft", |_, _, _| Ok(Value::ZERO)),
            call("offsetTop", |_, _, _| Ok(Value::ZERO)),
            call("pageLeft", |web, _, _| {
                Ok(window_scroll(web, web.scope().global()).0.into())
            }),
            call("pageTop", |web, _, _| {
                Ok(window_scroll(web, web.scope().global()).1.into())
            }),
            call("width", |web, _, _| Ok(window_size(web).0.into())),
            call("height", |web, _, _| Ok(window_size(web).1.into())),
            call("scale", |_, _, _| Ok(Value::int(1))),
        ],
    ),
];
