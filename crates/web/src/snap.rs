//! Places that scrolling comes to rest at, as `scroll-snap-type` asks for.

use crate::boxes::{
    Rect, SCROLL_MARGINS, SCROLL_PADDINGS, Scroller, grow, limits, sides_of, union,
};
use crate::document::{info, root_element};
use crate::event::{self, flag};
use crate::idl::Interface;
use crate::node::contains_with_shadows;
use crate::scene::Scene;
use crate::web::Web;
use css::style::Style;
use css::{Property, Word};
use dom::{Kind, NodeRef};
use gc::{Marker, Trace};
use js::value::Value;
use layout::View;
use layout::view::pixels;

/// How something is scrolled.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    /// To a place.
    To,
    /// By a distance, so that places on the way there matter.
    By,
}

/// How much something wants to come to rest at certain places.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Strictness {
    /// Always.
    Mandatory,
    /// If one is near.
    Proximity,
}

/// Which part of an area goes where the same part of what is seen is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Align {
    /// The left or upper side.
    Low,
    /// The middle.
    Center,
    /// The right or lower side.
    High,
}

/// Something scrolling can come to rest at. The first of two things is always
/// for the horizontal axis.
struct Area {
    /// The element.
    node: NodeRef,
    /// Where it starts if nothing is scrolled, from the corner of what is seen.
    start: [f64; 2],
    /// Its size.
    size: [f64; 2],
    /// How it is aligned.
    align: [Option<Align>; 2],
    /// Whether scrolling must not go past it.
    is_barrier: bool,
}

/// What a scroll container came to rest at.
pub struct Snap {
    /// The container, or its document for a window.
    scroller: NodeRef,
    /// The elements that are aligned.
    targets: [Vec<NodeRef>; 2],
    /// Those programs know of.
    told: [Option<NodeRef>; 2],
}

unsafe impl Trace for Snap {
    fn trace(&self, marker: &mut Marker) {
        self.scroller.trace(marker);
        self.targets
            .iter()
            .for_each(|targets| targets.trace(marker));
        self.told.iter().for_each(|target| target.trace(marker));
    }
}

/// A scroll container that comes to rest at certain places.
struct Port {
    /// How much it wants that.
    strictness: [Option<Strictness>; 2],
    /// The size of what is seen.
    size: [f64; 2],
    /// The least and most it can be scrolled.
    limits: [(f64, f64); 2],
    /// Its areas in document order.
    areas: Vec<Area>,
    /// Whether it rests only where one area is aligned on both axes.
    is_pair: bool,
}

impl Area {
    /// Returns how far a port is scrolled when the area is aligned.
    fn place(&self, port: &Port, axis: usize) -> Option<f64> {
        let extra = self.size[axis] - port.size[axis];
        let share = match self.align[axis]? {
            Align::Low => 0.0,
            Align::Center => 0.5,
            Align::High => 1.0,
        };
        let (low, high) = port.limits[axis];
        Some((self.start[axis] + extra * share).round().clamp(low, high))
    }

    /// Reports whether some of the area is seen on an axis.
    fn is_seen(&self, port: &Port, axis: usize, at: f64) -> bool {
        let start = self.start[axis] - at;
        let end = start + self.size[axis];
        if self.size[axis] == 0.0 {
            return start >= 0.0 && start <= port.size[axis];
        }
        end > 0.0 && start < port.size[axis]
    }

    /// Reports whether the area fills all that is seen on an axis.
    fn covers(&self, port: &Port, axis: usize, at: f64) -> bool {
        let start = self.start[axis] - at;
        self.align[axis].is_some()
            && self.size[axis] > port.size[axis]
            && start <= 0.0
            && start + self.size[axis] >= port.size[axis]
    }
}

