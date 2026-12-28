//! Sound and video. Nothing is decoded: a file is loaded, its container says
//! how long it is and how large, and a clock stands for playback. All states,
//! events and promises are those programs see in browsers.

use crate::bind::{Class, both, call};
use crate::event;
use crate::fetching::Tainting;
use crate::form::attribute;
use crate::idl::Interface;
use crate::node::is_connected;
use crate::object::data;
use crate::probe::{Probe, probe};
use crate::reflect::enumerated;
use crate::texttrack::{cue, is_track, track};
use crate::web::Web;
use css::media::MediaList;
use dom::{NodeRef, name};
use gc::{AnyGc, Gc, List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, Vm};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};
use time::clock;
use url::Url;

/// No source was chosen.
const EMPTY: u16 = 0;
/// Nothing is being loaded at the moment.
const IDLE: u16 = 1;
/// A source is being loaded.
const LOADING: u16 = 2;
/// No source can be used.
const NO_SOURCE: u16 = 3;
/// Nothing is known about the resource.
const HAVE_NOTHING: u16 = 0;
/// Its duration and size are known.
const HAVE_METADATA: u16 = 1;
/// The current frame is there.
const HAVE_CURRENT_DATA: u16 = 2;
/// Playback can go on.
const HAVE_FUTURE_DATA: u16 = 3;
/// The whole resource is there.
const HAVE_ENOUGH_DATA: u16 = 4;
/// The code of the error about a source that cannot be used.
const UNSUPPORTED: u16 = 4;
/// What is said about a file of no known kind.
const BAD_FORMAT: &str = "MEDIA_ELEMENT_ERROR: Format error";
/// The longest time between two looks at the clock of playback, in seconds.
const TICK: f64 = 0.05;
/// The shortest time between two `timeupdate` events of playback.
const TOLD_EVERY: Duration = Duration::from_millis(200);
/// Why `play()` fails when playback is paused before it began.
const PAUSED: (&str, &str) = (
    "AbortError",
    "The play() request was interrupted by a call to pause().",
);
/// Why `play()` fails when another resource is loaded before it began.
const RELOADED: (&str, &str) = (
    "AbortError",
    "The play() request was interrupted by a new load request.",
);
/// Why `play()` fails without a source that can be used.
const NO_SUPPORT: (&str, &str) = ("NotSupportedError", "The element has no supported sources.");

/// The state of a media element.
pub struct Media {
    /// The network state.
    network: Cell<u16>,
    /// The ready state.
    ready: Cell<u16>,
    /// The address of the resource that was chosen.
    url: RefCell<String>,
    /// What a program gave as `srcObject`.
    object: Cell<Value>,
    /// The `MediaError`, if loading failed.
    error: Cell<Option<Obj>>,
    /// The code of that error, or 0.
    code: Cell<u16>,
    /// Whether playback is paused.
    paused: Cell<bool>,
    /// Whether the position is being changed.
    seeking: Cell<bool>,
    /// The number of the last such change.
    seeks: Cell<u32>,
    /// Whether the attribute `autoplay` still counts.
    can_autoplay: Cell<bool>,
    /// The document whose `load` event waits for the element.
    holds: Cell<Option<NodeRef>>,
    /// The number of the last load; what belongs to older ones is dropped.
    ticket: Cell<u32>,
    /// The number of the request under way, or 0.
    fetch: Cell<u32>,
    /// A resource that is only loaded once it is played, with its `source`.
    deferred: RefCell<Option<(Url, Option<NodeRef>)>>,
    /// The `source` elements that were looked at.
    tried: RefCell<Vec<NodeRef>>,
    /// Whether another `source` element is waited for.
    is_waiting: Cell<bool>,
    /// What the container said.
    found: Cell<Option<Probe>>,
    /// The position in seconds where the clock was started or stopped.
    position: Cell<f64>,
    /// The file, if a node for sound can play it.
    file: RefCell<Arc<[u8]>>,
    /// When the clock was started, while it runs.
    since: Cell<Option<Instant>>,
    /// Where the part that is being played began.
    from: Cell<f64>,
    /// The number of the run of the clock.
    clock: Cell<u32>,
    /// When `timeupdate` was fired for playback last.
    told: Cell<Option<Instant>>,
    /// The parts that were played.
    played: RefCell<Vec<(f64, f64)>>,
    /// Where playback begins once the resource is known.
    start: Cell<f64>,
    /// The duration in seconds, or NaN.
    duration: Cell<f64>,
    /// The playback rate.
    rate: Cell<f64>,
    /// The playback rate a new resource starts with.
    default_rate: Cell<f64>,
    /// The volume from 0 to 1.
    volume: Cell<f64>,
    /// Whether no sound is made.
    muted: Cell<bool>,
    /// Whether the pitch stays when the rate changes.
    preserves_pitch: Cell<bool>,
    /// Promises of `play()` that wait.
    waits: RefCell<Vec<Obj>>,
    /// The position when the cues were looked at last.
    last_time: Cell<f64>,
    /// Events of cues and tracks that wait for their task.
    pending: RefCell<Vec<(Obj, &'static str)>>,
    /// The `TextTrackList`.
    pub list: Cell<Option<Obj>>,
    /// The tracks of `track` elements in the order of the tree.
    element_tracks: RefCell<Vec<Obj>>,
    /// The tracks a program added.
    pub own_tracks: RefCell<Vec<Obj>>,
    /// Whether a `change` event of the tracks waits.
    pub is_change_waiting: Cell<bool>,
}

unsafe impl Trace for Media {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
        self.error.trace(marker);
        self.holds.trace(marker);
        if let Some((_, Some(source))) = &*self.deferred.borrow() {
            source.trace(marker);
        }
        self.tried.borrow().trace(marker);
        self.waits.borrow().trace(marker);
        for (object, _) in &*self.pending.borrow() {
            object.trace(marker);
        }
        self.list.trace(marker);
        self.element_tracks.borrow().trace(marker);
        self.own_tracks.borrow().trace(marker);
    }
}

