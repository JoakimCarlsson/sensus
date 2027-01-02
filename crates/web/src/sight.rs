//! `IntersectionObserver` and `ResizeObserver`: programs that want to know when
//! elements come into view or have another size.

use crate::bind::{Class, NEW, call};
use crate::document::info;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use css::{Property, Word};
use dom::{Kind, NodeRef};
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use layout::view::pixels;
use layout::{Shape, View};
use std::cell::{Cell, RefCell};

/// How far from the view elements with `loading=lazy` start to load.
const LAZY_MARGIN: &str = "1250px";

/// A rectangle: its place, width and height.
type Rect = [f64; 4];

/// The distances a rectangle grows by on its sides, from the top on. Each is a
/// number of pixels or, if the second part is set, a part of a hundred.
type Margins = [(f64, bool); 4];

/// All observers that watch something.
#[derive(Default)]
pub struct Lookers {
    /// Those of elements that come into view.
    seers: RefCell<Vec<Obj>>,
    /// Those of sizes.
    sizers: RefCell<Vec<Obj>>,
    /// What pages were like when they were told last.
    stamp: Cell<u64>,
    /// Whether some are about to be told.
    is_telling: Cell<bool>,
    /// Elements with `loading=lazy` that wait to come near the view.
    lazy: RefCell<Vec<NodeRef>>,
    /// Images that are chosen by the size they are laid out with.
    fitted: RefCell<Vec<NodeRef>>,
}

unsafe impl Trace for Lookers {
    fn trace(&self, marker: &mut Marker) {
        self.seers.borrow().trace(marker);
        self.sizers.borrow().trace(marker);
        self.lazy.borrow().trace(marker);
        self.fitted.borrow().trace(marker);
    }
}

/// An element whose place is watched.
struct Seen {
    /// The element.
    target: NodeRef,
    /// How many thresholds it reached, or nothing before the first look.
    reached: Option<usize>,
}

/// The data of an observer of places.
struct SeerData {
    /// The window it belongs to.
    home: Obj,
    /// The function.
    callback: Value,
    /// What elements come into view of, or nothing for the window.
    root: Option<NodeRef>,
    /// How much larger that is.
    margins: Margins,
    /// How much larger other things that scroll are.
    scroll_margins: Margins,
    /// The parts that matter.
    thresholds: Vec<f64>,
    /// How long to wait between looks.
    delay: f64,
    /// Whether it asks for more than places.
    is_strict: bool,
    /// The elements.
    seen: RefCell<Vec<Seen>>,
    /// Entries it was not told about yet.
    entries: RefCell<Vec<Obj>>,
}

unsafe impl Trace for SeerData {
    fn trace(&self, marker: &mut Marker) {
        self.home.trace(marker);
        self.callback.trace(marker);
        self.root.trace(marker);
        for own in &*self.seen.borrow() {
            own.target.trace(marker);
        }
        self.entries.borrow().trace(marker);
    }
}

/// The data of an entry about a place.
struct SightData {
    /// When it was seen.
    time: f64,
    /// What it came into view of.
    root: Option<Obj>,
    /// Where the element is.
    target_rect: Obj,
    /// The part that is seen.
    seen_rect: Obj,
    /// Whether any of it is seen.
    is_seen: bool,
    /// How much of it.
    ratio: f64,
    /// The element.
    target: NodeRef,
}

unsafe impl Trace for SightData {
    fn trace(&self, marker: &mut Marker) {
        self.root.trace(marker);
        self.target_rect.trace(marker);
        self.seen_rect.trace(marker);
        self.target.trace(marker);
    }
}

/// Which size of an element is watched.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    /// That of its content.
    Content,
    /// That with its borders.
    Border,
    /// That of its content in dots of the screen.
    Dots,
}

/// An element whose size is watched.
struct Sized {
    /// The element.
    target: NodeRef,
    /// Which size.
    side: Side,
    /// The size it had last.
    last: (f64, f64),
}

/// The data of an observer of sizes.
struct SizerData {
    /// The window it belongs to.
    home: Obj,
    /// The function.
    callback: Value,
    /// The elements.
    sized: RefCell<Vec<Sized>>,
}

unsafe impl Trace for SizerData {
    fn trace(&self, marker: &mut Marker) {
        self.home.trace(marker);
        self.callback.trace(marker);
        for own in &*self.sized.borrow() {
            own.target.trace(marker);
        }
    }
}

/// The data of an entry about a size.
struct SizeData {
    /// The element.
    target: NodeRef,
    /// The rectangle of its content.
    rect: Obj,
    /// The sizes with borders, of the content and in dots, along lines first.
    sizes: [(f64, f64); 3],
}

