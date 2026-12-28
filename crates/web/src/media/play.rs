//! The clock of playback: ready states, jumps, the end, and the promises of
//! `play()`.

use super::projector::Pace;
use super::reel::{Content, Reel};
use super::spans::{micros, seconds};
use super::speaker::{Manner, Output, Speaker};
use super::stock::{Fault, Side};
use super::{
    EMPTY, HAVE_CURRENT_DATA, HAVE_ENOUGH_DATA, HAVE_FUTURE_DATA, HAVE_METADATA, HAVE_NOTHING,
    LOADING, Media, NETWORK, UNSUPPORTED, has, is_ended,
};
use crate::audio::stream;
use crate::event;
use crate::web::Web;
use dom::{NodeRef, name};
use gc::{AnyGc, Gc};
use js::object::Obj;
use js::value::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use time::clock;

/// The longest time between two looks at the clock of playback, in seconds.
const TICK: f64 = 0.25;
/// The shortest time between two `timeupdate` events of playback.
const TOLD_EVERY: Duration = Duration::from_millis(240);
/// How long the text tracks of an element are waited for before they are looked
/// at again.
const TRACKS_WAIT: Duration = Duration::from_millis(5);
/// How long it takes until an element that starts once it is seen is looked at
/// again.
const SIGHT_WAIT: Duration = Duration::from_millis(200);
/// What must follow the position for playback to go on, in seconds.
const LEAST_AHEAD: f64 = 0.05;
/// What is said when the program could not append more.
const BAD_NETWORK: &str = "PipelineStatus::CHUNK_DEMUXER_ERROR_EOS_STATUS_NETWORK_ERROR";
/// What is said when what a program appended is broken.
const BAD_DECODE: &str = "PipelineStatus::CHUNK_DEMUXER_ERROR_EOS_STATUS_DECODE_ERROR";
/// What is said when no decoder can go on.
const BAD_PACKETS: &str = "PipelineStatus::PIPELINE_ERROR_DECODE: Failed to decode the packets";
/// Why `play()` fails when playback is paused before it began.
const PAUSED: (&str, &str) = (
    "AbortError",
    "The play() request was interrupted by a call to pause(). https://goo.gl/LdLk22",
);
/// Why `play()` fails when another resource is loaded before it began.
const RELOADED: (&str, &str) = (
    "AbortError",
    "The play() request was interrupted by a new load request. https://goo.gl/LdLk22",
);
/// Why `play()` fails without a source that can be used.
pub(super) const NO_SUPPORT: (&str, &str) =
    ("NotSupportedError", "The element has no supported sources.");
/// Why `play()` fails when nobody used the page before.
const NOT_ALLOWED: (&str, &str) = (
    "NotAllowedError",
    "play() failed because the user didn't interact with the document first. https://goo.gl/xX8pDD",
);