impl Media {
    /// Returns the state of an element that did nothing yet.
    fn new(is_muted: bool) -> Media {
        Media {
            network: Cell::new(EMPTY),
            ready: Cell::new(HAVE_NOTHING),
            url: RefCell::default(),
            object: Cell::new(Value::NULL),
            error: Cell::new(None),
            code: Cell::new(0),
            paused: Cell::new(true),
            seeking: Cell::new(false),
            seeks: Cell::new(0),
            can_autoplay: Cell::new(true),
            holds: Cell::new(None),
            ticket: Cell::new(0),
            fetch: Cell::new(0),
            deferred: RefCell::new(None),
            tried: RefCell::default(),
            is_waiting: Cell::new(false),
            found: Cell::new(None),
            position: Cell::new(0.0),
            file: RefCell::default(),
            since: Cell::new(None),
            from: Cell::new(0.0),
            clock: Cell::new(0),
            told: Cell::new(None),
            played: RefCell::default(),
            start: Cell::new(0.0),
            duration: Cell::new(f64::NAN),
            rate: Cell::new(1.0),
            default_rate: Cell::new(1.0),
            volume: Cell::new(1.0),
            muted: Cell::new(is_muted),
            preserves_pitch: Cell::new(true),
            waits: RefCell::default(),
            last_time: Cell::new(0.0),
            pending: RefCell::default(),
            list: Cell::new(None),
            element_tracks: RefCell::default(),
            own_tracks: RefCell::default(),
            is_change_waiting: Cell::new(false),
        }
    }

    /// Returns how loud it is played, from 0 to 1.
    pub fn loudness(&self) -> f32 {
        if self.muted.get() {
            0.0
        } else {
            self.volume.get() as f32
        }
    }

    /// Returns the file that is being played, the position in seconds and the
    /// rate.
    pub fn playing(&self) -> Option<(Arc<[u8]>, f64, f64)> {
        self.since.get()?;
        let file = Arc::clone(&self.file.borrow());
        Some((file, self.now(), self.rate.get()))
    }

    /// Returns the current playback position in seconds.
    fn now(&self) -> f64 {
        let mut at = self.position.get();
        if let Some(since) = self.since.get() {
            at += clock::since(since).as_secs_f64() * self.rate.get();
        }
        if self.duration.get().is_finite() {
            at = at.min(self.duration.get());
        }
        at.max(0.0)
    }

    /// Stops the clock and notes what was played.
    fn stop_clock(&self) {
        let at = self.now();
        if self.since.take().is_some() && at > self.from.get() {
            add_range(&mut self.played.borrow_mut(), self.from.get(), at);
        }
        self.position.set(at);
        self.from.set(at);
        self.clock.set(self.clock.get() + 1);
    }

    /// Moves the stopped clock to a position.
    fn put(&self, at: f64) {
        self.position.set(at);
        self.from.set(at);
    }
}