unsafe impl Trace for SizeData {
    fn trace(&self, marker: &mut Marker) {
        self.target.trace(marker);
        self.rect.trace(marker);
    }
}

/// The data of a size.
struct PairData((f64, f64));

unsafe impl Trace for PairData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the data of an observer of places.
fn seer(object: &Obj) -> &SeerData {
    data::<SeerData>(object).expect("the object is an observer")
}

/// Returns the data of an observer of sizes.
fn sizer(object: &Obj) -> &SizerData {
    data::<SizerData>(object).expect("the object is an observer")
}

/// Returns the data of an entry about a place.
fn sight(object: &Obj) -> &SightData {
    data::<SightData>(object).expect("the interface was checked")
}

/// Returns the data of an entry about a size.
fn size(object: &Obj) -> &SizeData {
    data::<SizeData>(object).expect("the interface was checked")
}

/// Reads one to four distances.
fn read_margins(text: &str) -> Option<Margins> {
    const UNITS: [(&str, f64); 7] = [
        ("px", 1.0),
        ("cm", 96.0 / 2.54),
        ("mm", 9.6 / 2.54),
        ("q", 2.4 / 2.54),
        ("in", 96.0),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
    ];
    let read = |part: &str| {
        let part = part.to_ascii_lowercase();
        if let Some(number) = part.strip_suffix('%') {
            return Some((number.parse().ok()?, true));
        }
        if part.parse() == Ok(0.0) {
            return Some((0.0, false));
        }
        let (number, scale) = UNITS
            .iter()
            .find_map(|(unit, scale)| Some((part.strip_suffix(unit)?, scale)))?;
        let number: f64 = number.parse().ok()?;
        Some(((number * scale).trunc(), false))
    };
    let parts: Option<Vec<(f64, bool)>> = text.split_ascii_whitespace().map(read).collect();
    Some(match parts?[..] {
        [] => [(0.0, false); 4],
        [all] => [all; 4],
        [down, across] => [down, across, down, across],
        [top, across, bottom] => [top, across, bottom, across],
        [top, right, bottom, left] => [top, right, bottom, left],
        _ => return None,
    })
}

/// Writes distances.
fn show_margins(margins: &Margins) -> String {
    let parts = margins.map(|(number, is_part)| {
        let unit = if is_part { "%" } else { "px" };
        format!("{number}{unit}")
    });
    parts.join(" ")
}

/// Returns a larger rectangle.
fn grown(rect: Rect, margins: &Margins) -> Rect {
    let by = |at: usize, whole: f64| {
        let (number, is_part) = margins[at];
        if is_part {
            number * whole / 100.0
        } else {
            number
        }
    };
    let [x, y, width, height] = rect;
    let (top, bottom) = (by(0, height), by(2, height));
    let (right, left) = (by(1, width), by(3, width));
    [
        x - left,
        y - top,
        (width + left + right).max(0.0),
        (height + top + bottom).max(0.0),
    ]
}

/// Returns what two rectangles share, which may be a line or a point.
fn shared(one: Rect, other: Rect) -> Option<Rect> {
    let (x, y) = (one[0].max(other[0]), one[1].max(other[1]));
    let right = (one[0] + one[2]).min(other[0] + other[2]);
    let bottom = (one[1] + one[3]).min(other[1] + other[3]);
    (right >= x && bottom >= y).then(|| [x, y, right - x, bottom - y])
}

/// Takes what is seen of an element back into the coordinates of its own
/// window, where it lies at `own` there and at `whole` in the outermost one.
fn returned(seen: Rect, whole: Rect, own: Rect) -> Rect {
    let scale = |at: usize| {
        if whole[at] == 0.0 {
            1.0
        } else {
            own[at] / whole[at]
        }
    };
    let (across, down) = (scale(2), scale(3));
    [
        own[0] + (seen[0] - whole[0]) * across,
        own[1] + (seen[1] - whole[1]) * down,
        seen[2] * across,
        seen[3] * down,
    ]
}

/// What was found out about an element and a root.
struct Look {
    /// Where the root is, if a program may know.
    root: Option<Rect>,
    /// Where the element is.
    target: Rect,
    /// What is seen of it.
    seen: Option<Rect>,
}

impl Web {
    /// Returns the rectangle of the window of a document.
    fn port_of(&self, document: NodeRef) -> Rect {
        let view = self.view_of(document);
        view.map_or([0.0; 4], |(_, view)| {
            [
                0.0,
                0.0,
                view.size.width.to_f64(),
                view.size.height.to_f64(),
            ]
        })
    }

