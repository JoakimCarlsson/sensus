//! `MediaStream`s and their tracks: sound of nodes and elements, and pictures of
//! elements and canvases. Pictures are only looked at when somebody wants them.

use super::constraints::{self, Format};
use super::speaker::{Output, Relay};
use super::written::Written;
use crate::bind::{Class, NEW, both, call};
use crate::canvas::element_canvas;
use crate::event;
use crate::idl::Interface;
use crate::object::data;
use crate::shared::lock;
use crate::web::Web;
use audio::graph::remote::Queue;
use dom::{NodeRef, name};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use paint::Surface;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// The queues sound goes to.
pub type Queues = Arc<Mutex<Vec<Queue>>>;

/// How many pictures of a media element there are in a second, as Chrome says.
const ELEMENT_RATE: f64 = 30.0;
/// How many pictures of a canvas there are in a second if nothing else is said.
const CANVAS_RATE: f64 = 60.0;

/// Where a track comes from.
pub enum Source {
    /// A node of Web Audio with the rate of its context.
    Node(Queues, u32),
    /// The sound of a media element.
    Sound(Queues),
    /// The pictures of a media element.
    Pictures(NodeRef),
    /// A canvas with the most pictures in a second; for 0 a program asks for
    /// each.
    Canvas(NodeRef, f64),
    /// What a program writes.
    Written(Written),
}

/// What all copies of a track share.
pub struct Feed {
    /// Its name for people.
    label: String,
    /// Its name as a device.
    device: String,
    /// Where it comes from.
    pub source: Source,
    /// The width and height of its pictures when it was made.
    size: (u32, u32),
}

impl Feed {
    /// Describes where a track comes from. Pictures have a size.
    pub fn new(source: Source, size: (u32, u32)) -> Rc<Feed> {
        let (label, device) = match &source {
            Source::Node(..) => (
                "MediaStreamAudioDestinationNode".to_owned(),
                format!("WebAudio-{}", crate::random::uuid()),
            ),
            Source::Canvas(..) => {
                let mut bytes = [0; 64];
                crate::random::fill(&mut bytes);
                let own = crate::coding::to_base64(&bytes);
                (own.clone(), own)
            }
            _ => {
                let own = crate::random::uuid();
                (own.clone(), own)
            }
        };
        Rc::new(Feed {
            label,
            device,
            source,
            size,
        })
    }

    /// Reports whether it has pictures rather than sound.
    pub fn is_video(&self) -> bool {
        match &self.source {
            Source::Pictures(_) | Source::Canvas(..) => true,
            Source::Written(own) => own.is_video,
            Source::Node(..) | Source::Sound(_) => false,
        }
    }

    /// Returns how many pictures there are in a second at most.
    fn rate(&self) -> f64 {
        match &self.source {
            Source::Canvas(_, rate) => *rate,
            _ => ELEMENT_RATE,
        }
    }
}

/// The last picture of a track.
struct Shown {
    /// The picture as it came.
    raw: Arc<Surface>,
    /// The picture in the size that is wanted.
    picture: Arc<Surface>,
    /// How often the canvas had changed.
    change: u32,
    /// When it was taken.
    at: Instant,
}

/// The data of a `MediaStreamTrack`.
pub(super) struct Track {
    /// Its name.
    id: String,
    /// Where it comes from.
    pub(super) feed: Rc<Feed>,
    /// The queues that play it.
    queues: RefCell<Vec<Queue>>,
    /// Whether a program lets it be heard or seen.
    pub(super) is_enabled: Cell<bool>,
    /// Whether it ended.
    pub(super) is_over: Cell<bool>,
    /// Whether nothing may be heard or seen as it comes from another site.
    is_muted: bool,
    /// What a program says about its content.
    hint: RefCell<String>,
    /// The constraints a program gave.
    constraints: Cell<Value>,
    /// What became of its pictures through that.
    format: Cell<Option<Format>>,
    /// The last picture.
    shown: RefCell<Option<Shown>>,
    /// How many pictures there were.
    pub(super) count: Cell<u32>,
    /// Whether a program asked for a picture.
    is_wanted: Cell<bool>,
    /// Whether its picture is being looked for.
    is_busy: Cell<bool>,
}

