//! What the user does with a mouse: moving, pressing, dragging and scrolling.

use crate::bind::{Class, call};
use crate::boxes::Position;
use crate::caret::{self, host_of};
use crate::control::{select_range, selection};
use crate::editing::is_field;
use crate::event::{self, Target, flag};
use crate::form::{attribute, control_type, value_of};
use crate::idl::Interface;
use crate::info::info;
use crate::node::contains_with_shadows;
use crate::range::Point;
use crate::scene::shown_parent;
use crate::web::Web;
use css::{Property, Word};
use dom::{NodeRef, name};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::Value;
use std::cell::{Cell, RefCell};
use time::clock;

/// How far the mouse moves before something is dragged.
const DRAG_DISTANCE: f64 = 3.0;
/// How large the corner is that changes the size of an element.
const CORNER: f64 = 15.0;

/// How long the page may open things after the user did something.
const ACTIVATION: std::time::Duration = std::time::Duration::from_secs(5);

/// Keys that are held, as bits.
pub mod held {
    #![allow(missing_docs)]
    pub const ALT: u8 = 1;
    pub const CONTROL: u8 = 2;
    pub const META: u8 = 4;
    pub const SHIFT: u8 = 8;
}

/// What a mouse did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// It moved.
    Move,
    /// A button was pressed.
    Press,
    /// A button was released.
    Release,
}

/// Something a mouse did.
#[derive(Clone, Copy, Debug)]
pub struct Mouse {
    /// What it was.
    pub act: Act,
    /// Where it is from the left of the window.
    pub x: f64,
    /// Where it is from the top.
    pub y: f64,
    /// The button: 0 for the left, 1 for the middle, 2 for the right one, or -1.
    pub button: i32,
    /// How many times it was pressed in a row.
    pub clicks: u32,
    /// The keys that are held.
    pub held: u8,
}

/// Where a mouse is in one document: the element and the place in the window
/// that shows the document.
#[derive(Clone, Copy, PartialEq)]
pub struct Spot {
    /// The element.
    pub node: NodeRef,
    /// From the left.
    pub x: f64,
    /// From the top.
    pub y: f64,
    /// The part of the browser's own that is there in the element.
    pub inner: Option<NodeRef>,
}

/// Something that is dragged.
#[derive(Clone, Copy)]
pub struct Drag {
    /// The element it came from, if that is in the page.
    pub source: Option<NodeRef>,
    /// What it carries, as a `DataTransfer`.
    pub transfer: Obj,
    /// Whether what it is over takes it.
    pub is_welcome: bool,
}

/// How a pen or finger touches the screen.
#[derive(Clone, Copy, Debug, Default)]
pub struct Nib {
    /// Whether it is a pen.
    pub is_pen: bool,
    /// The size of what touches, if that is known.
    pub size: Option<(f64, f64)>,
    /// How hard it is pressed, if that is known.
    pub pressure: Option<f64>,
    /// How hard its barrel is pressed.
    pub barrel: f64,
    /// How far it leans to the right and down, in degrees.
    pub tilt: (f64, f64),
    /// How far it is turned, in degrees.
    pub twist: f64,
}

impl Nib {
    /// Returns how high it stands and where it leans to, in radians.
    fn angles(&self) -> (f64, f64) {
        let (x, y) = (
            self.tilt.0.to_radians().tan(),
            self.tilt.1.to_radians().tan(),
        );
        let length = x.hypot(y);
        let turn = if length == 0.0 { 0.0 } else { y.atan2(x) };
        (
            (1.0 / length).atan(),
            turn.rem_euclid(std::f64::consts::TAU),
        )
    }
}

/// What is known about the hand of the user.
#[derive(Default)]
pub struct Hand {
    /// Where the mouse is, in each document from the outermost to the innermost.
    pub over: RefCell<Vec<Spot>>,
    /// What the left button was pressed on.
    pub pressed: Cell<Option<NodeRef>>,
    /// What any button was pressed on last.
    clicked: Cell<Option<NodeRef>>,
    /// The option that was chosen last, from where Shift chooses others.
    chosen: Cell<Option<NodeRef>>,
    /// How many presses in a row the last one made.
    clicks: Cell<u32>,
    /// The buttons that are pressed, as bits.
    pub buttons: Cell<u16>,
    /// Where the mouse was in the outermost window.
    last: Cell<(f64, f64)>,
    /// Where the left button was pressed there.
    start: Cell<(f64, f64)>,
    /// What gets all events of the pointer.
    captured: Cell<Option<NodeRef>>,
    /// Whether the page wants no events of the mouse until the button is
    /// released.
    pub(crate) is_quiet: Cell<bool>,
    /// Where text began to be selected.
    anchor: Cell<Option<Point>>,
    /// Where it began in a control.
    field: Cell<Option<(NodeRef, u32)>>,
    /// What may be dragged from where the button was pressed.
    draggable: Cell<Option<NodeRef>>,
    /// The element whose corner is pulled, and its size when that began.
    sized: Cell<Option<(NodeRef, (f64, f64))>>,
    /// What is dragged.
    pub drag: Cell<Option<Drag>>,
    /// What it is over.
    drag_over: Cell<Option<NodeRef>>,
    /// Whether the focus was moved by the mouse.
    pub by_mouse: Cell<bool>,
    /// Whether it only does what a finger did, which was told already.
    pub is_tapping: Cell<bool>,
    /// How many clicks the last press of a button was, until one is released.
    count: Cell<u32>,
    /// How the pen or finger touches that is used now.
    pub nib: Cell<Nib>,
    /// When the user last did something that lets the page open things, until
    /// it did.
    activated: Cell<Option<std::time::Instant>>,
    /// Whether the user ever did something.
    was_active: Cell<bool>,
}

