//! Animations: when they run, and what programs do with them.

use crate::bind::{Class, NEW, both, call};
use crate::document::info;
use crate::effect::{EffectData, Moment, Phase, effect};
use crate::event;
use crate::idl::Interface;
use crate::motion::Motion;
use crate::object::data;
use crate::streams::mark_handled;
use crate::web::Web;
use css::block::Target;
use css::cascade::PseudoKey;
use dom::{Atom, NodeRef, Tree};
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};

/// What an animation waits for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pending {
    /// Nothing.
    #[default]
    None,
    /// To be played.
    Play,
    /// To be paused.
    Pause,
}

/// Whether later animations took the place of one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Replaced {
    /// None did.
    #[default]
    Active,
    /// It has no effect anymore.
    Removed,
    /// The program wants to keep it.
    Persisted,
}

/// What a transition goes between.
#[derive(Clone)]
pub struct Course {
    /// The property.
    pub target: Target,
    /// The value it starts with.
    pub start: css::Value,
    /// The value it ends with.
    pub end: css::Value,
    /// The value a transition back would end with.
    pub back: css::Value,
    /// How much of its time it takes because it goes back early.
    pub factor: f64,
}

/// Where an animation comes from.
pub enum Origin {
    /// A program made it.
    Program,
    /// Styles name its keyframes.
    Style {
        /// The name.
        name: Atom,
        /// The place in the list of names.
        index: Cell<usize>,
        /// The rule the keyframes are from.
        rule: RefCell<Option<std::rc::Rc<css::sheet::Rule>>>,
        /// Whether styles want it to be paused.
        is_paused: Cell<bool>,
    },
    /// A value changed.
    Transition(Course),
}

/// Parts of an animation of styles that a program changed.
pub mod own {
    #![allow(missing_docs)]
    pub const PLAY_STATE: u16 = 1;
    pub const KEYFRAMES: u16 = 2;
    pub const DURATION: u16 = 4;
    pub const DELAY: u16 = 8;
    pub const ITERATIONS: u16 = 16;
    pub const DIRECTION: u16 = 32;
    pub const FILL: u16 = 64;
    pub const EFFECT: u16 = 128;
}

/// The data of an animation.
pub struct AnimationData {
    /// What it does.
    pub effect: Cell<Option<Obj>>,
    /// The time it follows.
    pub timeline: Cell<Option<Obj>>,
    /// When it started, by that time.
    pub start: Cell<Option<f64>>,
    /// Its own time while that stands still.
    hold: Cell<Option<f64>>,
    /// Its own time when it was looked at last.
    previous: Cell<Option<f64>>,
    /// How fast it is.
    rate: Cell<f64>,
    /// How fast it will be.
    next_rate: Cell<Option<f64>>,
    /// What it waits for.
    pub pending: Cell<Pending>,
    /// The promise that it is ready.
    ready: Cell<Obj>,
    /// The promise that it is finished.
    finished: Cell<Obj>,
    /// Whether that promise is kept.
    is_finished: Cell<bool>,
    /// Whether it is about to be looked whether it is finished.
    is_checking: Cell<bool>,
    /// The name a program gave it.
    id: RefCell<String>,
    /// Whether later ones took its place.
    pub replaced: Cell<Replaced>,
    /// Where it comes from.
    pub origin: Origin,
    /// The element whose styles it belongs to.
    pub owner: Cell<Option<(NodeRef, Option<PseudoKey>)>>,
    /// Its number, more for later ones.
    pub number: Cell<u64>,
    /// What a program changed.
    pub changed: Cell<u16>,
    /// Where it was when programs were told last, with the repetition.
    pub told: Cell<(Phase, f64)>,
}

unsafe impl Trace for AnimationData {
    fn trace(&self, marker: &mut Marker) {
        self.effect.trace(marker);
        self.timeline.trace(marker);
        self.ready.trace(marker);
        self.finished.trace(marker);
        if let Some((node, _)) = self.owner.get() {
            node.trace(marker);
        }
    }
}

/// Returns the data of an animation.
pub fn animation(object: &Obj) -> &AnimationData {
    data::<AnimationData>(object).expect("the interface was checked")
}

/// The data of a `DocumentTimeline`.
pub struct TimelineData {
    /// The document whose pictures it follows.
    document: NodeRef,
    /// When it started.
    origin: f64,
}

unsafe impl Trace for TimelineData {
    fn trace(&self, marker: &mut Marker) {
        self.document.trace(marker);
    }
}