impl Port {
    /// Finds the place to come to rest at on an axis, given the place on the
    /// other one.
    fn choose(&self, axis: usize, from: f64, to: [f64; 2], way: Way) -> Option<f64> {
        let strictness = self.strictness[axis]?;
        let (wanted, other) = (to[axis], to[1 - axis]);
        let seen = self.areas.iter().filter(|area| {
            let place = area.place(self, axis);
            area.is_seen(self, 1 - axis, other)
                && place.is_some_and(|place| area.is_seen(self, axis, place))
        });
        let mut places: Vec<(f64, bool)> = seen
            .filter_map(|area| Some((area.place(self, axis)?, area.is_barrier)))
            .collect();
        let direction = wanted - from;
        if way == Way::By && direction != 0.0 {
            let is_ahead = |place: f64| (place - from) * direction > 0.0;
            let way_to = |place: f64| (place - from).abs();
            let barriers = places
                .iter()
                .filter(|(place, stops)| *stops && is_ahead(*place));
            let nearest = barriers.map(|(place, _)| way_to(*place)).reduce(f64::min);
            if let Some(nearest) = nearest.filter(|nearest| *nearest <= direction.abs()) {
                return Some(from + nearest.copysign(direction));
            }
            if places.iter().any(|(place, _)| is_ahead(*place)) {
                places.retain(|(place, _)| is_ahead(*place));
            }
        }
        let is_covered = self
            .areas
            .iter()
            .any(|area| area.covers(self, axis, wanted) && area.is_seen(self, 1 - axis, other));
        let mut best: Option<f64> = None;
        for (place, _) in places {
            let is_nearer =
                best.is_none_or(|best| (place - wanted).abs() < (best - wanted).abs() - 1e-6);
            if is_nearer {
                best = Some(place);
            }
        }
        let away = best.map_or(f64::INFINITY, |best| (best - wanted).abs());
        if is_covered && away > self.size[axis] / 3.0 {
            return Some(wanted);
        }
        best.filter(|_| strictness == Strictness::Mandatory || away <= self.size[axis] / 3.0)
    }

    /// Finds the place to come to rest at where one area is aligned on both
    /// axes.
    fn rest_at_one(&self, from: [f64; 2], to: [f64; 2], way: Way) -> [f64; 2] {
        let Some(strictness) = self.strictness[0] else {
            return to;
        };
        let mut places: Vec<[f64; 2]> = self
            .areas
            .iter()
            .filter_map(|area| {
                let place = [area.place(self, 0)?, area.place(self, 1)?];
                let is_seen = |axis: usize| area.is_seen(self, axis, place[axis]);
                (is_seen(0) && is_seen(1)).then_some(place)
            })
            .collect();
        if way == Way::By && from != to {
            let is_ahead = |place: &[f64; 2]| {
                (place[0] - from[0]) * (to[0] - from[0]) + (place[1] - from[1]) * (to[1] - from[1])
                    > 0.0
            };
            if places.iter().any(is_ahead) {
                places.retain(is_ahead);
            }
        }
        let away = |place: &[f64; 2]| (place[0] - to[0]).hypot(place[1] - to[1]);
        let best = places
            .into_iter()
            .min_by(|one, other| away(one).total_cmp(&away(other)));
        let near = |place: &[f64; 2]| {
            strictness == Strictness::Mandatory
                || [0, 1]
                    .iter()
                    .all(|axis| (place[*axis] - to[*axis]).abs() <= self.size[*axis] / 3.0)
        };
        best.filter(near).unwrap_or(to)
    }

    /// Finds the place to come to rest at.
    fn rest(&self, from: [f64; 2], to: [f64; 2], way: Way) -> [f64; 2] {
        if self.is_pair {
            return self.rest_at_one(from, to, way);
        }
        let found = [0, 1].map(|axis| self.choose(axis, from[axis], to, way));
        let [Some(x), Some(y)] = found else {
            return [found[0].unwrap_or(to[0]), found[1].unwrap_or(to[1])];
        };
        let is_seen = |axis: usize, place: f64, other: f64| {
            self.areas.iter().any(|area| {
                area.place(self, axis) == Some(place) && area.is_seen(self, 1 - axis, other)
                    || area.covers(self, axis, place) && area.is_seen(self, 1 - axis, other)
            })
        };
        if is_seen(0, x, y) && is_seen(1, y, x) {
            return [x, y];
        }
        if (x - to[0]).abs() <= (y - to[1]).abs() {
            let y = self.choose(1, from[1], [x, to[1]], way);
            [x, y.unwrap_or(to[1])]
        } else {
            let x = self.choose(0, from[0], [to[0], y], way);
            [x.unwrap_or(to[0]), y]
        }
    }

    /// Returns the elements that are aligned at a place.
    fn targets(&self, at: [f64; 2]) -> [Vec<NodeRef>; 2] {
        [0, 1].map(|axis| {
            if self.strictness[axis].is_none() {
                return Vec::new();
            }
            let is_target = |area: &&Area| {
                let place = area.place(self, axis);
                (place.is_some_and(|place| (place - at[axis]).abs() < 1.0)
                    || area.covers(self, axis, at[axis]))
                    && area.is_seen(self, axis, at[axis])
                    && area.is_seen(self, 1 - axis, at[1 - axis])
            };
            let found = self.areas.iter().filter(is_target);
            found.map(|area| area.node).collect()
        })
    }
}

