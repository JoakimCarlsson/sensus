//! How an element chooses what to play, and how files are loaded: from where it
//! is needed, and not much farther ahead than that.

use super::playlist;
use super::projector::Projector;
use super::reel::{Content, Reel, Scout};
use super::spans::micros;
use super::stock::Side;
use super::{
    EMPTY, Failure, HAVE_FUTURE_DATA, HAVE_METADATA, HAVE_NOTHING, IDLE, LOADING, Media, NETWORK,
    NO_SOURCE, UNSUPPORTED, can_play, has,
};
use crate::coding::from_utf8;
use crate::event;
use crate::fetching::{Piece, Request, Response, Tainting};
use crate::form::attribute;
use crate::idl::Interface;
use crate::node::is_connected;
use crate::texttrack::track;
use crate::web::Web;
use css::media::MediaList;
use dom::{NodeRef, name};
use gc::{AnyGc, Gc};
use js::value::{Result, Value};
use js::vm::{Args, Vm};
use media::Movie;
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// What is said about a file of no known kind.
const BAD_FORMAT: &str = "MEDIA_ELEMENT_ERROR: Format error";
/// What is said about an address the policies of the document forbid.
const BAD_ADDRESS: &str = "MEDIA_ELEMENT_ERROR: Media load rejected by URL safety check";
/// What is said about a file that cannot be read.
const BAD_FILE: &str =
    "PipelineStatus::DEMUXER_ERROR_COULD_NOT_OPEN: FFmpegDemuxer: open context failed";
/// What is said when a file cannot be loaded to its end.
const BAD_NETWORK: &str = "PipelineStatus::PIPELINE_ERROR_READ: FFmpegDemuxer: data source error";
/// The shortest time between two `progress` events.
const PROGRESS_EVERY: Duration = Duration::from_millis(350);
/// How long nothing may come before `stalled` is fired.
const STALLED_AFTER: Duration = Duration::from_secs(3);
/// How long the last picture stays before playback waits for the next, in
/// microseconds.
const PICTURE_STAYS: i64 = 3_000_000;
/// How many bytes are waited for rather than asked for anew.
const NEAR: u64 = 512 << 10;
/// How many bytes a file is loaded to its end for.
const REST: u64 = 1 << 20;
/// How many seconds are loaded ahead of a position nobody plays from.
const AHEAD_IDLE: f64 = 5.0;
/// How many seconds are loaded ahead of playback.
const AHEAD: f64 = 30.0;
/// How many bytes are loaded ahead at most.
const MOST_AHEAD: f64 = 32e6;
/// How many bytes of a file are kept at most.
const MOST_KEPT: u64 = 64 << 20;
/// How often a file that broke off is asked for again.
const MOST_TRIES: u32 = 3;

/// How a file is loaded.
pub struct Supply {
    /// Its address.
    pub url: Url,
    /// The `source` element it comes from.
    pub source: Option<NodeRef>,
    /// The number of the request under way, or 0.
    pub flow: Cell<u32>,
    /// Where the next bytes belong.
    at: Cell<u64>,
    /// How many bytes it has, if that is known.
    pub length: Cell<Option<u64>>,
    /// Whether the server sends parts.
    has_ranges: Cell<bool>,
    /// Whether an answer came.
    is_known: Cell<bool>,
    /// Whether programs may look at the pictures.
    pub is_clean: Cell<bool>,
    /// Whether it waits until it is played.
    is_deferred: Cell<bool>,
    /// How often it broke off.
    tries: Cell<u32>,
    /// When `progress` was fired last.
    told: Cell<Option<Instant>>,
    /// When the last bytes came.
    came: Cell<Instant>,
    /// Whether `stalled` was fired since then.
    is_stalled: Cell<bool>,
    /// How many bytes came, and how long that took, in seconds.
    speed: Cell<(f64, f64)>,
}

impl Supply {
    /// Reports whether nothing came for so long that `stalled` was fired.
    pub(super) fn is_stalled(&self) -> bool {
        self.is_stalled.get()
    }