unsafe impl Trace for Track {
    fn trace(&self, marker: &mut Marker) {
        self.constraints.trace(marker);
        if let Source::Pictures(node) | Source::Canvas(node, _) = &self.feed.source {
            node.trace(marker);
        }
        if let Source::Written(own) = &self.feed.source {
            own.trace(marker);
        }
    }
}

impl Track {
    /// Makes a queue that plays the track, if it has sound.
    pub(super) fn listen(&self) -> Option<Queue> {
        let from = match &self.feed.source {
            Source::Node(from, _) | Source::Sound(from) => from,
            Source::Written(own) if !own.is_video => &own.queues,
            _ => return None,
        };
        let queue = Queue::default();
        let mut own = self.queues.borrow_mut();
        own.retain(|queue| queue.users() > 2);
        own.push(queue.clone());
        drop(own);
        lock(from).push(queue.clone());
        self.tune();
        Some(queue)
    }

    /// Makes queues silent if the track is.
    fn tune(&self) {
        let is_heard = self.is_enabled.get() && !self.is_over.get() && !self.is_muted;
        for queue in &*self.queues.borrow() {
            queue.set_volume(f32::from(u8::from(is_heard)));
        }
    }

    /// Returns a picture that is newer than the last one, and how often the
    /// canvas had changed.
    fn fresh(&self, web: &Web) -> Option<(Arc<Surface>, u32)> {
        let shown = self.shown.borrow();
        let is_early = |rate: f64| {
            let last = shown.as_ref().map(|own| own.at.elapsed().as_secs_f64());
            last.is_some_and(|passed| passed * rate < 0.95)
        };
        let limit = self.format.get().map(|own| own.rate);
        match &self.feed.source {
            Source::Canvas(node, rate) => {
                let canvas = element_canvas(web, *node);
                let change = canvas.changes();
                let is_same = shown.as_ref().is_some_and(|own| own.change == change);
                let is_due = match *rate == 0.0 {
                    true => self.is_wanted.take() || shown.is_none(),
                    false => !is_same && !is_early(limit.unwrap_or(*rate)),
                };
                let (width, height) = canvas.size();
                if change == 0 || !is_due || width * height == 0 || !canvas.is_clean.get() {
                    return None;
                }
                Some((canvas.snapshot(), change))
            }
            Source::Pictures(node) => {
                if limit.is_some_and(is_early) {
                    return None;
                }
                let surface = web.video_surface(*node)?;
                let surface = match self.is_muted {
                    true if shown.is_some() => return None,
                    true => black((surface.width, surface.height)),
                    false => surface,
                };
                let is_same = shown
                    .as_ref()
                    .is_some_and(|own| Arc::ptr_eq(&own.raw, &surface));
                (!is_same).then_some((surface, 0))
            }
            Source::Written(own) => {
                let (surface, change) = own.last()?;
                let is_same = shown.as_ref().is_some_and(|own| own.change == change);
                let is_due = !is_same && !limit.is_some_and(is_early);
                is_due.then_some((surface, change))
            }
            Source::Node(..) | Source::Sound(_) => None,
        }
    }

    /// Returns its last picture as it is to be seen, if there is one.
    pub(super) fn last(&self) -> Option<Arc<Surface>> {
        let shown = self.shown.borrow();
        let picture = &shown.as_ref()?.picture;
        Some(match self.is_enabled.get() {
            true => Arc::clone(picture),
            false => black((picture.width, picture.height)),
        })
    }

    /// Looks whether there is a new picture.
    pub(super) fn look(&self, web: &Web) {
        if self.is_over.get() || self.is_busy.replace(true) {
            return;
        }
        if let Some((raw, change)) = self.fresh(web) {
            *self.shown.borrow_mut() = Some(Shown {
                picture: self.fitted(&raw),
                raw,
                change,
                at: Instant::now(),
            });
            self.count.set(self.count.get() + 1);
        }
        self.is_busy.set(false);
    }

