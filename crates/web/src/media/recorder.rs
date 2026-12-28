//! `MediaRecorder`: makes files of the tracks of a `MediaStream`.

use super::stream;
use super::tape::{Clock, Keys, News, PicturePlan, SoundPlan, Tape, TapePlan};
use crate::bind::{Class, NEW, call};
use crate::event;
use crate::files::Blob;
use crate::idl::{Interface, tag};
use crate::mime::Mime;
use crate::object::data;
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use media::Codec;
use media::write::Container;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};
use video::encode::Kind;

/// The bits in a second for pictures if a program does not choose them.
const VIDEO_BITS: u32 = 2_500_000;
/// Those for sound.
const AUDIO_BITS: u32 = 128_000;
/// The fewest and most bits sound gets of a sum.
const AUDIO_SHARE: (u32, u32) = (5000, 510_000);
/// The fewest bits pictures get of a sum.
const VIDEO_SHARE: u32 = 75_000;
/// How often pictures are looked for.
const GLANCE: Duration = Duration::from_millis(8);
/// How many pictures may wait to be encoded.
const MOST_WAITING: usize = 3;
/// The rate of sound that does not say it.
const RATE: u32 = 48_000;
/// The profile of H.264 that is used if a program does not choose one.
const BASELINE: u8 = 66;
/// The profiles of H.264 that are recorded.
const H264_PROFILES: [u8; 3] = [BASELINE, 77, 100];

/// A type of file that can be recorded.
#[derive(Clone, Debug, Default)]
struct Type {
    /// The kind of file as the program wrote it, or nothing if it did not.
    essence: String,
    /// Whether it is only for sound.
    is_sound: bool,
    /// Whether it is MP4.
    is_mp4: bool,
    /// The format of pictures, if the program chose one.
    pictures: Option<Pictures>,
    /// Whether samples are kept as they are.
    is_plain: bool,
}

/// A format of pictures.
#[derive(Clone, Copy, Debug)]
struct Pictures {
    /// The format.
    kind: Kind,
    /// The profile.
    profile: u8,
    /// Whether H.264 has its parameter sets in packets.
    has_sets: bool,
}

impl Pictures {
    /// Finds the format with a name in a kind of file. All but MP4 only look at
    /// what is before the first dot.
    fn named(name: &str, is_mp4: bool) -> Option<Pictures> {
        let lower = name.to_ascii_lowercase();
        let first = lower.split('.').next()?;
        let kind = match first {
            _ if is_mp4 && lower != first => match media::codec_of(name)? {
                Codec::Av1 => Kind::Av1,
                Codec::H264 => Kind::H264,
                _ => return None,
            },
            "av1" | "h264" if is_mp4 => return None,
            "vp8" if !is_mp4 => Kind::Vp8,
            "vp9" => Kind::Vp9,
            "av1" | "av01" => Kind::Av1,
            "h264" | "avc1" | "avc3" => Kind::H264,
            _ => return None,
        };
        let profile = lower.get(5..7).filter(|_| kind == Kind::H264);
        let profile = profile.and_then(|own| u8::from_str_radix(own, 16).ok());
        let is_known = profile.is_none_or(|own| H264_PROFILES.contains(&own));
        if is_mp4 && !is_known {
            return None;
        }
        Some(Pictures {
            kind,
            profile: match (kind, profile) {
                (Kind::H264, Some(own)) if is_known => own,
                (Kind::H264, _) => BASELINE,
                _ => 0,
            },
            has_sets: first == "avc3",
        })
    }

    /// Returns the one a kind of file has if nothing is chosen.
    fn usual(is_mp4: bool) -> Pictures {
        Pictures {
            kind: if is_mp4 { Kind::Vp9 } else { Kind::Vp8 },
            profile: 0,
            has_sets: false,
        }
    }

    /// Returns how pictures are recorded.
    fn plan(self, bits: u32, keys: Keys) -> PicturePlan {
        PicturePlan {
            kind: self.kind,
            profile: self.profile,
            has_sets: self.has_sets,
            bits,
            keys,
        }
    }

    /// Reports whether there is an encoder for it.
    fn is_there(self) -> bool {
        let plan = self.plan(VIDEO_BITS, Keys::default());
        plan.encoder((64, 64)).is_some()
    }

