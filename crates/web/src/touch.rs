//! What the user does with fingers.

use crate::bind::{Class, NEW, call};
use crate::event::{self, Target, event as data_of, flag};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::input::{Act, Moment, Mouse, Nib, held_fields};
use crate::object::data;
use crate::web::Web;
use dom::NodeRef;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};

/// The data of a `Touch`: the members it was made with.
struct TouchData(Value);

unsafe impl Trace for TouchData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of a `TouchList`.
struct ListData(Vec<Obj>);

unsafe impl Trace for ListData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The properties of a `TouchList`.
static LIST: Rules = Rules {
    item: Some(|_, object, index| {
        let list = data::<ListData>(&object)?;
        list.0.get(index as usize).map(|touch| (*touch).into())
    }),
    count: Some(|_, object| data::<ListData>(&object).map_or(0, |list| list.0.len() as u32)),
    ..Rules::NONE
};

/// A finger on the screen.
#[derive(Clone, Copy, Debug)]
pub struct Finger {
    /// Tells it from others.
    pub id: u32,
    /// Where it is from the left of the window.
    pub x: f64,
    /// Where it is from the top.
    pub y: f64,
    /// How it touches.
    pub nib: Nib,
}

/// The fingers that are on the screen.
#[derive(Default)]
pub struct Fingers {
    /// The fingers with what they were put on, and where that is.
    down: RefCell<Vec<(Finger, NodeRef, (f64, f64))>>,
    /// Whether they may be a tap: one finger that did not move.
    is_tap: Cell<bool>,
    /// Whether the page stopped the press of the finger, so that a tap has no
    /// events of a mouse button.
    is_muted: Cell<bool>,
}

unsafe impl Trace for Fingers {
    fn trace(&self, marker: &mut Marker) {
        for (_, node, _) in &*self.down.borrow() {
            node.trace(marker);
        }
    }
}

impl Web {
    /// Makes the object for a finger.
    fn new_touch(&self, finger: &Finger, node: NodeRef, at: (f64, f64)) -> Obj {
        let document = crate::document::info(node.owner());
        let scroll = document.map_or((0.0, 0.0), |info| info.scroll.get());
        let nib = finger.nib;
        let (across, down) = nib.size.unwrap_or((2.0, 2.0));
        let fields = [
            ("identifier", finger.id.into()),
            ("target", self.wrap(node)),
            ("clientX", at.0.into()),
            ("clientY", at.1.into()),
            ("screenX", finger.x.into()),
            ("screenY", finger.y.into()),
            ("pageX", (at.0 + scroll.0).into()),
            ("pageY", (at.1 + scroll.1).into()),
            ("radiusX", (across / 2.0).into()),
            ("radiusY", (down / 2.0).into()),
            ("force", nib.pressure.unwrap_or(1.0).into()),
        ];
        let given = self.object_with(&fields);
        self.new_platform(Interface::named("Touch"), TouchData(given.into()))
    }

    /// Tells an element about fingers. Returns whether nobody stopped what
    /// would happen.
    fn tell_touch(&self, node: NodeRef, kind: &str, changed: &[u32], keys: u8) -> bool {
        let realm = self.realm_for(node);
        self.in_realm(realm, || {
            let (all, own, new) = (
                self.new_array(&[]),
                self.new_array(&[]),
                self.new_array(&[]),
            );
            let down = self.roots.fingers.down.borrow().clone();
            let is_over = matches!(kind, "touchend" | "touchcancel");
            for (finger, target, at) in &down {
                let made: Value = self.new_touch(finger, *target, *at).into();
                let is_changed = changed.contains(&finger.id);
                if is_changed {
                    self.push(new, made);
                }
                if is_changed && is_over {
                    continue;
                }
                self.push(all, made);
                if *target == node {
                    self.push(own, made);
                }
            }
            let mut fields = vec![
                ("view", self.realm().this()),
                ("touches", all.into()),
                ("targetTouches", own.into()),
                ("changedTouches", new.into()),
            ];
            fields.extend(held_fields(keys));
            let flags = match kind {
                "touchcancel" => flag::BUBBLES | flag::COMPOSED,
                _ => flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED,
            };
            let interface = Interface::named("TouchEvent");
            let made = event::new_event(self, interface, kind, flags, &fields);
            event::dispatch_to(self, Target::Node(node), made, None)
        })
    }