/// Adds a part to ordered parts that do not overlap.
fn add_range(ranges: &mut Vec<(f64, f64)>, start: f64, end: f64) {
    ranges.push((start, end));
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges.drain(..) {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    *ranges = merged;
}

/// Reports whether an element plays sound or video.
pub fn is_media(node: NodeRef) -> bool {
    node.is_html(name::video) || node.is_html(name::audio)
}

/// Reports whether an element has an attribute.
fn has(node: NodeRef, local: dom::Atom) -> bool {
    node.as_element()
        .is_some_and(|element| element.has_attribute(local))
}

/// Reports whether playback reached the end and does not start again.
fn is_ended(node: NodeRef, media: &Media) -> bool {
    let duration = media.duration.get();
    media.ready.get() >= HAVE_METADATA
        && duration.is_finite()
        && media.now() >= duration
        && !has(node, name::loop_)
}

/// Returns what `canPlayType` says about a type, as Chrome does.
pub fn can_play(kind: &str) -> &'static str {
    let (essence, parameters) = kind.split_once(';').unwrap_or((kind, ""));
    let essence = essence.trim().to_ascii_lowercase();
    let codecs = parameters
        .split(';')
        .filter_map(|parameter| parameter.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("codecs"))
        .map(|(_, value)| value.trim().trim_matches('"'));
    let known: &[&str] = match essence.as_str() {
        "video/webm" => &["vp8", "vp9", "vp09", "av01", "opus", "vorbis"],
        "audio/webm" => &["opus", "vorbis"],
        "video/mp4" => &[
            "avc1", "avc3", "av01", "vp09", "mp4a.40", "mp4a.67", "mp4a.69", "mp4a.6b", "mp3",
            "opus", "flac",
        ],
        "audio/mp4" | "audio/x-m4a" => &[
            "mp4a.40", "mp4a.67", "mp4a.69", "mp4a.6b", "mp3", "opus", "flac",
        ],
        "audio/ogg" | "video/ogg" | "application/ogg" => &["vorbis", "opus", "flac"],
        "audio/wav" | "audio/x-wav" => &["1"],
        "audio/mpeg" => &["mp3"],
        "audio/mp3" | "audio/aac" | "audio/flac" => &[],
        "application/vnd.apple.mpegurl" | "application/x-mpegurl" | "audio/mpegurl" => {
            &["avc1", "avc3", "mp4a.40"]
        }
        _ => return "",
    };
    let Some(codecs) = codecs else {
        let is_sure = ["audio/mpeg", "audio/mp3", "audio/aac", "audio/flac"];
        return match is_sure.contains(&essence.as_str()) {
            true => "probably",
            false => "maybe",
        };
    };
    let fits = |codec: &str| {
        let codec = codec.trim();
        known.iter().any(|known| {
            codec
                .strip_prefix(known)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    };
    match codecs.split(',').all(fits) {
        true => "probably",
        false => "",
    }
}

/// Reads where the fragment of an address says playback begins.
fn fragment_start(fragment: &str) -> Option<f64> {
    let time = fragment
        .split('&')
        .find_map(|part| part.strip_prefix("t="))?;
    let time = time.strip_prefix("npt:").unwrap_or(time);
    let start = time.split(',').next()?;
    start.split(':').try_fold(0.0, |sum, part| {
        Some(sum * 60.0 + part.parse::<f64>().ok()?)
    })
}

/// The data of a `MediaError`.
struct Failure {
    /// What went wrong.
    code: u16,
    /// More about it.
    message: &'static str,
}

unsafe impl Trace for Failure {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `TimeRanges`.
struct Ranges(Vec<(f64, f64)>);

unsafe impl Trace for Ranges {
    fn trace(&self, _: &mut Marker) {}
}

/// Makes a `TimeRanges`.
fn ranges(web: &Web, parts: Vec<(f64, f64)>) -> Value {
    web.new_platform(Interface::named("TimeRanges"), Ranges(parts))
        .into()
}

/// Chooses the resource of an element in a microtask.
fn choose_later(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let node = web.as_node(args.capture(0)).expect("it is an element");
    let ticket = args.capture(1).as_number().unwrap_or(0.0) as u32;
    if web.media(node).ticket.get() == ticket {
        web.choose_media(node);
    }
    Ok(Value::UNDEFINED)
}

/// Looks at the next `source` of an element in a microtask.
fn continue_later(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let node = web.as_node(args.capture(0)).expect("it is an element");
    let ticket = args.capture(1).as_number().unwrap_or(0.0) as u32;
    if web.media(node).ticket.get() == ticket {
        web.next_source(node);
    }
    Ok(Value::UNDEFINED)
}

/// Pauses an element in a microtask if it is still out of its document.
fn pause_later(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let node = web.as_node(args.capture(0)).expect("it is an element");
    if !is_connected(node) {
        web.pause_media(node);
    }
    Ok(Value::UNDEFINED)
}

impl Web {
    /// Returns the state of a media element.
    pub fn media(&self, node: NodeRef) -> Gc<Media> {
        let info = self.info(node);
        if let Some(known) = info.media.get() {
            return known;
        }
        let made = self.heap.alloc(Media::new(has(node, name::muted)));
        info.media.set(Some(made));
        made
    }

    /// Runs a function of the engine about an element in a microtask.
    fn media_microtask(&self, node: NodeRef, function: js::vm::NativeFn) {
        let ticket = self.media(node).ticket.get();
        let realm = self.realm_for(node);
        let value = self.wrap(node);
        self.in_realm(realm, || {
            self.queue_microtask(function, vec![value, ticket.into()]);
        });
    }

    /// Runs a function in a task, unless the element loads something else
    /// until then.
    fn media_task(&self, node: NodeRef, work: impl FnOnce(&Web, NodeRef, &Media) + 'static) {
        let ticket = self.media(node).ticket.get();
        self.queue_task(vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let media = web.media(node);
            if media.ticket.get() == ticket {
                work(web, node, &media);
            }
        });
    }

    /// Fires an event at a media element in a task.
    fn media_event(&self, node: NodeRef, kind: &'static str) {
        self.media_task(node, move |web, node, _| {
            event::fire_at(web, node, kind, 0);
        });
    }

    /// Fires events in a task and then answers promises of `play()`, which
    /// happens even if the element loads something else until then.
    fn queue_plays(
        &self,
        node: NodeRef,
        events: &'static [&'static str],
        waits: Vec<Obj>,
        failure: Option<(&'static str, &'static str)>,
    ) {
        let ticket = self.media(node).ticket.get();
        let mut held: Vec<AnyGc> = vec![node.erase()];
        held.extend(waits.iter().map(|promise| promise.erase()));
        self.queue_task(held, move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            for kind in events {
                if web.media(node).ticket.get() == ticket {
                    event::fire_at(web, node, kind, 0);
                }
            }
            web.in_realm(web.realm_for(node), || {
                for held in &held[1..] {
                    let promise: Obj = unsafe { Gc::from_ptr(held.as_ptr().cast()) };
                    match failure {
                        None => web.resolve_promise(promise, Value::UNDEFINED),
                        Some(failure) => web.refuse_play(promise, failure),
                    }
                }
            });
        });
    }

    /// Rejects a promise of `play()`.
    fn refuse_play(&self, promise: Obj, (name, message): (&str, &str)) {
        let _ = self.fail_dom(name, message);
        let error = self.take_exception();
        self.reject_promise(promise, error);
    }

    /// Takes the promises of `play()` that wait.
    fn take_plays(&self, node: NodeRef) -> Vec<Obj> {
        std::mem::take(&mut *self.media(node).waits.borrow_mut())
    }

    /// Keeps the document of an element from being complete.
    fn hold_media(&self, node: NodeRef) {
        let media = self.media(node);
        if media.holds.get().is_none() {
            media.holds.set(Some(node.owner()));
            self.hold_load(node.owner());
        }
    }

    /// Undoes [`Web::hold_media`].
    fn release_media(&self, node: NodeRef) {
        if let Some(document) = self.media(node).holds.take() {
            self.release_load(document);
        }
    }

    /// Follows a media element that came into a document or was copied.
    pub fn media_connected(&self, node: NodeRef) {
        if self.global_for(node.owner()).is_none() {
            return;
        }
        self.sync_tracks(node);
        let media = self.media(node);
        let has_source = node.children().any(|child| child.is_html(name::source));
        if media.network.get() == EMPTY && (has(node, name::src) || has_source) {
            self.select_media(node);
        }
    }

    /// Follows a change of the children of a media element.
    pub fn media_children_changed(&self, node: NodeRef) {
        if self.global_for(node.owner()).is_none() {
            return;
        }
        self.sync_tracks(node);
        let media = self.media(node);
        let is_new =
            |child: NodeRef| child.is_html(name::source) && !media.tried.borrow().contains(&child);
        if media.is_waiting.get() {
            if node.children().any(is_new) {
                media.is_waiting.set(false);
                media.network.set(LOADING);
                self.hold_media(node);
                self.media_microtask(node, continue_later);
            }
        } else if media.network.get() == EMPTY
            && !has(node, name::src)
            && media.object.get().is_nullish()
            && node.children().any(|child| child.is_html(name::source))
        {
            self.select_media(node);
        }
    }

    /// Follows a media element that left its document.
    pub fn media_disconnected(&self, node: NodeRef) {
        if self.media(node).network.get() != EMPTY {
            self.media_microtask(node, pause_later);
        }
    }

    /// Reports whether `loading=lazy` keeps an element from loading for now,
    /// as it is out of its document or not near the view.
    fn is_lazy_blocked(&self, node: NodeRef) -> bool {
        self.is_lazy(node) && !(is_connected(node) && self.is_near_view(node))
    }

    /// Follows a change of the `loading` attribute: starts a load that waited.
    pub fn media_loading_changed(&self, node: NodeRef) {
        let has_source = node.children().any(|child| child.is_html(name::source));
        if self.media(node).network.get() == EMPTY && (has(node, name::src) || has_source) {
            self.select_media(node);
        }
    }

    /// Follows a change of the attributes that say whether to load.
    pub fn media_wishes_changed(&self, node: NodeRef) {
        let is_none = attribute(node, name::preload)
            .is_some_and(|preload| preload.eq_ignore_ascii_case("none"));
        if !is_none || has(node, name::autoplay) {
            self.resume_media(node);
        }
    }

    /// Gives up the resource of an element and chooses one anew.
    pub fn load_media(&self, node: NodeRef) {
        let media = self.media(node);
        let waits = self.take_plays(node);
        media.ticket.set(media.ticket.get() + 1);
        let fetch = media.fetch.take();
        if fetch != 0 {
            self.stop_fetch(fetch);
        }
        let network = media.network.get();
        if network == LOADING || network == IDLE {
            self.media_event(node, "abort");
        }
        if network != EMPTY {
            self.media_event(node, "emptied");
            media.stop_clock();
            let was = media.position.get();
            media.ready.set(HAVE_NOTHING);
            media.seeking.set(false);
            media.put(0.0);
            media.duration.set(f64::NAN);
            media.found.set(None);
            media.paused.set(true);
            if was != 0.0 {
                self.media_event(node, "timeupdate");
            }
        }
        if !waits.is_empty() {
            self.queue_plays(node, &[], waits, Some(RELOADED));
        }
        media.error.set(None);
        media.code.set(0);
        media.network.set(EMPTY);
        media.rate.set(media.default_rate.get());
        media.can_autoplay.set(true);
        media.played.borrow_mut().clear();
        media.last_time.set(0.0);
        media.deferred.take();
        media.is_waiting.set(false);
        media.tried.borrow_mut().clear();
        for object in self.tracks_of(node) {
            track(&object).active.borrow_mut().clear();
        }
        self.select_media(node);
    }

    /// Begins to choose a resource.
    fn select_media(&self, node: NodeRef) {
        if self.global_for(node.owner()).is_none() {
            return;
        }
        self.media(node).network.set(NO_SOURCE);
        self.hold_media(node);
        self.media_microtask(node, choose_later);
    }

    /// Chooses a resource once the program that asked for it is over.
    fn choose_media(&self, node: NodeRef) {
        let media = self.media(node);
        let has_object = !media.object.get().is_nullish();
        let src = attribute(node, name::src);
        let has_source = node.children().any(|child| child.is_html(name::source));
        if !has_object && src.is_none() && !has_source {
            media.network.set(EMPTY);
            self.release_media(node);
            return;
        }
        if self.is_lazy_blocked(node) {
            media.network.set(EMPTY);
            self.defer_lazy(node);
            self.release_media(node);
            return;
        }
        media.network.set(LOADING);
        self.media_event(node, "loadstart");
        if has_object {
            return self.fail_media(node, BAD_FORMAT);
        }
        let Some(src) = src else {
            return self.next_source(node);
        };
        if src.is_empty() {
            return self.fail_media(node, "MEDIA_ELEMENT_ERROR: Empty src attribute");
        }
        match self.resolve_url(node.owner(), &src) {
            Some(url) => self.open_media(node, url, None),
            None => self.fail_media(node, BAD_FORMAT),
        }
    }

    /// Looks at the next `source` element.
    fn next_source(&self, node: NodeRef) {
        let media = self.media(node);
        let children: Vec<NodeRef> = node.children().collect();
        let after = {
            let tried = media.tried.borrow();
            let last = children.iter().rposition(|child| tried.contains(child));
            last.map_or(0, |at| at + 1)
        };
        let mut rest = children[after..].iter().copied();
        let Some(source) = rest.find(|child| child.is_html(name::source)) else {
            media.is_waiting.set(true);
            self.media_task(node, |web, node, media| {
                media.network.set(NO_SOURCE);
                web.release_media(node);
            });
            return;
        };
        media.is_waiting.set(false);
        media.tried.borrow_mut().push(source);
        let queries = attribute(source, name::media).unwrap_or_default();
        let device = self.device_for(self.global_for(node.owner()));
        let kind = attribute(source, name::type_).unwrap_or_default();
        let is_usable = MediaList::parse(&queries).matches(&device)
            && (kind.is_empty() || !can_play(&kind).is_empty());
        let url = attribute(source, name::src)
            .filter(|src| is_usable && !src.is_empty())
            .and_then(|src| self.resolve_url(node.owner(), &src));
        match url {
            Some(url) => {
                media.network.set(LOADING);
                self.open_media(node, url, Some(source));
            }
            None => self.fail_source(node, source),
        }
    }

    /// Loads the chosen resource, or waits with that until it is played.
    fn open_media(&self, node: NodeRef, url: Url, source: Option<NodeRef>) {
        let media = self.media(node);
        *media.url.borrow_mut() = url.to_string();
        let is_none = attribute(node, name::preload)
            .is_some_and(|preload| preload.eq_ignore_ascii_case("none"));
        if is_none && media.paused.get() && !has(node, name::autoplay) {
            *media.deferred.borrow_mut() = Some((url, source));
            self.media_task(node, |web, node, media| {
                media.network.set(IDLE);
                event::fire_at(web, node, "suspend", 0);
                web.release_media(node);
            });
            return;
        }
        self.fetch_media(node, url, source);
    }

    /// Loads a resource that was waited with.
    fn resume_media(&self, node: NodeRef) {
        let media = self.media(node);
        let Some((url, source)) = media.deferred.take() else {
            return;
        };
        media.network.set(LOADING);
        self.hold_media(node);
        self.fetch_media(node, url, source);
    }

    /// Asks for a resource.
    fn fetch_media(&self, node: NodeRef, url: Url, source: Option<NodeRef>) {
        let media = self.media(node);
        let ticket = media.ticket.get();
        let kind = if node.is_html(name::video) {
            "video"
        } else {
            "audio"
        };
        let start = url.fragment().and_then(fragment_start);
        let shared = attribute(node, name::crossorigin);
        let request = self
            .request(node.owner(), url, kind)
            .shared_with(shared.as_deref());
        let mut held: Vec<AnyGc> = vec![node.erase()];
        held.extend(source.map(|source| source.erase()));
        let number = self.fetch(request, held, move |web, held, outcome| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let media = web.media(node);
            if media.ticket.get() != ticket {
                return;
            }
            media.fetch.set(0);
            let response = outcome.ok().filter(|response| response.is_ok());
            let found = response.and_then(|response| {
                let found = probe(&response.body);
                let is_open = response.tainting != Tainting::Opaque;
                let is_known = is_open && response.body.starts_with(b"RIFF");
                *media.file.borrow_mut() = match is_known {
                    true => response.body.as_slice().into(),
                    false => Arc::default(),
                };
                found
            });
            let Some(found) = found else {
                match held.get(1) {
                    Some(source) => {
                        let source: NodeRef = unsafe { Gc::from_ptr(source.as_ptr().cast()) };
                        web.fail_source(node, source);
                    }
                    None => web.fail_media(node, BAD_FORMAT),
                }
                return;
            };
            media.found.set(Some(found));
            if let Some(start) = start {
                media.start.set(start);
            }
            web.advance_media(node, ticket, 0);
        });
        media.fetch.set(number);
    }

    /// Says that a `source` element cannot be used and goes on to the next.
    fn fail_source(&self, node: NodeRef, source: NodeRef) {
        let ticket = self.media(node).ticket.get();
        self.queue_task(vec![node.erase(), source.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let source: NodeRef = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            if web.media(node).ticket.get() != ticket {
                return;
            }
            event::fire_at(web, source, "error", 0);
            if web.media(node).ticket.get() == ticket {
                web.next_source(node);
            }
        });
    }

    /// Says that the resource of an element cannot be used.
    fn fail_media(&self, node: NodeRef, message: &'static str) {
        self.media_task(node, move |web, node, media| {
            let failure = Failure {
                code: UNSUPPORTED,
                message,
            };
            let error = web.in_realm(web.realm_for(node), || {
                web.new_platform(Interface::named("MediaError"), failure)
            });
            media.error.set(Some(error));
            media.code.set(UNSUPPORTED);
            media.network.set(NO_SOURCE);
            let waits = web.take_plays(node);
            if !waits.is_empty() {
                web.queue_plays(node, &[], waits, Some(NO_SUPPORT));
            }
            event::fire_at(web, node, "error", 0);
            web.release_media(node);
        });
    }

    /// Takes a loaded resource through the ready states, a task for each, so
    /// that what programs do in between comes first.
    fn advance_media(&self, node: NodeRef, ticket: u32, stage: u8) {
        self.queue_task(vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.enter_stage(node, ticket, stage);
        });
    }

    /// Does one step of [`Web::advance_media`].
    fn enter_stage(&self, node: NodeRef, ticket: u32, stage: u8) {
        let media = self.media(node);
        let is_same = || media.ticket.get() == ticket;
        if !is_same() {
            return;
        }
        let fire = |kind: &str| {
            if is_same() {
                event::fire_at(self, node, kind, 0);
            }
        };
        match stage {
            0 => fire("progress"),
            1 => {
                let Some(found) = media.found.get() else {
                    return;
                };
                media.duration.set(found.duration);
                fire("durationchange");
                if node.is_html(name::video) && found.width > 0 {
                    node.touch();
                    fire("resize");
                }
                if !is_same() {
                    return;
                }
                media.ready.set(HAVE_METADATA);
                let start = media.start.replace(0.0);
                if start > 0.0 {
                    self.seek_media(node, start);
                }
                fire("loadedmetadata");
                if is_same() {
                    self.time_marches(node, false);
                }
            }
            2 => {
                media.ready.set(HAVE_CURRENT_DATA);
                fire("loadeddata");
                self.release_media(node);
            }
            3 => {
                if self.is_loading_tracks(node) {
                    let wait = Duration::from_millis(5);
                    self.queue_timer(wait, 0, vec![node.erase()], move |web, held| {
                        let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                        web.enter_stage(node, ticket, 3);
                    });
                    return;
                }
                media.ready.set(HAVE_FUTURE_DATA);
                self.update_clock(node);
                fire("canplay");
                if is_same() && !media.paused.get() {
                    let waits = self.take_plays(node);
                    self.queue_plays(node, &["playing"], waits, None);
                }
            }
            4 => {
                media.ready.set(HAVE_ENOUGH_DATA);
                if media.can_autoplay.get() && media.paused.get() && has(node, name::autoplay) {
                    media.paused.set(false);
                    self.media_event(node, "play");
                    let waits = self.take_plays(node);
                    self.queue_plays(node, &["playing"], waits, None);
                    self.update_clock(node);
                }
                self.media_event(node, "canplaythrough");
            }
            _ => {
                media.network.set(IDLE);
                fire("suspend");
                return;
            }
        }
        if is_same() {
            self.advance_media(node, ticket, stage + 1);
        }
    }

    /// Starts or stops the clock as the state of an element says.
    fn update_clock(&self, node: NodeRef) {
        let media = self.media(node);
        media.stop_clock();
        let is_playing = !media.paused.get()
            && media.ready.get() >= HAVE_FUTURE_DATA
            && !media.seeking.get()
            && !is_ended(node, &media);
        if is_playing {
            media.since.set(Some(clock::now()));
            self.schedule_tick(node);
        }
        crate::audio::stream::follow(node, &media);
    }

    /// Looks at the clock again when something happens next.
    fn schedule_tick(&self, node: NodeRef) {
        let media = self.media(node);
        let at = media.now();
        let mut until = match media.duration.get() {
            duration if duration.is_finite() => duration - at,
            _ => f64::INFINITY,
        };
        for object in self.tracks_of(node) {
            let own = track(&object);
            if own.mode.get() == 0 {
                continue;
            }
            for object in &*own.cues.borrow() {
                let times = cue(object).own.borrow();
                for time in [times.start, times.end] {
                    if time > at {
                        until = until.min(time - at);
                    }
                }
            }
        }
        let rate = media.rate.get();
        let delay = match rate > 0.0 {
            true => (until / rate).clamp(0.001, TICK),
            false => TICK,
        };
        let run = media.clock.get();
        let delay = Duration::from_secs_f64(delay);
        self.queue_timer(delay, 0, vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            if web.media(node).clock.get() == run && web.global_for(node.owner()).is_some() {
                web.tick(node);
            }
        });
    }

    /// Follows the clock: cues, `timeupdate` and the end of the resource.
    fn tick(&self, node: NodeRef) {
        let media = self.media(node);
        let duration = media.duration.get();
        if !duration.is_finite() || media.now() < duration {
            self.time_marches(node, true);
            let is_due = media
                .told
                .get()
                .is_none_or(|told| clock::since(told) >= TOLD_EVERY);
            if is_due {
                media.told.set(Some(clock::now()));
                self.media_event(node, "timeupdate");
            }
            if media.since.get().is_some() {
                self.schedule_tick(node);
            }
            return;
        }
        media.stop_clock();
        media.put(duration);
        self.time_marches(node, true);
        if has(node, name::loop_) {
            media.put(0.0);
            media.last_time.set(0.0);
            self.media_event(node, "seeking");
            self.time_marches(node, false);
            self.media_event(node, "timeupdate");
            self.media_event(node, "seeked");
            if duration > 0.0 {
                self.update_clock(node);
            }
            return;
        }
        if media.paused.get() {
            self.media_event(node, "timeupdate");
        } else {
            media.paused.set(true);
            let waits = self.take_plays(node);
            self.queue_plays(node, &["timeupdate", "pause"], waits, Some(PAUSED));
        }
        self.media_event(node, "ended");
    }

    /// Changes the playback position.
    fn seek_media(&self, node: NodeRef, time: f64) {
        let media = self.media(node);
        if media.ready.get() == HAVE_NOTHING {
            media.start.set(time.max(0.0));
            return;
        }
        media.stop_clock();
        let mut to = time.max(0.0);
        if media.duration.get().is_finite() {
            to = to.min(media.duration.get());
        }
        media.put(to);
        media.seeking.set(true);
        let seek = media.seeks.get() + 1;
        media.seeks.set(seek);
        self.media_event(node, "seeking");
        self.media_task(node, move |web, node, media| {
            if media.seeks.get() != seek {
                return;
            }
            media.seeking.set(false);
            web.time_marches(node, false);
            event::fire_at(web, node, "timeupdate", 0);
            event::fire_at(web, node, "seeked", 0);
            if media.seeks.get() != seek {
                return;
            }
            let duration = media.duration.get();
            if duration.is_finite() && media.now() >= duration {
                web.tick(node);
            } else {
                web.update_clock(node);
            }
        });
    }

    /// Pauses playback the way `pause()` does.
    pub fn pause_media(&self, node: NodeRef) {
        let media = self.media(node);
        if media.network.get() == EMPTY {
            self.select_media(node);
        }
        media.can_autoplay.set(false);
        if !media.paused.get() {
            media.paused.set(true);
            self.update_clock(node);
            let waits = self.take_plays(node);
            self.queue_plays(node, &["timeupdate", "pause"], waits, Some(PAUSED));
        }
    }

    /// Returns a promise of playback that began.
    fn play_media(&self, node: NodeRef) -> Obj {
        let media = self.media(node);
        let promise = self.new_promise();
        if media.code.get() == UNSUPPORTED {
            self.refuse_play(promise, NO_SUPPORT);
            return promise;
        }
        media.waits.borrow_mut().push(promise);
        if media.network.get() == EMPTY {
            self.select_media(node);
        }
        self.resume_media(node);
        if is_ended(node, &media) {
            self.seek_media(node, 0.0);
        }
        if media.paused.get() {
            media.paused.set(false);
            self.media_event(node, "play");
            if media.ready.get() < HAVE_FUTURE_DATA {
                self.media_event(node, "waiting");
            } else {
                let waits = self.take_plays(node);
                self.queue_plays(node, &["playing"], waits, None);
            }
        } else if media.ready.get() >= HAVE_FUTURE_DATA {
            let waits = self.take_plays(node);
            self.queue_plays(node, &[], waits, None);
        }
        media.can_autoplay.set(false);
        self.update_clock(node);
        promise
    }

    /// Returns the text tracks of a media element in their order.
    pub fn tracks_of(&self, node: NodeRef) -> Vec<Obj> {
        let media = self.media(node);
        let mut all = media.element_tracks.borrow().clone();
        all.extend(media.own_tracks.borrow().iter().copied());
        all
    }

    /// Finds out which `track` elements came or went.
    fn sync_tracks(&self, node: NodeRef) {
        let media = self.media(node);
        let elements: Vec<NodeRef> = node.children().filter(|child| is_track(*child)).collect();
        let now: Vec<Obj> = elements.iter().map(|child| self.track_of(*child)).collect();
        let old = media.element_tracks.replace(now.clone());
        for object in &old {
            if !now.contains(object) {
                track(object).media.set(None);
                track(object).active.borrow_mut().clear();
                self.tell_tracks(node, "removetrack", *object);
            }
        }
        for (element, object) in elements.iter().zip(&now) {
            if !old.contains(object) {
                track(object).media.set(Some(node));
                self.tell_tracks(node, "addtrack", *object);
                self.schedule_track(*element);
            }
        }
    }

    /// Makes the cues active that the current position is in and tells about
    /// those that began or ended. Cues that were passed over are told about
    /// after normal playback.
    pub fn time_marches(&self, node: NodeRef, is_normal: bool) {
        let media = self.media(node);
        if media.ready.get() == HAVE_NOTHING {
            return;
        }
        let at = media.now();
        let last = media.last_time.replace(at);
        let mut events: Vec<(f64, usize, usize, bool, Obj)> = Vec::new();
        let mut changed: Vec<Obj> = Vec::new();
        let mut pauses = false;
        for (index, object) in self.tracks_of(node).into_iter().enumerate() {
            let own = track(&object);
            if own.mode.get() == 0 {
                continue;
            }
            let cues = own.cues.borrow().clone();
            let old = own.active.borrow().clone();
            let mut active = Vec::new();
            let before = events.len();
            for (order, shown) in cues.into_iter().enumerate() {
                let (start, end, stops) = {
                    let times = cue(&shown).own.borrow();
                    (times.start, times.end, times.pause_on_exit)
                };
                let was = old.contains(&shown);
                if start <= at && at < end {
                    active.push(shown);
                    if !was {
                        events.push((start, index, order, false, shown));
                    }
                } else if was {
                    events.push((end, index, order, true, shown));
                    pauses |= stops && is_normal;
                } else if is_normal && start >= last && start < at && end <= at {
                    events.push((start, index, order, false, shown));
                    events.push((start.max(end), index, order, true, shown));
                    pauses |= stops;
                }
            }
            *own.active.borrow_mut() = active;
            if events.len() > before {
                changed.push(object);
            }
        }
        if events.is_empty() {
            return;
        }
        events.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then((a.1, a.2, a.3).cmp(&(b.1, b.2, b.3)))
        });
        let mut told: Vec<(Obj, &'static str)> = events
            .into_iter()
            .map(|event| (event.4, if event.3 { "exit" } else { "enter" }))
            .collect();
        for object in changed {
            told.push((object, "cuechange"));
            if let Some(element) = track(&object).element() {
                told.push((self.wrapper(element), "cuechange"));
            }
        }
        media.pending.borrow_mut().extend(told);
        self.queue_task(vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let told = std::mem::take(&mut *web.media(node).pending.borrow_mut());
            let objects = List::from_vec(&web.heap, told.iter().map(|own| own.0).collect());
            web.in_realm(web.realm_for(node), || {
                for (object, (_, kind)) in objects.iter().zip(&told) {
                    event::fire(web, *object, kind, 0);
                }
            });
        });
        if pauses {
            self.pause_media(node);
        }
    }
}