    /// Looks whether an element is in view.
    fn look(&self, own: &SeerData, target: NodeRef) -> Look {
        let document = target.owner();
        let top = self.top_document(document);
        let is_far = self
            .global_for(document)
            .zip(self.global_for(top))
            .is_none_or(|(near, far)| !self.is_near(near, far));
        let root_node = own.root.unwrap_or(top);
        let is_window = root_node.kind() == Kind::Document;
        let root = if is_window {
            self.port_of(root_node)
        } else {
            self.root_rect(root_node)
        };
        let hides_root = own.root.is_none() && is_far;
        let root = if hides_root {
            root
        } else {
            grown(root, &own.margins)
        };
        let mut look = Look {
            root: (!hides_root).then_some(root),
            target: [0.0; 4],
            seen: None,
        };
        let Some((scene, view)) = self.view_of(document) else {
            look.root = look.root.map(|_| [0.0; 4]);
            return look;
        };
        let rects = crate::boxes::element_rects(&scene, &view, target);
        let is_apart = own.root.is_some() && root_node.owner() != document;
        if is_apart || rects.is_empty() || !crate::node::is_connected(target) {
            look.root = look.root.map(|_| [0.0; 4]);
            if !is_apart && !rects.is_empty() {
                look.target = crate::boxes::union(&rects);
            }
            return look;
        }
        look.target = crate::boxes::union(&rects);
        if view.tree.has_skipped && self.skipper_around(target).is_some() {
            return look;
        }
        look.seen = self.clipped(own, root_node, root, target, &view, look.target);
        look
    }

    /// Returns the outermost document around one.
    fn top_document(&self, document: NodeRef) -> NodeRef {
        let mut document = document;
        while let Some(frame) = self.frame_around(document) {
            document = frame.owner();
        }
        document
    }

    /// Returns the frame a document is in.
    pub fn frame_around(&self, document: NodeRef) -> Option<NodeRef> {
        let scope = self.scope_of(self.global_for(document)?)?;
        scope.window.as_ref()?.shown_frame()
    }

    /// Returns the rectangle elements come into view of in an element.
    fn root_rect(&self, node: NodeRef) -> Rect {
        let Some((scene, view)) = self.view_of(node.owner()) else {
            return [0.0; 4];
        };
        if let Some(number) = view.first_spot(node)
            && view.is_clipping(number)
        {
            let inner = pixels(&view.spot(number).fragment.padding_box());
            return view.place(&scene, number).bounds(inner);
        }
        crate::boxes::union(&crate::boxes::element_rects(&scene, &view, node))
    }

    /// Cuts a rectangle by all that hides parts of it up to a root. Returns
    /// nothing if nothing is left, or the root is not around the element. What
    /// is left is given in the coordinates of the element's own window.
    fn clipped(
        &self,
        own: &SeerData,
        root_node: NodeRef,
        root: Rect,
        target: NodeRef,
        view: &View,
        rect: Rect,
    ) -> Option<Rect> {
        let mut document = target.owner();
        let mut seen = rect;
        let mut whole = rect;
        let mut boxed = std::iter::successors(Some(target), |node| node.parent());
        let mut at = boxed.find_map(|node| view.first_spot(node))?;
        let mut is_inside = view.box_of(target).is_none();
        let mut kept = None;
        loop {
            let (scene, view) = match kept.take() {
                Some(known) => known,
                None => self.view_of(document)?,
            };
            while at != 0 {
                if !std::mem::take(&mut is_inside) {
                    at = view.spot(at).parent;
                }
                let id = view.spot(at).fragment.id;
                if view.tree[id].node == Some(root_node) {
                    return Some(returned(shared(seen, root)?, whole, rect));
                }
                if at != 0 && view.is_clipping(at) {
                    let mut port = view.clip_area(at);
                    if view.is_scroller(at) {
                        port = grown(port, &own.scroll_margins);
                    }
                    seen = shared(seen, view.place(&scene, at).bounds(port))?;
                }
            }
            if root_node == document {
                return Some(returned(shared(seen, root)?, whole, rect));
            }
            if root_node.owner() == document && root_node.kind() != Kind::Document {
                return None;
            }
            let port = [
                0.0,
                0.0,
                view.size.width.to_f64(),
                view.size.height.to_f64(),
            ];
            seen = shared(seen, grown(port, &own.scroll_margins))?;
            let frame = self.frame_around(document)?;
            document = frame.owner();
            let (scene, view) = self.view_of(document)?;
            at = view.first_spot(frame)?;
            let inner = pixels(&view.spot(at).fragment.content_box());
            let place = view.place(&scene, at);
            let moved =
                |own: Rect| place.bounds([inner[0] + own[0], inner[1] + own[1], own[2], own[3]]);
            seen = moved(seen);
            whole = moved(whole);
            kept = Some((scene, view));
        }
    }

