//! `ImageDecoder`: the frames of picture files.

use super::color::ColorSpace;
use super::frame::{Shot, Turn};
use super::store::Store;
use super::{Memory, fail_type, gifts, take_gifts};
use crate::bind::{Class, NEW, both, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::streams::readable::{self, Outcome, Request};
use crate::streams::{self, mark_handled};
use crate::web::Web;
use gc::{Marker, Trace};
use image::Picture;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

/// Says that a file cannot be read at all.
const NO_TRACK: &str = "Failed to retrieve track metadata.";
/// Says that a decoder was ended.
const ENDED: &str = "Aborted by failure.";

/// How far a decoder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// It does not know its frames yet.
    New,
    /// It knows them.
    Ready,
    /// It failed, with the name of an error.
    Failed(&'static str),
    /// It is closed.
    Closed,
}

/// The data of an `ImageDecoder`.
struct Decoder {
    /// The window or worker.
    global: Obj,
    /// The type the program gave.
    kind: String,
    /// The file, as far as it is there.
    bytes: RefCell<Vec<u8>>,
    /// Whether all of the file is there.
    is_complete: Cell<bool>,
    /// The stream the rest comes from.
    stream: Cell<Option<Obj>>,
    /// The frames that are known.
    picture: RefCell<Option<Rc<Picture>>>,
    /// How far it is.
    stage: Cell<Stage>,
    /// Whether a frame is picked.
    is_selected: Cell<bool>,
    /// The samples of a file with a single picture of brightness and colour,
    /// once they were looked for.
    samples: OnceCell<Option<(Arc<Store>, ColorSpace)>>,
    /// Whether it is going to look at what is there.
    is_looking: Cell<bool>,
    /// How many bytes there were when it looked last.
    seen: Cell<usize>,
    /// The promise for the whole file.
    completed: Obj,
    /// The promise for the tracks.
    ready: Obj,
    /// The object with the tracks.
    tracks: Cell<Option<Obj>>,
    /// The frames that are asked for with their promises.
    wishes: RefCell<VecDeque<(u32, Obj)>>,
}

unsafe impl Trace for Decoder {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.stream.trace(marker);
        self.completed.trace(marker);
        self.ready.trace(marker);
        self.tracks.trace(marker);
        for (_, promise) in &*self.wishes.borrow() {
            promise.trace(marker);
        }
    }
}

/// The data of an `ImageTrackList`: its decoder.
struct Tracks(Obj);

unsafe impl Trace for Tracks {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of an `ImageTrack`: its decoder.
struct Track(Obj);

unsafe impl Trace for Track {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The properties of an `ImageTrackList`.
static LIST: Rules = Rules {
    item: Some(|web, object, index| {
        let of = data::<Tracks>(&object)?.0;
        (index < track_count(&of)).then(|| track_of(web, of))
    }),
    count: Some(|_, object| data::<Tracks>(&object).map_or(0, |own| track_count(&own.0))),
    ..Rules::NONE
};

/// Returns the data of an `ImageDecoder`.
fn decoder(object: &Obj) -> &Decoder {
    data::<Decoder>(object).expect("the interface was checked")
}

/// Returns the decoder of an `ImageTrackList`.
fn of_tracks(object: &Obj) -> Obj {
    data::<Tracks>(object).expect("the interface was checked").0
}

/// Returns the decoder of an `ImageTrack`.
fn of_track(object: &Obj) -> Obj {
    data::<Track>(object).expect("the interface was checked").0
}

/// Returns how many tracks a decoder has now.
fn track_count(of: &Obj) -> u32 {
    u32::from(decoder(of).stage.get() == Stage::Ready)
}

/// Returns the track of a decoder.
fn track_of(web: &Web, of: Obj) -> Value {
    let make = || Ok(web.new_platform(Interface::named("ImageTrack"), Track(of)));
    web.kept(of, "track", make).unwrap_or(Value::UNDEFINED)
}

/// Finds the format of a type, if it is decoded.
fn kind_of(name: &str) -> Option<image::Kind> {
    Some(match name.to_ascii_lowercase().as_str() {
        "image/png" => image::Kind::Png,
        "image/jpeg" | "image/jpg" => image::Kind::Jpeg,
        "image/gif" => image::Kind::Gif,
        "image/webp" => image::Kind::Webp,
        "image/avif" => image::Kind::Avif,
        "image/bmp" => image::Kind::Bmp,
        _ => return None,
    })
}

impl Decoder {
    /// Reports whether it is one of a file that may move.
    fn is_animated(&self) -> bool {
        let count = self
            .picture
            .borrow()
            .as_ref()
            .map_or(1, |own| own.frames.len());
        count > 1 || kind_of(&self.kind) == Some(image::Kind::Gif)
    }

