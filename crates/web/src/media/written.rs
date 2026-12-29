//! Tracks whose pictures or sound a program writes, and streams of the pictures
//! or sound of any track for programs.

use super::stream::{Feed, Queues, Source, black, end_tracks, new_track_with, track};
use crate::bind::{Class, NEW, call};
use crate::codecs::frame::{FrameData, Shot};
use crate::codecs::sound::{Piece, SoundData};
use crate::event;
use crate::idl::Interface;
use crate::object::data;
use crate::streams::{self, readable, writable};
use crate::web::Web;
use audio::graph::remote::{Queue, hand};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use paint::Surface;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

/// How many pieces of sound there are in a second for programs that read some.
const PIECES: u32 = 100;
/// How many pictures and how many pieces of sound wait for a program that does
/// not say how many should.
const USUAL_WAITING: [usize; 2] = [1, 10];

/// What a program wrote to a track, which all copies of the track share.
pub struct Written {
    /// Whether it has pictures rather than sound.
    pub is_video: bool,
    /// The queues its sound goes to.
    pub queues: Queues,
    /// The last picture.
    picture: RefCell<Option<Arc<Surface>>>,
    /// The time of the last picture in microseconds.
    time: Cell<i64>,
    /// How many pictures there were.
    count: Cell<u32>,
    /// The track and its copies.
    tracks: RefCell<Vec<Obj>>,
}

unsafe impl Trace for Written {
    fn trace(&self, marker: &mut Marker) {
        self.tracks.borrow().trace(marker);
    }
}

impl Written {
    /// Makes one to which nothing was written yet.
    fn new(is_video: bool) -> Written {
        Written {
            is_video,
            queues: Queues::default(),
            picture: RefCell::default(),
            time: Cell::new(0),
            count: Cell::new(0),
            tracks: RefCell::default(),
        }
    }

    /// Notes a track that shows it.
    pub fn add(&self, own: Obj) {
        let mut tracks = self.tracks.borrow_mut();
        tracks.retain(|own| !track(own).is_over.get());
        tracks.push(own);
    }

    /// Returns the last picture and how many there were, if there is one.
    pub fn last(&self) -> Option<(Arc<Surface>, u32)> {
        let picture = self.picture.borrow().clone()?;
        Some((picture, self.count.get()))
    }

    /// Returns the time of the last picture in seconds.
    pub fn time(&self) -> f64 {
        self.time.get() as f64 / 1e6
    }

    /// Returns the size of its pictures.
    pub fn size(&self) -> (u32, u32) {
        let picture = self.picture.borrow();
        picture
            .as_ref()
            .map_or((0, 0), |own| (own.width, own.height))
    }

    /// Returns what its tracks can be like, of which nothing is known.
    pub fn capabilities(&self, web: &Web) -> Value {
        let device = ("deviceId", web.text(""));
        let none = || -> Value { web.new_array(&[]).into() };
        let made = if self.is_video {
            let modes = super::constraints::MODES.map(|mode| web.text(mode));
            web.object_with(&[
                device,
                ("facingMode", none()),
                ("resizeMode", web.new_array(&modes).into()),
            ])
        } else {
            web.object_with(&[
                ("autoGainControl", none()),
                device,
                ("echoCancellation", none()),
                ("noiseSuppression", none()),
                ("voiceIsolation", none()),
            ])
        };
        made.into()
    }
}

/// Returns what was written to a `MediaStreamTrackGenerator`.
fn written(object: &Obj) -> &Written {
    match &track(object).feed.source {
        Source::Written(own) => own,
        _ => unreachable!("the interface was checked"),
    }
}

/// Makes a `MediaStreamTrackGenerator` for a kind or a dictionary with one.
fn new_generator(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let kind = match args[0].as_string() {
        Some(kind) => kind.to_string(),
        None => web.string_field(args[0], "kind").unwrap_or_default(),
    };
    if !["audio", "video"].contains(&kind.as_str()) {
        return Err(web.fail(ErrorKind::Type, "Invalid track generator kind"));
    }
    let source = Source::Written(Written::new(kind == "video"));
    let interface = Interface::named("MediaStreamTrackGenerator");
    let feed = Feed::new(source, (0, 0));
    Ok(new_track_with(web, proto, interface, feed, false).into())
}