impl AnimationData {
    /// Returns how fast it is or is about to be.
    pub fn speed(&self) -> f64 {
        self.next_rate.get().unwrap_or(self.rate.get())
    }

    /// Uses the speed that was asked for.
    fn take_rate(&self) {
        if let Some(rate) = self.next_rate.take() {
            self.rate.set(rate);
        }
    }

    /// Returns when its effect is over.
    pub fn end(&self) -> f64 {
        let effect_object = self.effect.get();
        effect_object.map_or(0.0, |object| effect(&object).timing.borrow().end())
    }
}

impl Web {
    /// Returns the time of a timeline.
    fn time_of(&self, timeline: Obj) -> Option<f64> {
        let own = data::<TimelineData>(&timeline)?;
        let info = info(own.document)?;
        let scope = self.scope_of(info.global.get()?)?;
        if scope.window().is_closed.get() || scope.document() != own.document {
            return None;
        }
        Some(self.clock(own.document) - own.origin)
    }

    /// Returns the timeline of a document.
    pub fn timeline_of(&self, document: NodeRef) -> Obj {
        let info = info(document).expect("the document has data");
        if let Some(timeline) = info.motion.timeline.get() {
            return timeline;
        }
        let made = TimelineData {
            document,
            origin: 0.0,
        };
        let realm = self.realm_for(document);
        let interface = Interface::named("DocumentTimeline");
        let timeline = self.in_realm(realm, || self.new_platform(interface, made));
        info.motion.timeline.set(Some(timeline));
        timeline
    }

    /// Makes an animation that does nothing yet.
    pub fn new_animation(
        &self,
        proto: Obj,
        interface: Interface,
        origin: Origin,
        effect_object: Option<Obj>,
        timeline: Option<Obj>,
    ) -> Obj {
        let made = AnimationData {
            effect: Cell::new(None),
            timeline: Cell::new(timeline),
            start: Cell::new(None),
            hold: Cell::new(None),
            previous: Cell::new(None),
            rate: Cell::new(1.0),
            next_rate: Cell::new(None),
            pending: Cell::default(),
            ready: Cell::new(self.new_promise()),
            finished: Cell::new(self.new_promise()),
            is_finished: Cell::new(false),
            is_checking: Cell::new(false),
            id: RefCell::default(),
            replaced: Cell::default(),
            origin,
            owner: Cell::new(None),
            number: Cell::new(Motion::next_number()),
            changed: Cell::new(0),
            told: Cell::default(),
        };
        let object = self.new_platform_with(proto, interface, made);
        self.resolve_promise(animation(&object).ready.get(), object.into());
        if let Some(own) = effect_object {
            if let Some(before) = effect(&own).animation.get() {
                self.set_effect(before, None);
            }
            animation(&object).effect.set(Some(own));
            effect(&own).animation.set(Some(object));
        }
        object
    }

    /// Returns the time of the timeline of an animation.
    fn timeline_time(&self, own: &AnimationData) -> Option<f64> {
        self.time_of(own.timeline.get()?)
    }

    /// Returns the own time of an animation.
    pub fn current_time(&self, object: Obj) -> Option<f64> {
        let own = animation(&object);
        own.hold.get().or_else(|| self.running_time(own))
    }

    /// Returns the own time as if it did not stand still.
    fn running_time(&self, own: &AnimationData) -> Option<f64> {
        let (start, now) = (own.start.get()?, self.timeline_time(own)?);
        Some((now - start) * own.rate.get())
    }

    /// Returns the state of an effect now.
    pub fn moment_of(&self, object: Obj) -> Moment {
        let own = effect(&object);
        let Some(running) = own.animation.get() else {
            return Moment::default();
        };
        let local = self.current_time(running);
        let is_backwards = animation(&running).rate.get() < 0.0;
        own.timing.borrow().at(local, is_backwards)
    }

    /// Returns the state of an effect now, where the end still belongs to the
    /// time it is active.
    pub fn last_moment_of(&self, object: Obj) -> Moment {
        let now = self.moment_of(object);
        let own = effect(&object);
        let Some(running) = own.animation.get() else {
            return now;
        };
        let mut timing = own.timing.borrow().clone();
        let local = self.current_time(running);
        let (start, stop) = timing.bounds();
        if now.progress.is_some() || local != Some(start) && local != Some(stop) {
            return now;
        }
        timing.fill = crate::effect::Fill::Both;
        timing.at(local, animation(&running).rate.get() < 0.0)
    }