    /// Returns how many frames are known.
    fn count(&self) -> u32 {
        let picture = self.picture.borrow();
        picture.as_ref().map_or(1, |own| own.frames.len() as u32)
    }

    /// Returns how often the frames are repeated.
    fn repeats(&self) -> f64 {
        let loops = self.picture.borrow().as_ref().map_or(1, |own| own.loops);
        match loops {
            _ if !self.is_animated() => 0.0,
            0 => f64::INFINITY,
            loops if kind_of(&self.kind) == Some(image::Kind::Gif) && loops == 1 => 0.0,
            loops => f64::from(loops - 1),
        }
    }

    /// Reads what is there of the file. Files whose frames cannot be read may
    /// still say how large they are.
    fn look(&self) {
        let bytes = self.bytes.borrow();
        if self.seen.replace(bytes.len()) == bytes.len() && self.picture.borrow().is_some() {
            return;
        }
        let is_right = image::Kind::of(&bytes) == kind_of(&self.kind);
        if !is_right {
            if self.is_complete.get() || bytes.len() > 64 {
                self.stage.set(Stage::Failed("InvalidStateError"));
            }
            return;
        }
        if let Ok(picture) = image::read(&bytes) {
            *self.picture.borrow_mut() = Some(Rc::new(picture));
        }
        let is_known = self.picture.borrow().is_some() || image::measure(&bytes).is_ok();
        if is_known {
            self.stage.set(Stage::Ready);
        } else if self.is_complete.get() {
            self.stage.set(Stage::Failed("InvalidStateError"));
        }
    }

    /// Returns the samples of a file that is all there, and what they mean, if it
    /// has a single picture of brightness and colour that nothing shines
    /// through.
    fn samples(&self, picture: &Picture) -> Option<(Arc<Store>, ColorSpace)> {
        if !self.is_complete.get() || picture.frames.len() != 1 {
            return None;
        }
        let read = || {
            let frame = image::samples(&self.bytes.borrow())?;
            Some((super::store::shared(&frame), ColorSpace::of(frame.meaning)))
        };
        self.samples.get_or_init(read).clone()
    }