    /// Returns the name of what is recorded, of which H.264 tells the profile and
    /// level.
    fn name(self, level: Option<[u8; 3]>) -> String {
        match (self.kind, level) {
            (Kind::Vp8, _) => "vp8".to_owned(),
            (Kind::Vp9, _) => "vp9".to_owned(),
            (Kind::Av1, _) => "av01".to_owned(),
            (Kind::H264, level) => {
                let name = if self.has_sets { "avc3" } else { "avc1" };
                let level = level.map(|[a, b, c]| format!(".{a:02x}{b:02x}{c:02x}"));
                format!("{name}{}", level.unwrap_or_default())
            }
        }
    }
}

impl Type {
    /// Reads a type. Returns nothing if it cannot be recorded.
    fn parse(text: &str) -> Option<Type> {
        if text.is_empty() {
            return Some(Type::default());
        }
        let mime = Mime::parse(text)?;
        let (side, kind) = mime.essence.split_once('/')?;
        let is_sound = match side {
            "video" => false,
            "audio" => true,
            _ => return None,
        };
        let is_mp4 = match kind {
            "webm" | "x-matroska" | "matroska" => false,
            "mp4" => true,
            _ => return None,
        };
        let mut made = Type {
            essence: text.split(';').next()?.trim().to_owned(),
            is_sound,
            is_mp4,
            ..Type::default()
        };
        let codecs = mime.parameter("codecs").filter(|own| !own.is_empty());
        for name in codecs.into_iter().flat_map(|own| own.split(',')) {
            let name = name.trim();
            let first = name.split('.').next()?;
            let is_named = |own: &str| match is_mp4 {
                true => name == own,
                false => first.eq_ignore_ascii_case(own),
            };
            if is_named("pcm") && !is_mp4 {
                made.is_plain = true;
            } else if !is_named("opus") {
                let own = Pictures::named(name, is_mp4).filter(|own| !is_sound && own.is_there());
                made.pictures = made.pictures.or(Some(own?));
            }
        }
        Some(made).filter(|own| is_sound || own.pictures().is_there())
    }

    /// Returns the format of pictures.
    fn pictures(&self) -> Pictures {
        self.pictures.unwrap_or(Pictures::usual(self.is_mp4))
    }

    /// Returns the kind of file, and its name for some tracks. WebM does not have
    /// H.264, so that becomes Matroska.
    fn container(&self, has_pictures: bool) -> (Container, String) {
        let is_h264 = has_pictures && self.pictures().kind == Kind::H264;
        let lower = self.essence.to_ascii_lowercase();
        let own = |container| (container, self.essence.clone());
        match lower.as_str() {
            "" if has_pictures => (Container::Webm, "video/webm".to_owned()),
            "" => (Container::Webm, "audio/webm".to_owned()),
            _ if self.is_mp4 => own(Container::Mp4),
            _ if !lower.ends_with("webm") => own(Container::Matroska),
            _ if is_h264 => (Container::Matroska, "video/x-matroska".to_owned()),
            _ => own(Container::Webm),
        }
    }

    /// Returns the type of what is recorded of some tracks. H.264 tells its
    /// profile and level.
    fn full(&self, (has_pictures, has_sound): (bool, bool), level: Option<[u8; 3]>) -> String {
        let (container, essence) = self.container(has_pictures);
        let level = level.filter(|_| container == Container::Mp4);
        let pictures = has_pictures.then(|| self.pictures().name(level));
        let sound = has_sound.then(|| if self.is_plain { "pcm" } else { "opus" }.to_owned());
        let names: Vec<String> = pictures.into_iter().chain(sound).collect();
        format!("{essence};codecs={}", names.join(","))
    }
}

/// What a recorder does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Nothing.
    Inactive,
    /// It records.
    Recording,
    /// It could record.
    Paused,
}

impl State {
    /// Returns its name.
    fn name(self) -> &'static str {
        match self {
            State::Inactive => "inactive",
            State::Recording => "recording",
            State::Paused => "paused",
        }
    }
}

/// A recording from its start to its last event.
struct Run {
    /// The number other threads know it by.
    number: u32,
    /// What records.
    tape: Tape,
    /// The type of the file.
    kind: String,
    /// Whether there are pictures and sound.
    has: (bool, bool),
    /// Whether `start` was fired.
    is_told: bool,
}