    /// Returns a picture in the size that is wanted: the middle of it, scaled.
    fn fitted(&self, raw: &Arc<Surface>) -> Arc<Surface> {
        let Some(format) = self.format.get().filter(|own| own.is_scaled) else {
            return Arc::clone(raw);
        };
        let (width, height) = format.size;
        if (width, height) == (raw.width, raw.height) {
            return Arc::clone(raw);
        }
        let scale = (f64::from(raw.width) / f64::from(width.max(1)))
            .min(f64::from(raw.height) / f64::from(height.max(1)));
        let side = |own: u32, most: u32| ((f64::from(own) * scale).round() as u32).clamp(1, most);
        let (wide, high) = (side(width, raw.width), side(height, raw.height));
        let (left, top) = ((raw.width - wide) / 2, (raw.height - high) / 2);
        let mut part = Surface::new(wide, high);
        for y in 0..high {
            let start = (top + y) as usize * raw.width as usize + left as usize;
            let row = &raw.pixels[start..start + wide as usize];
            part.row_mut(y).copy_from_slice(row);
        }
        Arc::new(crate::pixels::resized(
            &Arc::new(part),
            width.max(1),
            height.max(1),
            true,
        ))
    }

    /// Returns the size its pictures have now.
    fn size(&self, web: &Web) -> (u32, u32) {
        if let Some(format) = self.format.get().filter(|own| own.is_scaled) {
            return format.size;
        }
        match &self.feed.source {
            Source::Canvas(node, _) => element_canvas(web, *node).size(),
            Source::Written(own) => own.size(),
            _ => self.feed.size,
        }
    }
}

/// Makes a black picture.
pub(super) fn black((width, height): (u32, u32)) -> Arc<Surface> {
    let mut made = Surface::new(width, height);
    made.pixels.fill([0, 0, 0, 255]);
    Arc::new(made)
}

/// The data of a `MediaStream`.
struct Stream {
    /// The window it belongs to.
    global: Obj,
    /// Its name.
    id: String,
    /// The tracks.
    tracks: RefCell<Vec<Obj>>,
    /// Whether one of them did not end.
    is_active: Cell<bool>,
}

unsafe impl Trace for Stream {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.tracks.borrow().trace(marker);
    }
}

/// Returns the data of a track.
pub(super) fn track(object: &Obj) -> &Track {
    data::<Track>(object).expect("the interface was checked")
}

/// Returns the data of a stream.
fn stream(object: &Obj) -> &Stream {
    data::<Stream>(object).expect("the interface was checked")
}

/// Makes a track, which is muted if it comes from another site.
pub fn new_track(web: &Web, feed: Rc<Feed>, is_muted: bool) -> Obj {
    let interface = Interface::named(match &feed.source {
        Source::Canvas(..) => "CanvasCaptureMediaStreamTrack",
        _ => "MediaStreamTrack",
    });
    let proto = web.proto_of_interface(interface);
    new_track_with(web, proto, interface, feed, is_muted)
}

/// Makes a track of an interface with a prototype.
pub(super) fn new_track_with(
    web: &Web,
    proto: Obj,
    interface: Interface,
    feed: Rc<Feed>,
    is_muted: bool,
) -> Obj {
    let made = Track {
        id: crate::random::uuid(),
        feed,
        queues: RefCell::default(),
        is_enabled: Cell::new(true),
        is_over: Cell::new(false),
        is_muted,
        hint: RefCell::default(),
        constraints: Cell::new(Value::UNDEFINED),
        format: Cell::new(None),
        shown: RefCell::default(),
        count: Cell::new(0),
        is_wanted: Cell::new(false),
        is_busy: Cell::new(false),
    };
    let made = web.new_platform_with(proto, interface, made);
    if let Source::Written(own) = &track(&made).feed.source {
        own.add(made);
    }
    made
}