    /// Returns a frame, unless it is not there or broken.
    fn frame(&self, index: u32) -> Option<Shot> {
        let picture = self.picture.borrow();
        let picture = picture.as_ref()?;
        let frame = picture.frames.get(index as usize)?;
        let micros = |own: &image::Frame| u64::from(own.duration) * 1000;
        let before = &picture.frames[..index as usize];
        let time = before.iter().map(micros).sum::<u64>() as i64;
        let duration = self.is_animated().then(|| micros(frame));
        let shot = match self.samples(picture) {
            Some((store, color)) => Shot::new(store, color, time, duration),
            None => {
                let store = Arc::new(Store::of_bitmap(&frame.bitmap));
                Shot::new(store, ColorSpace::SCREEN, time, duration)
            }
        };
        Some(shot.turned(Turn::of_exif(picture.orientation)))
    }
}

/// Rejects a promise with an error that nobody must look at.
fn refuse(web: &Web, promise: Obj, name: &str, message: &str) {
    let error = crate::error::new_exception(web, name, message);
    web.reject_promise(promise, error.into());
}

/// Returns why a decoder failed.
fn reason(own: &Decoder, name: &str) -> String {
    match name {
        "NotSupportedError" => {
            format!("The provided image type ({}) is not supported", own.kind)
        }
        _ => NO_TRACK.to_owned(),
    }
}

/// Makes an `ImageDecoder` for a program.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let init = args[0];
    let gifts = gifts(web, init)?;
    let kind = web.string_field(init, "type").unwrap_or_default();
    let is_known = kind_of(&kind).is_some();
    let given = web.field(init, "data");
    let object = given.as_object().expect("it was converted");
    let stream = readable::is_stream(object).then_some(object);
    let bytes = match stream {
        Some(stream) => {
            if readable::stream(&stream).reader.get().is_some() {
                let message = "ImageDecoder can only accept readable streams that are not yet \
                               locked to a reader";
                return Err(fail_type(web, message));
            }
            Vec::new()
        }
        None => {
            let memory = Memory::of(web, given, "data")?;
            if memory.count == 0 {
                return Err(fail_type(web, "No image data provided"));
            }
            memory.to_vec()
        }
    };
    let made = Decoder {
        global: web.realm().global,
        kind,
        bytes: RefCell::new(bytes),
        is_complete: Cell::new(stream.is_none() && is_known),
        stream: Cell::new(stream),
        picture: RefCell::new(None),
        stage: Cell::new(match is_known {
            true => Stage::New,
            false => Stage::Failed("NotSupportedError"),
        }),
        is_selected: Cell::new(true),
        samples: OnceCell::new(),
        is_looking: Cell::new(false),
        seen: Cell::new(usize::MAX),
        completed: web.new_promise(),
        ready: web.new_promise(),
        tracks: Cell::new(None),
        wishes: RefCell::default(),
    };
    take_gifts(&gifts);
    mark_handled(made.completed);
    mark_handled(made.ready);
    let this = web.new_platform_with(proto, Interface::named("ImageDecoder"), made);
    let own = decoder(&this);
    let tracks = web.new_exotic(Interface::named("ImageTrackList"), &LIST, Tracks(this));
    own.tracks.set(Some(tracks));
    if let Some(stream) = stream.filter(|_| is_known) {
        readable::acquire(web, None, stream, false)?;
        read_more(web, this);
    }
    look_later(web, this);
    Ok(this.into())
}

/// Reads the next piece of the stream of a decoder.
fn read_more(web: &Web, this: Obj) {
    if let Some(stream) = decoder(&this).stream.get() {
        let request = Request::Native(on_piece, streams::held([this.into()]));
        readable::read(web, stream, request);
    }
}

/// Takes a piece of the stream of a decoder.
fn on_piece(web: &Web, outcome: Outcome, held: &streams::Held) {
    let this = streams::object(held[0]);
    let own = decoder(&this);
    if matches!(own.stage.get(), Stage::Failed(_) | Stage::Closed) {
        return;
    }
    match outcome {
        Outcome::Chunk(chunk) => {
            let Some(bytes) = web.copy_bytes(chunk) else {
                own.stage.set(Stage::Failed("InvalidStateError"));
                return look_later(web, this);
            };
            own.bytes.borrow_mut().extend_from_slice(&bytes);
            let next = |vm: &js::vm::Vm, _: std::result::Result<Value, Value>, held: &_| {
                read_more(Web::of(vm), streams::object(first(held)));
            };
            web.when_settled(web.resolved(Value::UNDEFINED), *held, next);
        }
        Outcome::Close(_) => {
            own.is_complete.set(true);
            own.stream.set(None);
        }
        Outcome::Error(_) => own.stage.set(Stage::Failed("InvalidStateError")),
    }
    look_later(web, this);
}

/// Returns the first of some kept values.
fn first(held: &streams::Held) -> Value {
    held[0]
}

/// Looks in a task at what is there, and answers all that can be answered.
fn look_later(web: &Web, this: Obj) {
    if decoder(&this).is_looking.replace(true) {
        return;
    }
    web.queue_in(decoder(&this).global, this, |web, this| {
        let own = decoder(&this);
        own.is_looking.set(false);
        if matches!(own.stage.get(), Stage::New | Stage::Ready) {
            own.look();
        }
        answer(web, own);
    });
}

/// Answers all that can be answered.
fn answer(web: &Web, own: &Decoder) {
    match own.stage.get() {
        Stage::New => return,
        Stage::Ready => web.resolve_promise(own.ready, Value::UNDEFINED),
        Stage::Closed => return,
        Stage::Failed(name) => {
            let message = reason(own, name);
            refuse(web, own.ready, name, &message);
            refuse(web, own.completed, name, &message);
            for (_, promise) in own.wishes.take() {
                refuse(web, promise, name, &message);
            }
            return;
        }
    }
    if own.is_complete.get() {
        web.resolve_promise(own.completed, Value::UNDEFINED);
    }
    loop {
        let Some((index, promise)) = own.wishes.borrow().front().copied() else {
            return;
        };
        let is_there = own.picture.borrow().is_some() && index < own.count();
        if !is_there && !own.is_complete.get() {
            return;
        }
        own.wishes.borrow_mut().pop_front();
        match own.frame(index) {
            Some(shot) => {
                let fields = [
                    ("image", shot.to_object(web).into()),
                    ("complete", Value::TRUE),
                ];
                web.resolve_promise(promise, web.object_with(&fields).into());
            }
            None if own.picture.borrow().is_none() => {
                let message = format!("Failed to decode frame at index {index}");
                refuse(web, promise, "EncodingError", &message);
                own.stage.set(Stage::Failed("InvalidStateError"));
                for (index, promise) in own.wishes.take() {
                    let message = format!("Failed to decode frame at index {index}");
                    refuse(web, promise, "EncodingError", &message);
                }
                return;
            }
            None => {
                let message = format!(
                    "The frame index provided ({index}) is outside the range [0, {}).",
                    own.count()
                );
                let _ = web.fail(ErrorKind::Range, &message);
                web.reject_promise(promise, web.take_exception());
            }
        }
    }
}

/// Asks for a frame.
fn decode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = decoder(&this);
    if own.stage.get() == Stage::Closed {
        let message = "The decoder has been closed.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if !own.is_selected.get() {
        return Err(web.fail_dom("InvalidStateError", "No selected track."));
    }
    let index = web.field(args[0], "frameIndex").as_number().unwrap_or(0.0) as u32;
    let promise = web.new_promise();
    own.wishes.borrow_mut().push_back((index, promise));
    look_later(web, this);
    Ok(promise.into())
}

