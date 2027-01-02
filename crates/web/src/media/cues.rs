//! The text tracks of media elements and which of their cues are shown.

use super::{HAVE_NOTHING, Media};
use crate::event;
use crate::texttrack::{cue, is_track, track};
use crate::web::Web;
use dom::NodeRef;
use gc::{Gc, List};
use js::object::Obj;

impl Web {
    /// Returns the text tracks of a media element in their order.
    pub fn tracks_of(&self, node: NodeRef) -> Vec<Obj> {
        let media = self.media(node);
        let mut all = media.element_tracks.borrow().clone();
        all.extend(media.own_tracks.borrow().iter().copied());
        all
    }

    /// Finds out which `track` elements came or went.
    pub(super) fn sync_tracks(&self, node: NodeRef) {
        let media = self.media(node);
        let elements: Vec<NodeRef> = node.children().filter(|child| is_track(*child)).collect();
        let now: Vec<Obj> = elements.iter().map(|child| self.track_of(*child)).collect();
        let old = self.hold(media.element_tracks.replace(now.clone()));
        for object in old.iter() {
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

    /// Returns how many seconds of the resource pass until a cue starts or ends.
    pub(super) fn next_cue(&self, node: NodeRef, media: &Media) -> f64 {
        let at = media.now();
        let mut until = f64::INFINITY;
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
                if own.mode.get() == crate::texttrack::SHOWING {
                    for object in &*own.active.borrow() {
                        let times = crate::vtt::times_in(&cue(object).own.borrow().text);
                        for time in times.into_iter().filter(|time| *time > at) {
                            until = until.min(time - at);
                        }
                    }
                }
            }
        }
        until
    }

    /// Makes the cues active that the current position is in and tells about
    /// those that began or ended. Cues that were passed over are told about
    /// after normal playback. Nothing is active before playback began once.
    pub fn time_marches(&self, node: NodeRef, is_normal: bool) {
        let media = self.media(node);
        if media.ready.get() == HAVE_NOTHING || media.has_poster.get() {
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