    /// Makes an element with `loading=lazy` wait until it is near the view.
    pub fn defer_lazy(&self, node: NodeRef) {
        let mut waiting = self.roots.lookers.lazy.borrow_mut();
        if !waiting.contains(&node) {
            waiting.push(node);
        }
        drop(waiting);
        self.want_frame();
    }

    /// Has an image chosen anew before a picture is made, as long as it asks for
    /// one by the size it is laid out with.
    pub fn follow_fit(&self, node: NodeRef) {
        let sizes = crate::form::attribute(node, dom::name::sizes).unwrap_or_default();
        let is_asked = sizes.trim_start().get(..4);
        if is_asked.is_some_and(|own| own.eq_ignore_ascii_case("auto")) {
            self.follow_look(node);
        }
    }

    /// Has the picture of an element chosen before a picture is made.
    pub fn follow_look(&self, node: NodeRef) {
        let mut fitted = self.roots.lookers.fitted.borrow_mut();
        if !fitted.contains(&node) {
            fitted.push(node);
        }
    }

    /// Reports whether an element is in view or near enough to load.
    pub fn is_near_view(&self, node: NodeRef) -> bool {
        self.is_around_view(node, LAZY_MARGIN)
    }

    /// Reports whether an element is in view.
    pub fn is_in_view(&self, node: NodeRef) -> bool {
        self.is_around_view(node, "0px")
    }

    /// Reports whether an element is at most a margin away from the view.
    pub(crate) fn is_around_view(&self, node: NodeRef, margin: &str) -> bool {
        let Some(home) = self.global_for(node.owner()) else {
            return false;
        };
        let margins = read_margins(margin).expect("the margin is valid");
        let own = SeerData {
            home,
            callback: Value::UNDEFINED,
            root: None,
            margins,
            scroll_margins: margins,
            thresholds: Vec::new(),
            delay: 0.0,
            is_strict: false,
            seen: RefCell::default(),
            entries: RefCell::default(),
        };
        self.look(&own, node).seen.is_some()
    }

    /// Loads the elements that wait for the view and are near it, or no
    /// longer ask to wait.
    fn wake_lazy(&self) {
        let waiting = self.roots.lookers.lazy.take();
        if waiting.is_empty() {
            return;
        }
        let waiting = List::from_vec(&self.heap, waiting);
        for node in waiting.iter() {
            let node = *node;
            let is_lazy = self.is_lazy(node);
            let Some(global) = self.global_for(node.owner()) else {
                continue;
            };
            let is_ready = !is_lazy
                || (crate::node::is_connected(node)
                    && !self.is_picture_idle(node)
                    && self.is_near_view(node));
            if !is_ready {
                self.roots.lookers.lazy.borrow_mut().push(node);
                continue;
            }
            self.in_realm(self.realm_of_window(global), || self.resume_lazy(node));
        }
    }

    /// Reports whether an element is a picture nobody will see and no program
    /// listens for, so that it is not worth finding out where it is.
    fn is_picture_idle(&self, node: NodeRef) -> bool {
        self.is_unseen.get() && node.is_html(dom::name::img) && !crate::event::is_heard(node)
    }

    /// Reports whether an element asks to load when it is near the view and
    /// its document may run programs, as only then that is honored.
    pub fn is_lazy(&self, node: NodeRef) -> bool {
        let is_asked = crate::form::attribute(node, dom::name::loading)
            .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"));
        let mut window = self.global_for(node.owner());
        while is_asked && let Some(global) = window {
            let Some(scope) = self.scope_of(global) else {
                break;
            };
            let frame = scope.window.as_ref().and_then(|window| window.frame.get());
            let allowed = frame.and_then(|frame| crate::form::attribute(frame, dom::name::sandbox));
            let has_scripts = allowed.is_none_or(|allowed| {
                allowed
                    .split_ascii_whitespace()
                    .any(|word| word.eq_ignore_ascii_case("allow-scripts"))
            });
            if !has_scripts {
                return false;
            }
            window = self.parent_of(global);
        }
        is_asked
    }

    /// Stops an element from waiting for the view.
    pub fn forget_lazy(&self, node: NodeRef) {
        self.roots
            .lookers
            .lazy
            .borrow_mut()
            .retain(|own| *own != node);
    }

    /// Asks for a frame if an element waits for the view, as `loading` may
    /// have changed.
    pub fn lazy_changed(&self, node: NodeRef) {
        if self.roots.lookers.lazy.borrow().contains(&node) {
            self.want_frame();
        }
    }

    /// Loads what an element waited with.
    fn resume_lazy(&self, node: NodeRef) {
        if node.is_html(dom::name::img) {
            self.resume_picture(node);
        } else if node.is_html(dom::name::iframe) {
            self.resume_frame(node);
        } else if crate::media::is_media(node) {
            self.media_loading_changed(node);
        }
    }

