//! Sound and video. Files are loaded in parts and read as far as playback needs
//! it; a clock stands for playback, and pictures and sound are decoded beside
//! the page only while somebody can see or hear them. All states, events and
//! promises are those programs see in Chrome.

pub mod capabilities;
mod captions;
mod constraints;
pub mod controls;
mod cues;
pub mod devices;
pub mod inset;
mod load;
mod members;
pub mod play;
mod playlist;
mod projector;
pub mod recorder;
mod reel;
pub mod remote;
pub mod session;
pub mod source;
mod spans;
pub mod speaker;
mod stock;
pub mod stream;
mod tape;
pub mod view;
pub mod written;

use crate::idl::Interface;
use crate::web::Web;
use captions::Captions;
pub use captions::is_when;
use controls::{Controls, Hold};
use dom::{NodeRef, name};
use gc::{Gc, Marker, Trace, Weak};
use js::object::Obj;
use js::value::Value;
use load::Supply;
use media::Kind;
pub use members::CLASSES;
use paint::Surface;
use playlist::Show;
use projector::{Picture, Projector};
use reel::{Reel, Scout};
use source::Link;
use spans::Spans;
use speaker::{Relay, Speaker};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;
use stream::Queues;
use time::clock;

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
/// Playback can go on to the end.
const HAVE_ENOUGH_DATA: u16 = 4;
/// The code of the error about a source that cannot be loaded anymore.
const NETWORK: u16 = 2;
/// The code of the error about a source that cannot be decoded.
const DECODE: u16 = 3;
/// The code of the error about a source that cannot be used.
const UNSUPPORTED: u16 = 4;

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
    /// How the chosen file is loaded.
    supply: RefCell<Option<Supply>>,
    /// How the parts of a playlist are loaded, if it plays one.
    show: RefCell<Option<Rc<Show>>>,
    /// The `source` elements that were looked at.
    tried: RefCell<Vec<NodeRef>>,
    /// Whether another `source` element is waited for.
    is_waiting: Cell<bool>,
    /// What is played.
    reel: RefCell<Option<Arc<Reel>>>,
    /// The `MediaSource` it is attached to.
    link: RefCell<Option<Arc<Link>>>,
    /// The number notes about it name.
    number: Cell<u32>,
    /// How far pictures and sound were looked at.
    scouts: RefCell<[Scout; 2]>,
    /// Until when packets are there, in seconds.
    until: Cell<f64>,
    /// Until when pictures were there last, in microseconds.
    pictured: Cell<i64>,
    /// Whether `loadedmetadata` was fired.
    is_told: Cell<bool>,
    /// Whether the end of the last change of the position may be told.
    is_sought: Cell<bool>,
    /// Whether the element will be looked at again after some time.
    is_looking: Cell<bool>,
    /// Whether it may be heard, as it was played after the user did something.
    is_free: Cell<bool>,
    /// Whether `loadeddata` was fired.
    has_data: Cell<bool>,
    /// The width and height of the pictures at the position.
    size: Cell<(u32, u32)>,
    /// Decodes pictures.
    projector: RefCell<Option<Projector>>,
    /// The picture that was shown last and its pixels.
    shown: RefCell<Option<(Arc<Picture>, Arc<Surface>)>>,
    /// Whether the poster is shown instead of pictures.
    has_poster: Cell<bool>,
    /// Whether its poster waits for it to come near the view.
    is_deferred: Cell<bool>,
    /// Whether it came near the view while its poster waited.
    is_near: Cell<bool>,
    /// Plays the sound.
    speaker: RefCell<Option<Speaker>>,
    /// Plays a `MediaStream`.
    relay: RefCell<Option<Relay>>,
    /// Hands the sound to the streams that were made of the element.
    tap: RefCell<Option<Speaker>>,
    /// Hands the sound of the stream the element plays to them.
    tap_relay: RefCell<Option<Relay>>,
    /// The queues of those streams.
    taps: Queues,
    /// Those streams.
    captures: RefCell<Vec<Obj>>,
    /// The picture of the `MediaStream` that is shown and its number.
    still: RefCell<Option<(Arc<Surface>, u32)>>,
    /// The name of the device that is to play the sound.
    pub sink: RefCell<String>,
    /// How many seconds were played before playback started again, since the
    /// sound began.
    laps: Cell<f64>,
    /// How many pictures were shown.
    pictures: Cell<usize>,
    /// The number of the last function that waits for a picture.
    last_callback: Cell<u32>,
    /// The functions that wait for the next picture, by number.
    callbacks: RefCell<Vec<(u32, Value)>>,
    /// The time of the picture functions were told about last.
    presented: Cell<Option<i64>>,
    /// How many pictures functions could be told about.
    presentations: Cell<u32>,
    /// The latest position that was read since the clock was moved.
    reached: Cell<f64>,
    /// The position in seconds where the clock was started or stopped.
    position: Cell<f64>,
    /// When the clock was started, while it runs.
    since: Cell<Option<Instant>>,
    /// Where the part that is being played began.
    from: Cell<f64>,
    /// The number of the run of the clock.
    clock: Cell<u32>,
    /// When `timeupdate` was fired for playback last.
    told: Cell<Option<Instant>>,
    /// The parts that were played, in microseconds.
    played: RefCell<Spans>,
    /// Where playback begins once the resource is known.
    start: Cell<f64>,
    /// Where playback pauses once, as the address says.
    stop: Cell<f64>,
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
    /// Whether a program or the user decided that, so that the `muted`
    /// attribute no longer does.
    is_muted_chosen: Cell<bool>,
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
    /// The controls, if it shows them.
    controls: RefCell<Option<Rc<Controls>>>,
    /// The cues that are drawn, if there are any.
    captions: RefCell<Option<Rc<Captions>>>,
}

