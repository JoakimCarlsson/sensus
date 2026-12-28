//! `VideoDecoder` and `AudioDecoder`, and what encoders have in common with them.

use super::Note;
use super::chunk::chunk;
use super::config::{self, Config};
use super::engine::{Engine, News, Work};
use crate::bind::{Class, NEW, call};
use crate::event;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use media::Codec;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// What a decoder can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// It does not know what it is going to get.
    Unconfigured,
    /// It decodes.
    Configured,
    /// It is over.
    Closed,
}

/// The data of a decoder or encoder.
pub struct Decoder {
    /// Whether it decodes pictures.
    is_video: bool,
    /// The function that gets what was decoded.
    output: Value,
    /// The function that gets errors.
    error: Value,
    /// The window or worker.
    global: Obj,
    /// What it can do.
    state: Cell<State>,
    /// How many chunks wait.
    waiting: Cell<u32>,
    /// Whether the next chunk must be one to start with.
    needs_key: Cell<bool>,
    /// The codec, and whether data has start codes.
    codec: Cell<Option<(Codec, bool)>>,
    /// How many bytes the length of a part of the data has.
    length: Cell<usize>,
    /// The promises for all that was given before, by number.
    flushes: RefCell<Vec<(u32, Obj)>>,
    /// The number other threads know it by.
    number: u32,
    /// How often it was reset.
    epoch: Cell<u32>,
    /// How much it was given to do that it is not done with.
    owed: Cell<u32>,
    /// What decodes.
    engine: RefCell<Option<Engine>>,
}

unsafe impl Trace for Decoder {
    fn trace(&self, marker: &mut Marker) {
        self.output.trace(marker);
        self.error.trace(marker);
        self.global.trace(marker);
        for (_, promise) in &*self.flushes.borrow() {
            promise.trace(marker);
        }
    }
}

/// Returns the data of a decoder.
pub fn decoder(object: &Obj) -> &Decoder {
    data::<Decoder>(object).expect("the interface was checked")
}

impl Decoder {
    /// Fails unless it can do something with a name.
    ///
    /// # Errors
    ///
    /// Fails if it is closed, or not configured though it must be.
    pub fn check(&self, web: &Web, what: &str, must_be_ready: bool) -> Result<()> {
        let state = match self.state.get() {
            State::Closed => "a closed",
            State::Unconfigured if must_be_ready => "an unconfigured",
            _ => return Ok(()),
        };
        let message = format!("Cannot call '{what}' on {state} codec.");
        Err(web.fail_dom("InvalidStateError", &message))
    }

    /// Tells it what it is going to get.
    ///
    /// # Errors
    ///
    /// Fails if it is closed.
    pub fn configure(&self, web: &Web, this: Obj, work: Work) -> Result {
        self.check(web, "configure", false)?;
        self.state.set(State::Configured);
        self.needs_key.set(true);
        self.send(web, this, work);
        Ok(Value::UNDEFINED)
    }

    /// Gives it something that waits in its queue.
    pub fn give(&self, web: &Web, this: Obj, work: Work) {
        self.waiting.set(self.waiting.get() + 1);
        self.send(web, this, work);
    }

    /// Gives the thread something to do, which keeps the decoder alive.
    fn send(&self, web: &Web, this: Obj, work: Work) {
        let mut engine = self.engine.borrow_mut();
        if engine.is_none() {
            let mailbox = Arc::clone(&web.mailbox);
            *engine = Engine::start(mailbox, self.number, self.epoch.get());
        }
        match &*engine {
            Some(engine) => {
                self.owed.set(self.owed.get() + 1);
                web.roots.codecs.borrow_mut().insert(self.number, this);
                engine.send(self.epoch.get(), work);
            }
            None => {
                let failure = News::Failed("OperationError", "Out of resources.".into());
                queue_news(web, this, self.epoch.get(), failure);
            }
        }
    }