    /// Returns a number that changes with the pages and all that can move what
    /// is on them.
    pub fn sight_stamp(&self) -> u64 {
        let mut stamp = crate::info::version()
            .wrapping_mul(31)
            .wrapping_add(crate::motion::version());
        for global in &*self.roots.globals.borrow() {
            let document = self
                .scope_of(*global)
                .and_then(|scope| scope.document.get());
            let Some(document) = document else { continue };
            let version = document.as_document().map_or(0, |own| own.version.get());
            let scroll = info(document).map_or((0.0, 0.0), |info| info.scroll.get());
            for part in [
                document.as_ptr() as u64,
                version,
                scroll.0.to_bits(),
                scroll.1.to_bits(),
            ] {
                stamp = (stamp ^ part).wrapping_mul(0x0100_0000_01b3);
            }
        }
        stamp
    }

    /// Asks for a picture if observers may have something to see.
    pub fn notice_sights(&self) {
        let lookers = &self.roots.lookers;
        let is_idle = !(css::parse::may_skip() && !self.is_unseen.get())
            && lookers.seers.borrow().is_empty()
            && lookers.sizers.borrow().is_empty()
            && lookers.lazy.borrow().is_empty()
            && lookers.fitted.borrow().is_empty();
        if !is_idle && !self.is_frame_due.get() && lookers.stamp.get() != self.sight_stamp() {
            self.want_frame();
        }
    }

    /// Tells observers what changed, before a picture is made.
    pub fn tell_sights(&self) {
        let lookers = &self.roots.lookers;
        let globals = self.all_globals();
        lookers
            .seers
            .borrow_mut()
            .retain(|object| globals.contains(&seer(object).home));
        lookers
            .sizers
            .borrow_mut()
            .retain(|object| globals.contains(&sizer(object).home));
        self.remember_sizes();
        self.tell_sizes();
        self.wake_lazy();
        for node in List::from_vec(&self.heap, lookers.fitted.take()).iter() {
            if crate::node::is_connected(*node) {
                self.look_again(*node);
                self.follow_fit(*node);
            }
        }
        let seers = lookers.seers.borrow().clone();
        for object in self.hold(seers).iter().copied() {
            let own = seer(&object);
            let realm = self.realm_of_window(own.home);
            self.in_realm(realm, || self.look_at_all(own));
            if !own.entries.borrow().is_empty() {
                self.tell_seers_soon();
            }
        }
        lookers.stamp.set(self.sight_stamp());
    }

    /// Looks at all elements of an observer.
    fn look_at_all(&self, own: &SeerData) {
        let time = self.now();
        let count = own.seen.borrow().len();
        for at in 0..count {
            let target = own.seen.borrow()[at].target;
            if own.root.is_none() && self.global_for(target.owner()).is_none() {
                continue;
            }
            let look = self.look(own, target);
            let area = look.target[2] * look.target[3];
            let ratio = match look.seen {
                Some(_) if area == 0.0 => 1.0,
                Some(seen) => (seen[2] * seen[3] / area).min(1.0),
                None => 0.0,
            };
            let reached = match look.seen {
                Some(_) => own.thresholds.iter().filter(|own| **own <= ratio).count(),
                None => 0,
            };
            if own.seen.borrow()[at].reached == Some(reached) {
                continue;
            }
            own.seen.borrow_mut()[at].reached = Some(reached);
            let rect = |[x, y, width, height]: Rect| self.new_fixed_rect(x, y, width, height);
            let entry = SightData {
                time,
                root: look.root.map(rect),
                target_rect: rect(look.target),
                seen_rect: rect(look.seen.unwrap_or([0.0; 4])),
                is_seen: reached > 0,
                ratio,
                target,
            };
            let entry = self.new_platform(Interface::named("IntersectionObserverEntry"), entry);
            own.entries.borrow_mut().push(entry);
        }
    }

    /// Calls the functions of observers of places in a task.
    fn tell_seers_soon(&self) {
        if self.roots.lookers.is_telling.replace(true) {
            return;
        }
        self.queue_task(Vec::new(), |web, _| {
            web.roots.lookers.is_telling.set(false);
            let seers = List::from_vec(&web.heap, web.roots.lookers.seers.borrow().clone());
            for object in seers.iter() {
                let own = seer(object);
                if own.entries.borrow().is_empty() {
                    continue;
                }
                web.in_realm(web.realm_of_window(own.home), || {
                    let list = web.take_entries(own);
                    let this = (*object).into();
                    web.invoke(own.callback, this, &[list.into(), this]);
                });
            }
        });
    }