unsafe impl Trace for Hand {
    fn trace(&self, marker: &mut Marker) {
        for spot in &*self.over.borrow() {
            spot.node.trace(marker);
            spot.inner.trace(marker);
        }
        if let Some((node, ..)) = self.sized.get() {
            node.trace(marker);
        }
        self.pressed.trace(marker);
        self.clicked.trace(marker);
        self.chosen.trace(marker);
        self.captured.trace(marker);
        self.draggable.trace(marker);
        self.drag_over.trace(marker);
        if let Some((node, _)) = self.anchor.get() {
            node.trace(marker);
        }
        if let Some((node, _)) = self.field.get() {
            node.trace(marker);
        }
        if let Some((node, _)) = self.sized.get() {
            node.trace(marker);
        }
        if let Some(drag) = self.drag.get() {
            drag.source.trace(marker);
            drag.transfer.trace(marker);
        }
    }
}

impl Web {
    /// Lets go of the nodes input remembers that are in no window anymore, so
    /// that a removed frame is not kept by what was done in it.
    pub fn forget_hand(&self) {
        let hand = &self.roots.hand;
        let is_gone = |node: NodeRef| !self.is_in_window(node.owner());
        hand.over.borrow_mut().retain(|spot| !is_gone(spot.node));
        for cell in [
            &hand.pressed,
            &hand.clicked,
            &hand.captured,
            &hand.draggable,
            &hand.drag_over,
        ] {
            cell.set(cell.get().filter(|node| !is_gone(*node)));
        }
        hand.anchor
            .set(hand.anchor.get().filter(|(node, _)| !is_gone(*node)));
        hand.field
            .set(hand.field.get().filter(|(node, _)| !is_gone(*node)));
    }
}

/// What events of a mouse or finger say.
#[derive(Clone, Copy)]
pub struct Moment {
    /// Where it is in the window of the document.
    pub at: (f64, f64),
    /// Where it is in the outermost window.
    pub outer: (f64, f64),
    /// How far it moved.
    pub moved: (f64, f64),
    /// The button, or -1.
    pub button: i32,
    /// The buttons that are pressed.
    pub buttons: u16,
    /// How many times it was pressed.
    pub detail: u32,
    /// The keys that are held.
    pub held: u8,
    /// Whether it is a finger.
    pub is_touch: bool,
}

/// Returns the fields of an event that say which keys are held.
pub fn held_fields(keys: u8) -> [(&'static str, Value); 4] {
    [
        ("altKey", (keys & held::ALT != 0).into()),
        ("ctrlKey", (keys & held::CONTROL != 0).into()),
        ("metaKey", (keys & held::META != 0).into()),
        ("shiftKey", (keys & held::SHIFT != 0).into()),
    ]
}

/// Reports whether a control that cannot be used is around a node, or it is one.
fn is_dead(node: NodeRef) -> bool {
    let mut around = std::iter::once(node).chain(node.ancestors());
    around.any(|node| {
        let is_control = [name::button, name::input, name::select, name::textarea];
        is_control.iter().any(|local| node.is_html(*local)) && css::is_disabled(node)
    })
}

/// Returns what is around a node, looking out of shadow trees.
fn around(web: &Web, node: NodeRef) -> impl Iterator<Item = NodeRef> + '_ {
    std::iter::successors(Some(node), |node| shown_parent(web, *node))
}

/// Returns the node closest to both of two nodes that is around them.
fn shared(web: &Web, a: NodeRef, b: NodeRef) -> Option<NodeRef> {
    around(web, a).find(|node| contains_with_shadows(*node, b))
}

/// Returns what can be dragged at a node.
fn draggable_at(web: &Web, node: NodeRef) -> Option<NodeRef> {
    around(web, node).find(|node| match attribute(*node, name::draggable) {
        Some(value) if value.eq_ignore_ascii_case("true") => true,
        Some(value) if value.eq_ignore_ascii_case("false") => false,
        _ => {
            node.is_html(name::img)
                || node.is_html(name::a) && attribute(*node, name::href).is_some()
        }
    })
}

/// Reports whether text of an element can be selected.
fn is_selectable(web: &Web, node: NodeRef) -> bool {
    use layout::tree::Page;
    let Some((scene, _)) = web.view_of(node.owner()) else {
        return false;
    };
    for node in around(web, node).filter(|node| node.as_element().is_some()) {
        match scene.style(node).word(Property::USER_SELECT) {
            Word::NONE => return host_of(node).is_some(),
            Word::AUTO => {}
            _ => return true,
        }
    }
    true
}

impl Web {
    /// Returns where a point of a window is, in each document from the
    /// outermost to the innermost.
    pub fn spots_at(&self, global: Obj, x: f64, y: f64) -> Vec<Spot> {
        let mut found = Vec::new();
        let (mut global, mut x, mut y) = (global, x, y);
        loop {
            let Some(scope) = self.scope_of(global) else {
                return found;
            };
            let document = scope.document();
            let first = self.view_of(document).and_then(|(scene, view)| {
                let nodes = crate::shapes::nodes_at(&scene, &view, x, y);
                nodes.first().copied()
            });
            let node = first.or_else(|| crate::document::root_element(document));
            let Some(node) = node else { return found };
            let inner = node.browsers_host().map(|_| node);
            let node = node.browsers_host().unwrap_or(node);
            found.push(Spot { node, x, y, inner });
            let Some(inner) = info(node).and_then(|info| info.window.get()) else {
                return found;
            };
            let Some((_, view)) = self.view_of(document) else {
                return found;
            };
            let Some(number) = view.first_spot(node) else {
                return found;
            };
            let fragment = &view.spot(number).fragment;
            let (padding, content) = (fragment.padding_box().at, fragment.content_box().at);
            let own = crate::boxes::offset_in(self, node, x, y);
            x = own.0 + padding.x.to_f64() - content.x.to_f64();
            y = own.1 + padding.y.to_f64() - content.y.to_f64();
            global = inner;
        }
    }