    /// Forgets all that was given to it. Returns the promises nobody will keep.
    fn forget(&self) -> Vec<(u32, Obj)> {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        self.waiting.set(0);
        if let Some(engine) = &*self.engine.borrow() {
            engine.reset(self.epoch.get());
        }
        self.flushes.take()
    }

    /// Reports whether decoding can start with a chunk.
    fn is_start(&self, bytes: &[u8]) -> bool {
        match self.codec.get() {
            Some((Codec::Vp8, _)) => {
                matches!(bytes, [first, _, _, 0x9d, 0x01, 0x2a, ..] if first & 1 == 0)
            }
            Some((Codec::Vp9, _)) => is_vp9_start(bytes),
            Some((Codec::Av1, _)) => is_av1_start(bytes).unwrap_or(false),
            Some((Codec::H264, true)) => {
                let starts = bytes.windows(4).enumerate();
                let mut units = starts.filter(|(_, own)| own[..3] == [0, 0, 1]);
                units.any(|(at, _)| is_h264_start(&bytes[at + 3..]))
            }
            Some((Codec::H264, false)) => {
                let mut rest = bytes;
                while let Some((head, more)) = rest.split_at_checked(self.length.get()) {
                    let size = head.iter().fold(0, |sum, own| sum << 8 | usize::from(*own));
                    if is_h264_start(&more[..size.min(more.len())]) {
                        return true;
                    }
                    rest = more.get(size..).unwrap_or_default();
                }
                false
            }
            _ => true,
        }
    }
}

/// Reports whether a unit of H.264 begins a picture to start with, or says that
/// one follows from which on others can be decoded.
fn is_h264_start(unit: &[u8]) -> bool {
    match unit {
        [head, ..] if head & 31 == 5 => true,
        [head, 6, ..] => head & 31 == 6,
        _ => false,
    }
}

/// Reports whether a frame of VP9 is a key frame.
fn is_vp9_start(bytes: &[u8]) -> bool {
    let Some(first) = bytes.first() else {
        return false;
    };
    let profile = (first >> 5 & 1) | (first >> 3 & 2);
    let rest = if profile == 3 { first << 5 } else { first << 4 };
    first >> 6 == 2 && rest & 0xc0 == 0
}

/// Reports whether the first frame of AV1 is a key frame. Returns nothing if
/// there is none.
fn is_av1_start(mut bytes: &[u8]) -> Option<bool> {
    let mut is_still = false;
    loop {
        let (head, mut rest) = bytes.split_first()?;
        if head & 4 != 0 {
            rest = rest.get(1..)?;
        }
        let mut size = rest.len();
        if head & 2 != 0 {
            let mut shift = 0;
            size = 0;
            loop {
                let (byte, more) = rest.split_first()?;
                rest = more;
                size |= usize::from(byte & 0x7f) << shift;
                shift += 7;
                if byte & 0x80 == 0 {
                    break;
                }
                if shift > 49 {
                    return None;
                }
            }
        }
        let body = rest.get(..size)?;
        match head >> 3 & 15 {
            1 => is_still = body.first()? >> 3 & 1 == 1,
            3 | 6 => return Some(is_still || body.first()? & 0xe0 == 0),
            _ => {}
        }
        bytes = &rest[size..];
    }
}