/// Makes a copy of a track, which ends by itself.
fn copy_track(web: &Web, object: &Obj) -> Obj {
    let own = track(object);
    let made = new_track(web, Rc::clone(&own.feed), own.is_muted);
    let copy = track(&made);
    copy.is_enabled.set(own.is_enabled.get());
    copy.is_over.set(own.is_over.get());
    copy.hint.borrow_mut().clone_from(&own.hint.borrow());
    copy.constraints.set(own.constraints.get());
    copy.format.set(own.format.get());
    made
}

/// Makes a stream without tracks.
pub fn new_stream(web: &Web, proto: Option<Obj>) -> Obj {
    let interface = Interface::named("MediaStream");
    let made = Stream {
        global: web.realm().global,
        id: crate::random::uuid(),
        tracks: RefCell::default(),
        is_active: Cell::new(false),
    };
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    let made = web.new_platform_with(proto, interface, made);
    web.roots.players.streams.borrow_mut().push(made);
    made
}

/// Adds a track to a new stream unless it is there, which nobody is told.
pub fn put_track(this: &Obj, own: Obj) {
    let to = stream(this);
    let mut tracks = to.tracks.borrow_mut();
    if !tracks.contains(&own) {
        tracks.push(own);
        to.is_active
            .set(to.is_active.get() || !track(&own).is_over.get());
    }
}

/// Fires an event at a stream in a task, about a track if there is one.
fn tell(web: &Web, this: Obj, kind: &'static str, own: Option<Obj>) {
    let mut held = vec![stream(&this).global.erase(), this.erase()];
    held.extend(own.map(|own| own.erase()));
    web.queue_task(held, move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let this: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let Some(scope) = web.scope_of(global).filter(|_| !web.is_gone(global)) else {
            return;
        };
        web.in_realm(scope.realm(), || match held.get(2) {
            None => {
                event::fire(web, this, kind, 0);
            }
            Some(own) => {
                let own: Obj = unsafe { Gc::from_ptr(own.as_ptr().cast()) };
                let interface = Interface::named("MediaStreamTrackEvent");
                let made = event::new_event(web, interface, kind, 0, &[("track", own.into())]);
                event::dispatch(web, this, made);
            }
        });
    });
}

/// Follows a change of the tracks of a stream or of one of them.
fn follow(web: &Web, this: Obj) {
    let own = stream(&this);
    let is_active = is_live(&this) == Some(true);
    if own.is_active.replace(is_active) != is_active {
        let kind = if is_active { "active" } else { "inactive" };
        tell(web, this, kind, None);
    }
    web.stream_changed(this);
    web.notice_tracks(this);
}

/// Adds a track to a stream as the browser itself does, which programs are told.
fn give_track(web: &Web, this: Obj, own: Obj) {
    let is_new = !stream(&this).tracks.borrow().contains(&own);
    if is_new {
        stream(&this).tracks.borrow_mut().push(own);
        tell(web, this, "addtrack", Some(own));
        follow(web, this);
    }
}

/// Ends tracks and tells the streams that have them.
pub(super) fn end_tracks(web: &Web, gone: &[Obj]) {
    for own in gone {
        track(own).is_over.set(true);
        track(own).tune();
    }
    web.end_processors(gone);
    let streams = web.roots.players.streams.borrow().clone();
    for one in streams {
        let has_some = {
            let tracks = stream(&one).tracks.borrow();
            tracks.iter().any(|own| gone.contains(own))
        };
        if has_some {
            follow(web, one);
        }
    }
}

/// Ends all tracks of a stream and takes them away, which programs are told.
fn empty(web: &Web, this: Obj) {
    let gone = sorted(&this);
    end_tracks(web, &gone);
    stream(&this).tracks.borrow_mut().clear();
    for own in gone {
        tell(web, this, "removetrack", Some(own));
    }
}

/// Reports whether an object is a `MediaStream` with a track that did not end.
/// Returns nothing if it is something else.
pub fn is_live(object: &Obj) -> Option<bool> {
    let tracks = data::<Stream>(object)?.tracks.borrow();
    Some(tracks.iter().any(|own| !track(own).is_over.get()))
}

/// Returns the tracks of a stream, those with sound first.
fn sorted(this: &Obj) -> Vec<Obj> {
    let mut all = stream(this).tracks.borrow().clone();
    all.sort_by_key(|own| track(own).feed.is_video());
    all
}