/// Returns the stream a program writes to.
fn writable_of(web: &Web, this: Obj, _: &[Value]) -> Result {
    web.kept(this, "writable", || {
        let sink = writable::Sink::Native {
            write: |web, held, chunk| web.settled(write(web, streams::object(held[0]), chunk)),
            close: |web, held| end(web, streams::object(held[0])),
            abort: |web, held, _| end(web, streams::object(held[0])),
            held: streams::held([this.into()]),
        };
        Ok(writable::new_native(web, sink, 1.0)?.0)
    })
}

/// Shows a picture or plays a sound a program writes, which is closed.
fn write(web: &Web, this: Obj, chunk: Value) -> Result {
    let own = written(&this);
    let object = chunk.as_object();
    if track(&this).is_over.get() {
        return Err(web.fail_dom("InvalidStateError", "Stream closed"));
    }
    if own.is_video {
        let frame = object.as_ref().and_then(data::<FrameData>);
        let Some(frame) = frame else {
            return Err(web.fail(ErrorKind::Type, "Null video frame."));
        };
        let surface = frame.drawable().map(|own| own.surface);
        let Some((surface, shot)) = surface.zip(frame.take()) else {
            return Err(web.fail(ErrorKind::Type, "Empty video frame."));
        };
        *own.picture.borrow_mut() = Some(Arc::clone(&surface));
        own.time.set(shot.time());
        own.count.set(own.count.get().wrapping_add(1));
        web.tell_processors(&this, |is_enabled| {
            Item::Picture(match is_enabled {
                true => shot.clone(),
                false => Shot::of_surface(&black((surface.width, surface.height)), shot.time()),
            })
        });
        return Ok(Value::UNDEFINED);
    }
    let Some(sound) = object.as_ref().and_then(data::<SoundData>) else {
        return Err(web.fail(ErrorKind::Type, "Null audio data."));
    };
    let Some(piece) = sound.take() else {
        return Err(web.fail(ErrorKind::Type, "Empty audio data."));
    };
    hand(&own.queues, &piece.to_sound(), 0.0);
    web.tell_processors(&this, |is_enabled| {
        Item::Sound(match is_enabled {
            true => piece.clone(),
            false => silent(&piece),
        })
    });
    Ok(Value::UNDEFINED)
}

/// Returns a sound that is as long as another one and cannot be heard.
fn silent(piece: &Piece) -> Piece {
    let none = vec![0.0; piece.count as usize];
    let channels = vec![&none[..]; piece.channels as usize];
    Piece::of_channels(&channels, piece.rate, piece.time)
}

/// Ends the tracks of what a program wrote, as there will be no more. Programs
/// are told.
fn end(web: &Web, this: Obj) -> Obj {
    let mut gone = written(&this).tracks.borrow().clone();
    gone.retain(|own| !track(own).is_over.get());
    end_tracks(web, &gone);
    for own in gone {
        event::fire(web, own, "ended", 0);
    }
    web.resolved(Value::UNDEFINED)
}

/// Something a program can read from a track.
enum Item {
    /// A picture.
    Picture(Shot),
    /// A piece of sound.
    Sound(Piece),
}

impl Item {
    /// Makes the object for programs.
    fn to_object(&self, web: &Web) -> Obj {
        match self {
            Item::Picture(shot) => shot.to_object(web),
            Item::Sound(piece) => piece.to_object(web),
        }
    }
}

/// Sound on its way to a program, which gets it in pieces of the same length.
struct Cutter {
    /// Where it comes from.
    queue: Queue,
    /// Samples in a second.
    rate: u32,
    /// What is not enough for a piece yet.
    channels: Vec<Vec<f32>>,
    /// When the next piece is heard, in microseconds.
    time: f64,
}