    /// Tells an element about a finger as a pointer. Returns whether the page
    /// did not stop the event.
    fn tell_finger(
        &self,
        node: NodeRef,
        kind: &str,
        finger: &Finger,
        at: (f64, f64),
        keys: u8,
    ) -> bool {
        let is_down = matches!(kind, "pointerdown" | "pointermove");
        let moment = Moment {
            at,
            outer: (finger.x, finger.y),
            moved: (0.0, 0.0),
            button: if kind == "pointermove" { -1 } else { 0 },
            buttons: u16::from(is_down),
            detail: 0,
            held: keys,
            is_touch: true,
        };
        self.roots.hand.nib.set(finger.nib);
        let is_free = self.tell_mouse(node, kind, &moment, None);
        self.roots.hand.nib.set(Nib::default());
        is_free
    }

    /// Puts fingers on the screen, one for each that is not there yet.
    pub fn touch_start(&self, global: Obj, fingers: &[Finger], keys: u8) {
        let own = &self.roots.fingers;
        own.is_tap
            .set(fingers.len() == 1 && own.down.borrow().is_empty());
        for finger in fingers {
            let is_known = |(known, ..): &(Finger, NodeRef, (f64, f64))| known.id == finger.id;
            if own.down.borrow().iter().any(is_known) {
                continue;
            }
            let Some(spot) = self.spots_at(global, finger.x, finger.y).last().copied() else {
                continue;
            };
            let at = (spot.x, spot.y);
            own.down.borrow_mut().push((*finger, spot.node, at));
            let mut is_free = true;
            for kind in ["pointerover", "pointerenter", "pointerdown"] {
                is_free = self.tell_finger(spot.node, kind, finger, at, keys);
            }
            own.is_muted.set(!is_free);
            if !self.tell_touch(spot.node, "touchstart", &[finger.id], keys) {
                own.is_tap.set(false);
            }
        }
    }

    /// Moves fingers.
    pub fn touch_move(&self, global: Obj, fingers: &[Finger], keys: u8) {
        let own = &self.roots.fingers;
        for finger in fingers {
            let place = self.spots_at(global, finger.x, finger.y);
            let found = {
                let mut down = own.down.borrow_mut();
                let known = down.iter_mut().find(|(known, ..)| known.id == finger.id);
                known.map(|(known, node, at)| {
                    let before = (known.x, known.y);
                    let level = place.iter().find(|spot| spot.node.owner() == node.owner());
                    if let Some(level) = level {
                        *at = (level.x, level.y);
                    }
                    *known = *finger;
                    (*node, *at, before)
                })
            };
            let Some((node, at, before)) = found else {
                continue;
            };
            if before == (finger.x, finger.y) {
                continue;
            }
            own.is_tap.set(false);
            self.tell_finger(node, "pointermove", finger, at, keys);
            if self.tell_touch(node, "touchmove", &[finger.id], keys) {
                self.scroll_from(node, (before.0 - finger.x, before.1 - finger.y));
            }
        }
    }