    /// Tells an element about the mouse. Returns whether nobody stopped what
    /// would happen.
    pub fn tell_mouse(
        &self,
        node: NodeRef,
        kind: &str,
        moment: &Moment,
        related: Option<NodeRef>,
    ) -> bool {
        let is_pointer = kind.starts_with("pointer") || kind.ends_with("pointercapture");
        let is_click = matches!(kind, "click" | "auxclick" | "contextmenu");
        let is_edge = kind.ends_with("enter") || kind.ends_with("leave");
        if is_pointer && !moment.is_touch && self.roots.hand.is_tapping.get() {
            return true;
        }
        if !is_pointer && !is_edge && !kind.ends_with("move") && is_dead(node) {
            let is_kept = matches!(kind, "mouseover" | "mouseout");
            if !is_kept {
                return true;
            }
        }
        self.in_realm(self.realm_for(node), || {
            let interface = if is_pointer || is_click {
                Interface::named("PointerEvent")
            } else {
                Interface::named("MouseEvent")
            };
            let flags = if is_edge || kind.ends_with("pointercapture") {
                if is_edge { 0 } else { flag::BUBBLES }
            } else {
                flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED
            };
            let made = event::new_event(
                self,
                interface,
                kind,
                flags,
                &self.mouse_fields(kind, moment, related),
            );
            event::dispatch_to(self, Target::Node(node), made, None)
        })
    }

    /// Returns the fields of an event of the mouse.
    fn mouse_fields(
        &self,
        kind: &str,
        moment: &Moment,
        related: Option<NodeRef>,
    ) -> Vec<(&'static str, Value)> {
        let is_pointer = kind.starts_with("pointer") || kind.ends_with("pointercapture");
        let is_click = matches!(kind, "click" | "auxclick" | "contextmenu");
        let round = |own: f64| if is_pointer { own } else { own.floor() };
        let button = match moment.button {
            -1 if !is_pointer || kind != "pointermove" => 0,
            button => button,
        };
        let detail = if is_pointer { 0 } else { moment.detail };
        let mut fields = vec![
            ("view", self.realm().this()),
            ("detail", detail.into()),
            ("clientX", round(moment.at.0).into()),
            ("clientY", round(moment.at.1).into()),
            ("screenX", round(moment.outer.0).into()),
            ("screenY", round(moment.outer.1).into()),
            ("movementX", moment.moved.0.into()),
            ("movementY", moment.moved.1.into()),
            ("button", Value::int(button)),
            ("buttons", u32::from(moment.buttons).into()),
            ("relatedTarget", self.wrap_or_null(related)),
        ];
        fields.extend(held_fields(moment.held));
        if is_pointer || is_click {
            let nib = self.roots.hand.nib.get();
            let (width, height) = nib.size.unwrap_or((1.0, 1.0));
            let (altitude, azimuth) = nib.angles();
            let pressure = match moment.buttons {
                0 => 0.0,
                _ => nib.pressure.unwrap_or(0.5),
            };
            let is_touch = moment.is_touch || self.roots.hand.is_tapping.get();
            let name = match (is_touch, nib.is_pen) {
                (true, _) => "touch",
                (_, true) => "pen",
                _ => "mouse",
            };
            fields.extend([
                ("pointerId", Value::int(if is_touch { 2 } else { 1 })),
                ("width", width.into()),
                ("height", height.into()),
                ("tangentialPressure", nib.barrel.into()),
                ("tiltX", nib.tilt.0.round().into()),
                ("tiltY", nib.tilt.1.round().into()),
                ("altitudeAngle", altitude.into()),
                ("azimuthAngle", azimuth.into()),
                ("twist", nib.twist.into()),
                ("pressure", if is_click { 0.0 } else { pressure }.into()),
                ("pointerType", self.text(name)),
                ("isPrimary", is_pointer.into()),
                ("altitudeAngle", std::f64::consts::FRAC_PI_2.into()),
            ]);
        }
        fields
    }

    /// Tells elements that the mouse left some of them and is over others.
    fn cross(&self, family: &str, from: Option<NodeRef>, to: Option<NodeRef>, moment: &Moment) {
        if from == to {
            return;
        }
        let is_there = |node: &NodeRef| crate::node::is_connected(*node);
        if let Some(from) = from.filter(is_there) {
            self.tell_mouse(from, &format!("{family}out"), moment, to);
            let kind = format!("{family}leave");
            let left = around(self, from).filter(|node| {
                node.as_element().is_some() && to.is_none_or(|to| !contains_with_shadows(*node, to))
            });
            for node in self.hold(left.collect()).iter() {
                self.tell_mouse(*node, &kind, moment, to);
            }
        }
        if let Some(to) = to.filter(is_there) {
            self.tell_mouse(to, &format!("{family}over"), moment, from);
            let kind = format!("{family}enter");
            let entered = around(self, to).filter(|node| {
                node.as_element().is_some()
                    && from
                        .is_none_or(|from| !is_there(&from) || !contains_with_shadows(*node, from))
            });
            let entered = self.hold(entered.collect());
            for node in entered.iter().rev() {
                self.tell_mouse(*node, &kind, moment, from);
            }
        }
    }

    /// Notes where the mouse is and tells elements.
    fn hover(&self, spots: &[Spot], moment: &Moment) {
        let hand = &self.roots.hand;
        let before = hand.over.replace(spots.to_vec());
        let is_same =
            before.len() == spots.len() && before.iter().zip(spots).all(|(a, b)| a.node == b.node);
        let is_inside = |list: &[Spot]| -> Vec<Option<NodeRef>> {
            list.iter().map(|spot| spot.inner).collect()
        };
        if is_inside(&before) != is_inside(spots) {
            crate::info::bump();
        }
        if is_same {
            return;
        }
        crate::info::bump();
        let nodes = self.hold(before.iter().map(|spot| spot.node).collect());
        let count = nodes.len().max(spots.len());
        for family in ["pointer", "mouse"] {
            if family == "mouse" && hand.is_quiet.get() {
                continue;
            }
            for step in 0..count {
                let level = match spots.len() >= nodes.len() {
                    true => step,
                    false => count - 1 - step,
                };
                let old = nodes.get(level).copied();
                let new = spots.get(level).copied();
                let own = Moment {
                    at: new.map_or(moment.at, |new| (new.x, new.y)),
                    ..*moment
                };
                let new = new.map(|new| new.node);
                match (old, new) {
                    (Some(a), Some(b)) if a.owner() != b.owner() => {
                        self.cross(family, old, None, &own);
                        self.cross(family, None, new, &own);
                    }
                    _ => self.cross(family, old, new, &own),
                }
            }
        }
    }