impl Cutter {
    /// Returns the pieces that are whole by now. `now` is the time in
    /// microseconds.
    fn pieces(&mut self, now: f64) -> Vec<Piece> {
        let mut made = Vec::new();
        for sound in self.queue.drain() {
            if (self.rate, self.channels.len()) != (sound.rate, sound.channels.len()) {
                self.rate = sound.rate;
                self.channels = vec![Vec::new(); sound.channels.len()];
                self.time = self.time.max(now);
            }
            for (own, more) in self.channels.iter_mut().zip(&sound.channels) {
                own.extend_from_slice(more);
            }
            let size = (self.rate / PIECES).max(1) as usize;
            while self.channels.first().is_some_and(|own| own.len() >= size) {
                let part: Vec<&[f32]> = self.channels.iter().map(|own| &own[..size]).collect();
                made.push(Piece::of_channels(&part, self.rate, self.time as i64));
                self.time += size as f64 * 1e6 / f64::from(self.rate);
                for own in &mut self.channels {
                    own.drain(..size);
                }
            }
        }
        made
    }
}

/// The data of a `MediaStreamTrackProcessor`.
struct Processor {
    /// The window it belongs to.
    global: Obj,
    /// The track.
    track: Obj,
    /// How many items may wait.
    most: usize,
    /// The items that wait, the oldest first.
    waiting: RefCell<VecDeque<Item>>,
    /// Whether a program waits for one.
    is_wanted: Cell<bool>,
    /// Whether no more will come.
    is_over: Cell<bool>,
    /// The stream and its controller.
    readable: Cell<Option<(Obj, Obj)>>,
    /// How many items came.
    total: Cell<u32>,
    /// How many of them nobody read as newer ones came.
    discarded: Cell<u32>,
    /// The number of the last picture of the track that was seen.
    seen: Cell<u32>,
    /// The sound of the track unless a program writes it.
    cutter: Option<RefCell<Cutter>>,
}

unsafe impl Trace for Processor {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.track.trace(marker);
        if let Some((stream, controller)) = self.readable.get() {
            stream.trace(marker);
            controller.trace(marker);
        }
    }
}

/// Returns the data of a `MediaStreamTrackProcessor`.
fn processor(object: &Obj) -> &Processor {
    data::<Processor>(object).expect("the interface was checked")
}

impl Processor {
    /// Adds an item, for which the oldest one goes if too many wait.
    fn push(&self, web: &Web, item: Item) {
        if self.is_over.get() {
            return;
        }
        self.total.set(self.total.get() + 1);
        self.waiting.borrow_mut().push_back(item);
        self.serve(web);
        if self.waiting.borrow().len() > self.most {
            self.waiting.borrow_mut().pop_front();
            self.discarded.set(self.discarded.get() + 1);
        }
    }

    /// Hands over an item if a program waits for one, or ends the stream if there
    /// will be none.
    fn serve(&self, web: &Web) {
        let Some((_, controller)) = self.readable.get() else {
            return;
        };
        while self.is_wanted.get() {
            let Some(item) = self.waiting.borrow_mut().pop_front() else {
                break;
            };
            self.is_wanted.set(false);
            let object = item.to_object(web);
            if readable::enqueue(web, controller, object.into()).is_err() {
                web.take_exception();
            }
        }
        if self.is_over.get() && self.waiting.borrow().is_empty() {
            readable::close_from_source(web, controller);
        }
    }

    /// Looks whether the track has something new.
    fn look(&self, web: &Web) {
        let now = web.now() * 1000.0;
        if let Some(cutter) = &self.cutter {
            let pieces = cutter.borrow_mut().pieces(now);
            for piece in pieces {
                self.push(web, Item::Sound(piece));
            }
            return;
        }
        let own = track(&self.track);
        own.look(web);
        if self.seen.replace(own.count.get()) != own.count.get()
            && let Some(surface) = own.last()
        {
            self.push(web, Item::Picture(Shot::of_surface(&surface, now as i64)));
        }
    }

    /// Reports whether what comes has to be looked for.
    fn is_searching(&self) -> bool {
        let is_told = matches!(track(&self.track).feed.source, Source::Written(_));
        !is_told && !self.is_over.get()
    }
}