/// Makes a decoder or encoder for a program, given the name of its interface.
pub fn construct(web: &Web, proto: Obj, args: &[Value], name: &str) -> Result {
    let made = Decoder {
        is_video: name == "VideoDecoder",
        output: web.field(args[0], "output"),
        error: web.field(args[0], "error"),
        global: web.realm().global,
        state: Cell::new(State::Unconfigured),
        waiting: Cell::new(0),
        needs_key: Cell::new(true),
        codec: Cell::new(None),
        length: Cell::new(4),
        flushes: RefCell::default(),
        number: web.next_number(),
        epoch: Cell::new(0),
        owed: Cell::new(0),
        engine: RefCell::new(None),
    };
    let interface = Interface::named(name);
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Reads a configuration for a kind of decoder.
fn read(web: &Web, given: Value, is_video: bool) -> Result<Config> {
    match is_video {
        true => config::read_video(web, given),
        false => config::read_audio(web, given),
    }
}

/// Tells a decoder what it is going to get.
fn configure(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = decoder(&this);
    let config = read(web, args[0], own.is_video)?;
    own.check(web, "configure", false)?;
    let has_codes = config.setup.is_empty();
    own.codec.set(config.codec.map(|codec| (codec, has_codes)));
    let length = config
        .setup
        .get(4)
        .map_or(4, |own| usize::from(own & 3) + 1);
    own.length.set(length);
    own.configure(web, this, Work::Setup(Box::new(config)))
}

/// Gives a decoder a chunk.
fn decode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = decoder(&this);
    own.check(web, "decode", true)?;
    let object = args[0].as_object().expect("it was converted");
    let chunk = chunk(&object);
    if own.needs_key.get() {
        const NEEDED: &str = "A key frame is required after configure() or flush().";
        let has_codes = matches!(own.codec.get(), Some((Codec::H264, true)));
        let message = match (chunk.is_key, own.is_start(&chunk.bytes)) {
            (true, true) => None,
            _ if has_codes => Some(format!(
                "{NEEDED} If you're using AVC formatted H.264 you must fill out the description \
                 field in the VideoDecoderConfig."
            )),
            (false, _) => Some(NEEDED.to_owned()),
            (true, false) => Some(format!(
                "An EncodedVideoChunk was marked as type `key` but wasn't a key frame. {NEEDED}"
            )),
        };
        if let Some(message) = message {
            return Err(web.fail_dom("DataError", &message));
        }
        own.needs_key.set(false);
    }
    let work = Work::Chunk(Arc::clone(&chunk.bytes), chunk.time, chunk.duration);
    own.give(web, this, work);
    Ok(Value::UNDEFINED)
}

/// Lets a decoder hand over all it was given, and returns a promise for that.
fn flush(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = decoder(&this);
    own.check(web, "flush", true)?;
    own.needs_key.set(true);
    let promise = web.new_promise();
    let number = web.next_number();
    own.flushes.borrow_mut().push((number, promise));
    own.send(web, this, Work::Flush(number));
    Ok(promise.into())
}

/// Rejects promises because a decoder was told to forget.
fn abort(web: &Web, promises: Vec<(u32, Obj)>, message: &str) {
    for (_, promise) in promises {
        let error = crate::error::new_exception(web, "AbortError", message);
        web.reject_promise(promise, error.into());
    }
}

/// Lets a decoder forget what it was given and what it was told about that.
fn reset(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = decoder(&this);
    own.check(web, "reset", false)?;
    let had_some = own.waiting.get() > 0;
    own.state.set(State::Unconfigured);
    abort(web, own.forget(), "Aborted due to reset()");
    tell_dequeue(web, this, had_some);
    Ok(Value::UNDEFINED)
}

/// Ends a decoder.
fn close(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = decoder(&this);
    own.check(web, "close", false)?;
    let had_some = own.waiting.get() > 0;
    own.state.set(State::Closed);
    abort(web, own.forget(), "Aborted due to close()");
    tell_dequeue(web, this, had_some);
    Ok(Value::UNDEFINED)
}

/// Tells a program in a task that no chunks wait anymore, if some did.
fn tell_dequeue(web: &Web, this: Obj, had_some: bool) {
    if had_some {
        web.queue_in(decoder(&this).global, this, |web, this| {
            event::fire(web, this, "dequeue", 0);
        });
    }
}

/// Follows what a decoder told.
pub fn follow(web: &Web, note: Note) {
    let this = web.roots.codecs.borrow().get(&note.number).copied();
    if let Some(this) = this {
        queue_news(web, this, note.epoch, note.news);
    }
}