/// The data of a `MediaRecorder`.
struct Recorder {
    /// The window.
    global: Obj,
    /// What is recorded.
    stream: Obj,
    /// The type of file the program asked for.
    wanted: Type,
    /// The bits in a second for pictures and sound the program asked for.
    bits: (u32, u32),
    /// Whether packets of sound may differ in size.
    varies: bool,
    /// When there are key frames.
    keys: Keys,
    /// The type programs see.
    kind: RefCell<String>,
    /// The bits in a second programs see.
    shown_bits: Cell<(u32, u32)>,
    /// What it does.
    state: Cell<State>,
    /// The tracks the stream had when recording began.
    tracks: RefCell<Vec<Obj>>,
    /// The recordings that are under way, the last of which may go on.
    runs: RefCell<Vec<Run>>,
    /// How much was recorded.
    clock: Cell<Clock>,
    /// The number of the last picture.
    seen: Cell<Option<u32>>,
    /// When the first bytes were handed to the program.
    first: Cell<Option<Instant>>,
}

unsafe impl Trace for Recorder {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.stream.trace(marker);
        self.tracks.borrow().trace(marker);
    }
}

/// Returns the data of a recorder.
fn recorder(object: &Obj) -> &Recorder {
    data::<Recorder>(object).expect("the interface was checked")
}

impl Recorder {
    /// Fails if it does nothing.
    fn check(&self, web: &Web) -> Result<()> {
        match self.state.get() {
            State::Inactive => Err(self.fail_state(web)),
            _ => Ok(()),
        }
    }

    /// Fails because of what it does.
    fn fail_state(&self, web: &Web) -> js::value::Thrown {
        let state = self.state.get().name();
        let message = format!("The MediaRecorder's state is '{state}'.");
        web.fail_dom("InvalidStateError", &message)
    }

    /// Does something with the recording that goes on.
    fn with_tape(&self, act: impl FnOnce(&Tape)) {
        if let Some(run) = self.runs.borrow().last() {
            act(&run.tape);
        }
    }

    /// Records the picture that is there now if it is new.
    fn glance(&self, web: &Web) {
        if self.state.get() != State::Recording {
            return;
        }
        let tracks = self.tracks.borrow().clone();
        let Some(track) = stream::first_live(&tracks, true) else {
            return;
        };
        let Some((picture, number)) = stream::track_picture(web, &track) else {
            return;
        };
        let is_empty = picture.width == 0 || picture.height == 0;
        if self.seen.get() != Some(number) && !is_empty {
            self.with_tape(|tape| {
                if tape.waiting() < MOST_WAITING {
                    tape.show(picture, self.clock.get().now());
                    self.seen.set(Some(number));
                }
            });
        }
    }

    /// Ends the recording.
    fn end(&self, web: &Web) {
        if self.state.get() == State::Inactive {
            return;
        }
        self.glance(web);
        self.state.set(State::Inactive);
        self.with_tape(|tape| tape.stop(self.clock.get().now()));
    }
}

/// Reads the bits in a second a program wants for pictures and sound.
fn read_bits(web: &Web, options: Value) -> (u32, u32) {
    let number = |name: &str| {
        let own = web.field(options, name).as_number();
        own.map(|own| own.min(i32::MAX.into()) as u32)
    };
    if let Some(sum) = number("bitsPerSecond") {
        let sound = (sum / 10).clamp(AUDIO_SHARE.0, AUDIO_SHARE.1);
        return (sum.saturating_sub(sound).max(VIDEO_SHARE), sound);
    }
    (
        number("videoBitsPerSecond").unwrap_or(VIDEO_BITS),
        number("audioBitsPerSecond").unwrap_or(AUDIO_BITS),
    )
}