    /// Describes a file of which nothing was asked for.
    fn new(url: Url, source: Option<NodeRef>) -> Supply {
        Supply {
            url,
            source,
            flow: Cell::new(0),
            at: Cell::new(0),
            length: Cell::new(None),
            has_ranges: Cell::new(false),
            is_known: Cell::new(false),
            is_clean: Cell::new(true),
            is_deferred: Cell::new(false),
            tries: Cell::new(0),
            told: Cell::new(None),
            came: Cell::new(Instant::now()),
            is_stalled: Cell::new(false),
            speed: Cell::new((0.0, 0.0)),
        }
    }

    /// Reports whether any part can be asked for, or all is there.
    pub fn can_jump(&self) -> bool {
        self.has_ranges.get() || self.flow.get() == 0
    }

    /// Returns how many bytes come in a second, if that is known.
    fn pace(&self) -> Option<f64> {
        let (bytes, time) = self.speed.get();
        (bytes > 0.0).then(|| bytes / time.max(0.001))
    }
}

/// Reads the first byte, the one behind the last and the length of a file from a
/// `Content-Range` header.
pub(super) fn read_range(text: &str) -> Option<(u64, u64, Option<u64>)> {
    let (range, length) = text.trim().strip_prefix("bytes")?.trim().split_once('/')?;
    let (start, last) = range.split_once('-')?;
    let end = last.trim().parse::<u64>().ok()?.checked_add(1)?;
    Some((start.trim().parse().ok()?, end, length.trim().parse().ok()))
}

/// Reads a time of the form `1.5`, `02:03` or `01:02:03.5`.
fn read_time(text: &str) -> Option<f64> {
    text.split(':').try_fold(0.0, |sum, part| {
        Some(sum * 60.0 + part.parse::<f64>().ok()?)
    })
}