unsafe impl Trace for Media {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
        self.error.trace(marker);
        self.holds.trace(marker);
        if let Some(source) = self.supply.borrow().as_ref().and_then(|own| own.source) {
            source.trace(marker);
        }
        self.tried.borrow().trace(marker);
        self.waits.borrow().trace(marker);
        for (_, function) in &*self.callbacks.borrow() {
            function.trace(marker);
        }
        for (object, _) in &*self.pending.borrow() {
            object.trace(marker);
        }
        self.captures.borrow().trace(marker);
        self.list.trace(marker);
        self.element_tracks.borrow().trace(marker);
        self.own_tracks.borrow().trace(marker);
        if let Some(own) = &*self.controls.borrow() {
            own.trace(marker);
        }
        if let Some(own) = &*self.captions.borrow() {
            own.trace(marker);
        }
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        if let Some(link) = self.link.take() {
            link.detach();
        }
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
            supply: RefCell::new(None),
            show: RefCell::new(None),
            tried: RefCell::default(),
            is_waiting: Cell::new(false),
            reel: RefCell::new(None),
            link: RefCell::new(None),
            number: Cell::new(0),
            scouts: RefCell::default(),
            until: Cell::new(0.0),
            pictured: Cell::new(0),
            has_data: Cell::new(false),
            size: Cell::new((0, 0)),
            projector: RefCell::new(None),
            shown: RefCell::new(None),
            has_poster: Cell::new(true),
            is_deferred: Cell::new(false),
            is_near: Cell::new(false),
            speaker: RefCell::new(None),
            relay: RefCell::new(None),
            tap: RefCell::new(None),
            tap_relay: RefCell::new(None),
            taps: Queues::default(),
            captures: RefCell::default(),
            still: RefCell::new(None),
            sink: RefCell::default(),
            laps: Cell::new(0.0),
            is_told: Cell::new(false),
            is_sought: Cell::new(true),
            is_looking: Cell::new(false),
            is_free: Cell::new(false),
            last_callback: Cell::new(0),
            callbacks: RefCell::default(),
            presented: Cell::new(None),
            presentations: Cell::new(0),
            reached: Cell::new(0.0),
            pictures: Cell::new(0),
            position: Cell::new(0.0),
            since: Cell::new(None),
            from: Cell::new(0.0),
            clock: Cell::new(0),
            told: Cell::new(None),
            played: RefCell::default(),
            start: Cell::new(0.0),
            stop: Cell::new(f64::INFINITY),
            duration: Cell::new(f64::NAN),
            rate: Cell::new(1.0),
            default_rate: Cell::new(1.0),
            volume: Cell::new(1.0),
            muted: Cell::new(is_muted),
            is_muted_chosen: Cell::new(false),
            preserves_pitch: Cell::new(true),
            waits: RefCell::default(),
            last_time: Cell::new(0.0),
            pending: RefCell::default(),
            list: Cell::new(None),
            element_tracks: RefCell::default(),
            own_tracks: RefCell::default(),
            is_change_waiting: Cell::new(false),
            controls: RefCell::default(),
            captions: RefCell::default(),
        }
    }

    /// Reports whether nothing came for so long that `stalled` was fired.
    fn is_starved(&self) -> bool {
        let supply = self.supply.borrow();
        supply.as_ref().is_some_and(Supply::is_stalled)
    }

    /// Returns how loud it is played, from 0 to 1.
    pub fn loudness(&self) -> f32 {
        if self.muted.get() {
            0.0
        } else {
            self.volume.get() as f32
        }
    }

    /// Reports whether programs may see and hear what is played.
    pub fn is_clean(&self) -> bool {
        let supply = self.supply.borrow();
        supply.as_ref().is_none_or(|own| own.is_clean.get())
    }

    /// Returns how loud programs hear it, who hear nothing of other sites that
    /// did not allow it.
    fn audible(&self) -> f32 {
        if self.is_clean() {
            self.loudness()
        } else {
            0.0
        }
    }

    /// Returns what is played.
    fn reel(&self) -> Option<Arc<Reel>> {
        self.reel.borrow().clone()
    }

    /// Reports whether it plays a playlist.
    fn is_show(&self) -> bool {
        self.show.borrow().is_some()
    }

    /// Reports whether it plays a playlist to which more is added.
    fn is_live_show(&self) -> bool {
        self.show.borrow().as_ref().is_some_and(|own| own.is_live())
    }

    /// Returns the duration in seconds, or NaN.
    fn length(&self) -> f64 {
        let stock = self.link.borrow();
        let duration = stock.as_ref().and_then(|link| link.duration());
        duration.unwrap_or_else(|| self.duration.get())
    }

    /// Returns the position the clock shows, which may lie behind the end.
    fn passed(&self) -> f64 {
        let at = self.position.get();
        let Some(since) = self.since.get() else {
            return at;
        };
        let speaker = self.speaker.borrow();
        let heard = speaker.as_ref().and_then(Speaker::position);
        let now = match heard {
            Some(heard) => heard - self.laps.get(),
            None => at + clock::since(since).as_secs_f64() * self.rate.get(),
        };
        self.reached.set(now.max(self.reached.get()));
        self.reached.get()
    }

    /// Reports whether the position was changed by the program that runs, which
    /// has to be told about that first.
    fn is_seeking_early(&self) -> bool {
        self.seeking.get() && !self.is_sought.get()
    }

    /// Returns when the size of the pictures changes next.
    fn next_size(&self) -> Option<i64> {
        let now = spans::micros(self.now());
        let scouts = self.scouts.borrow();
        let mut sizes = scouts[0].reach.sizes.iter();
        sizes.find(|size| size.0 > now).map(|size| size.0)
    }

    /// Returns the current playback position in seconds.
    fn now(&self) -> f64 {
        let mut at = self.passed().min(self.until.get().max(self.position.get()));
        let length = self.length();
        if length.is_finite() {
            at = at.min(length);
        }
        at.max(0.0)
    }

    /// Notes what was played up to a position.
    fn note_played(&self, at: f64) {
        let from = self.from.replace(at);
        if at > from {
            let (from, at) = (spans::micros(from), spans::micros(at));
            self.played.borrow_mut().add(from, at, 1);
            let count = self.reel().map_or(0, |reel| reel.open().count(from..at));
            self.pictures.set(self.pictures.get() + count);
        }
    }

    /// Stops the clock and notes what was played.
    fn stop_clock(&self) {
        let at = self.now();
        if self.since.get().is_some() {
            self.note_played(at);
        }
        self.since.set(None);
        self.put(at);
        self.clock.set(self.clock.get() + 1);
    }

    /// Stops all that plays its sound.
    fn hush(&self) {
        self.speaker.take();
        self.relay.take();
        self.tap.take();
        self.tap_relay.take();
    }

    /// Moves the stopped clock to a position.
    fn put(&self, at: f64) {
        self.position.set(at);
        self.from.set(at);
        self.reached.set(at);
    }

    /// Lets everything look anew what there is at the position.
    fn look_anew(&self) {
        self.scouts.borrow_mut().iter_mut().for_each(Scout::forget);
        self.until.set(f64::INFINITY);
    }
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
    let duration = media.length();
    media.ready.get() >= HAVE_METADATA
        && duration.is_finite()
        && media.now() >= duration
        && !has(node, name::loop_)
}