/// Makes a recorder for a program.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let global = web.realm().global;
    if web.is_gone(global) {
        return Err(web.fail_dom("NotSupportedError", "Execution context is detached."));
    }
    let options = args.get(1).copied().unwrap_or(Value::UNDEFINED);
    let number = |name: &str| web.field(options, name).as_number();
    let count = number("videoKeyFrameIntervalCount");
    let time = number("videoKeyFrameIntervalDuration");
    if count.is_some() && time.is_some() {
        let message = "Both videoKeyFrameIntervalDuration and videoKeyFrameIntervalCount can't be \
                       specified.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let kind = web.string_field(options, "mimeType").unwrap_or_default();
    let Some(wanted) = Type::parse(&kind) else {
        let message = format!(
            "Failed to initialize native MediaRecorder the type provided ({kind}) is not supported."
        );
        return Err(web.fail_dom("NotSupportedError", &message));
    };
    let bits = read_bits(web, options);
    let mode = web.string_field(options, "audioBitrateMode");
    let made = Recorder {
        global,
        stream: args[0].as_object().expect("it was converted"),
        wanted,
        bits,
        varies: mode.as_deref() != Some("constant"),
        keys: match (count, time) {
            (Some(count), _) => Keys::Count(count as u32),
            (_, Some(time)) => Keys::Time((time * 1000.0) as i64),
            _ => Keys::default(),
        },
        kind: RefCell::new(kind),
        shown_bits: Cell::new(bits),
        state: Cell::new(State::Inactive),
        tracks: RefCell::default(),
        runs: RefCell::default(),
        clock: Cell::new(Clock::new()),
        seen: Cell::new(None),
        first: Cell::new(None),
    };
    let interface = Interface::named("MediaRecorder");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Begins to record.
fn start(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = recorder(&this);
    let refuse = |message: &str| Err(web.fail_dom("NotSupportedError", message));
    if web.is_gone(own.global) {
        return refuse("Execution context is detached.");
    }
    if own.state.get() != State::Inactive {
        return Err(own.fail_state(web));
    }
    let tracks = stream::tracks_of(&own.stream);
    if tracks.is_empty() {
        return refuse(
            "The MediaRecorder cannot start becausethere are no audio or video tracks available.",
        );
    }
    let video = stream::first_live(&tracks, true);
    let sound = stream::first_live(&tracks, false);
    let has = (video.is_some(), sound.is_some());
    let bits = (
        if has.0 { own.bits.0 } else { 0 },
        if has.1 { own.bits.1 } else { 0 },
    );
    let pictures = own.wanted.pictures();
    let can_be = has != (false, false) && !(has.0 && (own.wanted.is_sound || !pictures.is_there()));
    let slice = args.first().and_then(|own| own.as_number());
    let plan = TapePlan {
        container: own.wanted.container(has.0).0,
        pictures: has.0.then(|| pictures.plan(bits.0, own.keys)),
        sound: sound.filter(|_| can_be).and_then(|track| {
            let (queue, rate) = stream::listen(&track)?;
            Some(SoundPlan {
                queue,
                rate: rate.unwrap_or(RATE),
                is_plain: own.wanted.is_plain,
                bits: bits.1,
                varies: own.varies,
            })
        }),
        slice: slice.map(|own| Duration::from_millis(own as u64)),
    };
    let (number, clock) = (web.next_number(), Clock::new());
    let tape = can_be.then(|| Tape::start(plan, clock, Arc::clone(&web.mailbox), number));
    let Some(tape) = tape.flatten() else {
        return refuse("There was an error starting the MediaRecorder.");
    };
    own.runs.borrow_mut().push(Run {
        number,
        tape,
        kind: own.wanted.full(has, None),
        has,
        is_told: false,
    });
    own.shown_bits.set(bits);
    own.clock.set(clock);
    own.seen.set(None);
    *own.tracks.borrow_mut() = tracks;
    own.state.set(State::Recording);
    web.roots
        .players
        .recorders
        .borrow_mut()
        .push((number, this));
    if has.0 {
        look_later(web, this, number, Duration::ZERO);
    }
    Ok(Value::UNDEFINED)
}

/// Looks for a picture after some time, again and again as long as a recording
/// goes on.
fn look_later(web: &Web, this: Obj, number: u32, delay: Duration) {
    web.queue_timer(delay, 0, vec![this.erase()], move |web, held| {
        let this: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let own = recorder(&this);
        let is_last = own
            .runs
            .borrow()
            .last()
            .is_some_and(|run| run.number == number);
        if is_last && own.state.get() != State::Inactive && !web.is_gone(own.global) {
            own.glance(web);
            look_later(web, this, number, GLANCE);
        }
    });
}

/// Pauses or goes on.
fn turn(web: &Web, this: Obj, state: State, name: &'static str) -> Result {
    let own = recorder(&this);
    own.check(web)?;
    if own.state.get() != state {
        own.glance(web);
        own.state.set(state);
        let clock = own.clock.get().turned(state == State::Paused);
        own.clock.set(clock);
        own.with_tape(|tape| tape.turn(clock));
        web.queue_in(own.global, this, move |web, this| {
            event::fire(web, this, name, 0);
        });
    }
    Ok(Value::UNDEFINED)
}

/// Fires `start` for a recording unless that was done, now that its type is
/// known.
fn tell_start(web: &Web, this: Obj, number: u32, level: Option<[u8; 3]>) {
    let own = recorder(&this);
    let kind = {
        let mut runs = own.runs.borrow_mut();
        let run = runs.iter_mut().find(|run| run.number == number);
        let Some(run) = run.filter(|run| !run.is_told) else {
            return;
        };
        run.is_told = true;
        run.kind = own.wanted.full(run.has, level);
        run.kind.clone()
    };
    *own.kind.borrow_mut() = kind;
    event::fire(web, this, "start", 0);
}

/// Hands bytes of a recording to the program.
fn give(web: &Web, this: Obj, number: u32, bytes: Vec<u8>) {
    let own = recorder(&this);
    let runs = own.runs.borrow();
    let run = runs.iter().find(|run| run.number == number);
    let kind = run.map(|run| run.kind.clone()).unwrap_or_default();
    drop(runs);
    let time = match own.first.get() {
        Some(first) => (first.elapsed().as_micros() / 100) as f64 / 10.0,
        None => 0.0,
    };
    own.first.set(own.first.get().or(Some(Instant::now())));
    let blob = web.new_blob(Blob::new(bytes, &kind));
    let fields = [("data", blob.into()), ("timecode", Value::number(time))];
    let interface = Interface::named("BlobEvent");
    let made = event::new_event(web, interface, "dataavailable", 0, &fields);
    event::dispatch(web, this, made);
}

/// Follows what a recording told.
pub fn follow(web: &Web, number: u32, news: News) {
    let recorders = web.roots.players.recorders.borrow();
    let this = recorders
        .iter()
        .find(|own| own.0 == number)
        .map(|own| own.1);
    drop(recorders);
    let Some(this) = this else { return };
    web.queue_in(recorder(&this).global, this, move |web, this| match news {
        News::Started(level) => tell_start(web, this, number, level),
        News::Data(bytes) => {
            tell_start(web, this, number, None);
            give(web, this, number, bytes);
        }
        News::Ended(bytes) => {
            tell_start(web, this, number, None);
            give(web, this, number, bytes);
            let is_other = |run: &Run| run.number != number;
            recorder(&this).runs.borrow_mut().retain(is_other);
            let recorders = &web.roots.players.recorders;
            recorders.borrow_mut().retain(|own| own.0 != number);
            if !web.is_gone(recorder(&this).global) {
                event::fire(web, this, "stop", 0);
            }
        }
    });
}

/// Ends a recording whose stream got or lost a track, or has none that goes on.
fn check_tracks(web: &Web, this: Obj) {
    let own = recorder(&this);
    if own.state.get() == State::Inactive {
        return;
    }
    let now = stream::tracks_of(&own.stream);
    let before = own.tracks.borrow().clone();
    let what = if before.iter().any(|track| !now.contains(track)) {
        "removed"
    } else if now.iter().any(|track| !before.contains(track)) {
        "added"
    } else {
        if stream::is_live(&own.stream) != Some(true) {
            own.end(web);
        }
        return;
    };
    own.end(web);
    let number = own.runs.borrow().last().map_or(0, |run| run.number);
    tell_start(web, this, number, None);
    let message = format!("Tracks in MediaStream were {what}.");
    let error = crate::error::new_exception(web, "InvalidModificationError", &message);
    let interface = Interface::named("ErrorEvent");
    let made = event::new_event(web, interface, "error", 0, &[("error", error.into())]);
    event::dispatch(web, this, made);
}

impl Web {
    /// Lets the recorders of a stream look at its tracks, which changed.
    pub(super) fn notice_tracks(&self, stream: Obj) {
        let recorders = self.roots.players.recorders.borrow().clone();
        for (_, this) in recorders {
            let own = recorder(&this);
            if own.stream == stream && own.state.get() != State::Inactive {
                self.queue_in(own.global, this, check_tracks);
            }
        }
    }

    /// Ends the recordings of a window.
    pub(super) fn drop_recorders(&self, global: Obj) {
        self.roots
            .players
            .recorders
            .borrow_mut()
            .retain(|(_, this)| {
                let own = recorder(this);
                let is_gone = own.global == global;
                if is_gone {
                    own.state.set(State::Inactive);
                    own.runs.borrow_mut().clear();
                }
                !is_gone
            });
    }

    /// Reports whether a recording will certainly tell something.
    pub fn has_busy_recorders(&self) -> bool {
        !self.roots.players.recorders.borrow().is_empty()
    }
}

/// Returns when the first data was there, which is not a number if nobody said it.
fn timecode(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = event::get_field(web, this, "timecode", tag::ANY)?;
    Ok(own.as_number().unwrap_or(f64::NAN).into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    ("BlobEvent", &[call("timecode", timecode)]),
    (
        "MediaRecorder",
        &[
            call(NEW, construct),
            call("isTypeSupported", |web, _, args| {
                Ok(Type::parse(&web.string(args[0])).is_some().into())
            }),
            call("stream", |_, this, _| Ok(recorder(&this).stream.into())),
            call("mimeType", |web, this, _| {
                Ok(web.text(&recorder(&this).kind.borrow()))
            }),
            call("state", |web, this, _| {
                Ok(web.text(recorder(&this).state.get().name()))
            }),
            call("videoBitsPerSecond", |_, this, _| {
                Ok(recorder(&this).shown_bits.get().0.into())
            }),
            call("audioBitsPerSecond", |_, this, _| {
                Ok(recorder(&this).shown_bits.get().1.into())
            }),
            call("audioBitrateMode", |web, this, _| {
                let varies = recorder(&this).varies;
                Ok(web.text(if varies { "variable" } else { "constant" }))
            }),
            call("start", start),
            call("stop", |web, this, _| {
                recorder(&this).end(web);
                Ok(Value::UNDEFINED)
            }),
            call("pause", |web, this, _| {
                turn(web, this, State::Paused, "pause")
            }),
            call("resume", |web, this, _| {
                turn(web, this, State::Recording, "resume")
            }),
            call("requestData", |web, this, _| {
                let own = recorder(&this);
                own.check(web)?;
                own.with_tape(Tape::cut);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Types are told with the formats that were recorded.
    #[test]
    fn types_of_sound() {
        let full = |text: &str| Type::parse(text).map(|own| own.full((false, true), None));
        assert_eq!(full("").as_deref(), Some("audio/webm;codecs=opus"));
        assert_eq!(
            full("audio/webm;codecs=PCM").as_deref(),
            Some("audio/webm;codecs=pcm")
        );
        assert_eq!(full("audio/mp4").as_deref(), Some("audio/mp4;codecs=opus"));
        assert_eq!(
            full("AUDIO/WEBM; codecs=opus.x").as_deref(),
            Some("AUDIO/WEBM;codecs=opus")
        );
        for wrong in [
            "audio/webm;codecs=vp8",
            "audio/ogg",
            "x/y",
            "audio/mp4;codecs=pcm",
            "audio",
        ] {
            assert_eq!(full(wrong), None, "{wrong}");
        }
    }

    /// Formats of pictures are named as Chrome names them.
    #[test]
    fn formats_of_pictures() {
        let named = |name: &str, is_mp4: bool| {
            let own = Pictures::named(name, is_mp4);
            own.map(|own| (own.name(Some([own.profile, 0, 30])), own.profile))
        };
        assert_eq!(named("VP8.0", false), Some(("vp8".to_owned(), 0)));
        assert_eq!(named("vp8", true), None);
        assert_eq!(
            named("avc3.42E01E", true),
            Some(("avc3.42001e".to_owned(), 66))
        );
        assert_eq!(named("avc1.F4001E", true), None);
        assert_eq!(named("h264", false), Some(("avc1.42001e".to_owned(), 66)));
        assert_eq!(named("av01.0.04M.08", true), Some(("av01".to_owned(), 0)));
        assert_eq!(named("hvc1.1.6.L186.B0", true), None);
    }
}
