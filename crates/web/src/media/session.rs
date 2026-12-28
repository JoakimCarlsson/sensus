//! What a page tells the browser about what it plays with
//! `navigator.mediaSession`, and what it asks about playback that starts by
//! itself.

use super::is_media;
use crate::bind::{Class, NEW, both, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use url::Url;

/// The data of a `MediaSession`.
struct Session {
    /// The `MediaMetadata` or null.
    metadata: Cell<Value>,
    /// Whether the page says it plays.
    state: Cell<Value>,
    /// The functions for what the user may do, by the name of that.
    handlers: RefCell<Vec<(String, Value)>>,
}

unsafe impl Trace for Session {
    fn trace(&self, marker: &mut Marker) {
        self.metadata.trace(marker);
        self.state.trace(marker);
        for (_, handler) in &*self.handlers.borrow() {
            handler.trace(marker);
        }
    }
}

/// The data of a `MediaMetadata`.
struct Metadata {
    /// The title, artist and album.
    texts: [Cell<Value>; 3],
    /// The pictures, a frozen array.
    artwork: Cell<Value>,
    /// The chapters, a frozen array.
    chapters: Value,
}

unsafe impl Trace for Metadata {
    fn trace(&self, marker: &mut Marker) {
        for text in &self.texts {
            text.trace(marker);
        }
        self.artwork.trace(marker);
        self.chapters.trace(marker);
    }
}

/// The data of a `ChapterInformation`.
struct Chapter {
    /// The title.
    title: Value,
    /// The second it starts at.
    start: Value,
    /// The pictures, a frozen array.
    artwork: Value,
}

unsafe impl Trace for Chapter {
    fn trace(&self, marker: &mut Marker) {
        self.title.trace(marker);
        self.start.trace(marker);
        self.artwork.trace(marker);
    }
}

/// Returns the data of a `MediaSession`.
fn session(object: &Obj) -> &Session {
    data::<Session>(object).expect("the interface was checked")
}

/// Returns the data of a `MediaMetadata`.
fn metadata(object: &Obj) -> &Metadata {
    data::<Metadata>(object).expect("the interface was checked")
}

/// Returns the data of a `ChapterInformation`.
fn chapter(object: &Obj) -> &Chapter {
    data::<Chapter>(object).expect("the interface was checked")
}

/// Returns pictures a program names with whole addresses, as a frozen array.
///
/// # Errors
///
/// Fails if an address is not valid.
fn read_artwork(web: &Web, given: Value) -> Result {
    let base = web.base_url(web.scope().document());
    let given = given.as_object();
    let given = given.map_or_else(Vec::new, |list| list.dense().to_vec());
    let made = web.new_array(&[]);
    for one in given {
        let address = web.string_field(one, "src").unwrap_or_default();
        let Some(url) = Url::parse(&address, Some(&base)) else {
            let message = format!("'{address}' can't be resolved to a valid URL.");
            return Err(web.fail(ErrorKind::Type, &message));
        };
        let image = web.object_with(&[
            ("sizes", web.field(one, "sizes")),
            ("src", web.text(&url.to_string())),
            ("type", web.field(one, "type")),
        ]);
        web.freeze(image);
        web.push(made, image.into());
    }
    web.freeze(made);
    Ok(made.into())
}

/// Makes a `MediaMetadata`.
fn new_metadata(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let text = |name: &str| {
        let given = web.field(args[0], name);
        Cell::new(if given.is_undefined() {
            web.text("")
        } else {
            given
        })
    };
    let given = web.field(args[0], "chapterInfo").as_object();
    let given = given.map_or_else(Vec::new, |list| list.dense().to_vec());
    let chapters = web.new_array(&[]);
    for one in given {
        let made = Chapter {
            title: web.field(one, "title"),
            start: web.field(one, "startTime"),
            artwork: read_artwork(web, web.field(one, "artwork"))?,
        };
        let made = web.new_platform(Interface::named("ChapterInformation"), made);
        web.freeze(made);
        web.push(chapters, made.into());
    }
    web.freeze(chapters);
    let made = Metadata {
        texts: ["title", "artist", "album"].map(text),
        artwork: Cell::new(read_artwork(web, web.field(args[0], "artwork"))?),
        chapters: chapters.into(),
    };
    let interface = Interface::named("MediaMetadata");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Keeps or forgets the function for something the user may do.
fn set_handler(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = web.string(args[0]);
    let mut handlers = session(&this).handlers.borrow_mut();
    handlers.retain(|own| own.0 != name);
    if args[1].is_object() {
        handlers.push((name, args[1]));
    }
    Ok(Value::UNDEFINED)
}

/// Checks where a page says playback is. There is nothing that shows it.
fn set_position(web: &Web, _: Obj, args: &[Value]) -> Result {
    let read = |name: &str| web.field(args[0], name).as_number();
    let (duration, position, rate) = (read("duration"), read("position"), read("playbackRate"));
    let fault = match (duration, position, rate) {
        (None, None, None) => None,
        (None, ..) => Some("The duration must be provided."),
        (Some(duration), ..) if duration.is_nan() => Some("The provided duration cannot be NaN."),
        (Some(duration), ..) if duration < 0.0 => {
            Some("The provided duration cannot be less than zero.")
        }
        (_, Some(position), _) if position < 0.0 => {
            Some("The provided position cannot be less than zero.")
        }
        (Some(duration), Some(position), _) if position > duration => {
            Some("The provided position cannot be greater than the duration.")
        }
        (.., Some(0.0)) => Some("The provided playbackRate cannot be equal to zero."),
        _ => None,
    };
    match fault {
        Some(message) => Err(web.fail(ErrorKind::Type, message)),
        None => Ok(Value::UNDEFINED),
    }
}

/// Tells whether an element, a context or all of a kind may start by itself.
fn autoplay_policy(web: &Web, _: Obj, args: &[Value]) -> Result {
    let is_free = crate::audio::is_free() || web.was_active();
    let is_context = match args[0].as_object() {
        Some(object) => web.as_node(object.into()).is_none(),
        None => web.string(args[0]) == "audiocontext",
    };
    let is_heard = web
        .as_node(args[0])
        .filter(|node| is_media(*node))
        .is_some_and(|node| web.media(node).is_free.get());
    Ok(web.text(match (is_free || is_heard, is_context) {
        (true, _) => "allowed",
        (false, true) => "disallowed",
        (false, false) => "allowed-muted",
    }))
}

/// Accepts what a page says about a camera or microphone, for which there is no
/// sign.
fn note_active(_: &Web, _: Obj, _: &[Value]) -> Result {
    Ok(Value::UNDEFINED)
}

/// Describes a text of a `MediaMetadata`.
macro_rules! text {
    ($name:literal, $at:literal) => {
        both(
            $name,
            |_, this, _| Ok(metadata(&this).texts[$at].get()),
            |_, this, args| {
                metadata(&this).texts[$at].set(args[0]);
                Ok(Value::UNDEFINED)
            },
        )
    };
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator",
        &[
            call("mediaSession", |web, this, _| {
                web.kept(this, "mediaSession", || {
                    let made = Session {
                        metadata: Cell::new(Value::NULL),
                        state: Cell::new(web.text("none")),
                        handlers: RefCell::default(),
                    };
                    Ok(web.new_platform(Interface::named("MediaSession"), made))
                })
            }),
            call("getAutoplayPolicy", autoplay_policy),
        ],
    ),
    (
        "MediaSession",
        &[
            both(
                "metadata",
                |_, this, _| Ok(session(&this).metadata.get()),
                |_, this, args| {
                    session(&this).metadata.set(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "playbackState",
                |_, this, _| Ok(session(&this).state.get()),
                |_, this, args| {
                    session(&this).state.set(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("setActionHandler", set_handler),
            call("setPositionState", set_position),
            call("setMicrophoneActive", note_active),
            call("setCameraActive", note_active),
        ],
    ),
    (
        "MediaMetadata",
        &[
            call(NEW, new_metadata),
            text!("title", 0),
            text!("artist", 1),
            text!("album", 2),
            both(
                "artwork",
                |_, this, _| Ok(metadata(&this).artwork.get()),
                |web, this, args| {
                    let artwork = read_artwork(web, args[0])?;
                    metadata(&this).artwork.set(artwork);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("chapterInfo", |_, this, _| Ok(metadata(&this).chapters)),
        ],
    ),
    (
        "ChapterInformation",
        &[
            call("title", |_, this, _| Ok(chapter(&this).title)),
            call("startTime", |_, this, _| Ok(chapter(&this).start)),
            call("artwork", |_, this, _| Ok(chapter(&this).artwork)),
        ],
    ),
];