    /// Returns the name of the state an animation is in.
    pub fn play_state(&self, object: Obj) -> &'static str {
        let own = animation(&object);
        let now = self.current_time(object);
        let pending = own.pending.get();
        if now.is_none() && own.start.get().is_none() && pending == Pending::None {
            return "idle";
        }
        if pending == Pending::Pause || own.start.get().is_none() && pending != Pending::Play {
            return "paused";
        }
        let rate = own.speed();
        match now {
            Some(now) if rate > 0.0 && now >= own.end() || rate < 0.0 && now <= 0.0 => "finished",
            _ => "running",
        }
    }

    /// Says that what an animation does changed.
    fn note_animation(&self, object: Obj) {
        self.enlist(object);
        crate::motion::shake();
    }

    /// Sets the own time of an animation without looking whether it is
    /// finished.
    fn seek(&self, own: &AnimationData, to: f64) {
        let now = self.timeline_time(own);
        let rate = own.rate.get();
        match now {
            Some(now) if own.hold.get().is_none() && own.start.get().is_some() && rate != 0.0 => {
                own.start.set(Some(now - to / rate));
            }
            _ => own.hold.set(Some(to)),
        }
        if now.is_none() {
            own.start.set(None);
        }
        own.previous.set(None);
    }

    /// Sets the own time of an animation.
    ///
    /// # Errors
    ///
    /// Fails when it had one and none is given.
    pub fn set_current_time(&self, object: Obj, to: Option<f64>) -> Result<()> {
        let own = animation(&object);
        let Some(to) = to else {
            if self.current_time(object).is_some() {
                let message = "currentTime may not be changed from resolved to unresolved";
                return Err(self.fail(ErrorKind::Type, message));
            }
            return Ok(());
        };
        self.seek(own, to);
        if own.pending.get() == Pending::Pause {
            own.hold.set(Some(to));
            own.take_rate();
            own.start.set(None);
            own.pending.set(Pending::None);
            self.resolve_promise(own.ready.get(), object.into());
        }
        self.update_finished(object, true, false);
        self.note_animation(object);
        Ok(())
    }

    /// Sets when an animation started.
    fn set_start_time(&self, object: Obj, start: Option<f64>) {
        let own = animation(&object);
        if self.timeline_time(own).is_none() && start.is_some() {
            own.hold.set(None);
        }
        let before = self.current_time(object);
        own.take_rate();
        own.start.set(start);
        if start.is_some() {
            if own.rate.get() != 0.0 {
                own.hold.set(None);
            }
        } else {
            own.hold.set(before);
        }
        if own.pending.replace(Pending::None) != Pending::None {
            self.resolve_promise(own.ready.get(), object.into());
        }
        self.update_finished(object, true, false);
        self.note_animation(object);
    }

    /// Plays an animation. `rewinds` tells whether it starts anew if it is
    /// over.
    ///
    /// # Errors
    ///
    /// Fails when it would have to start at an end that never comes.
    pub fn play(&self, object: Obj, rewinds: bool) -> Result<()> {
        let own = animation(&object);
        let was_pausing = own.pending.get() == Pending::Pause;
        let rate = own.speed();
        let end = own.end();
        let now = self.current_time(object);
        let is_out = now.is_none_or(|now| {
            if rate >= 0.0 {
                now < 0.0 || now >= end
            } else {
                now <= 0.0 || now > end
            }
        });
        let mut target = None;
        if rewinds && is_out {
            if rate < 0.0 && end.is_infinite() {
                let message = "Cannot play reversed Animation with infinite target effect end.";
                return Err(self.fail_dom("InvalidStateError", message));
            }
            target = Some(if rate >= 0.0 { 0.0 } else { end });
        } else if now.is_none() {
            target = Some(0.0);
        }
        if let Some(target) = target {
            own.start.set(None);
            own.hold.set(Some(target));
        } else if own.hold.get().is_some() {
            own.start.set(None);
        }
        let had_promise = own.pending.replace(Pending::None) != Pending::None;
        if own.hold.get().is_none() && !was_pausing && own.next_rate.get().is_none() {
            return Ok(());
        }
        if !had_promise {
            own.ready.set(self.new_promise());
        }
        own.pending.set(Pending::Play);
        self.update_finished(object, false, false);
        self.note_animation(object);
        self.want_frame();
        Ok(())
    }

    /// Pauses an animation.
    ///
    /// # Errors
    ///
    /// Fails when it would have to start at an end that never comes.
    pub fn pause(&self, object: Obj) -> Result<()> {
        let own = animation(&object);
        if own.pending.get() == Pending::Pause || self.play_state(object) == "paused" {
            return Ok(());
        }
        if self.current_time(object).is_none() {
            let end = own.end();
            if own.speed() < 0.0 && end.is_infinite() {
                let message = "Cannot pause reversed Animation with infinite target effect end.";
                return Err(self.fail_dom("InvalidStateError", message));
            }
            let start = if own.speed() >= 0.0 { 0.0 } else { end };
            own.hold.set(Some(start));
        }
        if own.pending.replace(Pending::Pause) == Pending::None {
            own.ready.set(self.new_promise());
        }
        self.update_finished(object, false, false);
        self.note_animation(object);
        self.want_frame();
        Ok(())
    }

    /// Does what an animation waits for.
    pub fn settle(&self, object: Obj) {
        let own = animation(&object);
        let Some(now) = self.timeline_time(own) else {
            return;
        };
        match own.pending.replace(Pending::None) {
            Pending::None => return,
            Pending::Play => {
                if let Some(hold) = own.hold.get() {
                    own.take_rate();
                    let rate = own.rate.get();
                    if rate == 0.0 {
                        own.start.set(Some(now));
                    } else {
                        own.start.set(Some(now - hold / rate));
                        own.hold.set(None);
                    }
                } else if let Some(start) = own.start.get()
                    && own.next_rate.get().is_some()
                {
                    let current = (now - start) * own.rate.get();
                    own.take_rate();
                    let rate = own.rate.get();
                    if rate == 0.0 {
                        own.hold.set(Some(current));
                        own.start.set(Some(now));
                    } else {
                        own.start.set(Some(now - current / rate));
                    }
                }
            }
            Pending::Pause => {
                if let Some(start) = own.start.get()
                    && own.hold.get().is_none()
                {
                    own.hold.set(Some((now - start) * own.rate.get()));
                }
                own.take_rate();
                own.start.set(None);
            }
        }
        self.resolve_promise(own.ready.get(), object.into());
        self.update_finished(object, false, false);
        crate::motion::shake();
    }

    /// Brings an animation to its end.
    ///
    /// # Errors
    ///
    /// Fails when it has none.
    fn complete(&self, object: Obj) -> Result<()> {
        let own = animation(&object);
        let (rate, end) = (own.speed(), own.end());
        if rate == 0.0 || rate > 0.0 && end.is_infinite() {
            let message = "Cannot finish Animation with a playbackRate of 0 or an infinite end.";
            return Err(self.fail_dom("InvalidStateError", message));
        }
        own.take_rate();
        let limit = if rate > 0.0 { end } else { 0.0 };
        self.seek(own, limit);
        let now = self.timeline_time(own);
        if own.start.get().is_none()
            && let Some(now) = now
        {
            own.start.set(Some(now - limit / rate));
        }
        if own.pending.get() != Pending::None && own.start.get().is_some() {
            if own.pending.get() == Pending::Pause {
                own.hold.set(None);
            }
            own.pending.set(Pending::None);
            self.resolve_promise(own.ready.get(), object.into());
        }
        self.update_finished(object, true, true);
        self.note_animation(object);
        Ok(())
    }

    /// Takes the effect of an animation away.
    pub fn cancel(&self, object: Obj) {
        let own = animation(&object);
        if self.play_state(object) != "idle" {
            let before = self.moment_of_animation(object);
            let error = |web: &Web| {
                let message = "The user aborted a request.";
                crate::error::new_exception(web, "AbortError", message)
            };
            if own.pending.replace(Pending::None) != Pending::None {
                own.take_rate();
                let ready = own.ready.get();
                mark_handled(ready);
                self.reject_promise(ready, error(self).into());
                own.ready.set(self.new_promise());
                self.resolve_promise(own.ready.get(), object.into());
            }
            if !own.is_finished.get() {
                let finished = own.finished.get();
                mark_handled(finished);
                self.reject_promise(finished, error(self).into());
            }
            own.finished.set(self.new_promise());
            own.is_finished.set(false);
            let now = self.timeline_time(own);
            self.queue_playback(object, "cancel", None, now);
            self.tell_canceled(object, before);
        }
        own.hold.set(None);
        own.start.set(None);
        own.told.set((Phase::Idle, 0.0));
        crate::motion::shake();
    }

    /// Returns the state of the effect of an animation.
    pub fn moment_of_animation(&self, object: Obj) -> Moment {
        let effect_object = animation(&object).effect.get();
        effect_object.map_or_else(Moment::default, |object| self.moment_of(object))
    }

    /// Queues an event about how an animation plays.
    pub fn queue_playback(&self, object: Obj, kind: &str, current: Option<f64>, now: Option<f64>) {
        let shown = |time: Option<f64>| time.map_or(Value::NULL, Value::from);
        let fields = [
            ("currentTime", shown(current)),
            ("timelineTime", shown(now)),
        ];
        let interface = Interface::named("AnimationPlaybackEvent");
        let made = event::new_event(self, interface, kind, 0, &fields);
        let time = if kind == "finish" { now } else { None };
        self.queue_event(object, object, made, time);
    }

    /// Looks whether an animation is finished. `did_seek` tells whether its
    /// time was just set, `at_once` whether programs are told right now.
    pub fn update_finished(&self, object: Obj, did_seek: bool, at_once: bool) {
        let own = animation(&object);
        let free = if did_seek {
            self.current_time(object)
        } else {
            self.running_time(own)
        };
        if let Some(time) = free
            && own.start.get().is_some()
            && own.pending.get() == Pending::None
        {
            let (rate, end) = (own.rate.get(), own.end());
            let before = own.previous.get();
            if rate > 0.0 && time >= end {
                own.hold.set(Some(if did_seek {
                    time
                } else {
                    before.map_or(end, |before| before.max(end))
                }));
            } else if rate < 0.0 && time <= 0.0 {
                own.hold.set(Some(if did_seek {
                    time
                } else {
                    before.map_or(0.0, |before| before.min(0.0))
                }));
            } else if rate != 0.0
                && let Some(now) = self.timeline_time(own)
            {
                if did_seek && let Some(hold) = own.hold.get() {
                    own.start.set(Some(now - hold / rate));
                }
                own.hold.set(None);
            }
        }
        own.previous.set(self.current_time(object));
        let is_over = self.play_state(object) == "finished";
        if is_over && !own.is_finished.get() {
            if at_once {
                self.tell_finished(object);
            } else if !own.is_checking.replace(true) {
                self.queue_microtask(
                    |vm, args| {
                        let web = Web::of(vm);
                        let object = args.capture(0).as_object().expect("it is an animation");
                        if animation(&object).is_checking.replace(false) {
                            web.tell_finished(object);
                        }
                        Ok(Value::UNDEFINED)
                    },
                    vec![object.into()],
                );
            }
        } else if !is_over && own.is_finished.replace(false) {
            own.finished.set(self.new_promise());
        }
    }

    /// Tells programs that an animation is finished, if it still is.
    fn tell_finished(&self, object: Obj) {
        let own = animation(&object);
        own.is_checking.set(false);
        if self.play_state(object) != "finished" || own.is_finished.replace(true) {
            return;
        }
        self.resolve_promise(own.finished.get(), object.into());
        let now = self.current_time(object);
        self.queue_playback(object, "finish", now, self.timeline_time(own));
    }

    /// Gives an animation another effect.
    pub fn set_effect(&self, object: Obj, new: Option<Obj>) {
        let own = animation(&object);
        if own.effect.get() == new {
            return;
        }
        if let Some(old) = own.effect.get() {
            effect(&old).animation.set(None);
        }
        if let Some(new) = new {
            if let Some(before) = effect(&new).animation.get() {
                self.set_effect(before, None);
            }
            effect(&new).animation.set(Some(object));
        }
        own.effect.set(new);
        own.changed.set(own.changed.get() | own::EFFECT);
        self.update_finished(object, false, false);
        self.targets_changed();
        self.note_animation(object);
    }

    /// Follows a change of the effect of an animation.
    pub fn effect_changed(&self, object: Obj) {
        self.update_finished(object, false, false);
        self.note_animation(object);
        self.want_frame();
    }

    /// Notes what a program changed about the timing of an animation.
    pub fn timing_set(&self, object: Obj, has: &dyn Fn(&str) -> bool) {
        let own = animation(&object);
        let mut bits = own.changed.get();
        for (name, bit) in [
            ("duration", own::DURATION),
            ("delay", own::DELAY),
            ("iterations", own::ITERATIONS),
            ("direction", own::DIRECTION),
            ("fill", own::FILL),
        ] {
            if has(name) {
                bits |= bit;
            }
        }
        own.changed.set(bits);
    }

    /// Notes that a program changed the keyframes of an animation.
    pub fn keyframes_set(&self, object: Obj) {
        let own = animation(&object);
        own.changed.set(own.changed.get() | own::KEYFRAMES);
        self.targets_changed();
    }

    /// Changes what an effect is for.
    pub fn with_moved_target(&self, object: Obj, change: impl FnOnce(&EffectData)) {
        change(effect(&object));
        self.targets_changed();
        if let Some(running) = effect(&object).animation.get() {
            self.effect_changed(running);
        }
    }

    /// Brings an effect up to date with the styles it comes from.
    pub fn refresh_effect(&self, object: Obj) {
        if let Some(running) = effect(&object).animation.get() {
            self.refresh(running);
        }
    }

    /// Brings an animation up to date with the styles it comes from.
    fn refresh(&self, object: Obj) {
        if let Some((node, _)) = animation(&object).owner.get() {
            self.flush_motion(node.owner());
        }
    }

    /// Changes how fast an animation is.
    fn set_rate(&self, object: Obj, rate: f64) -> Result<()> {
        let own = animation(&object);
        own.next_rate.set(None);
        let before = self.current_time(object);
        own.rate.set(rate);
        if before.is_some() {
            self.set_current_time(object, before)?;
        }
        Ok(())
    }

    /// Changes how fast an animation is without a jump.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be played that way.
    fn update_rate(&self, object: Obj, rate: f64) -> Result<()> {
        let own = animation(&object);
        let before = self.play_state(object);
        own.next_rate.set(Some(rate));
        if own.pending.get() != Pending::None {
            return Ok(());
        }
        match before {
            "idle" | "paused" => own.take_rate(),
            "finished" => {
                let time = self.running_time(own).or(self.current_time(object));
                let now = self.timeline_time(own);
                own.start.set(match (now, time) {
                    (Some(now), Some(_)) if rate == 0.0 => Some(now),
                    (Some(now), Some(time)) => Some(now - time / rate),
                    _ => None,
                });
                own.take_rate();
                self.update_finished(object, false, false);
                self.note_animation(object);
            }
            _ => self.play(object, false)?,
        }
        Ok(())
    }

    /// Plays an animation the other way.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be played that way.
    fn reverse(&self, object: Obj) -> Result<()> {
        let own = animation(&object);
        if self.timeline_time(own).is_none() {
            let message = "Cannot reverse an animation with no active timeline";
            return Err(self.fail_dom("InvalidStateError", message));
        }
        let before = own.next_rate.get();
        own.next_rate.set(Some(-own.speed()));
        if let Err(error) = self.play(object, true) {
            own.next_rate.set(before);
            return Err(error);
        }
        Ok(())
    }

    /// Makes an animation follow another time.
    fn set_timeline(&self, object: Obj, timeline: Option<Obj>) {
        let own = animation(&object);
        if own.timeline.get() == timeline {
            return;
        }
        if own.start.get().is_some() {
            own.hold.set(None);
        }
        own.timeline.set(timeline);
        self.update_finished(object, false, false);
        self.note_animation(object);
        self.want_frame();
    }

    /// Plays an animation a program asked an element for.
    ///
    /// # Errors
    ///
    /// Fails when the keyframes or options are not valid.
    fn animate(&self, node: NodeRef, keyframes: Value, options: Value) -> Result<Obj> {
        let proto = self.proto_of_interface(Interface::named("KeyframeEffect"));
        let made = self.new_effect(proto, Some(node), keyframes, options)?;
        let timeline = match self.field(options, "timeline") {
            Value::NULL => None,
            given => Some(
                given
                    .as_object()
                    .unwrap_or_else(|| self.timeline_of(node.owner())),
            ),
        };
        let interface = Interface::named("Animation");
        let proto = self.proto_of_interface(interface);
        let object = self.new_animation(proto, interface, Origin::Program, Some(made), timeline);
        if let Some(id) = self.string_field(options, "id") {
            *animation(&object).id.borrow_mut() = id;
        }
        self.targets_changed();
        self.play(object, true)?;
        Ok(object)
    }

    /// Returns animations as an array.
    fn list_animations(&self, found: Vec<Obj>) -> Value {
        let found = List::from_vec(&self.heap, found);
        let values: Vec<Value> = found.iter().map(|object| (*object).into()).collect();
        self.new_array(&values).into()
    }

    /// Writes what an animation does into the `style` attribute of its element.
    ///
    /// # Errors
    ///
    /// Fails when the element cannot have one or is not shown.
    fn commit_styles(&self, object: Obj) -> Result<()> {
        self.refresh(object);
        let own = animation(&object).effect.get();
        let node = own.and_then(|own| effect(&own).target.get());
        let Some((own, node)) = own.zip(node) else {
            let message = "Animation does not have a target element";
            return Err(self.fail_dom("InvalidStateError", message));
        };
        if effect(&own).pseudo.get().is_some() || !crate::cssom::has_style(node) {
            let message = "The target cannot have a style attribute";
            return Err(self.fail_dom("NoModificationAllowedError", message));
        }
        let is_shown = crate::node::is_connected(node) && self.is_rendered(node);
        if !is_shown {
            let message = "Target element is not rendered";
            return Err(self.fail_dom("InvalidStateError", message));
        }
        let values = self.committed_values(object, node);
        crate::cssom::edit_inline(self, node, |block| {
            for (target, value) in &values {
                block.push(*target, value.clone(), false);
            }
            !values.is_empty()
        });
        Ok(())
    }
}