/// Rejects the promises for frames.
fn abort(web: &Web, own: &Decoder, message: &str) {
    for (_, promise) in own.wishes.take() {
        refuse(web, promise, "AbortError", message);
    }
}

/// Ends a decoder.
fn close(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = decoder(&this);
    if own.stage.replace(Stage::Closed) == Stage::Closed {
        return Ok(Value::UNDEFINED);
    }
    abort(web, own, ENDED);
    if own.is_complete.get() {
        web.resolve_promise(own.completed, Value::UNDEFINED);
    } else {
        refuse(web, own.completed, "AbortError", ENDED);
    }
    refuse(web, own.ready, "AbortError", ENDED);
    own.bytes.take();
    own.picture.take();
    own.is_selected.set(false);
    if let Some(stream) = own.stream.take() {
        let error = crate::error::new_exception(web, "AbortError", ENDED);
        mark_handled(readable::cancel(web, stream, error.into()));
    }
    Ok(Value::UNDEFINED)
}

/// Picks the track of a decoder or none.
fn select(web: &Web, this: Obj, args: &[Value]) -> Result {
    let of = of_track(&this);
    let own = decoder(&of);
    let is_selected = args[0] == Value::TRUE;
    if own.stage.get() != Stage::Closed && own.is_selected.replace(is_selected) != is_selected {
        abort(web, own, "Aborted by track change.");
    }
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "ImageDecoder",
        &[
            call(NEW, construct),
            call("isTypeSupported", |web, _, args| {
                Ok(kind_of(&web.string(args[0])).is_some().into())
            }),
            call("type", |web, this, _| {
                let own = decoder(&this);
                let is_closed = own.stage.get() == Stage::Closed;
                Ok(web.text(if is_closed { "" } else { &own.kind }))
            }),
            call("complete", |_, this, _| {
                Ok(decoder(&this).is_complete.get().into())
            }),
            call("completed", |_, this, _| {
                Ok(decoder(&this).completed.into())
            }),
            call("tracks", |_, this, _| {
                Ok(decoder(&this).tracks.get().map_or(Value::NULL, Value::from))
            }),
            call("decode", decode),
            call("reset", |web, this, _| {
                abort(web, decoder(&this), "Aborted by reset.");
                Ok(Value::UNDEFINED)
            }),
            call("close", close),
        ],
    ),
    (
        "ImageTrackList",
        &[
            call("ready", |_, this, _| {
                Ok(decoder(&of_tracks(&this)).ready.into())
            }),
            call("length", |_, this, _| {
                Ok(track_count(&of_tracks(&this)).into())
            }),
            call("selectedIndex", |_, this, _| {
                let of = of_tracks(&this);
                let is_there = track_count(&of) > 0 && decoder(&of).is_selected.get();
                Ok(Value::number(if is_there { 0.0 } else { -1.0 }))
            }),
            call("selectedTrack", |web, this, _| {
                let of = of_tracks(&this);
                let is_there = track_count(&of) > 0 && decoder(&of).is_selected.get();
                Ok(if is_there {
                    track_of(web, of)
                } else {
                    Value::NULL
                })
            }),
        ],
    ),
    (
        "ImageTrack",
        &[
            call("animated", |_, this, _| {
                Ok(decoder(&of_track(&this)).is_animated().into())
            }),
            call("frameCount", |_, this, _| {
                Ok(decoder(&of_track(&this)).count().into())
            }),
            call("repetitionCount", |_, this, _| {
                Ok(Value::number(decoder(&of_track(&this)).repeats()))
            }),
            both(
                "selected",
                |_, this, _| Ok(decoder(&of_track(&this)).is_selected.get().into()),
                select,
            ),
        ],
    ),
];