/// Returns the first track with pictures of a stream, one that did not end if
/// there is one.
fn first_video(this: &Obj) -> Option<Obj> {
    let tracks = data::<Stream>(this)?.tracks.borrow();
    let of_kind = || tracks.iter().filter(|own| track(own).feed.is_video());
    let live = of_kind().find(|own| !track(own).is_over.get());
    live.or(of_kind().next()).copied()
}

/// Reports whether a stream has a track with sound that did not end.
pub fn has_sound(this: &Obj) -> bool {
    data::<Stream>(this).is_some_and(|own| {
        let tracks = own.tracks.borrow();
        let mut tracks = tracks.iter().map(track);
        tracks.any(|own| !own.feed.is_video() && !own.is_over.get())
    })
}

/// Reports whether a stream has a track with pictures that did not end.
pub fn has_pictures(this: &Obj) -> bool {
    first_video(this).is_some_and(|own| !track(&own).is_over.get())
}

/// Returns the picture a stream shows now and how many there were before, or
/// nothing if there was none yet.
pub fn picture(web: &Web, this: &Obj) -> Option<(Arc<Surface>, u32)> {
    track_picture(web, &first_video(this)?)
}

/// Returns the tracks of a stream in the order in which they were added.
pub fn tracks_of(this: &Obj) -> Vec<Obj> {
    stream(this).tracks.borrow().clone()
}

/// Returns the first of some tracks that has pictures or sound and did not end.
pub fn first_live(tracks: &[Obj], is_video: bool) -> Option<Obj> {
    let is_it = |own: &&Obj| {
        let own = track(own);
        own.feed.is_video() == is_video && !own.is_over.get()
    };
    tracks.iter().find(is_it).copied()
}

/// Returns a queue with the sound of a track that has some, with its rate if that
/// is always the same.
pub fn listen(own: &Obj) -> Option<(Queue, Option<u32>)> {
    let own = track(own);
    let rate = match own.feed.source {
        Source::Node(_, rate) => Some(rate),
        _ => None,
    };
    Some((own.listen()?, rate))
}

/// Returns the picture a track shows now and how many there were before, or
/// nothing if there was none yet.
pub fn track_picture(web: &Web, object: &Obj) -> Option<(Arc<Surface>, u32)> {
    let own = track(object);
    own.look(web);
    Some((own.last()?, own.count.get()))
}

/// Returns the time of the picture a stream shows in seconds, if a program wrote
/// it.
pub fn picture_time(this: &Obj) -> Option<f64> {
    match &track(&first_video(this)?).feed.source {
        Source::Written(own) => Some(own.time()),
        _ => None,
    }
}

/// Plays the sound of a stream from now on, as loud as given.
pub fn relay(object: &Obj, output: Output, volume: f32) -> Option<Relay> {
    let tracks = data::<Stream>(object)?.tracks.borrow();
    let queues: Vec<Queue> = tracks
        .iter()
        .filter_map(|own| track(own).listen())
        .collect();
    (!queues.is_empty()).then(|| Relay::new(queues, output, volume))?
}

/// Returns a queue with the sound of the first track of a stream that has some.
pub fn first_sound(this: &Obj) -> Option<Queue> {
    let mut tracks = sorted(this);
    tracks.retain(|own| !track(own).feed.is_video());
    tracks.sort_by(|a, b| track(a).id.cmp(&track(b).id));
    track(tracks.first()?).listen()
}

