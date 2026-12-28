//! Nodes for sound of media elements and of `MediaStream`s.

use super::node::{Limits, node, set_options};
use super::nodes::{add, keep};
use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::media::stream::{Feed, Queues, Source, first_sound, new_stream, new_track, put_track};
use crate::object::{data, head};
use crate::web::Web;
use audio::graph::remote::{Queue, Stream, Tap};
use audio::graph::{Meaning, Mode, Node};
use dom::NodeRef;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::sync::Arc;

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
        let rate = super::context::context(&of).rate();
        let feed = Feed::new(Source::Node(queues, rate), (0, 0));
        put_track(&made, new_track(web, feed, false));
        keep(object, "stream", made.into());
        return Ok(object.into());
    }
    if kind == Interface::named("MediaStreamAudioSourceNode") {
        let given = web.field(options, "mediaStream");
        let from = given.as_object().expect("it was converted");
        let Some(queue) = first_sound(&from) else {
            let message = "Failed to execute 'createMediaStreamSource' on 'AudioContext': \
                           MediaStream has no audio track";
            return Err(web.fail_dom("InvalidStateError", message));
        };
        let made = Node::new(Stream(queue), 0, 1, vec![]);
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
    web.restart_clock(web.node(element));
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
];