/// Reads where the fragment of an address says playback begins and stops.
fn fragment_times(fragment: &str) -> Option<(f64, f64)> {
    let plain = |text: &str| from_utf8(&url::percent_decode(text.as_bytes()));
    let time = fragment.split('&').rev().find_map(|part| {
        let (name, value) = part.split_once('=')?;
        (plain(name) == "t").then(|| plain(value))
    })?;
    let time = time.strip_prefix("npt:").unwrap_or(&time);
    let (start, end) = time.split_once(',').unwrap_or((time, "inf"));
    let start = if start.is_empty() {
        0.0
    } else {
        read_time(start)?
    };
    let end = read_time(end)?;
    (start < end).then_some((start, end))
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
    pub(super) fn media_task(
        &self,
        node: NodeRef,
        work: impl FnOnce(&Web, NodeRef, &Media) + 'static,
    ) {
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
    pub(super) fn media_event(&self, node: NodeRef, kind: &'static str) {
        self.media_looks_changed(node);
        if !matches!(kind, "timeupdate" | "progress") {
            crate::info::bump();
        }
        self.media_task(node, move |web, node, _| {
            event::fire_at(web, node, kind, 0);
        });
    }

    /// Keeps the document of an element from being complete, unless the element
    /// is lazy.
    fn hold_media(&self, node: NodeRef) {
        let media = self.media(node);
        if media.holds.get().is_none() && !self.is_lazy(node) {
            media.holds.set(Some(node.owner()));
            self.hold_load(node.owner());
        }
    }

    /// Undoes [`Web::hold_media`].
    pub(super) fn release_media(&self, node: NodeRef) {
        if let Some(document) = self.media(node).holds.take() {
            self.release_load(document);
        }
    }

    /// Follows a media element that came into a document or was copied.
    pub fn media_connected(&self, node: NodeRef) {
        if self.global_for(node.owner()).is_none() {
            return;
        }
        self.media_number(node);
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
        let is_ours = |child: &NodeRef| child.parent() == Some(node);
        media.tried.borrow_mut().retain(is_ours);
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
        let media = self.media(node);
        if media.network.get() != EMPTY || !media.paused.get() {
            self.media_microtask(node, pause_later);
        }
    }

    /// Reports whether `loading=lazy` keeps an element from loading for now,
    /// as it is out of its document or not near the view.
    fn is_lazy_blocked(&self, node: NodeRef) -> bool {
        self.is_lazy(node) && !(is_connected(node) && self.is_near_view(node))
    }

    /// Follows a change of the `loading` attribute, or that a lazy element came
    /// near the view: starts a load that waited.
    pub fn media_loading_changed(&self, node: NodeRef) {
        let media = self.media(node);
        if media.is_deferred.get() && !self.is_lazy_blocked(node) {
            media.is_deferred.set(false);
            media.is_near.set(true);
            self.poster(node);
            node.touch();
        }
        let has_source = node.children().any(|child| child.is_html(name::source));
        if self.media(node).network.get() == EMPTY && (has(node, name::src) || has_source) {
            self.select_media(node);
        }
    }

    /// Follows a change of the attributes that say whether to load.
    pub fn media_wishes_changed(&self, node: NodeRef) {
        if !is_preload_none(node) || has(node, name::autoplay) {
            self.resume_media(node);
        }
    }

    /// Gives up the resource of an element and chooses one anew.
    pub fn load_media(&self, node: NodeRef) {
        let media = self.media(node);
        media.ticket.set(media.ticket.get() + 1);
        let network = media.network.get();
        if network == LOADING || network == IDLE {
            self.media_event(node, "abort");
        }
        if network != EMPTY {
            self.interrupt_plays(node);
            self.end_captures(node);
            self.media_event(node, "emptied");
            media.stop_clock();
        }
        self.drop_reel(node);
        if network != EMPTY {
            let was = media.position.get();
            media.ready.set(HAVE_NOTHING);
            media.seeking.set(false);
            media.put(0.0);
            media.duration.set(f64::NAN);
            media.paused.set(true);
            if was != 0.0 {
                self.media_event(node, "timeupdate");
            }
        }
        media.error.set(None);
        media.code.set(0);
        media.network.set(EMPTY);
        if media.rate.replace(media.default_rate.get()) != media.default_rate.get() {
            self.media_event(node, "ratechange");
        }
        media.can_autoplay.set(true);
        media.stop.set(f64::INFINITY);
        media.played.borrow_mut().0.clear();
        media.pictures.set(0);
        media.last_time.set(0.0);
        media.is_waiting.set(false);
        media.tried.borrow_mut().clear();
        for object in self.tracks_of(node) {
            track(&object).active.borrow_mut().clear();
        }
        let is_stream = self.stream_of(node).is_some();
        self.begin_choice(node, network != EMPTY || is_stream);
    }

    /// Lets go of what an element plays.
    pub(super) fn drop_reel(&self, node: NodeRef) {
        let media = self.media(node);
        media.stop_clock();
        self.stop_show(&media);
        media.show.take();
        let supply = media.supply.take();
        if let Some(flow) = supply.map(|own| own.flow.get()).filter(|flow| *flow != 0) {
            self.stop_fetch(flow);
        }
        if let Some(link) = media.link.take() {
            link.detach();
        }
        self.leave_inset(node);
        media.scouts.take();
        let had_pictures = media.size.replace((0, 0)) != (0, 0);
        media.reel.take();
        media.projector.take();
        media.shown.take();
        media.hush();
        media.still.take();
        media.look_anew();
        media.has_data.set(false);
        media.is_told.set(false);
        media.is_sought.set(true);
        media.presented.set(None);
        media.has_poster.set(true);
        if had_pictures {
            node.touch();
        }
    }

    /// Lets go of what the elements of a window play.
    pub fn drop_players(&self, global: js::object::Obj) {
        self.drop_recorders(global);
        let nodes = self.roots.players.nodes.borrow().clone();
        for (_, node) in nodes {
            if self.global_for(node.owner()) == Some(global) {
                self.drop_reel(node);
            }
        }
    }

    /// Begins to choose the first resource of an element.
    pub(super) fn select_media(&self, node: NodeRef) {
        self.begin_choice(node, false);
    }

    /// Begins to choose a resource, at once or in a task. If another one was given
    /// up or a stream is to be played, programs see as in Chrome that nothing is
    /// chosen before that.
    fn begin_choice(&self, node: NodeRef, is_later: bool) {
        if self.global_for(node.owner()).is_none() {
            return;
        }
        self.media(node).network.set(NO_SOURCE);
        self.hold_media(node);
        match is_later {
            true => self.media_task(node, |web, node, _| web.choose_media(node)),
            false => self.media_microtask(node, choose_later),
        }
    }

    /// Chooses a resource once the program that asked for it is over.
    fn choose_media(&self, node: NodeRef) {
        let media = self.media(node);
        let object = media.object.get();
        let src = attribute(node, name::src);
        let has_source = node.children().any(|child| child.is_html(name::source));
        if object.is_nullish() && src.is_none() && !has_source {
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
        if let Some(object) = object.as_object() {
            media.url.borrow_mut().clear();
            let is_open = match super::source::link_of(&object) {
                Some(link) => self.attach_media(node, link),
                None => {
                    self.play_stream(node);
                    true
                }
            };
            if !is_open {
                self.fail_media(node, UNSUPPORTED, BAD_FORMAT);
            }
            return;
        }
        let Some(src) = src else {
            return self.next_source(node);
        };
        if src.is_empty() {
            return self.fail_media(
                node,
                UNSUPPORTED,
                "MEDIA_ELEMENT_ERROR: Empty src attribute",
            );
        }
        match self.resolve_url(node.owner(), &src) {
            Some(url) => self.open_media(node, url, None),
            None => self.fail_media(node, UNSUPPORTED, BAD_FORMAT),
        }
    }

    /// Looks at the next `source` element that may be used.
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
            media.network.set(NO_SOURCE);
            return self.release_media(node);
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
            None => {
                self.fail_source(node, source, false);
                self.next_source(node);
            }
        }
    }

    /// Loads the chosen resource, or waits with that until it is played.
    fn open_media(&self, node: NodeRef, url: Url, source: Option<NodeRef>) {
        let media = self.media(node);
        *media.url.borrow_mut() = url.to_string();
        if let Some(link) = super::source::linked(self, &url) {
            if !self.attach_media(node, link) {
                match source {
                    Some(source) => self.fail_source(node, source, true),
                    None => self.fail_media(node, UNSUPPORTED, BAD_FORMAT),
                }
            }
            return;
        }
        if let Some((start, end)) = url.fragment().and_then(fragment_times) {
            media.start.set(start);
            media.stop.set(end);
        }
        let can_wait = url.scheme() != "blob" && !has(node, name::autoplay);
        *media.supply.borrow_mut() = Some(Supply::new(url, source));
        if is_preload_none(node) && media.paused.get() && can_wait {
            if let Some(supply) = &*media.supply.borrow() {
                supply.is_deferred.set(true);
            }
            media.network.set(IDLE);
            self.media_task(node, |web, node, _| {
                event::fire_at(web, node, "suspend", 0);
                web.release_media(node);
            });
            return;
        }
        self.fetch_media(node, 0);
    }

    /// Loads a resource that was waited with.
    pub(super) fn resume_media(&self, node: NodeRef) {
        let media = self.media(node);
        let supply = media.supply.borrow();
        let was_deferred = supply
            .as_ref()
            .is_some_and(|own| own.is_deferred.replace(false));
        drop(supply);
        if was_deferred {
            self.hold_media(node);
            self.fetch_media(node, 0);
        }
    }

    /// Describes a request for bytes of something an element plays, which may be
    /// compressed as `coding` says.
    pub(super) fn media_request(
        &self,
        node: NodeRef,
        url: Url,
        range: String,
        coding: &str,
    ) -> Request {
        let kind = match node.is_html(name::video) {
            true => "video",
            false => "audio",
        };
        let shared = attribute(node, name::crossorigin);
        let request = self.request(node.owner(), url, kind).made_by(kind);
        let mut request: Request = request.shared_with(shared.as_deref());
        request.own_headers = vec![
            ("Accept-Encoding".to_owned(), coding.to_owned()),
            ("Range".to_owned(), range),
        ];
        self.guard(&mut request, node.owner(), Some(node));
        request
    }

    /// Asks for a file from some byte on.
    fn fetch_media(&self, node: NodeRef, at: u64) {
        let media = self.media(node);
        let supply = media.supply.borrow();
        let Some(supply) = &*supply else { return };
        let range = format!("bytes={at}-");
        let url = supply.url.clone();
        let request = self.media_request(node, url.clone(), range, "identity;q=1, *;q=0");
        if at == 0 && request.refusal.is_some() {
            return self.media_task(node, |web, node, _| web.refuse_file(node, BAD_ADDRESS));
        }
        if at == 0 && url.path().ends_with(".m3u8") {
            return self.start_show(node, url);
        }
        let old = supply.flow.take();
        if old != 0 {
            self.stop_fetch(old);
        }
        media.network.set(LOADING);
        supply.at.set(at);
        supply.came.set(Instant::now());
        supply.told.set(Some(Instant::now()));
        supply.is_stalled.set(false);
        let ticket = media.ticket.get();
        let held: Vec<AnyGc> = vec![node.erase()];
        let number = std::rc::Rc::new(Cell::new(0));
        let known = std::rc::Rc::clone(&number);
        let flow = self.fetch_pieces(request, held, move |web, held, piece| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let media = web.media(node);
            let is_ours = {
                let supply = media.supply.borrow();
                let flow = supply.as_ref().map(|own| own.flow.get());
                media.ticket.get() == ticket && flow == Some(known.get())
            };
            if is_ours {
                web.take_piece(node, at, piece);
            }
        });
        number.set(flow);
        supply.flow.set(flow);
        self.watch_supply(node, flow);
    }

    /// Says after a while that nothing came.
    fn watch_supply(&self, node: NodeRef, flow: u32) {
        self.queue_timer(STALLED_AFTER, 0, vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let media = web.media(node);
            let supply = media.supply.borrow();
            let Some(supply) = supply.as_ref().filter(|own| own.flow.get() == flow) else {
                return;
            };
            let is_quiet = supply.came.get().elapsed() >= STALLED_AFTER;
            if is_quiet && !supply.is_stalled.replace(true) {
                web.media_event(node, "stalled");
            }
            web.watch_supply(node, flow);
        });
    }

    /// Follows a part of a file that was asked for from some byte on.
    fn take_piece(&self, node: NodeRef, asked: u64, piece: Piece) {
        let media = self.media(node);
        match piece {
            Piece::Start(response) => {
                if !self.begin_supply(&media, asked, &response) {
                    self.lose_supply(node);
                }
                self.tune_media(node);
            }
            Piece::Data(bytes) => {
                let at = media.supply.borrow().as_ref().map(|own| own.at.get());
                if at == Some(0) && playlist::is_start(&bytes) {
                    return self.become_show(node);
                }
                let is_good = {
                    let supply = media.supply.borrow();
                    let Some(supply) = &*supply else { return };
                    let passed = supply.came.replace(Instant::now()).elapsed();
                    let (count, time) = supply.speed.get();
                    let count = count + bytes.len() as f64;
                    supply.speed.set((count, time + passed.as_secs_f64()));
                    supply.is_stalled.set(false);
                    supply.tries.set(0);
                    let at = supply.at.get();
                    supply.at.set(at + bytes.len() as u64);
                    let is_due = supply
                        .told
                        .get()
                        .is_none_or(|told| told.elapsed() >= PROGRESS_EVERY);
                    if is_due {
                        supply.told.set(Some(Instant::now()));
                        self.media_event(node, "progress");
                    }
                    let Some(reel) = media.reel() else { return };
                    match &mut *reel.open() {
                        Content::File(movie) => movie.add(at, bytes.into()).is_ok(),
                        Content::Stock(_) => true,
                    }
                };
                match is_good {
                    true => self.follow_reel(node),
                    false => self.refuse_file(node, BAD_FILE),
                }
            }
            Piece::End(_) => self.end_supply(node),
            Piece::Failed(_) => self.lose_supply(node),
        }
    }

    /// Reads what a server says about a file before it sends some of it. Returns
    /// whether that is what was asked for.
    fn begin_supply(&self, media: &Media, asked: u64, response: &Response) -> bool {
        let supply = media.supply.borrow();
        let Some(supply) = &*supply else { return true };
        if !response.is_ok() {
            return false;
        }
        let range = match response.status {
            206 => response.header("content-range").and_then(read_range),
            _ => None,
        };
        let is_plain = response.header("content-encoding").is_none();
        let length = match range {
            Some((start, end, _)) if start > asked || end <= asked => return false,
            Some((start, _, length)) => {
                supply.at.set(start);
                length
            }
            None => {
                supply.at.set(0);
                let length = response.header("content-length").filter(|_| is_plain);
                length.and_then(|text| text.trim().parse().ok())
            }
        };
        supply.has_ranges.set(range.is_some());
        if response.tainting == Tainting::Opaque {
            supply.is_clean.set(false);
        }
        if !supply.is_known.replace(true) {
            supply.length.set(length);
            let reel = Reel::new(Content::File(Movie::new(length)));
            *media.reel.borrow_mut() = Some(reel);
            media.look_anew();
        }
        true
    }

    /// Follows a file whose bytes came to their end.
    fn end_supply(&self, node: NodeRef) {
        let media = self.media(node);
        let result = {
            let supply = media.supply.borrow();
            let Some(supply) = &*supply else { return };
            supply.flow.set(0);
            let at = supply.at.get();
            let Some(reel) = media.reel() else { return };
            let mut content = reel.open();
            let Content::File(movie) = &mut *content else {
                return;
            };
            match supply.length.get() {
                Some(length) if at < length => None,
                Some(_) => Some(Ok(())),
                None => {
                    supply.length.set(Some(at));
                    Some(movie.finish())
                }
            }
        };
        match result {
            None => return self.lose_supply(node),
            Some(Ok(())) => {}
            Some(Err(_)) => return self.refuse_file(node, BAD_FILE),
        }
        self.media_task(node, |web, node, media| {
            event::fire_at(web, node, "progress", 0);
            let is_loaded = |own: &Supply| own.flow.get() == 0;
            if media.supply.borrow().as_ref().is_some_and(is_loaded) {
                media.network.set(IDLE);
                event::fire_at(web, node, "suspend", 0);
            }
        });
        self.follow_reel(node);
        let is_unread = media.reel().is_some_and(|reel| {
            let content = reel.open();
            let needs = match &*content {
                Content::File(movie) => movie.needs(),
                Content::Stock(_) => None,
            };
            !content.is_ready() && needs.is_none()
        });
        if is_unread {
            self.refuse_file(node, BAD_FILE);
        }
    }

    /// Follows a file that broke off or never came.
    fn lose_supply(&self, node: NodeRef) {
        let media = self.media(node);
        let (again, source) = {
            let supply = media.supply.borrow();
            let Some(supply) = &*supply else { return };
            let flow = supply.flow.take();
            if flow != 0 {
                self.stop_fetch(flow);
            }
            let tries = supply.tries.get() + 1;
            supply.tries.set(tries);
            let is_again = supply.has_ranges.get() && tries <= MOST_TRIES;
            (is_again.then(|| supply.at.get()), supply.source)
        };
        if let Some(at) = again {
            return self.fetch_media(node, at);
        }
        if media.ready.get() >= HAVE_METADATA {
            return self.fail_media(node, NETWORK, BAD_NETWORK);
        }
        self.drop_reel(node);
        match source {
            Some(source) => self.fail_source(node, source, true),
            None => self.fail_media(node, UNSUPPORTED, BAD_FORMAT),
        }
    }

    /// Follows a file that cannot be played.
    pub(super) fn refuse_file(&self, node: NodeRef, message: &'static str) {
        let media = self.media(node);
        let source = media.supply.borrow().as_ref().and_then(|own| own.source);
        if media.ready.get() >= HAVE_METADATA {
            return self.fail_media(node, super::DECODE, message);
        }
        self.drop_reel(node);
        match source {
            Some(source) => self.fail_source(node, source, true),
            None => self.fail_media(node, UNSUPPORTED, message),
        }
    }

    /// Decides whether to load more of a file, and from where. `needs` is the
    /// first byte that is missing after the position, if there is any, and
    /// `ahead` how many seconds are there before that.
    pub(super) fn steer_supply(&self, node: NodeRef, needs: Option<u64>, ahead: f64) {
        let media = self.media(node);
        let supply = media.supply.borrow();
        let Some(own) = supply.as_ref().filter(|own| own.is_known.get()) else {
            return;
        };
        let (at, is_flowing) = (own.at.get(), own.flow.get() != 0);
        let length = own.length.get();
        if !own.has_ranges.get() {
            return;
        }
        let is_ready = media.ready.get() >= HAVE_METADATA;
        let is_played = !media.paused.get() || has(node, name::autoplay);
        let is_eager = attribute(node, name::preload)
            .is_some_and(|own| own.is_empty() || own.eq_ignore_ascii_case("auto"));
        let wanted = match () {
            _ if self.is_unseen.get() => 0.0,
            _ if !is_played && !is_eager => AHEAD_IDLE,
            _ => {
                let duration = media.length();
                let speed = length.map_or(0.0, |length| length as f64 / duration.max(0.1));
                AHEAD.min(MOST_AHEAD / speed.max(1.0)).max(2.0) * media.rate.get().max(1.0)
            }
        };
        let is_enough = is_ready && ahead >= wanted;
        let Some(needs) = needs else {
            if is_flowing && self.is_unseen.get() && is_ready {
                drop(supply);
                self.rest_supply(node);
            }
            return;
        };
        if is_flowing {
            let rest = length.map_or(u64::MAX, |length| length.saturating_sub(at));
            let is_short = rest < REST && !self.is_unseen.get();
            if is_enough && !is_short {
                drop(supply);
                self.rest_supply(node);
            } else if !is_enough && !(at..=at.saturating_add(NEAR)).contains(&needs) {
                drop(supply);
                self.fetch_media(node, needs);
            }
            return;
        }
        let is_hungry = !is_ready || ahead < wanted / 2.0;
        if is_hungry && length.is_none_or(|length| needs < length) {
            drop(supply);
            self.fetch_media(node, needs);
        }
    }

    /// Stops loading as there is enough for now.
    fn rest_supply(&self, node: NodeRef) {
        let media = self.media(node);
        let flow = media.supply.borrow().as_ref().map(|own| own.flow.take());
        if let Some(flow) = flow.filter(|flow| *flow != 0) {
            self.stop_fetch(flow);
            media.network.set(IDLE);
            self.media_event(node, "progress");
            self.media_event(node, "suspend");
        }
    }

    /// Forgets the bytes of a file that were played, if there are many.
    pub(super) fn trim_supply(&self, media: &Media) {
        let supply = media.supply.borrow();
        let Some(supply) = supply.as_ref().filter(|own| own.has_ranges.get()) else {
            return;
        };
        if supply.length.get().is_none_or(|length| length < MOST_KEPT) {
            return;
        }
        let Some(reel) = media.reel() else { return };
        let mut content = reel.open();
        let time = micros(media.now()) - 5_000_000;
        let tracks: Vec<u32> = [Side::Pictures, Side::Sound]
            .into_iter()
            .filter_map(|side| Some(content.track(side)?.id))
            .collect();
        let Content::File(movie) = &mut *content else {
            return;
        };
        let held: u64 = movie.parts().iter().map(|own| own.end - own.start).sum();
        if held < MOST_KEPT {
            return;
        }
        let places = tracks.into_iter();
        let places = places.map(|track| Some((track, movie.seek(track, time).ok()?)));
        if let Some(places) = places.collect::<Option<Vec<_>>>() {
            movie.forget_before(&places);
        }
    }

    /// Reports whether playback could go on to the end while the rest is loaded.
    pub(super) fn can_play_through(media: &Media, ahead: f64) -> bool {
        let supply = media.supply.borrow();
        let Some(supply) = &*supply else { return true };
        let (Some(length), Some(pace)) = (supply.length.get(), supply.pace()) else {
            return ahead >= AHEAD_IDLE;
        };
        let rest = media.length() - media.now();
        let bytes = length.saturating_sub(supply.at.get()) as f64;
        ahead >= AHEAD_IDLE || !rest.is_finite() || bytes / pace <= rest
    }

    /// Lets an element play a `MediaSource`. Returns whether that can be.
    fn attach_media(&self, node: NodeRef, link: Arc<super::source::Link>) -> bool {
        let media = self.media(node);
        let number = self.media_number(node);
        if !link.attach(&self.mailbox, number) {
            return false;
        }
        *media.reel.borrow_mut() = Some(Arc::clone(&link.reel));
        *media.link.borrow_mut() = Some(link);
        media.look_anew();
        self.release_media(node);
        true
    }

    /// Says that a `source` element cannot be used and then goes on to the next,
    /// if `goes_on`.
    fn fail_source(&self, node: NodeRef, source: NodeRef, goes_on: bool) {
        let ticket = self.media(node).ticket.get();
        self.queue_task(vec![node.erase(), source.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let source: NodeRef = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            if web.media(node).ticket.get() != ticket {
                return;
            }
            if source.parent() == Some(node) {
                event::fire_at(web, source, "error", 0);
            }
            if goes_on && web.media(node).ticket.get() == ticket {
                web.next_source(node);
            }
        });
    }

    /// Says that the resource of an element cannot be used, or not anymore.
    pub(super) fn fail_media(&self, node: NodeRef, code: u16, message: &str) {
        let media = self.media(node);
        if media.code.get() != 0 {
            return;
        }
        let message = message.to_owned();
        let failure = Failure { code, message };
        let error = self.in_realm(self.realm_for(node), || {
            self.new_platform(Interface::named("MediaError"), failure)
        });
        media.error.set(Some(error));
        media.code.set(code);
        self.media_event(node, "error");
        self.stop_show(&media);
        if code == UNSUPPORTED {
            match media.ready.get() {
                HAVE_NOTHING => self.drop_reel(node),
                _ => {
                    media.stop_clock();
                    media.hush();
                }
            }
            media.network.set(NO_SOURCE);
            let waits = self.take_plays(node);
            if !waits.is_empty() {
                self.queue_plays(node, &[], waits, Some(super::play::NO_SUPPORT));
            }
            if !media.paused.replace(true) {
                self.media_event(node, "pause");
            }
        } else {
            if let Some(link) = &*media.link.borrow() {
                link.set_broken();
            }
            let flow = media.supply.borrow().as_ref().map(|own| own.flow.take());
            if let Some(flow) = flow.filter(|flow| *flow != 0) {
                self.stop_fetch(flow);
            }
            media.network.set(IDLE);
            media.stop_clock();
            media.hush();
        }
        self.media_task(node, |web, node, _| web.release_media(node));
    }

    /// Returns what decodes the pictures of an element, if it has some.
    pub(super) fn projector(&self, node: NodeRef) -> bool {
        let media = self.media(node);
        if media.projector.borrow().is_some() {
            return true;
        }
        let Some(reel) = media.reel() else {
            return false;
        };
        if !reel.open().has(Side::Pictures) {
            return false;
        }
        let fail = self.broken_teller(node);
        *media.projector.borrow_mut() = Some(Projector::new(reel, fail));
        true
    }

    /// Returns how many seconds follow the position without a gap, or nothing
    /// if there is nothing for it, and the first byte that is missing then.
    pub(super) fn look_ahead(&self, node: NodeRef) -> (Option<f64>, Option<u64>) {
        let media = self.media(node);
        let Some(reel) = media.reel() else {
            return (None, None);
        };
        let time = micros(media.position.get().max(media.now()));
        let mut content = reel.open();
        if self.is_unseen.get() && matches!(&*content, Content::File(_)) {
            return (Some(f64::INFINITY), None);
        }
        let most = time.saturating_add(micros(2.0 * AHEAD * media.rate.get().max(1.0)));
        let mut scouts = media.scouts.borrow_mut();
        let was_ready = media.ready.get() >= HAVE_FUTURE_DATA;
        let (mut until, mut needs) = (Some(i64::MAX), None::<u64>);
        for (side, scout) in [Side::Pictures, Side::Sound].into_iter().zip(&mut *scouts) {
            if !content.has(side) {
                continue;
            }
            let mut own = content.look(side, time, most, scout);
            if side == Side::Pictures {
                let last = own.unwrap_or(media.pictured.get());
                media.pictured.set(last);
                let stays = last.saturating_add(PICTURE_STAYS);
                if was_ready && stays > time {
                    own = Some(stays);
                }
            }
            until = until.zip(own).map(|(one, other)| one.min(other));
            let Scout { reach, .. } = scout;
            let missing = reach.needs.as_ref().map(|own| own.start);
            needs = match (needs, missing) {
                (Some(one), Some(other)) => Some(one.min(other)),
                (one, other) => one.or(other),
            };
        }
        let ahead = until.map(|until| match until {
            i64::MAX => f64::INFINITY,
            until => (until - time) as f64 / 1e6,
        });
        (ahead, needs)
    }
}

/// Reports whether an element is to load nothing before it is played.
fn is_preload_none(node: NodeRef) -> bool {
    attribute(node, name::preload).is_some_and(|preload| preload.eq_ignore_ascii_case("none"))
}