    /// Does what the user did with the mouse in a window.
    pub fn use_mouse(&self, global: Obj, mouse: &Mouse) {
        let hand = &self.roots.hand;
        let last = hand.last.replace((mouse.x, mouse.y));
        let bit = match mouse.button {
            0 => 1,
            1 => 4,
            2 => 2,
            3 => 8,
            4 => 16,
            _ => 0,
        };
        let before = hand.buttons.get();
        match mouse.act {
            Act::Press => hand.buttons.set(before | bit),
            Act::Release => hand.buttons.set(before & !bit),
            Act::Move => {}
        }
        let device = self.device_for(Some(global));
        let is_out =
            !(0.0..device.width).contains(&mouse.x) || !(0.0..device.height).contains(&mouse.y);
        if is_out && matches!(mouse.act, Act::Move) && before == 0 && hand.drag.get().is_none() {
            return self.hover(&[], &self.idle_moment());
        }
        let mut spots = self.spots_at(global, mouse.x, mouse.y);
        if mouse.act == Act::Move && self.wake_controls(&spots) {
            spots = self.spots_at(global, mouse.x, mouse.y);
        }
        let Some(mut spot) = spots.last().copied() else {
            return;
        };
        let _held = self.hold(spots.iter().map(|spot| spot.node).collect());
        if let Some(pressed) = hand.captured.get().or(hand.pressed.get())
            && before != 0
            && pressed.owner() != spot.node.owner()
            && let Some(level) = spots
                .iter()
                .find(|spot| spot.node.owner() == pressed.owner())
        {
            spot = *level;
        }
        let mut moment = Moment {
            at: (spot.x, spot.y),
            outer: (mouse.x, mouse.y),
            moved: match mouse.act {
                Act::Move => (mouse.x - last.0, mouse.y - last.1),
                _ => (0.0, 0.0),
            },
            button: match mouse.act {
                Act::Move => -1,
                _ => mouse.button,
            },
            buttons: hand.buttons.get(),
            detail: match mouse.act {
                Act::Move => 0,
                Act::Press => {
                    hand.count.set(mouse.clicks);
                    mouse.clicks
                }
                Act::Release => hand.count.take(),
            },
            held: mouse.held,
            is_touch: false,
        };
        if hand.drag.get().is_some() {
            self.drag_on(global, mouse);
            return;
        }
        let still = Moment {
            button: -1,
            detail: 0,
            ..moment
        };
        let slid = self.slid_media();
        match hand.captured.get().or(slid) {
            Some(_) => {}
            None => self.hover(&spots, &still),
        }
        let target = slid.or(hand.captured.get()).unwrap_or(spot.node);
        let is_slide = slid.is_some() && mouse.act == Act::Move;
        if !is_slide && self.use_controls(&spot, mouse.act, mouse.button) {
            if slid.is_some() {
                self.hover(&spots, &still);
            }
            return;
        }
        match mouse.act {
            Act::Move => {
                self.tell_mouse(target, "pointermove", &moment, None);
                if !hand.is_quiet.get() {
                    self.tell_mouse(target, "mousemove", &moment, None);
                }
                if is_slide {
                    self.use_controls(&spot, mouse.act, mouse.button);
                } else if moment.buttons & 1 != 0 {
                    self.pull(global, spot, mouse);
                }
            }
            Act::Press => {
                self.activate();
                let kind = if before == 0 {
                    "pointerdown"
                } else {
                    "pointermove"
                };
                if !self.tell_mouse(target, kind, &moment, None) && before == 0 {
                    hand.is_quiet.set(true);
                }
                self.dismiss(target);
                hand.clicked.set(Some(target));
                hand.clicks.set(moment.detail);
                hand.start.set((mouse.x, mouse.y));
                if mouse.button == 0 {
                    hand.pressed.set(Some(target));
                    crate::info::bump();
                }
                let is_free =
                    hand.is_quiet.get() || self.tell_mouse(target, "mousedown", &moment, None);
                if is_free {
                    self.press(&spots, target, &moment);
                } else {
                    hand.draggable.set(None);
                }
                if mouse.button == 2 {
                    self.tell_mouse(target, "contextmenu", &moment, None);
                }
            }
            Act::Release => {
                let kind = if hand.buttons.get() == 0 {
                    "pointerup"
                } else {
                    "pointermove"
                };
                self.tell_mouse(target, kind, &moment, None);
                if !hand.is_quiet.get() {
                    self.tell_mouse(target, "mouseup", &moment, None);
                }
                if hand.buttons.get() == 0 {
                    hand.is_quiet.set(false);
                }
                if mouse.button == 0 {
                    hand.pressed.set(None);
                    hand.anchor.set(None);
                    hand.field.set(None);
                    hand.sized.set(None);
                    hand.draggable.set(None);
                    crate::info::bump();
                }
                moment.moved = (0.0, 0.0);
                self.finish_click(target, &moment);
                if hand.captured.get().is_some() && hand.buttons.get() == 0 {
                    self.release_pointer();
                    self.hover(&spots, &still);
                }
            }
        }
    }