    /// Takes the given fingers off the screen, or all if none are given.
    pub fn touch_end(&self, global: Obj, lifted: &[u32], keys: u8, is_cancel: bool) {
        let own = &self.roots.fingers;
        let gone: Vec<_> = {
            let down = own.down.borrow();
            let gone = down
                .iter()
                .filter(|(finger, ..)| lifted.is_empty() || lifted.contains(&finger.id));
            gone.copied().collect()
        };
        for (finger, node, at) in gone {
            let last = if is_cancel {
                "pointercancel"
            } else {
                "pointerup"
            };
            for kind in [last, "pointerout", "pointerleave"] {
                self.tell_finger(node, kind, &finger, at, keys);
            }
            let kind = if is_cancel { "touchcancel" } else { "touchend" };
            let is_free = self.tell_touch(node, kind, &[finger.id], keys);
            own.down
                .borrow_mut()
                .retain(|(known, ..)| known.id != finger.id);
            if is_free && !is_cancel && own.is_tap.replace(false) {
                self.tap(global, (finger.x, finger.y), keys);
            }
        }
    }

    /// Does what a mouse would do where the screen was tapped.
    fn tap(&self, global: Obj, at: (f64, f64), keys: u8) {
        for act in [Act::Move, Act::Press, Act::Release] {
            let mouse = Mouse {
                act,
                x: at.0,
                y: at.1,
                button: if act == Act::Move { -1 } else { 0 },
                clicks: 1,
                held: keys,
            };
            self.roots.hand.is_tapping.set(true);
            if act == Act::Press && self.roots.fingers.is_muted.get() {
                self.roots.hand.is_quiet.set(true);
            }
            self.use_mouse(global, &mouse);
            self.roots.hand.is_tapping.set(false);
        }
    }
}

/// Returns a member of a touch.
fn member(web: &Web, this: Obj, name: &str) -> Result {
    let own = data::<TouchData>(&this).expect("the interface was checked");
    let value = web.field(own.0, name);
    Ok(if value.is_undefined() {
        Value::ZERO
    } else {
        value
    })
}

/// Returns a list of touches of an event.
fn list(web: &Web, this: Obj, name: &'static str) -> Result {
    web.kept(this, name, || {
        let given = web.field(data_of(&this).fields.get(), name).as_object();
        let touches = given.iter().flat_map(|given| given.dense());
        let touches = touches.filter_map(|touch| touch.as_object()).collect();
        Ok(web.new_exotic(Interface::named("TouchList"), &LIST, ListData(touches)))
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Touch",
        &[
            call(NEW, |web, proto, args| {
                let interface = Interface::named("Touch");
                Ok(web
                    .new_platform_with(proto, interface, TouchData(args[0]))
                    .into())
            }),
            call("identifier", |web, this, _| member(web, this, "identifier")),
            call("target", |web, this, _| member(web, this, "target")),
            call("screenX", |web, this, _| member(web, this, "screenX")),
            call("screenY", |web, this, _| member(web, this, "screenY")),
            call("clientX", |web, this, _| member(web, this, "clientX")),
            call("clientY", |web, this, _| member(web, this, "clientY")),
            call("pageX", |web, this, _| member(web, this, "pageX")),
            call("pageY", |web, this, _| member(web, this, "pageY")),
            call("radiusX", |web, this, _| member(web, this, "radiusX")),
            call("radiusY", |web, this, _| member(web, this, "radiusY")),
            call("rotationAngle", |web, this, _| {
                member(web, this, "rotationAngle")
            }),
            call("force", |web, this, _| member(web, this, "force")),
        ],
    ),
    (
        "TouchList",
        &[
            call("length", |_, this, _| {
                let own = data::<ListData>(&this).expect("the interface was checked");
                Ok((own.0.len() as u32).into())
            }),
            call("item", |_, this, args| {
                let own = data::<ListData>(&this).expect("the interface was checked");
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                Ok(own
                    .0
                    .get(index)
                    .map_or(Value::NULL, |touch| (*touch).into()))
            }),
        ],
    ),
    (
        "TouchEvent",
        &[
            call("touches", |web, this, _| list(web, this, "touches")),
            call("targetTouches", |web, this, _| {
                list(web, this, "targetTouches")
            }),
            call("changedTouches", |web, this, _| {
                list(web, this, "changedTouches")
            }),
        ],
    ),
];
