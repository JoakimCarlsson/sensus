//! What happens before each picture of the page, and when there is nothing else
//! to do.

use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::Value;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use time::clock;

/// How many pictures there are in a second.
const RATE: u64 = 60;
/// How long a program may work when there is nothing else to do.
const IDLE: Duration = Duration::from_millis(50);

/// The functions of a global object that wait for the next picture.
#[derive(Default)]
pub struct Callbacks {
    /// The number of the last one.
    last: Cell<u32>,
    /// Those that wait.
    waiting: RefCell<Vec<(u32, Value)>>,
    /// Those that run now.
    running: RefCell<Vec<(u32, Value)>>,
}

unsafe impl Trace for Callbacks {
    fn trace(&self, marker: &mut Marker) {
        for (_, function) in self.waiting.borrow().iter().chain(&*self.running.borrow()) {
            function.trace(marker);
        }
    }
}

/// The data of an object that tells a program how long it may work.
struct DeadlineData {
    /// When it should end.
    end: Instant,
    /// Whether it runs because it waited for long enough.
    is_late: bool,
}

unsafe impl Trace for DeadlineData {
    fn trace(&self, _: &mut Marker) {}
}

impl Web {
    /// Reports whether programs wait for the next picture.
    pub fn wants_frames(&self) -> bool {
        let globals = self.roots.globals.borrow();
        let mut scopes = globals.iter().filter_map(|global| self.scope_of(*global));
        scopes.any(|scope| !scope.callbacks.waiting.borrow().is_empty())
    }

    /// Returns how long it is until the next picture could be made.
    pub fn until_frame(&self) -> Duration {
        let step = 1_000_000_000 / RATE;
        let passed = clock::since(self.started).as_nanos() as u64;
        Duration::from_nanos(step - passed % step)
    }

    /// Makes sure that there is a next picture.
    pub fn want_frame(&self) {
        if self.is_frame_due.replace(true) {
            return;
        }
        self.queue_timer(
            self.until_frame(),
            crate::task::FRAME,
            Vec::new(),
            |web, _| {
                web.is_frame_due.set(false);
                web.run_frame();
            },
        );
    }

    /// Does what happens before each picture.
    pub fn run_frame(&self) {
        self.step_glides();
        let globals = self.roots.globals.borrow().clone();
        let mut is_held = false;
        for global in globals {
            let Some(scope) = self.scope_of(global) else {
                continue;
            };
            if scope.window.is_some()
                && (self.is_holding_frames(scope.document()) || self.is_paused(scope.document()))
            {
                is_held = true;
                continue;
            }
            if scope.window.is_some() {
                self.tell_reveal(global, scope.document());
                self.enter(scope.realm(), || {
                    self.tell_scrolls(scope.document());
                    if crate::document::info(scope.document())
                        .is_some_and(|info| info.ready.get() == crate::document::Ready::Complete)
                    {
                        crate::timing::note_paint(self);
                    }
                    Ok(())
                });
                self.tell_queries(global);
                self.run_motion(scope.document());
                self.tell_videos(scope.document());
            }
            let calls = &scope.callbacks;
            let waiting = std::mem::take(&mut *calls.waiting.borrow_mut());
            *calls.running.borrow_mut() = waiting;
            let now = match scope.window {
                Some(_) => self.clock(scope.document()),
                None => self.in_realm(scope.realm(), || self.now()),
            };
            loop {
                let next = {
                    let mut running = calls.running.borrow_mut();
                    if running.is_empty() {
                        break;
                    }
                    running.remove(0).1
                };
                let own = next.as_object().and_then(|it| self.realm_of(it).ok());
                self.enter(own.unwrap_or_else(|| scope.realm()), || {
                    self.call_object(next, "", Value::UNDEFINED, &[now.into()])
                });
            }
            if scope.window.is_some() {
                self.enter(scope.realm(), || {
                    self.run_transitions(scope.document());
                    Ok(())
                });
                self.flush_motion(scope.document());
                self.plan_motion(scope.document());
                self.settle_skipping(scope.document());
                self.fix_focus(scope.document());
                self.note_options(scope.document());
            }
        }
        self.follow_processors();
        self.tell_sights();
        self.present_drawings();
        if is_held && self.wants_frames() {
            self.want_frame();
        }
    }
}

/// Runs a function when there is nothing else to do.
fn queue_idle(web: &Web, this: Obj, function: Value, timeout: f64) -> u32 {
    let holder = web.new_array(&[function]);
    let since = clock::now();
    web.queue_timer(
        Duration::from_millis(1),
        0,
        vec![this.erase(), holder.erase()],
        move |web, held| {
            let this: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let holder: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            let Some(scope) = web.scope_of(this) else {
                return;
            };
            web.enter(scope.realm(), || {
                let now = clock::now();
                let end = web.next_task().map_or(IDLE, |wait| wait.min(IDLE));
                let is_late = timeout > 0.0
                    && (now - since).as_secs_f64() * 1000.0 >= timeout
                    && end.is_zero();
                let made = DeadlineData {
                    end: now + end,
                    is_late,
                };
                let deadline = web.new_platform(Interface::named("IdleDeadline"), made);
                let function = holder.dense()[0];
                web.call_object(function, "", Value::UNDEFINED, &[deadline.into()])
            });
        },
    )
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window DedicatedWorkerGlobalScope",
        &[
            call("requestAnimationFrame", |web, this, args| {
                let scope = web.scope_of(this).expect("the interface was checked");
                let calls = &scope.callbacks;
                let number = calls.last.get() + 1;
                calls.last.set(number);
                calls.waiting.borrow_mut().push((number, args[0]));
                web.want_frame();
                Ok(number.into())
            }),
            call("cancelAnimationFrame", |web, this, args| {
                let scope = web.scope_of(this).expect("the interface was checked");
                let number = args[0].as_number().unwrap_or(0.0) as u32;
                let calls = &scope.callbacks;
                for list in [&calls.waiting, &calls.running] {
                    list.borrow_mut().retain(|(known, _)| *known != number);
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Window",
        &[
            call("requestIdleCallback", |web, this, args| {
                let timeout = web.field(args[1], "timeout").as_number();
                Ok(queue_idle(web, this, args[0], timeout.unwrap_or(0.0)).into())
            }),
            call("cancelIdleCallback", |web, _, args| {
                web.stop_timer(args[0].as_number().unwrap_or(0.0) as u32);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "IdleDeadline",
        &[
            call("timeRemaining", |_, this, _| {
                let own = data::<DeadlineData>(&this).expect("the interface was checked");
                let left = own.end.saturating_duration_since(clock::now());
                Ok((left.as_secs_f64() * 1000.0).into())
            }),
            call("didTimeout", |_, this, _| {
                let own = data::<DeadlineData>(&this).expect("the interface was checked");
                Ok(own.is_late.into())
            }),
        ],
    ),
];