    /// Clicks what the button was both pressed and released on.
    fn finish_click(&self, target: NodeRef, moment: &Moment) {
        let Some(pressed) = self.roots.hand.clicked.take() else {
            return;
        };
        let moment = &Moment {
            detail: self.roots.hand.clicks.get(),
            ..*moment
        };
        if moment.detail == 0 || !crate::node::is_connected(pressed) {
            return;
        }
        let Some(target) = shared(self, target, pressed) else {
            return;
        };
        let Some(target) = around(self, target).find(|node| node.as_element().is_some()) else {
            return;
        };
        if moment.button != 0 {
            let is_free = self.tell_mouse(target, "auxclick", moment, None);
            let link = around(self, target)
                .find(|node| node.is_html(name::a) && attribute(*node, name::href).is_some());
            if let Some(link) = link.filter(|_| is_free && moment.button == 1) {
                self.follow_link(link, true, false);
            }
            return;
        }
        let is_free = self.tell_mouse(target, "click", moment, None);
        if is_free && crate::media::is_media(target) {
            self.click_media(target);
        }
        if moment.detail % 2 == 0 && crate::node::is_connected(target) {
            self.tell_mouse(target, "dblclick", moment, None);
        }
    }

    /// Closes popovers and dialogs that close when something else is pressed.
    fn dismiss(&self, target: NodeRef) {
        let document = target.owner();
        let open = crate::node::with_shadows(document).filter(|node| {
            info(*node).is_some_and(|info| info.is_popover_open.get())
                && crate::html::popover_kind(*node) != Some("manual")
                && !contains_with_shadows(*node, target)
        });
        let opens = around(self, target).any(|node| attribute(node, name::popovertarget).is_some());
        if opens {
            return;
        }
        for node in self.hold(open.collect()).iter() {
            if crate::html::hide_popover(self, *node, true).is_err() {
                self.take_exception();
            }
        }
    }

    /// Does what pressing a button is for: moves the focus and selects.
    fn press(&self, spots: &[Spot], target: NodeRef, moment: &Moment) {
        let hand = &self.roots.hand;
        hand.by_mouse.set(true);
        for pair in spots.windows(2) {
            self.move_focus(pair[0].node.owner(), Some(pair[0].node));
        }
        let document = target.owner();
        let wanted = around(self, target).find(|node| crate::html::is_focusable(*node));
        match wanted {
            Some(wanted) => self.focus(wanted),
            None => self.move_focus(document, None),
        }
        if moment.button != 0 {
            return;
        }
        hand.draggable.set(None);
        if let Some(size) = self.size_at_corner(target, moment.at) {
            return hand.sized.set(Some((target, size)));
        }
        let field = around(self, target).find(|node| is_field(*node));
        if let Some(field) = field {
            return self.press_field(field, moment);
        }
        if target.is_html(name::input) && control_type(target) == "range" {
            hand.field.set(Some((target, 0)));
            return self.slide(target, moment.at);
        }
        if target.is_html(name::option) {
            return self.press_option(target, moment.held);
        }
        hand.draggable.set(draggable_at(self, target));
        if !is_selectable(self, target) {
            return;
        }
        let Some(top) = crate::document::body_of(document) else {
            return;
        };
        let near = around(self, target)
            .find_map(|node| caret::nearest(self, node, moment.at.0, moment.at.1));
        let near = near.or_else(|| caret::nearest(self, top, moment.at.0, moment.at.1));
        let at = near.unwrap_or((target, 0));
        if moment.held & held::SHIFT != 0
            && let Some((anchor, _)) = self.selected(document)
        {
            hand.anchor.set(Some(anchor));
            return self.select(document, anchor, at);
        }
        if !crate::selection::starts(self, target) {
            return;
        }
        let (start, end) = match moment.detail {
            2 => match at.0.as_text() {
                Some(text) => {
                    let (start, end) = caret::word_around(&text, at.1);
                    ((at.0, start), (at.0, end))
                }
                None => (at, at),
            },
            3.. => (
                caret::step(self, at, false, caret::Unit::Block),
                caret::step(self, at, true, caret::Unit::Block),
            ),
            _ => (at, at),
        };
        hand.anchor.set(Some(start));
        self.select(document, start, end);
    }

    /// Puts the caret where a control is pressed, or selects a part of it.
    fn press_field(&self, node: NodeRef, moment: &Moment) {
        let hand = &self.roots.hand;
        let at = caret::nearest_in_control(self, node, moment.at.0, moment.at.1);
        let at = at.unwrap_or_else(|| selection(node).end);
        let value = value_of(node);
        let (start, end) = match moment.detail {
            2 => caret::word_around(&value, at),
            3.. => (
                caret::step_in(&value, at, false, caret::Unit::Edge),
                caret::step_in(&value, at, true, caret::Unit::Edge),
            ),
            _ if moment.held & held::SHIFT != 0 => {
                let own = selection(node);
                hand.field.set(Some((node, own.start)));
                return select_range(self, node, own.start.min(at), own.start.max(at), 1);
            }
            _ => (at, at),
        };
        hand.field.set(Some((node, start)));
        select_range(self, node, start, end, 0);
    }

    /// Chooses an option of a list that is shown.
    fn press_option(&self, option: NodeRef, keys: u8) {
        let Some(select) = crate::select::select_of(option) else {
            return;
        };
        if css::is_disabled(option) || css::is_disabled(select) {
            return;
        }
        let is_many = attribute(select, name::multiple).is_some();
        let adds = is_many && keys & (held::CONTROL | held::META) != 0;
        let others = crate::select::options_of(select);
        let place = |wanted: Option<NodeRef>| others.iter().position(|one| Some(*one) == wanted);
        let anchor = place(self.roots.hand.chosen.get());
        let range = anchor.zip(place(Some(option)));
        if is_many
            && keys & held::SHIFT != 0
            && let Some((from, to)) = range
        {
            for (at, other) in others.iter().enumerate() {
                let is_in = (from.min(to)..=from.max(to)).contains(&at);
                let is_on = is_in && !css::is_disabled(*other);
                crate::select::set_selected(self, *other, is_on);
            }
        } else {
            self.roots.hand.chosen.set(Some(option));
            if is_many && !adds {
                for other in others {
                    crate::select::set_selected(self, other, false);
                }
            }
            let is_on = !adds || !crate::form::is_selected(option);
            crate::select::set_selected(self, option, is_on);
        }
        event::fire_at(self, select, "input", flag::BUBBLES | flag::COMPOSED);
        event::fire_at(self, select, "change", flag::BUBBLES);
    }