/// Reports whether a style asks to come to rest only where an area is aligned
/// on both axes at once.
fn is_pair(style: &Style) -> bool {
    let items = style.get(Property::SCROLL_SNAP_TYPE).items();
    items[0].word() == Some(Word::PAIR)
}

/// Returns on which axes a style asks to come to rest, and how much.
fn read_type(style: &Style) -> [Option<Strictness>; 2] {
    let items = style.get(Property::SCROLL_SNAP_TYPE).items();
    let strictness = match items.iter().any(|item| item.is(Word::MANDATORY)) {
        true => Strictness::Mandatory,
        false => Strictness::Proximity,
    };
    let is_vertical = style.flow().is_vertical;
    let (x, y) = match items[0].word() {
        Some(Word::X) => (true, false),
        Some(Word::Y) => (false, true),
        Some(Word::BLOCK) => (is_vertical, !is_vertical),
        Some(Word::INLINE) => (!is_vertical, is_vertical),
        Some(Word::BOTH | Word::PAIR) => (true, true),
        _ => (false, false),
    };
    [x.then_some(strictness), y.then_some(strictness)]
}

/// Returns how an area is aligned in a container.
fn read_align(style: &Style, around: &Style) -> [Option<Align>; 2] {
    let items = style.get(Property::SCROLL_SNAP_ALIGN).items();
    let flow = around.flow();
    let read = |word: Option<Word>, part: u8| match word {
        Some(Word::CENTER) => Some(Align::Center),
        Some(word @ (Word::START | Word::END)) => {
            let side = flow.side(part + u8::from(word == Word::END));
            Some(match side {
                1 | 2 => Align::High,
                _ => Align::Low,
            })
        }
        _ => None,
    };
    let block = read(items[0].word(), 0);
    let inline = read(items.last().and_then(css::Value::word), 2);
    match flow.is_vertical {
        true => [block, inline],
        false => [inline, block],
    }
}

/// Returns the style of a scroll container.
fn style_of<'v>(scene: &Scene, view: &'v View, number: u32) -> &'v Style {
    let root = root_element(scene.document).filter(|_| number == 0);
    match root.and_then(|root| view.first_spot(root)) {
        Some(root) => view.style(root),
        None => view.style(number),
    }
}

/// Returns a scroll container with its areas, if it comes to rest somewhere.
fn port_of(scene: &Scene, view: &View, number: u32) -> Option<Port> {
    let style = style_of(scene, view, number);
    let strictness = read_type(style);
    if strictness == [None; 2] {
        return None;
    }
    let inner = pixels(&view.spot(number).fragment.padding_box());
    let whole: Rect = match number {
        0 => inner,
        _ => view.place(scene, number).bounds(inner),
    };
    let paddings = sides_of(style, &SCROLL_PADDINGS, (whole[2], whole[3]));
    let seen = grow(whole, paddings.map(|side| -side));
    let scroll = view.scroll(scene, number);
    let is_pair = is_pair(style);
    let mut areas = Vec::new();
    for own in &view.tree.boxes {
        if own.style.get(Property::SCROLL_SNAP_ALIGN).is(Word::NONE) {
            continue;
        }
        let Some(node) = own.node.filter(|node| node.kind() == Kind::Element) else {
            continue;
        };
        let Some(first) = view.first_spot(node).filter(|first| *first != 0) else {
            continue;
        };
        if areas.iter().any(|area: &Area| area.node == node) {
            continue;
        }
        let mut align = read_align(&own.style, style);
        for (axis, align) in align.iter_mut().enumerate() {
            if scroller_along(view, first, axis) != number {
                *align = None;
            }
        }
        if align == [None; 2] || is_pair && align.contains(&None) {
            continue;
        }
        let spots = view.box_of(node).map(|id| view.spots_of(id));
        let rects: Vec<Rect> = spots
            .into_iter()
            .flatten()
            .map(|spot| {
                let size = view.spot(spot).fragment.size;
                let rect = [0.0, 0.0, size.width.to_f64(), size.height.to_f64()];
                view.place(scene, spot).bounds(rect)
            })
            .collect();
        let margins = sides_of(&own.style, &SCROLL_MARGINS, (0.0, 0.0));
        let [x, y, width, height] = grow(union(&rects), margins);
        areas.push(Area {
            node,
            start: [x - seen[0] + scroll.0, y - seen[1] + scroll.1],
            size: [width, height],
            align,
            is_barrier: own.style.word(Property::SCROLL_SNAP_STOP) == Word::ALWAYS,
        });
    }
    Some(Port {
        strictness,
        is_pair,
        size: [seen[2].max(0.0), seen[3].max(0.0)],
        limits: limits(view, number),
        areas,
    })
}
/// Returns the spot of the scroll container around another spot that an area
/// in it is for on an axis: the next one that can be scrolled along it.
fn scroller_along(view: &View, number: u32, axis: usize) -> u32 {
    let mut at = scroller_around(view, number);
    while at != 0 && !view.scrolls_along(at, axis == 0) {
        at = scroller_around(view, at);
    }
    at
}