/// Returns what `canPlayType` says about a type, as Chrome does.
pub fn can_play(kind: &str) -> &'static str {
    Kind::new(kind).answer().text()
}

/// The data of a `MediaError`.
struct Failure {
    /// What went wrong.
    code: u16,
    /// More about it.
    message: String,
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

/// Media elements and `MediaSource`s other threads may know, by number, and
/// `MediaStream`s. Elements and streams are only there as long as something else keeps them. Sources live as
/// long as the element that plays them, or as their address.
#[derive(Default)]
pub struct Known {
    /// The elements.
    nodes: RefCell<Vec<(u32, NodeRef)>>,
    /// The sources.
    sources: RefCell<Vec<(u32, Obj, Arc<Link>)>>,
    /// The streams.
    streams: RefCell<Vec<Obj>>,
    /// The `MediaStreamTrackProcessor`s.
    processors: RefCell<Vec<Obj>>,
    /// The `MediaRecorder`s that record, by the number of the recording.
    recorders: RefCell<Vec<(u32, Obj)>>,
    /// What the user holds in controls.
    pub hold: Hold,
    /// Whether controls and cues are being fitted to their videos.
    is_fitting: Cell<bool>,
}

unsafe impl Trace for Known {
    fn trace(&self, marker: &mut Marker) {
        self.hold.trace(marker);
        for (_, own) in &*self.recorders.borrow() {
            own.trace(marker);
        }
        marker.defer_weak(self);
    }
}

impl Weak for Known {
    fn propagate(&self, marker: &mut Marker) -> bool {
        let mut has_found = false;
        for (_, source, link) in &*self.sources.borrow() {
            let is_played = |number| match self.node(number) {
                Some(node) => marker.is_marked(node),
                None => false,
            };
            if !marker.is_marked(*source) && link.is_wanted(is_played) {
                marker.mark(*source);
                has_found = true;
            }
        }
        has_found
    }