impl Web {
    /// Fires events in a task and then answers promises of `play()`, which
    /// happens even if the element loads something else until then.
    pub(super) fn queue_plays(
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

    /// Rejects the promises of `play()` that wait, as something else is loaded.
    pub(super) fn interrupt_plays(&self, node: NodeRef) {
        let waits = self.take_plays(node);
        self.in_realm(self.realm_for(node), || {
            for promise in waits {
                self.refuse_play(promise, RELOADED);
            }
        });
    }

    /// Takes the promises of `play()` that wait.
    pub(super) fn take_plays(&self, node: NodeRef) -> Vec<Obj> {
        std::mem::take(&mut *self.media(node).waits.borrow_mut())
    }

    /// Follows what an element plays: that more of it came, that less of it is
    /// there, or that it was played to some place.
    pub(super) fn follow_reel(&self, node: NodeRef) {
        let media = self.media(node);
        let Some(reel) = media.reel() else { return };
        if media.code.get() != 0 {
            return;
        }
        if let Some(own) = &*media.projector.borrow() {
            own.nudge();
        }
        if let Some(own) = &*media.speaker.borrow() {
            own.nudge();
        }
        if self.is_faulty(node, &reel) {
            return;
        }
        if media.ready.get() == HAVE_NOTHING {
            let needs = {
                let content = reel.open();
                (!content.is_ready()).then(|| content.needs())
            };
            match needs {
                Some(needs) => {
                    if media.link.borrow().is_some() {
                        self.follow_length(node, &reel);
                    }
                    return self.steer_supply(node, needs, 0.0);
                }
                None => self.learn_media(node, &reel),
            }
            if media.ready.get() == HAVE_NOTHING {
                return;
            }
        }
        self.follow_length(node, &reel);
        if media.is_seeking_early() {
            return;
        }
        let (ahead, needs) = self.look_ahead(node);
        let place = media.position.get().max(media.passed());
        media.until.set(place + ahead.unwrap_or(0.0));
        self.follow_size(node, &reel);
        let ready = self.readiness(node, &media, ahead);
        if media.is_told.get() {
            self.enter_ready(node, ready);
        }
        let is_settled = match &mut *reel.open() {
            Content::File(movie) => media.has_data.get() && movie.settle(),
            Content::Stock(_) => false,
        };
        if is_settled {
            self.follow_length(node, &reel);
        }
        let ahead = ahead.filter(|_| media.reel().is_some_and(|own| Arc::ptr_eq(&own, &reel)));
        if let Some(ahead) = ahead {
            self.steer_supply(node, needs, ahead);
        } else if needs.is_some() {
            self.steer_supply(node, needs, 0.0);
        }
    }

    /// Returns the ready state for what follows the position.
    fn readiness(&self, node: NodeRef, media: &Media, ahead: Option<f64>) -> u16 {
        let is_stock = media.link.borrow().is_some();
        let Some(ahead) = ahead else {
            return match media.ready.get() >= HAVE_CURRENT_DATA && !media.seeking.get() {
                true => HAVE_CURRENT_DATA,
                false => HAVE_METADATA,
            };
        };
        let left = media.length() - media.now();
        let was_ready = media.ready.get() >= HAVE_FUTURE_DATA;
        let least = if was_ready { 0.0 } else { LEAST_AHEAD };
        if ahead <= least.min(left.abs()) && left > 0.0 {
            return HAVE_CURRENT_DATA;
        }
        if self.is_loading_tracks(node) {
            self.look_later(node, TRACKS_WAIT);
            return HAVE_CURRENT_DATA;
        }
        match is_stock || ahead >= left || Self::can_play_through(media, ahead) {
            true => HAVE_ENOUGH_DATA,
            false => HAVE_FUTURE_DATA,
        }
    }

    /// Looks at an element again after some time, unless that is planned.
    fn look_later(&self, node: NodeRef, wait: Duration) {
        if self.media(node).is_looking.replace(true) {
            return;
        }
        self.queue_timer(wait, 0, vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.media(node).is_looking.set(false);
            web.follow_reel(node);
            web.start_alone(node);
        });
    }

    /// Follows what is known about a resource once its tracks are.
    fn learn_media(&self, node: NodeRef, reel: &Reel) {
        let media = self.media(node);
        let is_empty = {
            let content = reel.open();
            !content.has(Side::Pictures) && !content.has(Side::Sound)
        };
        if is_empty {
            return self.refuse_file(node, BAD_PACKETS);
        }
        media.ready.set(HAVE_METADATA);
        self.follow_length(node, reel);
        if node.is_html(name::video) {
            self.follow_size(node, reel);
        }
        self.media_task(node, |web, node, media| {
            let start = media.start.replace(0.0);
            if start > 0.0 {
                web.seek_media(node, start);
            }
            let ticket = media.ticket.get();
            event::fire_at(web, node, "loadedmetadata", 0);
            if media.ticket.get() != ticket {
                return;
            }
            media.is_told.set(true);
            web.time_marches(node, false);
            web.follow_reel(node);
        });
    }

    /// Reports whether a program said that what it appends cannot be played, and
    /// follows that.
    fn is_faulty(&self, node: NodeRef, reel: &Reel) -> bool {
        let fault = reel.with_stock(|stock| stock.fault).flatten();
        let (code, message) = match fault {
            None => return false,
            Some(Fault::Network) => (NETWORK, BAD_NETWORK),
            Some(Fault::Decode) => (super::DECODE, BAD_DECODE),
        };
        let code = match self.media(node).ready.get() {
            HAVE_NOTHING => UNSUPPORTED,
            _ => code,
        };
        self.media_task(node, move |web, node, _| {
            web.fail_media(node, code, message)
        });
        true
    }

    /// Follows a change of the duration.
    fn follow_length(&self, node: NodeRef, reel: &Reel) {
        let media = self.media(node);
        let duration = reel.open().duration();
        let before = media.duration.replace(duration);
        if duration == before || (duration.is_nan() && before.is_nan()) {
            return;
        }
        self.media_event(node, "durationchange");
        if media.position.get().max(media.passed()) > duration {
            self.seek_media(node, duration);
        }
        if media.since.get().is_some() {
            self.schedule_tick(node);
        }
    }

