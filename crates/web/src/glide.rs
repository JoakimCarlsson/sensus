//! Smooth scrolling: scrolls that take some frames to arrive, and the promises
//! of those who wait for them.

use crate::boxes::Scroller;
use crate::document::info;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::shape::Attributes;
use std::cell::RefCell;
use std::time::{Duration, Instant};
use time::clock;

/// The shortest a smooth scroll takes.
const SHORTEST: Duration = Duration::from_millis(100);
/// The longest a smooth scroll takes.
const LONGEST: Duration = Duration::from_millis(400);

/// A smooth scroll that is under way.
struct Glide {
    /// What is scrolled.
    what: Scroller,
    /// Where it started.
    from: (f64, f64),
    /// Where it ends.
    to: (f64, f64),
    /// When it started.
    start: Instant,
    /// How long it takes.
    span: Duration,
    /// The promises of those who wait for its end.
    waiting: Vec<Obj>,
}

impl Glide {
    /// Returns the window or element that is scrolled.
    fn node(&self) -> dom::NodeRef {
        let (Scroller::Window(node) | Scroller::Element(node)) = self.what;
        node
    }
}

unsafe impl Trace for Glide {
    fn trace(&self, marker: &mut Marker) {
        self.node().trace(marker);
        self.waiting.trace(marker);
    }
}

/// All smooth scrolls that are under way.
#[derive(Default)]
pub struct Glides {
    /// The scrolls, at most one for each thing that is scrolled.
    list: RefCell<Vec<Glide>>,
}

unsafe impl Trace for Glides {
    fn trace(&self, marker: &mut Marker) {
        self.list.borrow().trace(marker);
    }
}

impl Web {
    /// Starts to scroll something smoothly from one place to another.
    pub fn start_glide(&self, what: Scroller, from: (f64, f64), to: (f64, f64)) {
        let far = (to.0 - from.0).hypot(to.1 - from.1);
        let span = Duration::from_secs_f64((far.sqrt() / 200.0).min(1.0)).clamp(SHORTEST, LONGEST);
        self.roots.glides.list.borrow_mut().push(Glide {
            what,
            from,
            to,
            start: clock::now(),
            span,
            waiting: Vec::new(),
        });
        self.want_frame();
    }

    /// Ends the smooth scroll of something where it is, if there is one, and
    /// tells those who wait that it was interrupted.
    pub fn stop_glide(&self, what: Scroller) {
        let found = {
            let mut list = self.roots.glides.list.borrow_mut();
            let at = list.iter().position(|own| own.what == what);
            at.map(|at| list.remove(at))
        };
        if let Some(glide) = found {
            self.end_glide(&self.hold(vec![glide])[0], true);
        }
    }

    /// Returns where the smooth scroll of something ends, if there is one.
    pub fn glide_end(&self, what: Scroller) -> Option<(f64, f64)> {
        let list = self.roots.glides.list.borrow();
        list.iter().find(|own| own.what == what).map(|own| own.to)
    }

    /// Reports whether something is being scrolled smoothly.
    pub fn is_gliding(&self, what: Scroller) -> bool {
        self.glide_end(what).is_some()
    }

    /// Reports whether the window of a document or an element is being
    /// scrolled smoothly.
    pub fn is_gliding_node(&self, node: dom::NodeRef) -> bool {
        let list = self.roots.glides.list.borrow();
        list.iter().any(|own| own.node() == node)
    }

    /// Returns a promise that is resolved when a scroll is done: that of `what`,
    /// or else the one that ends last. It is resolved at once if nothing is
    /// scrolled smoothly.
    pub fn scroll_promise(&self, what: Option<Scroller>) -> Obj {
        let promise = self.new_promise();
        let mut list = self.roots.glides.list.borrow_mut();
        let found = list
            .iter_mut()
            .filter(|own| what.is_none_or(|what| own.what == what))
            .max_by_key(|own| own.start + own.span);
        match found {
            Some(glide) => glide.waiting.push(promise),
            None => {
                drop(list);
                self.resolve_promise(promise, self.scroll_result(false).into());
            }
        }
        promise
    }

    /// Returns what the promise of a scroll is resolved with.
    fn scroll_result(&self, is_interrupted: bool) -> Obj {
        let made = self.new_object();
        let key = self.key("interrupted");
        self.put(made, key, is_interrupted.into(), Attributes::ALL);
        made
    }

    /// Resolves the promises of a scroll that is over.
    fn end_glide(&self, glide: &Glide, is_interrupted: bool) {
        let Some(global) = self.global_for(glide.node().owner()) else {
            return;
        };
        self.in_realm(self.realm_of_window(global), || {
            for promise in &glide.waiting {
                self.resolve_promise(*promise, self.scroll_result(is_interrupted).into());
            }
        });
    }

    /// Moves all smooth scrolls on by the time that passed, before a picture is
    /// made.
    pub fn step_glides(&self) {
        if self.roots.glides.list.borrow().is_empty() {
            return;
        }
        let now = clock::now();
        let mut done = Vec::new();
        let mut steps = Vec::new();
        self.roots.glides.list.borrow_mut().retain_mut(|own| {
            let share = (now - own.start).as_secs_f64() / own.span.as_secs_f64();
            let share = share.min(1.0);
            let eased = share * share * (3.0 - 2.0 * share);
            let along = |from: f64, to: f64| (from + (to - from) * eased).round();
            let at = (along(own.from.0, own.to.0), along(own.from.1, own.to.1));
            let is_over = share >= 1.0;
            steps.push((own.what, if is_over { own.to } else { at }));
            if is_over {
                done.push(Glide {
                    waiting: std::mem::take(&mut own.waiting),
                    ..*own
                });
            }
            !is_over
        });
        let done = self.hold(done);
        for (what, at) in steps {
            let is_still = self.put_scroll(what, at) == at;
            let is_over = done.iter().any(|glide| glide.what == what);
            if is_still && !is_over {
                continue;
            }
            let (Scroller::Window(target) | Scroller::Element(target)) = what;
            let document = target.owner();
            if let Some(info) = info(document) {
                let looks = info.looks.borrow();
                if looks.as_ref().is_some_and(|looks| looks.asks.get()) {
                    crate::info::bump();
                }
                let mut waiting = info.scroll_events.borrow_mut();
                if !waiting.contains(&target) {
                    waiting.push(target);
                }
            }
        }
        for glide in done.iter() {
            self.end_glide(glide, false);
        }
        if !self.roots.glides.list.borrow().is_empty() {
            self.want_frame();
        }
    }
}