    fn clear(&self, marker: &Marker) {
        self.nodes
            .borrow_mut()
            .retain(|(_, node)| marker.is_marked(*node));
        self.sources
            .borrow_mut()
            .retain(|(_, source, _)| marker.is_marked(*source));
        for own in [&self.streams, &self.processors] {
            own.borrow_mut().retain(|own| marker.is_marked(*own));
        }
    }
}

impl Known {
    /// Returns the element with a number.
    fn node(&self, number: u32) -> Option<NodeRef> {
        let nodes = self.nodes.borrow();
        nodes.iter().find(|own| own.0 == number).map(|own| own.1)
    }

    /// Returns the source with a number.
    fn source(&self, number: u32) -> Option<Obj> {
        let sources = self.sources.borrow();
        sources.iter().find(|own| own.0 == number).map(|own| own.1)
    }
}

/// What other threads, or other objects of the same one, tell about media.
pub enum Note {
    /// What an element plays changed.
    Changed(u32),
    /// Something can be appended to a source now.
    Opened(u32),
    /// No element plays a source anymore.
    Closed(u32),
    /// What an element plays cannot be decoded.
    Broken(u32),
    /// Something happened to a recording.
    Recorded(u32, tape::News),
}

/// Follows what was told.
pub fn follow(web: &Web, note: Note) {
    match note {
        Note::Changed(number) => {
            if let Some(node) = web.roots.players.node(number) {
                web.follow_reel(node);
            }
        }
        Note::Broken(number) => {
            if let Some(node) = web.roots.players.node(number) {
                web.break_media(node);
            }
        }
        Note::Recorded(number, news) => recorder::follow(web, number, news),
        Note::Opened(number) => {
            if let Some(object) = web.roots.players.source(number) {
                source::opened(web, object);
            }
        }
        Note::Closed(number) => {
            if let Some(object) = web.roots.players.source(number) {
                source::closed(web, object);
            }
        }
    }
}

impl Web {
    /// Takes whether an element makes sound from its `muted` attribute,
    /// unless a program or the user decided that already. Nothing is told of
    /// it.
    pub fn follow_muted(&self, node: NodeRef) {
        let media = self.media(node);
        let is_muted = has(node, name::muted);
        if !media.is_muted_chosen.get() && media.muted.replace(is_muted) != is_muted {
            self.tune_media(node);
        }
    }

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