    /// Follows a change of the size of the pictures.
    pub(super) fn follow_size(&self, node: NodeRef, reel: &Reel) {
        let media = self.media(node);
        if !node.is_html(name::video) {
            return;
        }
        let time = micros(media.now());
        let size = reel.open().size(time, &media.scouts.borrow()[0]);
        let Some(size) = size.filter(|size| *size != media.size.get()) else {
            return;
        };
        media.size.set(size);
        node.touch();
        self.media_event(node, "resize");
    }

    /// Follows a change of the ready state after the size and duration are
    /// known.
    fn enter_ready(&self, node: NodeRef, ready: u16) {
        let media = self.media(node);
        let old = media.ready.replace(ready);
        if media.seeking.get() {
            if ready < HAVE_CURRENT_DATA {
                return;
            }
            media.seeking.set(false);
            self.time_marches(node, false);
            self.media_event(node, "timeupdate");
            self.media_event(node, "seeked");
            if ready < HAVE_FUTURE_DATA {
                self.want_media_frame(node);
            }
        }
        if ready >= HAVE_CURRENT_DATA && !media.has_data.replace(true) {
            self.media_task(node, |web, node, _| {
                event::fire_at(web, node, "loadeddata", 0);
                web.release_media(node);
            });
            node.touch();
            self.want_media_frame(node);
        }
        let is_playing = !media.paused.get();
        if ready < HAVE_FUTURE_DATA && old >= HAVE_FUTURE_DATA {
            if is_playing && !is_ended(node, &media) {
                self.update_clock(node);
                self.media_event(node, "timeupdate");
                self.media_event(node, "waiting");
            }
            return;
        }
        if ready >= HAVE_FUTURE_DATA && old < HAVE_FUTURE_DATA {
            self.media_event(node, "canplay");
            if is_playing {
                let waits = self.take_plays(node);
                self.queue_plays(node, &["playing"], waits, None);
            }
        }
        if ready == HAVE_ENOUGH_DATA && old < HAVE_ENOUGH_DATA {
            self.start_alone(node);
            self.media_event(node, "canplaythrough");
        }
        let duration = media.length();
        if duration.is_finite() && media.now() >= duration && is_playing {
            self.tick(node);
        } else {
            self.update_clock(node);
        }
    }

    /// Reports whether an element may be heard though the user never did
    /// anything, or will not be heard.
    fn may_play(&self, node: NodeRef) -> bool {
        self.shared.sound.is_free()
            || self.was_active()
            || self.media(node).is_free.get()
            || self.is_quiet(node)
    }

    /// Reports whether a video makes no sound.
    fn is_quiet(&self, node: NodeRef) -> bool {
        let media = self.media(node);
        let is_mute = || {
            let reel = media.reel().filter(|_| media.ready.get() >= HAVE_METADATA);
            reel.is_some_and(|reel| !reel.open().has(Side::Sound))
        };
        node.is_html(name::video) && (media.loudness() == 0.0 || is_mute())
    }

    /// Starts an element that has the attribute `autoplay`, once nothing speaks
    /// against that. A muted video waits until it is seen, as in Chrome.
    fn start_alone(&self, node: NodeRef) {
        let media = self.media(node);
        let is_asked = media.can_autoplay.get()
            && media.paused.get()
            && media.ready.get() == HAVE_ENOUGH_DATA
            && has(node, name::autoplay);
        if !is_asked || !self.may_play(node) {
            return;
        }
        let waits_for_sight = !self.shared.sound.is_free()
            && !self.is_unseen.get()
            && node.is_html(name::video)
            && media.loudness() == 0.0;
        if waits_for_sight && !self.is_in_view(node) {
            return self.look_later(node, SIGHT_WAIT);
        }
        media.paused.set(false);
        media.has_poster.set(false);
        self.time_marches(node, false);
        self.media_event(node, "play");
        let waits = self.take_plays(node);
        self.queue_plays(node, &["playing"], waits, None);
        self.update_clock(node);
    }

    /// Starts or stops the clock as the state of an element says.
    pub(super) fn update_clock(&self, node: NodeRef) {
        let media = self.media(node);
        let is_playing = !media.paused.get()
            && media.ready.get() >= HAVE_FUTURE_DATA
            && !media.seeking.get()
            && !is_ended(node, &media);
        if !is_playing {
            media.stop_clock();
            media.speaker.take();
            media.relay.take();
            if let Some(queue) = stream::queue_of(node) {
                queue.clear();
            }
            return;
        }
        if media.since.get().is_none() {
            media.since.set(Some(clock::now()));
            self.start_speaker(node);
            self.want_media_frame(node);
        }
        self.schedule_tick(node);
    }

    /// Lets the clock run anew, as something changed that it depends on.
    pub fn restart_clock(&self, node: NodeRef) {
        let media = self.media(node);
        media.stop_clock();
        media.speaker.take();
        media.relay.take();
        self.update_clock(node);
    }

