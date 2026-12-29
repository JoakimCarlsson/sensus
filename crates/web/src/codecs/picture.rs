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
use image::{Broken, Reel};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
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
    /// The frames that are known, if it has a track with some.
    reel: RefCell<Option<Reel>>,
    /// Whether it has a track with a single picture.
    has_still: Cell<bool>,
    /// Whether the program would rather have frames than a single picture.
    prefers: Option<bool>,
    /// How far it is.
    stage: Cell<Stage>,
    /// The number of the track that is picked, once they are known.
    selected: Cell<Option<u32>>,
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

/// The data of an `ImageTrack`: its decoder and its number.
struct Track(Obj, u32);

unsafe impl Trace for Track {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The properties of an `ImageTrackList`.
static LIST: Rules = Rules {
    item: Some(|web, object, index| {
        let of = data::<Tracks>(&object)?.0;
        (index < track_count(&of)).then(|| track_of(web, of, index))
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

/// Returns the decoder of an `ImageTrack` and its number.
fn of_track(object: &Obj) -> (Obj, u32) {
    let own = data::<Track>(object).expect("the interface was checked");
    (own.0, own.1)
}

/// Returns how many tracks a decoder has now.
fn track_count(of: &Obj) -> u32 {
    let own = decoder(of);
    match own.stage.get() {
        Stage::Ready => own.tracks_known(),
        _ => 0,
    }
}

/// Returns a track of a decoder.
fn track_of(web: &Web, of: Obj, index: u32) -> Value {
    let make = || Ok(web.new_platform(Interface::named("ImageTrack"), Track(of, index)));
    let name = if index == 0 { "track" } else { "track 1" };
    web.kept(of, name, make).unwrap_or(Value::UNDEFINED)
}

/// Returns the number of the track of a decoder that is picked.
fn picked(of: &Obj) -> Option<u32> {
    let selected = decoder(of).selected.get();
    selected.filter(|own| *own < track_count(of))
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
    /// Returns how many tracks were found.
    fn tracks_known(&self) -> u32 {
        1 + u32::from(self.has_still.get() && self.reel.borrow().is_some())
    }

    /// Reports whether a track is one with frames.
    fn is_animated(&self, track: u32) -> bool {
        self.reel.borrow().is_some() && track + 1 == self.tracks_known()
    }

    /// Returns how many frames of a track are known.
    fn count(&self, track: u32) -> u32 {
        let reel = self.reel.borrow();
        let reel = reel.as_ref().filter(|_| self.is_animated(track));
        reel.map_or(1, |own| own.count() as u32)
    }

    /// Returns how often the frames of a track are repeated.
    fn repeats(&self, track: u32) -> f64 {
        if !self.is_animated(track) {
            return 0.0;
        }
        let is_gif = kind_of(&self.kind) == Some(image::Kind::Gif);
        match self.reel.borrow().as_ref().map_or(1, Reel::loops) {
            0 => f64::INFINITY,
            1 if is_gif && self.count(track) < 2 => f64::INFINITY,
            loops => f64::from(loops - 1),
        }
    }

    /// Reads what is there of the file. Files whose frames cannot be read may
    /// still say how large they are.
    fn look(&self) {
        let bytes = self.bytes.borrow();
        if self.seen.replace(bytes.len()) == bytes.len() {
            if self.is_complete.get() && self.stage.get() == Stage::New {
                self.stage.set(Stage::Failed("InvalidStateError"));
            }
            return;
        }
        let is_right = image::Kind::of(&bytes) == kind_of(&self.kind);
        if !is_right {
            if self.is_complete.get() || bytes.len() > 64 {
                self.stage.set(Stage::Failed("InvalidStateError"));
            }
            return;
        }
        let reel = Reel::read(&bytes);
        let prefers = self.prefers.unwrap_or(reel.is_some());
        let reel = reel.or_else(|| Reel::read_beside(&bytes));
        self.has_still
            .set(reel.is_none() || image::has_item(&bytes));
        let is_known = reel.is_some() || image::measure(&bytes).is_ok();
        *self.reel.borrow_mut() = reel;
        if is_known {
            if self.stage.replace(Stage::Ready) == Stage::New {
                self.selected
                    .set(Some(u32::from(prefers && self.tracks_known() > 1)));
            }
        } else if self.is_complete.get() {
            self.stage.set(Stage::Failed("InvalidStateError"));
        }
    }

    /// Returns the samples of a file that is all there, and what they mean, if it
    /// has a single picture of brightness and colour that nothing shines
    /// through.
    fn samples(&self) -> Option<(Arc<Store>, ColorSpace)> {
        if self.reel.borrow().is_some() {
            return None;
        }
        let read = || {
            let frame = image::samples(&self.bytes.borrow())?;
            Some((super::store::shared(&frame), ColorSpace::of(frame.meaning)))
        };
        self.samples.get_or_init(read).clone()
    }

    /// Returns how many frames of a track can be read now.
    fn readable(&self, track: u32) -> u32 {
        let reel = self.reel.borrow();
        match reel.as_ref().filter(|_| self.is_animated(track)) {
            Some(reel) => reel.whole() as u32,
            None => (self.is_complete.get() && image::is_whole(&self.bytes.borrow())).into(),
        }
    }

    /// Reads a frame of a track.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    fn frame(&self, track: u32, index: u32) -> std::result::Result<Shot, Broken> {
        let bytes = self.bytes.borrow();
        let (count, is_moving) = (self.tracks_known(), self.is_animated(track));
        let samples = self.samples();
        let mut reel = self.reel.borrow_mut();
        let (picture, time, duration) = match reel.as_mut().filter(|_| is_moving) {
            Some(reel) => {
                let mut durations = reel.durations().map(|own| i64::from(own) * 1000);
                let time = durations.by_ref().take(index as usize).sum::<i64>();
                let duration = durations.next().unwrap_or(0) as u64;
                drop(durations);
                let picture = reel.frame(&bytes, index as usize)?;
                (picture, time, Some(duration))
            }
            None if count > 1 => (image::read_item(&bytes)?, 0, None),
            None => (image::read(&bytes)?, 0, None),
        };
        let (store, color) = match samples {
            Some(own) => own,
            None => {
                let store = Arc::new(Store::of_bitmap(&picture.bitmap));
                (store, ColorSpace::SCREEN)
            }
        };
        let shot = Shot::new(store, color, time, duration);
        Ok(shot.turned(Turn::of_exif(picture.orientation)))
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
        reel: RefCell::new(None),
        has_still: Cell::new(true),
        prefers: web.field(init, "preferAnimation").as_bool(),
        stage: Cell::new(match is_known {
            true => Stage::New,
            false => Stage::Failed("NotSupportedError"),
        }),
        selected: Cell::new(None),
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
        let track = own.selected.get().unwrap_or(0);
        let there = own.readable(track);
        if index >= there && !own.is_complete.get() {
            return;
        }
        own.wishes.borrow_mut().pop_front();
        if index >= there && there > 0 {
            let message = format!(
                "The frame index provided ({index}) is outside the range [0, {}).",
                own.count(track)
            );
            let _ = web.fail(ErrorKind::Range, &message);
            web.reject_promise(promise, web.take_exception());
            continue;
        }
        if there > 0
            && let Ok(shot) = own.frame(track, index)
        {
            let fields = [
                ("image", shot.to_object(web).into()),
                ("complete", Value::TRUE),
            ];
            web.resolve_promise(promise, web.object_with(&fields).into());
            continue;
        }
        let message = |index: u32| format!("Failed to decode frame at index {index}");
        refuse(web, promise, "EncodingError", &message(index));
        own.stage.set(Stage::Failed("InvalidStateError"));
        for (index, promise) in own.wishes.take() {
            refuse(web, promise, "EncodingError", &message(index));
        }
        return;
    }
}

/// Asks for a frame.
fn decode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = decoder(&this);
    if own.stage.get() == Stage::Closed {
        let message = "The decoder has been closed.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if own.stage.get() == Stage::Ready && own.selected.get().is_none() {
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
    own.reel.take();
    own.selected.set(None);
    if let Some(stream) = own.stream.take() {
        let error = crate::error::new_exception(web, "AbortError", ENDED);
        mark_handled(readable::cancel(web, stream, error.into()));
    }
    Ok(Value::UNDEFINED)
}

/// Picks the track of a decoder or none.
fn select(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (of, index) = of_track(&this);
    let own = decoder(&of);
    let before = own.selected.get();
    let after = match args[0] == Value::TRUE {
        true => Some(index),
        false => before.filter(|own| *own != index),
    };
    if own.stage.get() != Stage::Closed && before != after {
        own.selected.set(after);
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
                let index = picked(&of_tracks(&this)).map_or(-1.0, f64::from);
                Ok(Value::number(index))
            }),
            call("selectedTrack", |web, this, _| {
                let of = of_tracks(&this);
                Ok(picked(&of).map_or(Value::NULL, |index| track_of(web, of, index)))
            }),
        ],
    ),
    (
        "ImageTrack",
        &[
            call("animated", |_, this, _| {
                let (of, index) = of_track(&this);
                Ok(decoder(&of).is_animated(index).into())
            }),
            call("frameCount", |_, this, _| {
                let (of, index) = of_track(&this);
                Ok(decoder(&of).count(index).into())
            }),
            call("repetitionCount", |_, this, _| {
                let (of, index) = of_track(&this);
                Ok(Value::number(decoder(&of).repeats(index)))
            }),
            both(
                "selected",
                |_, this, _| {
                    let (of, index) = of_track(&this);
                    Ok((decoder(&of).selected.get() == Some(index)).into())
                },
                select,
            ),
        ],
    ),
];