    /// Moves a slider to where the mouse is.
    fn slide(&self, node: NodeRef, at: (f64, f64)) {
        if css::is_disabled(node) {
            return;
        }
        let Some((_, view)) = self.view_of(node.owner()) else {
            return;
        };
        let Some(number) = view.first_spot(node) else {
            return;
        };
        let width = view.spot(number).fragment.padding_box().size.width.to_f64();
        let (x, _) = crate::boxes::offset_in(self, node, at.0, at.1);
        let thumb = 16.0;
        let share = ((x - thumb / 2.0) / (width - thumb).max(1.0)).clamp(0.0, 1.0);
        crate::control::slide_to(self, node, share);
    }

    /// Returns the size of an element users may change if its corner is at a
    /// point of the window: what its `width` and `height` say.
    fn size_at_corner(&self, node: NodeRef, at: (f64, f64)) -> Option<(f64, f64)> {
        use layout::tree::Page;
        let (scene, view) = self.view_of(node.owner())?;
        let style = scene.style(node);
        if matches!(style.word(Property::RESIZE), Word::NONE) {
            return None;
        }
        let fragment = &view.spot(view.first_spot(node)?).fragment;
        let inside = fragment.padding_box().size;
        let (width, height) = (inside.width.to_f64(), inside.height.to_f64());
        let (x, y) = crate::boxes::offset_in(self, node, at.0, at.1);
        let is_near = |place: f64, size: f64| (size - CORNER..size).contains(&place);
        if !is_near(x, width) || !is_near(y, height) {
            return None;
        }
        let size = match style.word(Property::BOX_SIZING) {
            Word::BORDER_BOX => fragment.size,
            _ => fragment.content_box().size,
        };
        Some((size.width.to_f64(), size.height.to_f64()))
    }

    /// Changes the size of an element as far as its style lets users do.
    fn change_size(&self, node: NodeRef, size: (f64, f64)) {
        use layout::tree::Page;
        let Some((scene, _)) = self.view_of(node.owner()) else {
            return;
        };
        let way = scene.style(node).word(Property::RESIZE);
        let sides = [
            (
                Property::WIDTH,
                size.0,
                !matches!(way, Word::VERTICAL | Word::BLOCK),
            ),
            (
                Property::HEIGHT,
                size.1,
                !matches!(way, Word::HORIZONTAL | Word::INLINE),
            ),
        ];
        crate::cssom::edit_inline(self, node, |block| {
            for (property, size, _) in sides.into_iter().filter(|(_, _, is_free)| *is_free) {
                let value = css::Value::px(size.max(0.0).round());
                block.push(css::block::Target::Known(property), value, false);
            }
            true
        });
    }

    /// Goes on with what began when the button was pressed: selects more or
    /// begins to drag.
    fn pull(&self, global: Obj, spot: Spot, mouse: &Mouse) {
        let hand = &self.roots.hand;
        if let Some((node, (width, height))) = hand.sized.get() {
            let start = hand.start.get();
            let size = (width + mouse.x - start.0, height + mouse.y - start.1);
            return self.change_size(node, size);
        }
        if let Some((node, start)) = hand.field.get() {
            if !is_field(node) {
                return self.slide(node, (spot.x, spot.y));
            }
            if let Some(at) = caret::nearest_in_control(self, node, spot.x, spot.y) {
                let direction = if at < start { 2 } else { 1 };
                select_range(self, node, start.min(at), start.max(at), direction);
            }
            return;
        }
        if let Some(source) = hand.draggable.get() {
            let start = hand.start.get();
            let far = (mouse.x - start.0).abs().max((mouse.y - start.1).abs());
            if far > DRAG_DISTANCE {
                hand.draggable.set(None);
                self.begin_drag(global, source, mouse);
            }
            return;
        }
        let Some(anchor) = hand.anchor.get() else {
            return;
        };
        let document = anchor.0.owner();
        let Some(top) = crate::document::body_of(document) else {
            return;
        };
        if let Some(at) = caret::nearest(self, top, spot.x, spot.y) {
            self.select(document, anchor, at);
        }
    }

    /// Lets an element have all events of the pointer from now on.
    fn capture_pointer(&self, node: NodeRef) {
        let hand = &self.roots.hand;
        if hand.captured.get() == Some(node) {
            return;
        }
        self.release_pointer();
        hand.captured.set(Some(node));
        self.tell_mouse(node, "gotpointercapture", &self.idle_moment(), None);
    }

    /// Ends what [`Web::capture_pointer`] began.
    fn release_pointer(&self) {
        if let Some(node) = self.roots.hand.captured.take() {
            self.tell_mouse(node, "lostpointercapture", &self.idle_moment(), None);
        }
    }

    /// Returns what events say while the mouse does nothing.
    fn idle_moment(&self) -> Moment {
        let hand = &self.roots.hand;
        let last = hand.last.get();
        let at = hand.over.borrow().last().map(|spot| (spot.x, spot.y));
        Moment {
            at: at.unwrap_or(last),
            outer: last,
            moved: (0.0, 0.0),
            button: -1,
            buttons: hand.buttons.get(),
            detail: 0,
            held: 0,
            is_touch: false,
        }
    }

    /// Turns the wheel over a place in a window.
    pub fn use_wheel(&self, global: Obj, at: (f64, f64), by: (f64, f64), keys: u8) {
        let spots = self.spots_at(global, at.0, at.1);
        let Some(spot) = spots.last().copied() else {
            return;
        };
        let nodes = self.hold(spots.iter().map(|spot| spot.node).collect());
        let is_free = self.in_realm(self.realm_for(spot.node), || {
            let mut fields = vec![
                ("view", self.realm().this()),
                ("clientX", spot.x.floor().into()),
                ("clientY", spot.y.floor().into()),
                ("screenX", at.0.floor().into()),
                ("screenY", at.1.floor().into()),
                ("buttons", u32::from(self.roots.hand.buttons.get()).into()),
                ("deltaX", by.0.into()),
                ("deltaY", by.1.into()),
            ];
            fields.extend(held_fields(keys));
            let interface = Interface::named("WheelEvent");
            let flags = flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED;
            let made = event::new_event(self, interface, "wheel", flags, &fields);
            event::dispatch_to(self, Target::Node(spot.node), made, None)
        });
        if is_free {
            for node in nodes.iter().rev() {
                if self.scroll_from(*node, by) {
                    break;
                }
            }
        }
    }