    /// Returns how the sound of an element is played.
    fn manner(&self, node: NodeRef) -> Manner {
        let media = self.media(node);
        Manner {
            rate: media.rate.get(),
            keeps_pitch: media.preserves_pitch.get(),
            volume: media.loudness(),
            is_loop: has(node, name::loop_) && media.duration.get().is_finite(),
        }
    }

    /// Plays the sound of an element, if somebody can hear it.
    fn start_speaker(&self, node: NodeRef) {
        let media = self.media(node);
        media.laps.set(0.0);
        let queue = stream::queue_of(node);
        let sound = &self.shared.sound;
        let is_heard = sound.has_sink() && media.loudness() > 0.0;
        if (queue.is_none() && !is_heard) || media.rate.get() == 0.0 {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let make = move |rate, channels| shared.sound.sink(rate, channels);
        let output = match queue {
            Some(queue) => {
                queue.clear();
                queue.set_volume(media.loudness());
                Output::Node(queue)
            }
            None => Output::Device(Box::new(make)),
        };
        if let Some(object) = media.object.get().as_object()
            && media.reel().is_none()
        {
            *media.relay.borrow_mut() = stream::relay(&object, output, media.loudness());
            return;
        }
        let Some(reel) = media.reel() else { return };
        if !reel.open().has(Side::Sound) {
            return;
        }
        let from = micros(media.position.get());
        let fail = self.broken_teller(node);
        *media.speaker.borrow_mut() = Speaker::new(reel, from, self.manner(node), output, fail);
    }

    /// Follows a change of the volume or pitch.
    pub(super) fn tune_media(&self, node: NodeRef) {
        let media = self.media(node);
        if let Some(queue) = stream::queue_of(node) {
            queue.set_volume(media.loudness());
        }
        if media.since.get().is_none() {
            return;
        }
        let is_kept = {
            let speaker = media.speaker.borrow();
            if let Some(speaker) = &*speaker {
                speaker.tune(self.manner(node));
            }
            speaker.is_some() == (media.loudness() > 0.0)
        };
        if !is_kept && stream::queue_of(node).is_none() && self.shared.sound.has_sink() {
            self.restart_clock(node);
        }
    }

    /// Looks at the clock again when something happens next.
    fn schedule_tick(&self, node: NodeRef) {
        let media = self.media(node);
        let at = media.now();
        let mut until = self.next_cue(node, &media);
        let duration = media.length();
        if duration.is_finite() {
            until = until.min(duration - at);
        }
        until = until.min(media.until.get() - at);
        if media.stop.get() > at {
            until = until.min(media.stop.get() - at);
        }
        if let Some(next) = media.next_size() {
            until = until.min(seconds(next) - at);
        }
        let rate = media.rate.get();
        let delay = match rate > 0.0 {
            true => (until / rate).clamp(0.001, TICK),
            false => TICK,
        };
        let run = media.clock.get() + 1;
        media.clock.set(run);
        let delay = Duration::from_secs_f64(delay);
        self.queue_timer(delay, 0, vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            if web.media(node).clock.get() == run && web.global_for(node.owner()).is_some() {
                web.tick(node);
            }
        });
    }

    /// Follows the clock: cues, `timeupdate`, what has to be loaded and the end
    /// of the resource.
    fn tick(&self, node: NodeRef) {
        let media = self.media(node);
        let duration = media.length();
        if !duration.is_finite() || media.now() < duration {
            self.time_marches(node, true);
            if media.now() >= media.stop.get() {
                media.stop.set(f64::INFINITY);
                return self.pause_media(node);
            }
            let is_due = media
                .told
                .get()
                .is_none_or(|told| clock::since(told) >= TOLD_EVERY);
            if is_due {
                media.told.set(Some(clock::now()));
                self.media_event(node, "timeupdate");
            }
            if media.since.get().is_some() {
                self.trim_supply(&media);
                self.follow_reel(node);
            }
            if media.since.get().is_some() {
                self.schedule_tick(node);
            }
            return;
        }
        if has(node, name::loop_) && duration > 0.0 {
            return self.play_again(node, duration);
        }
        media.stop_clock();
        media.speaker.take();
        media.put(duration);
        self.time_marches(node, true);
        if media.paused.get() {
            self.media_event(node, "timeupdate");
        } else {
            media.paused.set(true);
            let waits = self.take_plays(node);
            self.queue_plays(node, &["timeupdate", "pause"], waits, Some(PAUSED));
        }
        self.media_event(node, "ended");
    }