    /// Reports whether a media element is in a state that selectors ask for.
    pub fn media_is(&self, node: NodeRef, state: css::State) -> bool {
        use css::State;
        let media = self.media(node);
        let is_waiting = !media.paused.get()
            && media.network.get() == LOADING
            && media.ready.get() <= HAVE_CURRENT_DATA;
        match state {
            State::Playing => !media.paused.get(),
            State::Paused => media.paused.get(),
            State::Seeking => media.seeking.get(),
            State::Muted => media.muted.get(),
            State::Buffering => is_waiting,
            State::Stalled => is_waiting && media.is_starved(),
            _ => false,
        }
    }

    /// Returns the number of a media element for notes.
    fn media_number(&self, node: NodeRef) -> u32 {
        let media = self.media(node);
        if media.number.get() == 0 {
            media.number.set(self.next_number());
            let own = (media.number.get(), node);
            self.roots.players.nodes.borrow_mut().push(own);
        }
        media.number.get()
    }

    /// Reports whether a node is in a shadow tree of the browser.
    pub fn is_browsers_part(&self, node: NodeRef) -> bool {
        !self.players().nodes.borrow().is_empty() && node.browsers_host().is_some()
    }

    /// Returns what is known about all media elements.
    fn players(&self) -> &Known {
        &self.roots.players
    }

    /// Returns the media elements in a document.
    pub fn players_in(&self, document: NodeRef) -> Vec<NodeRef> {
        let nodes = self.players().nodes.borrow();
        let own = nodes.iter().map(|own| own.1);
        own.filter(|node| node.owner() == document && crate::node::is_connected(*node))
            .collect()
    }

    /// Reports whether controls and cues of a document may have to be looked
    /// at, and that this is done now.
    pub fn begin_fitting(&self, document: NodeRef) -> bool {
        let known = self.players();
        if known.is_fitting.get() || known.nodes.borrow().is_empty() {
            return false;
        }
        let is_wanted = !self.players_in(document).is_empty();
        known.is_fitting.set(is_wanted);
        is_wanted
    }

    /// Lays out the documents with media elements, so that these have their
    /// controls and cues.
    pub fn settle_media(&self) {
        let nodes = self.players().nodes.borrow();
        let mut documents: Vec<NodeRef> = nodes.iter().map(|own| own.1.owner()).collect();
        drop(nodes);
        documents.dedup();
        for document in &*self.hold(documents) {
            let _ = self.view_of(*document);
        }
    }

    /// Ends what [`Web::begin_fitting`] began.
    pub fn end_fitting(&self) {
        self.players().is_fitting.set(false);
    }

    /// Makes the controls and cues of a document follow the state of their
    /// media elements, and the sizes these have in a view, if there is one.
    /// Returns whether anything changed.
    pub fn fit_media(&self, document: NodeRef, view: Option<&layout::View>) -> bool {
        let mut changed = false;
        for node in self.players_in(document) {
            changed |= match view {
                Some(view) => self.fit_controls(node, view) | self.fit_captions(node, view),
                None => self.refresh_controls(node) | self.refresh_captions(node),
            };
        }
        changed
    }
}
