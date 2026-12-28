//! Videos in a small window above all others. There is no such window here, but
//! programs see one.

use super::{HAVE_METADATA, has};
use crate::bind::{Class, both, call};
use crate::event::{self, Target, flag};
use crate::form::attribute;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, NodeRef};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::Cell;

/// The largest width of such a window.
const WIDTH: f64 = 350.0;

/// The video that is shown in a small window.
#[derive(Default)]
pub struct Inset {
    /// The video.
    node: Cell<Option<NodeRef>>,
    /// The `PictureInPictureWindow`.
    window: Cell<Option<Obj>>,
}

impl Inset {
    /// Reports whether a video is shown there.
    pub(super) fn is_showing(&self, node: NodeRef) -> bool {
        self.node.get() == Some(node)
    }
}
unsafe impl Trace for Inset {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
        self.window.trace(marker);
    }
}

/// The data of a `PictureInPictureWindow`.
struct Small {
    /// The width and height, which are 0 once it is closed.
    size: Cell<(u32, u32)>,
}

unsafe impl Trace for Small {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the size of a window.
fn size(object: &Obj) -> (u32, u32) {
    let small = data::<Small>(object).expect("the interface was checked");
    small.size.get()
}

/// Reports whether no frame around a document forbids small windows with
/// `allow="picture-in-picture 'none'"`.
fn is_permitted(web: &Web, document: NodeRef) -> bool {
    let frames = std::iter::successors(web.frame_around(document), |frame| {
        web.frame_around(frame.owner())
    });
    let mut rules = frames.filter_map(|frame| attribute(frame, Atom::new("allow")));
    !rules.any(|rules| {
        rules.split(';').any(|rule| {
            rule.split_ascii_whitespace()
                .eq(["picture-in-picture", "'none'"])
        })
    })
}

/// Returns why a video cannot be shown in a small window, if it cannot.
fn refusal(web: &Web, node: NodeRef) -> Option<(&'static str, &'static str)> {
    let media = web.media(node);
    if !is_permitted(web, node.owner()) {
        let message = "Access to the feature \"picture-in-picture\" is disallowed by permissions \
                       policy.";
        return Some(("SecurityError", message));
    }
    if media.ready.get() < HAVE_METADATA {
        return Some((
            "InvalidStateError",
            "Metadata for the video element are not loaded yet.",
        ));
    }
    if media.size.get() == (0, 0) {
        let message = "The video element has no video track.";
        return Some(("InvalidStateError", message));
    }
    if has(node, Atom::new("disablepictureinpicture")) {
        let message = "\"disablePictureInPicture\" attribute is present.";
        return Some(("InvalidStateError", message));
    }
    let is_open = web.roots.inset.node.get().is_some();
    if !is_open && !web.is_activated() {
        let message = "Must be handling a user gesture if there isn't already an element in \
                       Picture-in-Picture.";
        return Some(("NotAllowedError", message));
    }
    None
}

/// Does what `requestPictureInPicture` does.
fn request(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    if let Some((name, message)) = refusal(web, node) {
        return Err(web.fail_dom(name, message));
    }
    let inset = &web.roots.inset;
    if let (Some(own), Some(window)) = (inset.node.get(), inset.window.get())
        && own == node
    {
        return Ok(window.into());
    }
    web.close_inset();
    let (width, height) = web.media(node).size.get();
    let wide = WIDTH.min(f64::from(width));
    let high = wide * f64::from(height) / f64::from(width.max(1));
    let small = Small {
        size: Cell::new((wide.round() as u32, high.round() as u32)),
    };
    let window = web.new_platform(Interface::named("PictureInPictureWindow"), small);
    inset.node.set(Some(node));
    inset.window.set(Some(window));
    tell(web, node, window, "enterpictureinpicture");
    Ok(window.into())
}

/// Fires an event about a window at its video in a task.
fn tell(web: &Web, node: NodeRef, window: Obj, kind: &'static str) {
    web.queue_task(vec![node.erase(), window.erase()], move |web, held| {
        let node: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
        let window: Obj = unsafe { gc::Gc::from_ptr(held[1].as_ptr().cast()) };
        web.in_realm(web.realm_for(node), || {
            let interface = Interface::named("PictureInPictureEvent");
            let fields = [("pictureInPictureWindow", Value::from(window))];
            let made = event::new_event(web, interface, kind, flag::BUBBLES, &fields);
            event::dispatch_to(web, Target::Node(node), made, None);
        });
    });
}

impl Web {
    /// Closes the small window, if there is one. Returns whether there was.
    /// Shows a video in the small window for the user, or closes that.
    pub(super) fn toggle_inset(&self, node: NodeRef) {
        if self.roots.inset.is_showing(node) {
            self.close_inset();
        } else if self.in_realm(self.realm_for(node), || {
            request(self, self.wrapper(node), &[]).is_err()
        }) {
            self.take_exception();
        }
    }

    fn close_inset(&self) -> bool {
        let inset = &self.roots.inset;
        let (Some(node), Some(window)) = (inset.node.take(), inset.window.take()) else {
            return false;
        };
        if let Some(small) = data::<Small>(&window) {
            small.size.set((0, 0));
        }
        tell(self, node, window, "leavepictureinpicture");
        true
    }

    /// Closes the small window if a video is shown there.
    pub(super) fn leave_inset(&self, node: NodeRef) {
        if self.roots.inset.node.get() == Some(node) {
            self.close_inset();
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLVideoElement",
        &[
            call("requestPictureInPicture", request),
            both(
                "disablePictureInPicture",
                |web, this, _| {
                    let local = Atom::new("disablepictureinpicture");
                    Ok(has(web.node(this), local).into())
                },
                |web, this, args| {
                    let local = Atom::new("disablepictureinpicture");
                    let node = web.node(this);
                    if args[0] == Value::TRUE {
                        web.set_attribute(node, local, "");
                        web.leave_inset(node);
                    } else {
                        web.drop_attribute(node, dom::Namespace::None, local);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "Document",
        &[
            call("pictureInPictureEnabled", |web, this, _| {
                Ok(is_permitted(web, web.node(this)).into())
            }),
            call("exitPictureInPicture", |web, _, _| {
                if web.close_inset() {
                    return Ok(Value::UNDEFINED);
                }
                let message = "Failed to execute 'exitPictureInPicture' on 'Document': There is \
                               no Picture-in-Picture element in this document.";
                Err(web.fail_dom("InvalidStateError", message))
            }),
        ],
    ),
    (
        "Document ShadowRoot",
        &[call("pictureInPictureElement", |web, this, _| {
            let root = web.node(this);
            let node = web.roots.inset.node.get();
            let node = node.filter(|node| crate::node::is_connected(*node));
            let shown =
                node.map(|node| event::retarget(web, Target::Node(node), Target::Node(root)));
            let shown = shown.and_then(Target::node);
            let shown = shown.filter(|shown| crate::node::root(*shown) == root);
            Ok(shown.map_or(Value::NULL, |shown| web.wrap(shown)))
        })],
    ),
    (
        "PictureInPictureWindow",
        &[
            call("width", |_, this, _| Ok(size(&this).0.into())),
            call("height", |_, this, _| Ok(size(&this).1.into())),
        ],
    ),
    (
        "PictureInPictureEvent",
        &[call("pictureInPictureWindow", |web, this, _| {
            let fields = event::event(&this).fields.get();
            Ok(web.field(fields, "pictureInPictureWindow"))
        })],
    ),
];