    /// Goes on at the start without a gap, as the resource was played to its
    /// end.
    fn play_again(&self, node: NodeRef, duration: f64) {
        let media = self.media(node);
        let is_running = media.since.get().is_some();
        let over = (media.passed() - duration).clamp(0.0, 0.25);
        media.note_played(duration);
        self.time_marches(node, true);
        media.laps.set(media.laps.get() + duration);
        media.look_anew();
        media.put(if is_running { over } else { 0.0 });
        media.since.set(is_running.then(clock::now));
        media.last_time.set(0.0);
        self.begin_seek(node, true);
    }

    /// Changes the playback position.
    pub(super) fn seek_media(&self, node: NodeRef, time: f64) {
        let media = self.media(node);
        if media.ready.get() == HAVE_NOTHING {
            media.start.set(time.max(0.0));
            return;
        }
        if media.reel().is_none() && media.object.get().is_object() {
            return;
        }
        media.stop_clock();
        media.speaker.take();
        let to = match media.length() {
            length if length.is_finite() => time.min(length),
            _ => self.nearest_time(&media, time),
        };
        media.put(to.max(0.0));
        media.has_poster.set(false);
        media.look_anew();
        self.begin_seek(node, false);
    }

    /// Returns the time next to another one that a live source can jump to.
    fn nearest_time(&self, media: &Media, time: f64) -> f64 {
        let parts = media.seekable();
        let distance = |at: f64| (at - time).abs();
        let near = parts.iter().map(|part| time.clamp(part.0, part.1));
        let near = near.min_by(|a, b| distance(*a).total_cmp(&distance(*b)));
        near.unwrap_or(time)
    }

    /// Tells about a jump to the position, which ends once something is there
    /// for it.
    fn begin_seek(&self, node: NodeRef, is_loop: bool) {
        let media = self.media(node);
        let is_playing = !media.paused.get();
        let was_ready = media.ready.get() >= HAVE_FUTURE_DATA;
        media.seeking.set(true);
        media.is_sought.set(false);
        media.ready.set(HAVE_METADATA);
        let seek = media.seeks.get() + 1;
        media.seeks.set(seek);
        if let Some(link) = &*media.link.borrow() {
            link.reel
                .with_stock(|stock| stock.playhead = micros(media.position.get()));
        }
        self.media_event(node, "seeking");
        if was_ready && is_playing {
            self.media_event(node, "waiting");
        }
        if !is_loop {
            node.touch();
        }
        self.media_task(node, move |web, node, _| {
            web.media_task(node, move |web, node, media| {
                if media.seeks.get() == seek {
                    media.is_sought.set(true);
                    web.follow_reel(node);
                }
            });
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
    pub(super) fn play_media(&self, node: NodeRef) -> Obj {
        let media = self.media(node);
        let promise = self.new_promise();
        if !self.may_play(node) {
            self.refuse_play(promise, NOT_ALLOWED);
            return promise;
        }
        if self.was_active() {
            media.is_free.set(true);
        }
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
            media.has_poster.set(false);
            self.time_marches(node, false);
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

    /// Returns the time of playback for whoever decodes pictures.
    pub(super) fn pace(&self, media: &Media) -> Pace {
        Pace {
            time: micros(media.now()),
            since: media.since.get().map(|_| Instant::now()),
            rate: media.rate.get(),
        }
    }

    /// Lets an element play a `MediaStream`. Returns whether the object is one.
    pub(super) fn play_stream(&self, node: NodeRef, object: Obj) -> bool {
        let Some(is_live) = stream::is_live(&object) else {
            return false;
        };
        let media = self.media(node);
        media.network.set(LOADING);
        if !is_live {
            self.release_media(node);
            return true;
        }
        self.media_task(node, |web, node, media| {
            media.duration.set(f64::INFINITY);
            media.until.set(f64::INFINITY);
            media.ready.set(HAVE_METADATA);
            media.is_told.set(true);
            web.media_event(node, "durationchange");
            web.media_event(node, "loadedmetadata");
            web.enter_ready(node, HAVE_ENOUGH_DATA);
        });
        true
    }

    /// Returns what tells the page that the packets of an element are broken.
    pub(super) fn broken_teller(&self, node: NodeRef) -> Box<dyn Fn() + Send + Sync> {
        let number = self.media_number(node);
        let mailbox = Arc::clone(&self.mailbox);
        Box::new(move || mailbox.put(crate::shared::Note::Media(super::Note::Broken(number))))
    }

    /// Follows packets that cannot be decoded.
    pub(super) fn break_media(&self, node: NodeRef) {
        self.refuse_file(node, BAD_PACKETS);
    }
}