impl Web {
    /// Gives a stream the tracks of what an element plays. Programs are told
    /// unless the stream is new.
    fn fill_capture(&self, node: NodeRef, to: Obj, is_new: bool) {
        let media = self.media(node);
        let add = |own: Obj| match is_new {
            true => put_track(&to, own),
            false => give_track(self, to, own),
        };
        let (has_pictures, has_sound, size) = if let Some(from) = self.stream_of(node) {
            if !is_new {
                empty(self, to);
            }
            let is_video = node.is_html(name::video);
            (
                is_video && has_pictures(&from),
                has_sound(&from),
                media.size.get(),
            )
        } else {
            let Some(reel) = media.reel() else { return };
            let content = reel.open();
            (
                content.has(super::stock::Side::Pictures),
                content.has(super::stock::Side::Sound),
                content
                    .size(0, &media.scouts.borrow()[0])
                    .unwrap_or_default(),
            )
        };
        let is_muted = !media.is_clean();
        if has_pictures {
            let feed = Feed::new(Source::Pictures(node), size);
            add(new_track(self, feed, is_muted));
        }
        if has_sound {
            let feed = Feed::new(Source::Sound(Arc::clone(&media.taps)), (0, 0));
            add(new_track(self, feed, is_muted));
        }
    }

    /// Gives the streams that were made of an element the tracks of what it
    /// plays now.
    pub(super) fn feed_captures(&self, node: NodeRef) {
        let captures = self.media(node).captures.borrow().clone();
        if !captures.is_empty() {
            self.in_realm(self.realm_for(node), || {
                for one in captures {
                    self.fill_capture(node, one, false);
                }
            });
        }
    }

    /// Ends the tracks of the streams that were made of an element, as it was
    /// played to its end.
    pub(super) fn end_captures(&self, node: NodeRef) {
        let captures = self.media(node).captures.borrow().clone();
        for one in captures {
            empty(self, one);
        }
    }

    /// Returns the stream an element plays, if it plays one.
    pub(super) fn stream_of(&self, node: NodeRef) -> Option<Obj> {
        let media = self.media(node);
        let object = media.object.get().as_object()?;
        data::<Stream>(&object).is_some().then_some(object)
    }
}

/// Does what `captureStream` of a media element does.
fn capture_element(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    let media = web.media(node);
    if !media.is_clean() {
        let message = "Cannot capture from element with cross-origin data";
        return Err(web.fail_dom("SecurityError", message));
    }
    let made = new_stream(web, None);
    if media.ready.get() >= super::HAVE_METADATA {
        web.fill_capture(node, made, true);
    }
    media.captures.borrow_mut().push(made);
    web.start_tap(node);
    Ok(made.into())
}

/// Does what `captureStream` of a canvas does.
fn capture_canvas(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let canvas = element_canvas(web, node);
    let rate = args[0].as_number();
    if rate.is_some_and(|rate| rate < 0.0) {
        let message = "Given frame rate is not supported.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    if !canvas.is_clean.get() {
        return Err(web.fail_dom("SecurityError", "Canvas is not origin-clean."));
    }
    let source = Source::Canvas(node, rate.unwrap_or(CANVAS_RATE));
    let made = new_stream(web, None);
    let feed = Feed::new(source, canvas.size());
    put_track(&made, new_track(web, feed, false));
    Ok(made.into())
}

/// Returns tracks as an array.
fn array(web: &Web, all: Vec<Obj>) -> Result {
    let all: Vec<Value> = all.into_iter().map(Value::from).collect();
    Ok(web.new_array(&all).into())
}

/// Returns the tracks of a stream with sound or pictures as an array.
fn of_kind(web: &Web, this: Obj, is_video: bool) -> Result {
    let mut all = stream(&this).tracks.borrow().clone();
    all.retain(|own| track(own).feed.is_video() == is_video);
    array(web, all)
}

/// Makes a stream for a program: an empty one, or one with the tracks of another
/// one or of a list.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let made = new_stream(web, Some(proto));
    if let Some(from) = args.first().and_then(|from| from.as_object()) {
        let all = match data::<Stream>(&from) {
            Some(from) => from.tracks.borrow().clone(),
            None => {
                let all = from.dense().iter();
                all.filter_map(|own| own.as_object()).collect()
            }
        };
        all.into_iter().for_each(|own| put_track(&made, own));
    }
    Ok(made.into())
}