    /// Takes the entries an observer was not told about.
    fn take_entries(&self, own: &SeerData) -> Obj {
        let entries = List::from_vec(&self.heap, own.entries.take());
        let list = self.new_array(&[]);
        for entry in entries.iter() {
            self.push(list, (*entry).into());
        }
        list
    }

    /// Returns the rectangle of the content of an element with the sizes with
    /// borders, of the content and in dots, along lines first.
    fn measure(&self, node: NodeRef) -> (Rect, [(f64, f64); 3]) {
        let nothing = ([0.0; 4], [(0.0, 0.0); 3]);
        let Some((scene, view)) = self.view_of(node.owner()) else {
            return nothing;
        };
        let Some(number) = view.first_spot(node) else {
            return nothing;
        };
        let fragment = &view.spot(number).fragment;
        if !matches!(fragment.shape, Shape::Block) {
            return nothing;
        }
        let inner = pixels(&fragment.content_box());
        let port = pixels(&fragment.padding_box());
        let rect = [inner[0] - port[0], inner[1] - port[1], inner[2], inner[3]];
        let is_down = view.style(number).word(Property::WRITING_MODE) != Word::HORIZONTAL_TB;
        let turned = |width: f64, height: f64| {
            if is_down {
                (height, width)
            } else {
                (width, height)
            }
        };
        let place = view.place(&scene, number);
        let ratio = self.device_for(self.global_for(node.owner())).ratio;
        let dots =
            |start: f64, length: f64| ((start + length) * ratio).round() - (start * ratio).round();
        let sizes = [
            turned(fragment.size.width.to_f64(), fragment.size.height.to_f64()),
            turned(inner[2], inner[3]),
            turned(
                dots(place.x + inner[0], inner[2]),
                dots(place.y + inner[1], inner[3]),
            ),
        ];
        (rect, sizes)
    }

    /// Tells observers about new sizes until there are none, or only such that
    /// could go on forever.
    fn tell_sizes(&self) {
        if self.roots.lookers.sizers.borrow().is_empty() {
            return;
        }
        let mut shallowest = 0;
        loop {
            let sizers = self.roots.lookers.sizers.borrow().clone();
            let sizers = List::from_vec(&self.heap, sizers);
            let mut next = usize::MAX;
            let mut skipped = None;
            let mut told = Vec::new();
            for object in sizers.iter() {
                let own = sizer(object);
                let list = self.in_realm(self.realm_of_window(own.home), || {
                    self.new_sizes(own, shallowest, &mut next, &mut skipped)
                });
                if let Some(list) = list {
                    told.push(*object);
                    told.push(list);
                }
            }
            if told.is_empty() {
                if let Some(home) = skipped {
                    self.report_loop(home);
                }
                return;
            }
            let told = List::from_vec(&self.heap, told);
            for pair in told.chunks(2) {
                let own = sizer(&pair[0]);
                let this = pair[0].into();
                self.invoke(own.callback, this, &[pair[1].into(), this]);
            }
            shallowest = next;
        }
    }

    /// Returns the entries for elements of an observer with new sizes that are
    /// deeper than some number.
    fn new_sizes(
        &self,
        own: &SizerData,
        above: usize,
        next: &mut usize,
        skipped: &mut Option<Obj>,
    ) -> Option<Obj> {
        let mut list = None;
        let count = own.sized.borrow().len();
        for at in 0..count {
            let (target, side, last) = {
                let sized = &own.sized.borrow()[at];
                (sized.target, sized.side, sized.last)
            };
            if self.skipper_around(target).is_some() {
                continue;
            }
            let (rect, sizes) = self.measure(target);
            let now = match side {
                Side::Border => sizes[0],
                Side::Content => sizes[1],
                Side::Dots => sizes[2],
            };
            if now == last {
                continue;
            }
            let depth = target.ancestors().count() + 1;
            if depth <= above {
                *skipped = Some(own.home);
                continue;
            }
            *next = (*next).min(depth);
            own.sized.borrow_mut()[at].last = now;
            let entry = SizeData {
                target,
                rect: self.new_fixed_rect(rect[0], rect[1], rect[2], rect[3]),
                sizes,
            };
            let entry = self.new_platform(Interface::named("ResizeObserverEntry"), entry);
            let list = *list.get_or_insert_with(|| self.new_array(&[]));
            self.push(list, entry.into());
        }
        list
    }

    /// Tells a page that its observers change sizes again and again.
    fn report_loop(&self, home: Obj) {
        let failure = crate::worker::Failure {
            message: "ResizeObserver loop completed with undelivered notifications.".to_owned(),
            name: self.base_url(self.document_in(home)).to_string(),
            place: (0, 0),
        };
        self.in_realm(self.realm_of_window(home), || {
            crate::error::report_failure(self, &failure, Value::UNDEFINED);
        });
        self.want_frame();
    }