    /// Notes that the user did something, which lets the page open things.
    pub fn activate(&self) {
        let hand = &self.roots.hand;
        hand.activated.set(Some(clock::now()));
        hand.was_active.set(true);
    }

    /// Reports whether the user ever did something.
    pub fn was_active(&self) -> bool {
        self.roots.hand.was_active.get()
    }

    /// Reports whether the user did something short ago.
    pub(crate) fn is_activated(&self) -> bool {
        let last = self.roots.hand.activated.get();
        last.is_some_and(|last| clock::since(last) < ACTIVATION)
    }

    /// Uses up that the user did something short ago. Returns whether so.
    pub fn use_activation(&self) -> bool {
        let is_active = self.is_activated();
        self.roots.hand.activated.set(None);
        is_active
    }

    /// Returns whether what is dragged is to be handled by a tool.
    fn hands_over(&self, source: NodeRef, transfer: Obj) -> bool {
        self.ask_watcher(|watcher| watcher.drags(self, source, transfer))
    }

    /// Begins to drag an element.
    fn begin_drag(&self, global: Obj, source: NodeRef, mouse: &Mouse) {
        let hand = &self.roots.hand;
        let realm = self.realm_for(source);
        let transfer = self.in_realm(realm, || crate::transfer::new_transfer(self, Vec::new()));
        if let Some(address) = attribute(source, name::href) {
            let url = self.resolve_url(source.owner(), &address);
            let url = url.map_or(address, |url| url.to_string());
            crate::transfer::put_text(&transfer, "text/uri-list", &url);
        }
        let start = hand.start.get();
        let spots = self.spots_at(global, start.0, start.1);
        let spot = spots
            .iter()
            .find(|spot| spot.node.owner() == source.owner());
        let moment = Moment {
            at: spot.map_or(start, |spot| (spot.x, spot.y)),
            outer: start,
            buttons: hand.buttons.get(),
            ..self.idle_moment()
        };
        if !self.tell_drag(source, "dragstart", transfer, &moment, None) {
            return;
        }
        hand.anchor.set(None);
        hand.pressed.set(None);
        hand.clicked.set(None);
        crate::info::bump();
        self.tell_mouse(source, "pointercancel", &moment, None);
        hand.drag.set(Some(Drag {
            source: Some(source),
            transfer,
            is_welcome: false,
        }));
        if self.hands_over(source, transfer) {
            return;
        }
        self.drag_over(global, (mouse.x, mouse.y), mouse.held);
        self.drag_on(global, mouse);
    }

    /// Tells an element about something that is dragged.
    fn tell_drag(
        &self,
        node: NodeRef,
        kind: &str,
        transfer: Obj,
        moment: &Moment,
        related: Option<NodeRef>,
    ) -> bool {
        let is_open = matches!(kind, "dragstart" | "drop");
        crate::transfer::set_open(&transfer, is_open);
        self.in_realm(self.realm_for(node), || {
            let mut fields = self.mouse_fields(kind, moment, related);
            fields.push(("dataTransfer", transfer.into()));
            let flags = match kind {
                "dragleave" | "dragend" => flag::BUBBLES | flag::COMPOSED,
                _ => flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED,
            };
            let interface = Interface::named("DragEvent");
            let made = event::new_event(self, interface, kind, flags, &fields);
            event::dispatch_to(self, Target::Node(node), made, None)
        })
    }

    /// Goes on with a drag as the mouse moves or its button is released.
    fn drag_on(&self, global: Obj, mouse: &Mouse) {
        let at = (mouse.x, mouse.y);
        match mouse.act {
            Act::Release if mouse.button == 0 => {
                if self.roots.hand.drag_over.get().is_none() {
                    self.drag_over(global, at, mouse.held);
                }
                self.drop(global, at, mouse.held);
            }
            _ => {
                let before = self.roots.hand.drag_over.get();
                self.drag_over(global, at, mouse.held);
                if self.roots.hand.drag_over.get() != before {
                    self.drag_over(global, at, mouse.held);
                }
            }
        }
    }

    /// Moves what is dragged over a place. Returns whether it can be dropped
    /// there.
    pub fn drag_over(&self, global: Obj, at: (f64, f64), keys: u8) -> bool {
        let hand = &self.roots.hand;
        let Some(mut drag) = hand.drag.get() else {
            return false;
        };
        let spots = self.spots_at(global, at.0, at.1);
        let Some(spot) = spots.last().copied() else {
            return false;
        };
        let moment = Moment {
            at: (spot.x, spot.y),
            outer: at,
            held: keys,
            ..self.idle_moment()
        };
        if let Some(source) = drag.source {
            self.tell_drag(source, "drag", drag.transfer, &moment, None);
        }
        let before = hand.drag_over.replace(Some(spot.node));
        let (allowed, _) = crate::transfer::effects_of(&drag.transfer);
        crate::transfer::set_effect(
            &drag.transfer,
            match allowed {
                "none" => "none",
                "link" => "link",
                "move" | "copyMove" | "linkMove" => "move",
                _ => "copy",
            },
        );
        let is_taken = if before == Some(spot.node) {
            !self.tell_drag(spot.node, "dragover", drag.transfer, &moment, None)
        } else {
            let is_free = self.tell_drag(spot.node, "dragenter", drag.transfer, &moment, before);
            if let Some(before) = before.filter(|node| crate::node::is_connected(*node)) {
                self.tell_drag(before, "dragleave", drag.transfer, &moment, Some(spot.node));
            }
            !is_free
        };
        let (_, effect) = crate::transfer::effects_of(&drag.transfer);
        let is_allowed = match allowed {
            "all" | "uninitialized" => true,
            "none" => false,
            _ => allowed
                .to_ascii_lowercase()
                .contains(&effect.to_ascii_lowercase()),
        };
        let is_text = matches!(
            self.editing_place(spot.node.owner()),
            Some(crate::editing::Place::Control(field)) if field == spot.node
        );
        drag.is_welcome = is_taken && effect != "none" && is_allowed || is_text;
        hand.drag.set(Some(drag));
        drag.is_welcome
    }