/// Returns what a track is like now.
fn settings(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = track(&this);
    let device = ("deviceId", web.text(&own.feed.device));
    if own.is_over.get() {
        return Ok(web.object_with(&[device]).into());
    }
    let bits = ("sampleSize", 16u32.into());
    let made = match &own.feed.source {
        Source::Node(_, rate) => web.object_with(&[
            ("channelCount", 2u32.into()),
            device,
            ("latency", Value::number(0.01)),
            ("sampleRate", (*rate).into()),
            bits,
        ]),
        Source::Written(written) if written.is_video && written.last().is_none() => {
            let mode = web.text(constraints::MODES[0]);
            web.object_with(&[device, ("resizeMode", mode)])
        }
        _ if !own.feed.is_video() => web.object_with(&[device, bits]),
        _ => {
            let (width, height) = own.size(web);
            let format = own.format.get();
            let rate = format.map_or(own.feed.rate(), |own| own.rate);
            let is_scaled = format.is_some_and(|own| own.is_scaled);
            let ratio = f64::from(width) / f64::from(height.max(1));
            web.object_with(&[
                ("aspectRatio", Value::number(ratio)),
                device,
                ("frameRate", Value::number(rate)),
                ("height", height.into()),
                (
                    "resizeMode",
                    web.text(constraints::MODES[usize::from(is_scaled)]),
                ),
                ("width", width.into()),
            ])
        }
    };
    Ok(made.into())
}

/// Returns what a track can be like.
fn capabilities(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = track(&this);
    if let Source::Written(written) = &own.feed.source {
        return Ok(written.capabilities(web));
    }
    let device = ("deviceId", web.text(&own.feed.device));
    let range = |max: f64, min: f64| -> Value {
        let ends = [("max", Value::number(max)), ("min", Value::number(min))];
        web.object_with(&ends).into()
    };
    if !own.feed.is_video() {
        let never = || -> Value { web.new_array(&[Value::FALSE]).into() };
        let made = web.object_with(&[
            ("autoGainControl", never()),
            device,
            ("echoCancellation", never()),
            ("noiseSuppression", never()),
            ("sampleSize", range(16.0, 16.0)),
            ("voiceIsolation", never()),
        ]);
        return Ok(made.into());
    }
    let (width, height) = (f64::from(own.feed.size.0), f64::from(own.feed.size.1));
    let modes = constraints::MODES.map(|mode| web.text(mode));
    let made = web.object_with(&[
        ("aspectRatio", range(width, 1.0 / height.max(1.0))),
        device,
        ("facingMode", web.new_array(&[]).into()),
        ("frameRate", range(own.feed.rate(), 0.0)),
        ("height", range(height, 1.0)),
        ("resizeMode", web.new_array(&modes).into()),
        ("width", range(width, 1.0)),
    ]);
    Ok(made.into())
}

/// Lets a track fit constraints as well as it can, or tells which it cannot.
fn constrain(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = track(&this);
    if own.is_over.get() {
        return Ok(Value::UNDEFINED);
    }
    let result = match own.feed.is_video() {
        true => {
            let size = match &own.feed.source {
                Source::Canvas(node, _) => element_canvas(web, *node).size(),
                Source::Written(own) => own.size(),
                _ => own.feed.size,
            };
            constraints::fit(web, args[0], size, own.feed.rate(), &own.feed.device)
        }
        false => constraints::check_sound(web, args[0], &own.feed.device).map(|()| None),
    };
    match result {
        Ok(format) => {
            own.constraints.set(args[0]);
            if format.is_some() {
                own.format.set(format);
                let raw = own.shown.borrow().as_ref().map(|own| Arc::clone(&own.raw));
                if let (Some(raw), Some(shown)) = (raw, &mut *own.shown.borrow_mut()) {
                    shown.picture = own.fitted(&raw);
                }
            }
            Ok(Value::UNDEFINED)
        }
        Err(name) => {
            let proto = web.proto_of_interface(Interface::named("OverconstrainedError"));
            let message = web.text("Cannot satisfy constraints");
            let error = crate::error::new_constraint_error(web, proto, web.text(name), message)?;
            Err(web.throw(error.into()))
        }
    }
}