/// Returns the state of the element an object stands for.
fn state(web: &Web, this: Obj) -> Gc<Media> {
    web.media(web.node(this))
}

/// Returns the number of a property of a `TimeRanges` part.
fn part(web: &Web, this: Obj, index: Value, pick: fn((f64, f64)) -> f64) -> Result {
    let parts = &data::<Ranges>(&this).expect("the object is ranges").0;
    let index = index.as_number().unwrap_or(0.0) as usize;
    match parts.get(index) {
        Some(part) => Ok(Value::number(pick(*part))),
        None => Err(crate::exotic::fail_index(web)),
    }
}

/// Returns a side of the picture of a video.
fn side(web: &Web, this: Obj, pick: fn(Probe) -> u32) -> Result {
    let media = state(web, this);
    let found = media
        .found
        .get()
        .filter(|_| media.ready.get() >= HAVE_METADATA);
    Ok(found.map_or(0, pick).into())
}

/// Changes the playback rate or the one to start with.
fn set_rate(web: &Web, this: Obj, value: Value, is_default: bool) -> Result {
    let node = web.node(this);
    let media = web.media(node);
    let rate = value.as_number().unwrap_or(1.0);
    if rate != 0.0 && !(0.0625..=16.0).contains(&rate) {
        let message = "The playback rate is not in the supported playback range.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let place = if is_default {
        &media.default_rate
    } else {
        &media.rate
    };
    if place.get() != rate {
        media.stop_clock();
        place.set(rate);
        web.update_clock(node);
        web.media_event(node, "ratechange");
    }
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLMediaElement",
        &[
            call("error", |web, this, _| {
                let error = state(web, this).error.get();
                Ok(error.map_or(Value::NULL, Value::from))
            }),
            call("currentSrc", |web, this, _| {
                let url = state(web, this).url.borrow().clone();
                Ok(web.text(&url))
            }),
            both(
                "srcObject",
                |web, this, _| Ok(state(web, this).object.get()),
                |web, this, args| {
                    state(web, this).object.set(args[0]);
                    web.load_media(web.node(this));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("networkState", |web, this, _| {
                Ok(u32::from(state(web, this).network.get()).into())
            }),
            call("readyState", |web, this, _| {
                Ok(u32::from(state(web, this).ready.get()).into())
            }),
            both(
                "preload",
                |web, this, _| {
                    let value = attribute(web.node(this), name::preload);
                    let shown = enumerated(this, "preload", value.as_deref()).flatten();
                    Ok(web.text(&shown.unwrap_or_default()))
                },
                |web, this, args| {
                    let value = web.string(args[0]);
                    web.set_attribute(web.node(this), name::preload, &value);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("buffered", |web, this, _| {
                let duration = state(web, this).duration.get();
                let is_there = duration.is_finite() && duration > 0.0;
                let parts = if is_there {
                    vec![(0.0, duration)]
                } else {
                    Vec::new()
                };
                Ok(ranges(web, parts))
            }),
            call("seekable", |web, this, _| {
                let duration = state(web, this).duration.get();
                let is_there = duration.is_finite() && duration > 0.0;
                let parts = if is_there {
                    vec![(0.0, duration)]
                } else {
                    Vec::new()
                };
                Ok(ranges(web, parts))
            }),
            call("played", |web, this, _| {
                let media = state(web, this);
                let mut parts = media.played.borrow().clone();
                if media.since.get().is_some() && media.now() > media.from.get() {
                    add_range(&mut parts, media.from.get(), media.now());
                }
                Ok(ranges(web, parts))
            }),
            call("load", |web, this, _| {
                web.load_media(web.node(this));
                Ok(Value::UNDEFINED)
            }),
            call("canPlayType", |web, _, args| {
                Ok(web.text(can_play(&web.string(args[0]))))
            }),
            call("seeking", |web, this, _| {
                Ok(state(web, this).seeking.get().into())
            }),
            both(
                "currentTime",
                |web, this, _| {
                    let media = state(web, this);
                    let time = match media.ready.get() {
                        HAVE_NOTHING => media.start.get(),
                        _ => media.now(),
                    };
                    Ok(Value::number(time))
                },
                |web, this, args| {
                    web.seek_media(web.node(this), args[0].as_number().unwrap_or(0.0));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("fastSeek", |web, this, args| {
                web.seek_media(web.node(this), args[0].as_number().unwrap_or(0.0));
                Ok(Value::UNDEFINED)
            }),
            call("duration", |web, this, _| {
                Ok(Value::number(state(web, this).duration.get()))
            }),
            call("paused", |web, this, _| {
                Ok(state(web, this).paused.get().into())
            }),
            call("ended", |web, this, _| {
                let node = web.node(this);
                Ok(is_ended(node, &web.media(node)).into())
            }),
            both(
                "defaultPlaybackRate",
                |web, this, _| Ok(Value::number(state(web, this).default_rate.get())),
                |web, this, args| set_rate(web, this, args[0], true),
            ),
            both(
                "playbackRate",
                |web, this, _| Ok(Value::number(state(web, this).rate.get())),
                |web, this, args| set_rate(web, this, args[0], false),
            ),
            both(
                "preservesPitch",
                |web, this, _| Ok(state(web, this).preserves_pitch.get().into()),
                |web, this, args| {
                    state(web, this).preserves_pitch.set(args[0] == Value::TRUE);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "volume",
                |web, this, _| Ok(Value::number(state(web, this).volume.get())),
                |web, this, args| {
                    let volume = args[0].as_number().unwrap_or(0.0);
                    if !(0.0..=1.0).contains(&volume) {
                        return Err(crate::exotic::fail_index(web));
                    }
                    if state(web, this).volume.replace(volume) != volume {
                        crate::audio::stream::tune(web.node(this), &state(web, this));
                        web.media_event(web.node(this), "volumechange");
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "muted",
                |web, this, _| Ok(state(web, this).muted.get().into()),
                |web, this, args| {
                    let is_muted = args[0] == Value::TRUE;
                    if state(web, this).muted.replace(is_muted) != is_muted {
                        crate::audio::stream::tune(web.node(this), &state(web, this));
                        web.media_event(web.node(this), "volumechange");
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("play", |web, this, _| {
                Ok(web.play_media(web.node(this)).into())
            }),
            call("pause", |web, this, _| {
                web.pause_media(web.node(this));
                Ok(Value::UNDEFINED)
            }),
            call("textTracks", |web, this, _| {
                let node = web.node(this);
                web.sync_tracks(node);
                Ok(web.track_list(node).into())
            }),
            call("addTextTrack", |web, this, args| {
                let node = web.node(this);
                let kind = web.string(args[0]);
                let label = web.string(args[1]);
                let language = web.string(args[2]);
                Ok(web.add_text_track(node, kind, label, language).into())
            }),
        ],
    ),
    (
        "HTMLVideoElement",
        &[
            call("videoWidth", |web, this, _| {
                side(web, this, |found| found.width)
            }),
            call("videoHeight", |web, this, _| {
                side(web, this, |found| found.height)
            }),
        ],
    ),
    (
        "MediaError",
        &[
            call("code", |_, this, _| {
                let failure = data::<Failure>(&this).expect("the object is an error");
                Ok(u32::from(failure.code).into())
            }),
            call("message", |web, this, _| {
                let failure = data::<Failure>(&this).expect("the object is an error");
                Ok(web.text(failure.message))
            }),
        ],
    ),
    (
        "TimeRanges",
        &[
            call("length", |_, this, _| {
                let parts = &data::<Ranges>(&this).expect("the object is ranges").0;
                Ok((parts.len() as u32).into())
            }),
            call("start", |web, this, args| {
                part(web, this, args[0], |part| part.0)
            }),
            call("end", |web, this, args| {
                part(web, this, args[0], |part| part.1)
            }),
        ],
    ),
];