/// Follows in a task what a decoder told.
fn queue_news(web: &Web, this: Obj, epoch: u32, news: News) {
    web.queue_in(decoder(&this).global, this, move |web, this| {
        let own = decoder(&this);
        if matches!(news, News::Picture(_) | News::Sound(_) | News::Made(_))
            && let Some(engine) = &*own.engine.borrow()
        {
            engine.release();
        }
        if let News::Done = news {
            own.owed.set(own.owed.get().saturating_sub(1));
            if own.owed.get() == 0 {
                web.roots.codecs.borrow_mut().remove(&own.number);
            }
        } else if epoch == own.epoch.get() {
            take_news(web, this, own, news);
        }
    });
}

/// Hands what a decoder told to the program.
fn take_news(web: &Web, this: Obj, own: &Decoder, news: News) {
    match news {
        News::Taken => {
            own.waiting.set(own.waiting.get().saturating_sub(1));
            event::fire(web, this, "dequeue", 0);
        }
        News::Picture(shot) => {
            let made = shot.to_object(web);
            web.invoke(own.output, Value::UNDEFINED, &[made.into()]);
        }
        News::Sound(piece) => {
            let made = piece.to_object(web);
            web.invoke(own.output, Value::UNDEFINED, &[made.into()]);
        }
        News::Made(made) => {
            let arguments = made.to_arguments(web);
            web.invoke(own.output, Value::UNDEFINED, &arguments);
        }
        News::Flushed(number) => {
            let place = own.flushes.borrow().iter().position(|own| own.0 == number);
            if let Some(place) = place {
                let (_, promise) = own.flushes.borrow_mut().remove(place);
                web.resolve_promise(promise, Value::UNDEFINED);
            }
        }
        News::Failed(name, message) => {
            let had_some = own.waiting.get() > 0;
            own.state.set(State::Closed);
            let promises = own.forget();
            let error: Value = crate::error::new_exception(web, name, &message).into();
            for (_, promise) in promises {
                web.reject_promise(promise, error);
            }
            web.invoke(own.error, Value::UNDEFINED, &[error]);
            if had_some {
                event::fire(web, this, "dequeue", 0);
            }
        }
        News::Done => {}
    }
}

/// Returns how much waits in the queue.
pub fn waiting(_: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(decoder(&this).waiting.get().into())
}

/// Answers whether a configuration is supported.
fn is_supported(web: &Web, args: &[Value], is_video: bool) -> Result {
    let config = read(web, args[0], is_video)?;
    Ok(config::answer(web, args[0], &config)?.into())
}

impl Web {
    /// Ends the decoders of a window.
    pub fn drop_codecs(&self, global: Obj) {
        self.roots.codecs.borrow_mut().retain(|_, this| {
            let own = decoder(this);
            let is_gone = own.global == global;
            if is_gone {
                own.state.set(State::Closed);
                own.forget();
                own.engine.take();
            }
            !is_gone
        });
    }

    /// Reports whether a decoder will certainly tell something.
    pub fn has_busy_codecs(&self) -> bool {
        !self.roots.codecs.borrow().is_empty()
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "VideoDecoder",
        &[
            call(NEW, |web, proto, args| {
                construct(web, proto, args, "VideoDecoder")
            }),
            call("isConfigSupported", |web, _, args| {
                is_supported(web, args, true)
            }),
        ],
    ),
    (
        "AudioDecoder",
        &[
            call(NEW, |web, proto, args| {
                construct(web, proto, args, "AudioDecoder")
            }),
            call("isConfigSupported", |web, _, args| {
                is_supported(web, args, false)
            }),
        ],
    ),
    (
        "VideoDecoder AudioDecoder",
        &[
            call("decodeQueueSize", waiting),
            call("configure", configure),
            call("decode", decode),
        ],
    ),
    (
        "VideoDecoder AudioDecoder AudioEncoder",
        &[
            call("state", |web, this, _| {
                Ok(web.text(match decoder(&this).state.get() {
                    State::Unconfigured => "unconfigured",
                    State::Configured => "configured",
                    State::Closed => "closed",
                }))
            }),
            call("flush", flush),
            call("reset", reset),
            call("close", close),
        ],
    ),
];
