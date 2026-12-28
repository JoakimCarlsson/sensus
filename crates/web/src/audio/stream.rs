//! Nodes for sound of media elements and of `MediaStream`s, and those streams
//! as far as nodes need them.

use super::buffer::decode_file;
use super::node::{Limits, node, set_options};
use super::nodes::{add, keep};
use crate::bind::{Class, NEW, both, call};
use crate::idl::Interface;
use crate::media::Media;
use crate::object::{data, head};
use crate::shared::lock;
use crate::web::Web;
use audio::Sound;
use audio::graph::remote::{Queue, Stream, Tap};
use audio::graph::{Meaning, Mode, Node};
use dom::NodeRef;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};

/// The queues samples of a node go to.
type Queues = Arc<Mutex<Vec<Queue>>>;

/// The data of a `MediaStreamTrack` with sound.
struct TrackParts {
    /// Its name.
    id: String,
    /// The queues of what it comes from.
    from: Queues,
    /// The queues that play it.
    queues: RefCell<Vec<Queue>>,
    /// Whether a program lets it be heard.
    is_enabled: Cell<bool>,
    /// Whether it ended.
    is_over: Cell<bool>,
}

unsafe impl Trace for TrackParts {
    fn trace(&self, _: &mut Marker) {}
}

impl TrackParts {
    /// Makes a queue that plays the track.
    fn listen(&self) -> Queue {
        let queue = Queue::default();
        self.queues.borrow_mut().push(queue.clone());
        lock(&self.from).push(queue.clone());
        self.tune();
        queue
    }

    /// Makes queues silent if the track is.
    fn tune(&self) {
        let is_heard = self.is_enabled.get() && !self.is_over.get();
        for queue in &*self.queues.borrow() {
            queue.set_volume(f32::from(u8::from(is_heard)));
        }
    }
}

/// The data of a `MediaStream`.
struct StreamParts {
    /// Its name.
    id: String,
    /// The tracks.
    tracks: RefCell<Vec<Obj>>,
}

unsafe impl Trace for StreamParts {
    fn trace(&self, marker: &mut Marker) {
        self.tracks.borrow().trace(marker);
    }
}

/// Returns the data of a track.
fn track(object: &Obj) -> &TrackParts {
    data::<TrackParts>(object).expect("the interface was checked")
}

/// Returns the data of a stream.
fn stream(object: &Obj) -> &StreamParts {
    data::<StreamParts>(object).expect("the interface was checked")
}

/// Makes a track of what goes to queues.
fn new_track(web: &Web, from: Queues, is_enabled: bool, is_over: bool) -> Obj {
    let made = TrackParts {
        id: crate::random::uuid(),
        from,
        queues: RefCell::default(),
        is_enabled: Cell::new(is_enabled),
        is_over: Cell::new(is_over),
    };
    web.new_platform(Interface::named("MediaStreamTrack"), made)
}

/// Makes a copy of a track, which ends by itself.
fn copy_track(web: &Web, object: &Obj) -> Obj {
    let own = track(object);
    let from = Arc::clone(&own.from);
    new_track(web, from, own.is_enabled.get(), own.is_over.get())
}

/// Makes a stream without tracks.
fn new_stream(web: &Web, proto: Option<Obj>) -> Obj {
    let interface = Interface::named("MediaStream");
    let made = StreamParts {
        id: crate::random::uuid(),
        tracks: RefCell::default(),
    };
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    web.new_platform_with(proto, interface, made)
}

/// Adds a track to a stream unless it is there.
fn add_track(this: &Obj, own: Obj) {
    let mut tracks = stream(this).tracks.borrow_mut();
    if !tracks.contains(&own) {
        tracks.push(own);
    }
}