    /// Drops what is dragged at a place.
    pub fn drop(&self, global: Obj, at: (f64, f64), keys: u8) {
        let hand = &self.roots.hand;
        let Some(drag) = hand.drag.get() else {
            return;
        };
        let spots = self.spots_at(global, at.0, at.1);
        if let Some(spot) = spots.last() {
            let moment = Moment {
                at: (spot.x, spot.y),
                outer: at,
                buttons: 0,
                held: keys,
                ..self.idle_moment()
            };
            if drag.is_welcome {
                self.tell_drag(spot.node, "drop", drag.transfer, &moment, None);
            } else {
                self.tell_drag(spot.node, "dragleave", drag.transfer, &moment, None);
                crate::transfer::set_effect(&drag.transfer, "none");
            }
        }
        self.end_drag();
    }

    /// Ends a drag without dropping anything.
    pub fn cancel_drag(&self) {
        let hand = &self.roots.hand;
        if let Some(drag) = hand.drag.get() {
            crate::transfer::set_effect(&drag.transfer, "none");
        }
        self.end_drag();
    }

    /// Tells what was dragged that this is over.
    fn end_drag(&self) {
        let hand = &self.roots.hand;
        hand.drag_over.set(None);
        hand.buttons.set(hand.buttons.get() & !1);
        let Some(drag) = hand.drag.take() else { return };
        if let Some(source) = drag.source {
            self.tell_drag(source, "dragend", drag.transfer, &self.idle_moment(), None);
        }
    }

    /// Says that something from elsewhere is dragged over the page.
    pub fn bring(&self, global: Obj, texts: Vec<(String, String)>, files: Vec<Obj>) {
        let known = self.roots.hand.drag.get();
        if known.is_some() {
            return;
        }
        let realm = self.realm_of_window(global);
        let transfer = self.in_realm(realm, || {
            let made = crate::transfer::new_transfer(self, texts);
            for file in files {
                crate::transfer::add_file(&made, file);
            }
            made
        });
        self.roots.hand.drag.set(Some(Drag {
            source: None,
            transfer,
            is_welcome: false,
        }));
    }

    /// Scrolls an element into view for a tool that is about to use it.
    pub fn reveal(&self, node: NodeRef) {
        self.show_element(
            self.first_boxed(node).unwrap_or(node),
            Position::Center,
            Position::Center,
        );
        let mut document = node.owner();
        while let Some(global) = self.global_for(document)
            && let Some(frame) = self
                .scope_of(global)
                .and_then(|scope| scope.window.as_ref()?.frame.get())
        {
            self.show_element(frame, Position::Nearest, Position::Nearest);
            document = frame.owner();
        }
    }

    /// Returns a node itself if it has a box, or else the first element inside
    /// it that has one, as is needed for elements that display their contents.
    fn first_boxed(&self, node: NodeRef) -> Option<NodeRef> {
        let (_, view) = self.view_of(node.owner())?;
        if view.box_of(node).is_some() {
            return Some(node);
        }
        drop(view);
        let children = crate::scene::shown_children(self, node);
        children
            .into_iter()
            .filter(|child| child.as_element().is_some())
            .find_map(|child| self.first_boxed(child))
    }
}

/// Reports whether the mouse is over an element.
pub fn is_hovered(web: &Web, node: NodeRef) -> bool {
    let over = web.roots.hand.over.borrow();
    if node.browsers_host().is_some() {
        let mut inner = over.iter().filter_map(|spot| spot.inner);
        return inner.any(|inner| contains_with_shadows(node, inner));
    }
    let mut own = over.iter().filter(|spot| spot.node.owner() == node.owner());
    own.any(|spot| contains_with_shadows(node, spot.node))
}

/// Reports whether an element is pressed.
pub fn is_pressed(web: &Web, node: NodeRef) -> bool {
    let pressed = web.roots.hand.pressed.get();
    pressed.is_some_and(|pressed| contains_with_shadows(node, pressed))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator",
        &[call("userActivation", |web, this, _| {
            web.kept(this, "userActivation", || {
                Ok(web.new_platform(Interface::named("UserActivation"), ()))
            })
        })],
    ),
    (
        "UserActivation",
        &[
            call("hasBeenActive", |web, _, _| {
                Ok(web.roots.hand.was_active.get().into())
            }),
            call("isActive", |web, _, _| Ok(web.is_activated().into())),
        ],
    ),
    (
        "Element",
        &[
            call("setPointerCapture", |web, this, args| {
                let id = args[0].as_number().unwrap_or(0.0);
                if id != 1.0 && id != 2.0 {
                    let message = "No active pointer with the given id is found.";
                    return Err(web.fail_dom("NotFoundError", message));
                }
                if web.roots.hand.buttons.get() != 0 {
                    web.capture_pointer(web.node(this));
                }
                Ok(Value::UNDEFINED)
            }),
            call("releasePointerCapture", |web, this, args| {
                let id = args[0].as_number().unwrap_or(0.0);
                if id != 1.0 && id != 2.0 {
                    let message = "No active pointer with the given id is found.";
                    return Err(web.fail_dom("NotFoundError", message));
                }
                if web.roots.hand.captured.get() == Some(web.node(this)) {
                    web.release_pointer();
                }
                Ok(Value::UNDEFINED)
            }),
            call("hasPointerCapture", |web, this, _| {
                Ok((web.roots.hand.captured.get() == Some(web.node(this))).into())
            }),
        ],
    ),
];