/// Returns a time a program gave.
fn time_in(web: &Web, value: Value) -> Result<Option<f64>> {
    if value.is_nullish() {
        return Ok(None);
    }
    match value.as_number() {
        Some(time) => Ok(Some(time)),
        None => Err(web.fail(ErrorKind::Type, "The time must be in milliseconds")),
    }
}

/// Returns a time as programs see it.
fn shown_time(time: Option<f64>) -> Value {
    time.map_or(Value::NULL, Value::from)
}

/// Makes an `Animation`.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let timeline = match args.get(1) {
        Some(given) if given.is_null() => None,
        given => Some(
            given
                .and_then(|given| given.as_object())
                .unwrap_or_else(|| web.timeline_of(web.document())),
        ),
    };
    let own = args[0].as_object();
    let interface = Interface::named("Animation");
    let made = web.new_animation(proto, interface, Origin::Program, own, timeline);
    web.targets_changed();
    Ok(made.into())
}

/// Notes that a program decides whether an animation plays.
fn takes_over(this: Obj) {
    let own = animation(&this);
    own.changed.set(own.changed.get() | own::PLAY_STATE);
}

/// Returns the animations of an element, and of those inside of it if that is
/// asked for.
fn animations_of(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let is_deep = web.flag(args[0], "subtree");
    let key = web
        .read_pseudo(web.field(args[0], "pseudoElement"))?
        .map(|(key, _)| key);
    web.flush_motion(node.owner());
    let found = web.current_animations(node.owner(), |target, pseudo| {
        if target != node {
            return is_deep && key.is_none() && node.contains(target);
        }
        pseudo == key || is_deep && key.is_none()
    });
    Ok(web.list_animations(found))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Animation",
        &[
            call(NEW, construct),
            both(
                "id",
                |web, this, _| Ok(web.text(&animation(&this).id.borrow())),
                |web, this, args| {
                    *animation(&this).id.borrow_mut() = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "effect",
                |_, this, _| {
                    Ok(animation(&this)
                        .effect
                        .get()
                        .map_or(Value::NULL, Value::from))
                },
                |web, this, args| {
                    web.refresh(this);
                    web.set_effect(this, args[0].as_object());
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "timeline",
                |_, this, _| {
                    Ok(animation(&this)
                        .timeline
                        .get()
                        .map_or(Value::NULL, Value::from))
                },
                |web, this, args| {
                    web.set_timeline(this, args[0].as_object());
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "startTime",
                |web, this, _| {
                    web.refresh(this);
                    Ok(shown_time(animation(&this).start.get()))
                },
                |web, this, args| {
                    let time = time_in(web, args[0])?;
                    web.refresh(this);
                    takes_over(this);
                    web.set_start_time(this, time);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "currentTime",
                |web, this, _| {
                    web.refresh(this);
                    Ok(shown_time(web.current_time(this)))
                },
                |web, this, args| {
                    let time = time_in(web, args[0])?;
                    web.refresh(this);
                    web.set_current_time(this, time)?;
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "playbackRate",
                |_, this, _| Ok(animation(&this).rate.get().into()),
                |web, this, args| {
                    web.refresh(this);
                    web.set_rate(this, args[0].as_number().unwrap_or(1.0))?;
                    web.note_animation(this);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("playState", |web, this, _| {
                web.refresh(this);
                Ok(web.text(web.play_state(this)))
            }),
            call("replaceState", |web, this, _| {
                Ok(web.text(match animation(&this).replaced.get() {
                    Replaced::Active => "active",
                    Replaced::Removed => "removed",
                    Replaced::Persisted => "persisted",
                }))
            }),
            call("pending", |web, this, _| {
                web.refresh(this);
                Ok((animation(&this).pending.get() != Pending::None).into())
            }),
            call("overallProgress", |web, this, _| {
                web.refresh(this);
                let own = animation(&this);
                let (now, end) = (web.current_time(this), own.end());
                Ok(match now {
                    Some(now) if own.effect.get().is_some() => {
                        if end == 0.0 {
                            Value::from(if now < 0.0 { 0 } else { 1 })
                        } else if end.is_infinite() {
                            Value::from(0)
                        } else {
                            (now / end).clamp(0.0, 1.0).into()
                        }
                    }
                    _ => Value::NULL,
                })
            }),
            call("ready", |web, this, _| {
                web.refresh(this);
                Ok(animation(&this).ready.get().into())
            }),
            call("finished", |web, this, _| {
                web.refresh(this);
                Ok(animation(&this).finished.get().into())
            }),
            call("cancel", |web, this, _| {
                web.refresh(this);
                web.cancel(this);
                Ok(Value::UNDEFINED)
            }),
            call("finish", |web, this, _| {
                web.refresh(this);
                takes_over(this);
                web.complete(this)?;
                Ok(Value::UNDEFINED)
            }),
            call("play", |web, this, _| {
                web.refresh(this);
                takes_over(this);
                web.play(this, true)?;
                Ok(Value::UNDEFINED)
            }),
            call("pause", |web, this, _| {
                web.refresh(this);
                takes_over(this);
                web.pause(this)?;
                Ok(Value::UNDEFINED)
            }),
            call("reverse", |web, this, _| {
                web.refresh(this);
                takes_over(this);
                web.reverse(this)?;
                Ok(Value::UNDEFINED)
            }),
            call("updatePlaybackRate", |web, this, args| {
                web.refresh(this);
                web.update_rate(this, args[0].as_number().unwrap_or(1.0))?;
                Ok(Value::UNDEFINED)
            }),
            call("persist", |web, this, _| {
                let own = animation(&this);
                if own.replaced.replace(Replaced::Persisted) == Replaced::Removed {
                    web.note_animation(this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("commitStyles", |web, this, _| {
                web.commit_styles(this)?;
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "CSSAnimation",
        &[call("animationName", |web, this, _| {
            Ok(match &animation(&this).origin {
                Origin::Style { name, .. } => web.text(name.as_str()),
                _ => web.text(""),
            })
        })],
    ),
    (
        "CSSTransition",
        &[call("transitionProperty", |web, this, _| {
            Ok(match &animation(&this).origin {
                Origin::Transition(course) => web.text(course.target.name()),
                _ => web.text(""),
            })
        })],
    ),
    (
        "AnimationTimeline",
        &[
            call("currentTime", |web, this, _| {
                Ok(shown_time(web.time_of(this)))
            }),
            call("duration", |_, _, _| Ok(Value::NULL)),
        ],
    ),
    (
        "DocumentTimeline",
        &[call(NEW, |web, proto, args| {
            let origin = web.field(args[0], "originTime").as_number();
            let made = TimelineData {
                document: web.document(),
                origin: origin.unwrap_or(0.0),
            };
            let interface = Interface::named("DocumentTimeline");
            Ok(web.new_platform_with(proto, interface, made).into())
        })],
    ),
    (
        "Document",
        &[call("timeline", |web, this, _| {
            Ok(web.timeline_of(web.node(this)).into())
        })],
    ),
    (
        "Document ShadowRoot",
        &[call("getAnimations", |web, this, _| {
            let top = web.node(this);
            web.flush_motion(top.owner());
            let found = web.current_animations(top.owner(), |target, _| top.contains(target));
            Ok(web.list_animations(found))
        })],
    ),
    (
        "Element",
        &[
            call("animate", |web, this, args| {
                let options = args.get(1).copied().unwrap_or(Value::UNDEFINED);
                Ok(web.animate(web.node(this), args[0], options)?.into())
            }),
            call("getAnimations", animations_of),
        ],
    ),
];