/// Makes a `MediaStreamTrackProcessor` for a track or a dictionary with one.
fn new_processor(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let given = args[0].as_object().expect("it was converted");
    let is_track = |object: &Obj| data::<super::stream::Track>(object).is_some();
    let from = match is_track(&given) {
        true => Some(given),
        false => web.field(args[0], "track").as_object().filter(is_track),
    };
    let Some(from) = from else {
        return Err(web.fail(ErrorKind::Type, "The track is not a MediaStreamTrack."));
    };
    let own = track(&from);
    if own.is_over.get() {
        return Err(web.fail(ErrorKind::Type, "Input track cannot be ended"));
    }
    let is_video = own.feed.is_video();
    let most = web.field(args[0], "maxBufferSize").as_number();
    let is_told = matches!(own.feed.source, Source::Written(_));
    let queue = if is_told { None } else { own.listen() };
    let cutter = queue.map(|queue| {
        RefCell::new(Cutter {
            queue,
            rate: 0,
            channels: Vec::new(),
            time: 0.0,
        })
    });
    let made = Processor {
        global: web.realm().global,
        track: from,
        most: most.map_or(USUAL_WAITING[usize::from(!is_video)], |most| {
            (most as usize).max(1)
        }),
        waiting: RefCell::default(),
        is_wanted: Cell::new(false),
        is_over: Cell::new(false),
        readable: Cell::new(None),
        total: Cell::new(0),
        discarded: Cell::new(0),
        seen: Cell::new(0),
        cutter,
    };
    let interface = Interface::named("MediaStreamTrackProcessor");
    let made = web.new_platform_with(proto, interface, made);
    let source = readable::Source::Native {
        pull: |web, held, _| {
            let this = streams::object(held[0]);
            processor(&this).is_wanted.set(true);
            processor(&this).serve(web);
            web.resolved(Value::UNDEFINED)
        },
        cancel: |web, held, _| {
            let this = streams::object(held[0]);
            processor(&this).is_over.set(true);
            processor(&this).waiting.borrow_mut().clear();
            web.resolved(Value::UNDEFINED)
        },
        held: streams::held([made.into()]),
    };
    processor(&made)
        .readable
        .set(Some(readable::new_native(web, source, 0.0)));
    web.roots.players.processors.borrow_mut().push(made);
    if processor(&made).is_searching() {
        web.want_frame();
    }
    Ok(made.into())
}

impl Web {
    /// Calls a function for the processors that did not end.
    fn each_processor(&self, mut run: impl FnMut(&Processor)) {
        let all = self.roots.players.processors.borrow().clone();
        for one in all {
            let own = processor(&one);
            let scope = self.scope_of(own.global);
            let Some(scope) = scope.filter(|_| !self.is_gone(own.global)) else {
                continue;
            };
            if !own.is_over.get() {
                self.in_realm(scope.realm(), || run(own));
            }
        }
    }

    /// Hands what a program wrote to the processors of the tracks that show it.
    /// `make` is told whether the track is enabled.
    fn tell_processors(&self, generator: &Obj, make: impl Fn(bool) -> Item) {
        let feed = Rc::clone(&track(generator).feed);
        self.each_processor(|own| {
            let shown = track(&own.track);
            if Rc::ptr_eq(&shown.feed, &feed) && !shown.is_over.get() {
                own.push(self, make(shown.is_enabled.get()));
            }
        });
    }

    /// Ends the streams of tracks that ended.
    pub(super) fn end_processors(&self, gone: &[Obj]) {
        self.each_processor(|own| {
            if gone.contains(&own.track) {
                own.is_over.set(true);
                own.serve(self);
            }
        });
    }

    /// Looks for new pictures and sound for the programs that read those of
    /// tracks.
    pub fn follow_processors(&self) {
        self.each_processor(|own| {
            if own.is_searching() {
                own.look(self);
                self.want_frame();
            }
        });
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "MediaStreamTrackGenerator",
        &[call(NEW, new_generator), call("writable", writable_of)],
    ),
    (
        "MediaStreamTrackProcessor",
        &[
            call(NEW, new_processor),
            call("readable", |_, this, _| {
                let own = processor(&this).readable.get();
                Ok(own.map_or(Value::NULL, |own| own.0.into()))
            }),
            call("totalFrames", |_, this, _| {
                Ok(processor(&this).total.get().into())
            }),
            call("discardedFrames", |_, this, _| {
                Ok(processor(&this).discarded.get().into())
            }),
        ],
    ),
];