/// Returns the spot of the scroll container around another spot.
pub fn scroller_around(view: &View, number: u32) -> u32 {
    let mut at = view.spot(number).parent;
    while at != 0 && !view.is_scroller(at) {
        at = view.spot(at).parent;
    }
    at
}

impl Web {
    /// Returns the place scrolling comes to rest at instead of another one, and
    /// notes what is there.
    pub fn snap(
        &self,
        scene: &Scene,
        view: &View,
        number: u32,
        what: Scroller,
        to: (f64, f64),
        way: Way,
    ) -> (f64, f64) {
        let Some(port) = port_of(scene, view, number) else {
            return to;
        };
        let from = view.scroll(scene, number);
        let found = port.rest([from.0, from.1], [to.0, to.1], way);
        self.note_snap(what, port.targets(found));
        (found[0], found[1])
    }

    /// Returns the place scrolling by a distance comes to rest at instead of
    /// another one.
    pub fn rest_at(&self, scene: &Scene, view: &View, number: u32, to: (f64, f64)) -> (f64, f64) {
        let Some(port) = port_of(scene, view, number) else {
            return to;
        };
        let from = view.scroll(scene, number);
        let [x, y] = port.rest([from.0, from.1], [to.0, to.1], Way::By);
        (x, y)
    }

    /// Returns the place a scroll container comes to rest at when it is scrolled to
    /// an element: where that is aligned, or else `to`.
    pub fn aligned_place(
        &self,
        scene: &Scene,
        view: &View,
        number: u32,
        node: NodeRef,
        to: (f64, f64),
    ) -> (f64, f64) {
        let Some(port) = port_of(scene, view, number) else {
            return to;
        };
        let Some(area) = port.areas.iter().find(|area| area.node == node) else {
            return to;
        };
        let place = |axis: usize| port.strictness[axis].and_then(|_| area.place(&port, axis));
        (place(0).unwrap_or(to.0), place(1).unwrap_or(to.1))
    }

    /// Notes what a scroll container came to rest at.
    fn note_snap(&self, what: Scroller, targets: [Vec<NodeRef>; 2]) {
        let (Scroller::Window(scroller) | Scroller::Element(scroller)) = what;
        let info = info(scroller.owner()).expect("a window shows it");
        let mut snaps = info.snaps.borrow_mut();
        match snaps.iter_mut().find(|snap| snap.scroller == scroller) {
            Some(known) => known.targets = targets,
            None => snaps.push(Snap {
                scroller,
                targets,
                told: [None; 2],
            }),
        }
    }

    /// Reports on which axes an element is what the scroll container around it
    /// came to rest at.
    pub fn is_snapped(&self, node: NodeRef) -> [bool; 2] {
        let Some(info) = info(node.owner()) else {
            return [false; 2];
        };
        let snaps = info.snaps.borrow();
        [0, 1].map(|axis| snaps.iter().any(|snap| snap.targets[axis].contains(&node)))
    }