/// Makes a node that plays an element, or plays or fills a stream.
///
/// # Errors
///
/// Fails if the element has a node already or the stream has no sound.
pub fn create(web: &Web, proto: Option<Obj>, kind: Interface, of: Obj, options: Value) -> Result {
    if kind == Interface::named("MediaStreamAudioDestinationNode") {
        let queues = Queues::default();
        let unit = Tap {
            queues: Arc::clone(&queues),
        };
        let made = Node::new(unit, 1, 0, vec![]);
        let made = made.with(2, Mode::Explicit, Meaning::Speakers);
        let object = add(web, proto, kind, of, Limits::None, made);
        set_options(web, object, options)?;
        let made = new_stream(web, None);
        add_track(&made, new_track(web, queues, true, false));
        keep(object, "stream", made.into());
        return Ok(object.into());
    }
    if kind == Interface::named("MediaStreamAudioSourceNode") {
        let given = web.field(options, "mediaStream");
        let from = given.as_object().expect("it was converted");
        let mut tracks = stream(&from).tracks.borrow().clone();
        tracks.sort_by(|a, b| track(a).id.cmp(&track(b).id));
        let Some(first) = tracks.first() else {
            let message = "MediaStream has no audio track";
            return Err(web.fail_dom("InvalidStateError", message));
        };
        let made = Node::new(Stream(track(first).listen()), 0, 1, vec![]);
        let object = add(web, proto, kind, of, Limits::None, made);
        keep(object, "mediaStream", given);
        return Ok(object.into());
    }
    let given = web.field(options, "mediaElement");
    let element = given.as_object().expect("it was converted");
    if queue_of(web.node(element)).is_some() {
        let message =
            "HTMLMediaElement already connected previously to a different MediaElementSourceNode.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let queue = Queue::default();
    let made = Node::new(Stream(queue.clone()), 0, 1, vec![]);
    let object = add(web, proto, kind, of, Limits::None, made);
    keep(object, "mediaElement", given);
    keep(object, "queue", web.new_platform(kind, Held(queue)).into());
    keep(element, "audioSource", object.into());
    let node = web.node(element);
    follow(node, &web.media(node));
    Ok(object.into())
}

/// Holds a queue for an element.
struct Held(Queue);

unsafe impl Trace for Held {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the queue what an element plays goes to instead of being heard, if
/// a program made a node for the element. Whoever plays the element puts its
/// sound there, of any rate and number of channels.
pub fn queue_of(node: NodeRef) -> Option<Queue> {
    let wrapper = node.wrapper.get()?;
    let wrapper: Obj = unsafe { gc::Gc::from_ptr(wrapper.as_ptr().cast()) };
    let source = head(&wrapper)?.kept("audioSource")?.as_object()?;
    let held = head(&source)?.kept("queue")?.as_object()?;
    Some(data::<Held>(&held)?.0.clone())
}

/// Lets the node of an element play as loud as the element does.
pub fn tune(node: NodeRef, media: &Media) {
    if let Some(queue) = queue_of(node) {
        queue.set_volume(media.loudness());
    }
}

/// Lets the node of an element play what the element plays from now on.
pub fn follow(node: NodeRef, media: &Media) {
    let Some(queue) = queue_of(node) else { return };
    queue.clear();
    queue.set_volume(media.loudness());
    let Some((file, from, speed)) = media.playing() else {
        return;
    };
    let Some(sound) = decode_file(file.to_vec(), None) else {
        return;
    };
    let skipped = ((from * f64::from(sound.rate)) as usize).min(sound.len());
    let rest = sound
        .channels
        .into_iter()
        .map(|mut own| own.split_off(skipped));
    queue.push(Sound {
        rate: (f64::from(sound.rate) * speed) as u32,
        channels: rest.collect(),
    });
}

/// Returns tracks as an array. There are none with pictures.
fn tracks(web: &Web, this: Obj, _: &[Value]) -> Result {
    let all = stream(&this).tracks.borrow().clone();
    let all: Vec<Value> = all.into_iter().map(Value::from).collect();
    Ok(web.new_array(&all).into())
}

/// Returns a value that is kept with a node under the name of the attribute.
macro_rules! kept_value {
    ($name:literal) => {
        call($name, |_, this, _| {
            let _ = node(&this);
            let kept = head(&this).and_then(|head| head.kept($name));
            Ok(kept.unwrap_or(Value::NULL))
        })
    };
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "MediaElementAudioSourceNode",
        &[kept_value!("mediaElement")],
    ),
    ("MediaStreamAudioSourceNode", &[kept_value!("mediaStream")]),
    ("MediaStreamAudioDestinationNode", &[kept_value!("stream")]),
    (
        "MediaStream",
        &[
            call(NEW, |web, proto, args| {
                let made = new_stream(web, Some(proto));
                if let Some(from) = args.first().and_then(|from| from.as_object()) {
                    let all = match data::<StreamParts>(&from) {
                        Some(from) => from.tracks.borrow().clone(),
                        None => from
                            .dense()
                            .iter()
                            .filter_map(|own| own.as_object())
                            .collect(),
                    };
                    all.into_iter().for_each(|own| add_track(&made, own));
                }
                Ok(made.into())
            }),
            call("id", |web, this, _| Ok(web.text(&stream(&this).id))),
            call("active", |_, this, _| {
                let tracks = stream(&this).tracks.borrow();
                Ok(tracks.iter().any(|own| !track(own).is_over.get()).into())
            }),
            call("getTracks", tracks),
            call("getAudioTracks", tracks),
            call("getVideoTracks", |web, _, _| Ok(web.new_array(&[]).into())),
            call("getTrackById", |web, this, args| {
                let id = web.string(args[0]);
                let tracks = stream(&this).tracks.borrow();
                let found = tracks.iter().find(|own| track(own).id == id);
                Ok(found.map_or(Value::NULL, |own| (*own).into()))
            }),
            call("addTrack", |_, this, args| {
                add_track(&this, args[0].as_object().expect("it was converted"));
                Ok(Value::UNDEFINED)
            }),
            call("removeTrack", |_, this, args| {
                let mut tracks = stream(&this).tracks.borrow_mut();
                tracks.retain(|own| Value::from(*own) != args[0]);
                Ok(Value::UNDEFINED)
            }),
            call("clone", |web, this, _| {
                let made = new_stream(web, None);
                let all = stream(&this).tracks.borrow().clone();
                for own in &all {
                    add_track(&made, copy_track(web, own));
                }
                Ok(made.into())
            }),
        ],
    ),
    (
        "MediaStreamTrack",
        &[
            call("kind", |web, _, _| Ok(web.text("audio"))),
            call("id", |web, this, _| Ok(web.text(&track(&this).id))),
            call("label", |web, _, _| {
                Ok(web.text("MediaStreamAudioDestinationNode"))
            }),
            both(
                "enabled",
                |_, this, _| Ok(track(&this).is_enabled.get().into()),
                |_, this, args| {
                    track(&this).is_enabled.set(args[0] == Value::TRUE);
                    track(&this).tune();
                    Ok(Value::UNDEFINED)
                },
            ),
            call("muted", |_, _, _| Ok(Value::FALSE)),
            call("readyState", |web, this, _| {
                let is_over = track(&this).is_over.get();
                Ok(web.text(if is_over { "ended" } else { "live" }))
            }),
            call("stop", |_, this, _| {
                track(&this).is_over.set(true);
                track(&this).tune();
                Ok(Value::UNDEFINED)
            }),
            call("clone", |web, this, _| Ok(copy_track(web, &this).into())),
        ],
    ),
];