/// Changes what a program says about the content of a track, if that is a known
/// word for its kind.
fn set_hint(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = track(&this);
    let hint = web.string(args[0]);
    let known: &[&str] = match own.feed.is_video() {
        true => &["", "motion", "detail", "text"],
        false => &["", "speech", "speech-recognition", "music"],
    };
    if known.contains(&hint.as_str()) {
        *own.hint.borrow_mut() = hint;
    }
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "MediaStream",
        &[
            call(NEW, construct),
            call("id", |web, this, _| Ok(web.text(&stream(&this).id))),
            call("active", |_, this, _| {
                Ok(stream(&this).is_active.get().into())
            }),
            call("getTracks", |web, this, _| array(web, sorted(&this))),
            call("getAudioTracks", |web, this, _| of_kind(web, this, false)),
            call("getVideoTracks", |web, this, _| of_kind(web, this, true)),
            call("getTrackById", |web, this, args| {
                let id = web.string(args[0]);
                let tracks = stream(&this).tracks.borrow();
                let found = tracks.iter().find(|own| track(own).id == id);
                Ok(found.map_or(Value::NULL, |own| (*own).into()))
            }),
            call("addTrack", |web, this, args| {
                let own = args[0].as_object().expect("it was converted");
                if !stream(&this).tracks.borrow().contains(&own) {
                    stream(&this).tracks.borrow_mut().push(own);
                    follow(web, this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("removeTrack", |web, this, args| {
                let own = args[0].as_object().expect("it was converted");
                stream(&this).tracks.borrow_mut().retain(|one| *one != own);
                follow(web, this);
                Ok(Value::UNDEFINED)
            }),
            call("clone", |web, this, _| {
                let made = new_stream(web, None);
                let all = stream(&this).tracks.borrow().clone();
                for own in &all {
                    put_track(&made, copy_track(web, own));
                }
                Ok(made.into())
            }),
        ],
    ),
    (
        "MediaStreamTrack",
        &[
            call("kind", |web, this, _| {
                let is_video = track(&this).feed.is_video();
                Ok(web.text(if is_video { "video" } else { "audio" }))
            }),
            call("id", |web, this, _| Ok(web.text(&track(&this).id))),
            call("label", |web, this, _| {
                Ok(web.text(&track(&this).feed.label))
            }),
            both(
                "enabled",
                |_, this, _| Ok(track(&this).is_enabled.get().into()),
                |_, this, args| {
                    let own = track(&this);
                    if own.is_enabled.replace(args[0] == Value::TRUE) != own.is_enabled.get() {
                        own.count.set(own.count.get() + 1);
                    }
                    own.tune();
                    Ok(Value::UNDEFINED)
                },
            ),
            call("muted", |_, this, _| Ok(track(&this).is_muted.into())),
            both(
                "contentHint",
                |web, this, _| Ok(web.text(&track(&this).hint.borrow())),
                set_hint,
            ),
            call("readyState", |web, this, _| {
                let is_over = track(&this).is_over.get();
                Ok(web.text(if is_over { "ended" } else { "live" }))
            }),
            call("stop", |web, this, _| {
                if !track(&this).is_over.get() {
                    end_tracks(web, &[this]);
                }
                Ok(Value::UNDEFINED)
            }),
            call("clone", |web, this, _| Ok(copy_track(web, &this).into())),
            call("getSettings", settings),
            call("getCapabilities", capabilities),
            call("getConstraints", |web, this, _| {
                Ok(constraints::show(web, track(&this).constraints.get()))
            }),
            call("applyConstraints", constrain),
        ],
    ),
    (
        "CanvasCaptureMediaStreamTrack",
        &[
            call("canvas", |web, this, _| match &track(&this).feed.source {
                Source::Canvas(node, _) => Ok(web.wrap(*node)),
                _ => Ok(Value::NULL),
            }),
            call("requestFrame", |web, this, _| {
                track(&this).is_wanted.set(true);
                track(&this).look(web);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "HTMLMediaElement",
        &[call("captureStream", capture_element)],
    ),
    (
        "HTMLCanvasElement",
        &[call("captureStream", capture_canvas)],
    ),
];