    /// Brings all scroll containers of a page that was laid out to rest again.
    pub fn snap_again(&self, scene: &Scene, view: &View) {
        let root = root_element(scene.document);
        let mut ports: Vec<(u32, Scroller)> = Vec::new();
        for own in &view.tree.boxes {
            if own.style.get(Property::SCROLL_SNAP_TYPE).is(Word::NONE) {
                continue;
            }
            let Some(node) = own.node.filter(|node| node.kind() == Kind::Element) else {
                continue;
            };
            let found = match view.first_spot(node) {
                _ if Some(node) == root => (0, Scroller::Window(scene.document)),
                Some(number) if view.is_scroller(number) => (number, Scroller::Element(node)),
                _ => continue,
            };
            if !ports.iter().any(|(known, _)| *known == found.0) {
                ports.push(found);
            }
        }
        let info = scene.info();
        info.snaps.borrow_mut().retain(|snap| {
            ports.iter().any(|(_, what)| {
                let (Scroller::Window(node) | Scroller::Element(node)) = what;
                *node == snap.scroller
            })
        });
        for (number, what) in ports {
            self.snap_port(scene, view, number, what);
        }
    }

    /// Brings a scroll container to rest again: where it was, if what it was
    /// aligned with is still there.
    fn snap_port(&self, scene: &Scene, view: &View, number: u32, what: Scroller) {
        let Some(port) = port_of(scene, view, number) else {
            return;
        };
        let (Scroller::Window(scroller) | Scroller::Element(scroller)) = what;
        let info = scene.info();
        let before = {
            let snaps = info.snaps.borrow();
            let known = snaps.iter().find(|snap| snap.scroller == scroller);
            known.map(|snap| snap.targets.clone()).unwrap_or_default()
        };
        let (focused, target) = (info.focused.get(), info.target.get());
        let now = view.scroll(scene, number);
        let now = [now.0, now.1];
        let mut to = now;
        let mut is_kept = [false; 2];
        for axis in [0, 1] {
            let known: Vec<&Area> = port
                .areas
                .iter()
                .filter(|area| area.align[axis].is_some() && before[axis].contains(&area.node))
                .collect();
            let holds = |wanted: Option<NodeRef>| {
                let wanted = wanted?;
                let mut inner = known.iter().rev();
                inner.find(|area| contains_with_shadows(area.node, wanted))
            };
            let chosen = holds(focused)
                .or_else(|| holds(target))
                .or_else(|| known.first());
            let Some(chosen) = chosen else { continue };
            is_kept[axis] = true;
            if !chosen.covers(&port, axis, now[axis]) {
                to[axis] = chosen.place(&port, axis).unwrap_or(now[axis]);
            }
        }
        let found = port.rest(now, to, Way::To);
        for axis in [0, 1] {
            if !is_kept[axis] {
                to[axis] = found[axis];
            }
        }
        let [across, down] = port.limits;
        to = [to[0].clamp(across.0, across.1), to[1].clamp(down.0, down.1)];
        let targets = port.targets(to);
        let has_new = targets != before;
        self.note_snap(what, targets);
        let has_moved = self.put_scroll(what, (to[0], to[1])) != (to[0], to[1]);
        if (has_moved || has_new) && !info.scroll_events.borrow().contains(&scroller) {
            info.scroll_events.borrow_mut().push(scroller);
            self.want_frame();
        }
    }

    /// Tells programs that a scroll container came to rest at something else.
    pub fn tell_snap(&self, scroller: NodeRef) {
        let Some(info) = info(scroller.owner()) else {
            return;
        };
        let news = {
            let mut snaps = info.snaps.borrow_mut();
            let Some(snap) = snaps.iter_mut().find(|snap| snap.scroller == scroller) else {
                return;
            };
            let now = [0, 1].map(|axis| {
                let targets = &snap.targets[axis];
                let known = snap.told[axis].filter(|known| targets.contains(known));
                known.or_else(|| targets.first().copied())
            });
            if std::mem::replace(&mut snap.told, now) == now {
                return;
            }
            now
        };
        let is_window = scroller.kind() == Kind::Document;
        let styled = match is_window {
            true => root_element(scroller),
            false => Some(scroller),
        };
        let is_vertical = styled.is_some_and(|node| self.style_of(node).flow().is_vertical);
        let [x, y] = news.map(|node| self.wrap_or_null(node));
        let (block, inline): (Value, Value) = if is_vertical { (x, y) } else { (y, x) };
        let fields = [("snapTargetBlock", block), ("snapTargetInline", inline)];
        let flags = if is_window { flag::BUBBLES } else { 0 };
        let interface = Interface::named("SnapEvent");
        for kind in ["scrollsnapchanging", "scrollsnapchange"] {
            let made = event::new_event(self, interface, kind, flags, &fields);
            event::dispatch_to(self, event::Target::Node(scroller), made, None);
        }
    }
}