    /// Returns the document of a window.
    fn document_in(&self, global: Obj) -> NodeRef {
        let scope = self.scope_of(global).expect("the object is a window");
        scope.document()
    }
}

/// Adds an observer to a list if it is not there.
fn enlist(list: &RefCell<Vec<Obj>>, this: Obj) {
    let mut list = list.borrow_mut();
    if !list.contains(&this) {
        list.push(this);
    }
}

/// Takes an observer from a list.
fn delist(list: &RefCell<Vec<Obj>>, this: Obj) {
    list.borrow_mut().retain(|known| *known != this);
}

/// Makes an observer of places.
fn new_seer(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let options = args[1];
    let margins = |name: &str| {
        let given = web.field(options, name);
        let text = web.string(given);
        read_margins(&text).ok_or_else(|| {
            let message = format!(
                "Failed to construct 'IntersectionObserver': {name} must be specified in pixels or percent."
            );
            web.fail_dom("SyntaxError", &message)
        })
    };
    let root_margins = margins("rootMargin")?;
    let scroll_margins = margins("scrollMargin")?;
    let given = web.field(options, "threshold");
    let mut thresholds = match given.as_object() {
        Some(list) => {
            let numbers = list.dense().iter();
            numbers.filter_map(|own| own.as_number()).collect()
        }
        None => vec![given.as_number().unwrap_or(0.0)],
    };
    if thresholds.is_empty() {
        thresholds.push(0.0);
    }
    if thresholds.iter().any(|own| !(0.0..=1.0).contains(own)) {
        let message = "Failed to construct 'IntersectionObserver': Threshold values must be numbers between 0 and 1";
        return Err(web.fail(ErrorKind::Range, message));
    }
    thresholds.sort_by(f64::total_cmp);
    let is_strict = web.flag(options, "trackVisibility");
    let delay = web.field(options, "delay").as_number().unwrap_or(0.0);
    let made = SeerData {
        home: web.scope().global(),
        callback: args[0],
        root: web.as_node(web.field(options, "root")),
        margins: root_margins,
        scroll_margins,
        thresholds,
        delay: if is_strict { delay.max(100.0) } else { delay },
        is_strict,
        seen: RefCell::default(),
        entries: RefCell::default(),
    };
    let interface = Interface::named("IntersectionObserver");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Returns numbers as a list that never changes.
fn fixed_list(web: &Web, items: &[Value]) -> Result<Obj> {
    let list = web.new_array(items);
    web.freeze(list);
    Ok(list)
}

/// Returns one of the sizes of an entry.
fn pair(web: &Web, this: Obj, name: &'static str, at: usize) -> Result {
    web.kept(this, name, || {
        let interface = Interface::named("ResizeObserverSize");
        let made = web.new_platform(interface, PairData(size(&this).sizes[at]));
        fixed_list(web, &[made.into()])
    })
}

/// Reads a rectangle a program gives.
fn given_rect(web: &Web, value: Value) -> Obj {
    let read = |name: &str| web.field(value, name).as_number().unwrap_or(0.0);
    web.new_fixed_rect(read("x"), read("y"), read("width"), read("height"))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "IntersectionObserver",
        &[
            call(NEW, new_seer),
            call(
                "root",
                |web, this, _| Ok(web.wrap_or_null(seer(&this).root)),
            ),
            call("rootMargin", |web, this, _| {
                Ok(web.text(&show_margins(&seer(&this).margins)))
            }),
            call("scrollMargin", |web, this, _| {
                Ok(web.text(&show_margins(&seer(&this).scroll_margins)))
            }),
            call("thresholds", |web, this, _| {
                web.kept(this, "thresholds", || {
                    let numbers = seer(&this).thresholds.iter();
                    let numbers: Vec<Value> = numbers.map(|own| (*own).into()).collect();
                    fixed_list(web, &numbers)
                })
            }),
            call("delay", |_, this, _| Ok(seer(&this).delay.into())),
            call("trackVisibility", |_, this, _| {
                Ok(seer(&this).is_strict.into())
            }),
            call("observe", |web, this, args| {
                let target = web.as_node(args[0]).expect("the argument was converted");
                let mut seen = seer(&this).seen.borrow_mut();
                if seen.iter().all(|own| own.target != target) {
                    seen.push(Seen {
                        target,
                        reached: None,
                    });
                    enlist(&web.roots.lookers.seers, this);
                    web.want_frame();
                }
                Ok(Value::UNDEFINED)
            }),
            call("unobserve", |web, this, args| {
                let target = web.as_node(args[0]);
                let own = seer(&this);
                own.seen
                    .borrow_mut()
                    .retain(|own| Some(own.target) != target);
                if own.seen.borrow().is_empty() && own.entries.borrow().is_empty() {
                    delist(&web.roots.lookers.seers, this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("disconnect", |web, this, _| {
                let own = seer(&this);
                own.seen.borrow_mut().clear();
                if own.entries.borrow().is_empty() {
                    delist(&web.roots.lookers.seers, this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("takeRecords", |web, this, _| {
                Ok(web.take_entries(seer(&this)).into())
            }),
        ],
    ),
    (
        "IntersectionObserverEntry",
        &[
            call(NEW, |web, proto, args| {
                let read = |name: &str| web.field(args[0], name);
                let root = read("rootBounds");
                let number = |name: &str| read(name).as_number().unwrap_or(0.0);
                let made = SightData {
                    time: number("time"),
                    root: (!root.is_nullish()).then(|| given_rect(web, root)),
                    target_rect: given_rect(web, read("boundingClientRect")),
                    seen_rect: given_rect(web, read("intersectionRect")),
                    is_seen: web.flag(args[0], "isIntersecting"),
                    ratio: number("intersectionRatio"),
                    target: web
                        .as_node(read("target"))
                        .expect("the argument was converted"),
                };
                let interface = Interface::named("IntersectionObserverEntry");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("time", |_, this, _| Ok(sight(&this).time.into())),
            call("rootBounds", |_, this, _| {
                Ok(sight(&this).root.map_or(Value::NULL, Value::from))
            }),
            call("boundingClientRect", |_, this, _| {
                Ok(sight(&this).target_rect.into())
            }),
            call("intersectionRect", |_, this, _| {
                Ok(sight(&this).seen_rect.into())
            }),
            call("isIntersecting", |_, this, _| {
                Ok(sight(&this).is_seen.into())
            }),
            call("isVisible", |_, _, _| Ok(Value::FALSE)),
            call("intersectionRatio", |_, this, _| {
                Ok(sight(&this).ratio.into())
            }),
            call("target", |web, this, _| Ok(web.wrap(sight(&this).target))),
        ],
    ),
    (
        "ResizeObserver",
        &[
            call(NEW, |web, proto, args| {
                let made = SizerData {
                    home: web.scope().global(),
                    callback: args[0],
                    sized: RefCell::default(),
                };
                let interface = Interface::named("ResizeObserver");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("observe", |web, this, args| {
                let target = web.as_node(args[0]).expect("the argument was converted");
                let side = match web.string(web.field(args[1], "box")).as_str() {
                    "border-box" => Side::Border,
                    "device-pixel-content-box" => Side::Dots,
                    _ => Side::Content,
                };
                let mut sized = sizer(&this).sized.borrow_mut();
                let known = sized.iter().position(|own| own.target == target);
                if known.is_some_and(|at| sized[at].side == side) {
                    return Ok(Value::UNDEFINED);
                }
                if let Some(at) = known {
                    sized.remove(at);
                }
                sized.push(Sized {
                    target,
                    side,
                    last: (0.0, 0.0),
                });
                enlist(&web.roots.lookers.sizers, this);
                web.want_frame();
                Ok(Value::UNDEFINED)
            }),
            call("unobserve", |web, this, args| {
                let target = web.as_node(args[0]);
                let mut sized = sizer(&this).sized.borrow_mut();
                sized.retain(|own| Some(own.target) != target);
                if sized.is_empty() {
                    delist(&web.roots.lookers.sizers, this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("disconnect", |web, this, _| {
                sizer(&this).sized.borrow_mut().clear();
                delist(&web.roots.lookers.sizers, this);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "ResizeObserverEntry",
        &[
            call("target", |web, this, _| Ok(web.wrap(size(&this).target))),
            call("contentRect", |_, this, _| Ok(size(&this).rect.into())),
            call("borderBoxSize", |web, this, _| {
                pair(web, this, "borderBoxSize", 0)
            }),
            call("contentBoxSize", |web, this, _| {
                pair(web, this, "contentBoxSize", 1)
            }),
            call("devicePixelContentBoxSize", |web, this, _| {
                pair(web, this, "devicePixelContentBoxSize", 2)
            }),
        ],
    ),
    (
        "ResizeObserverSize",
        &[
            call("inlineSize", |_, this, _| {
                let own = data::<PairData>(&this).expect("the interface was checked");
                Ok(own.0.0.into())
            }),
            call("blockSize", |_, this, _| {
                let own = data::<PairData>(&this).expect("the interface was checked");
                Ok(own.0.1.into())
            }),
        ],
    ),
];
