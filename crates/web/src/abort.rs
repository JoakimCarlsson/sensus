//! `AbortController` and `AbortSignal`.

use crate::bind::{Class, NEW, call};
use crate::event;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// The interface of signals.
const SIGNAL: Interface = Interface::named("AbortSignal");

/// The data of a signal.
#[derive(Default)]
struct SignalData {
    /// The reason, or nothing while it is not aborted.
    reason: Cell<Option<Value>>,
    /// Functions to call when it is.
    algorithms: RefCell<Vec<Value>>,
    /// Signals that follow it.
    followers: RefCell<Vec<Obj>>,
    /// Signals it follows.
    sources: RefCell<Vec<Obj>>,
    /// Whether it follows others at all.
    is_dependent: Cell<bool>,
}

unsafe impl Trace for SignalData {
    fn trace(&self, marker: &mut Marker) {
        self.reason.trace(marker);
        self.algorithms.borrow().trace(marker);
        self.followers.borrow().trace(marker);
        self.sources.borrow().trace(marker);
    }
}

/// The data of a controller: its signal.
struct ControllerData(Obj);

unsafe impl Trace for ControllerData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the data of a signal.
fn signal(object: &Obj) -> &SignalData {
    data::<SignalData>(object).expect("the object is a signal")
}

/// Reports whether a signal is aborted.
pub fn is_aborted(object: Obj) -> bool {
    signal(&object).reason.get().is_some()
}

/// Returns why a signal is aborted, if it is.
pub fn reason(object: Obj) -> Option<Value> {
    signal(&object).reason.get()
}

/// Calls a function once a signal is aborted.
pub fn add_algorithm(object: Obj, function: Value) {
    if !is_aborted(object) {
        signal(&object).algorithms.borrow_mut().push(function);
    }
}

/// Forgets a function given to [`add_algorithm`].
pub fn remove_algorithm(object: Obj, function: Value) {
    let mut algorithms = signal(&object).algorithms.borrow_mut();
    algorithms.retain(|known| *known != function);
}

/// Makes a signal.
pub fn new_signal(web: &Web) -> Obj {
    web.new_platform(SIGNAL, SignalData::default())
}

/// Aborts a signal and those that follow it.
pub fn abort(web: &Web, object: Obj, reason: Value) {
    if is_aborted(object) {
        return;
    }
    let reason = if reason.is_undefined() {
        crate::error::new_exception(web, "AbortError", "signal is aborted without reason").into()
    } else {
        reason
    };
    signal(&object).reason.set(Some(reason));
    let followers = gc::List::from_vec(&web.heap, signal(&object).followers.borrow().clone());
    let mut all = gc::List::new(&web.heap);
    all.push(object);
    for follower in followers.iter() {
        if !is_aborted(*follower) {
            signal(follower).reason.set(Some(reason));
            all.push(*follower);
        }
    }
    for object in all.iter() {
        let algorithms = signal(object).algorithms.take();
        let algorithms = gc::List::from_vec(&web.heap, algorithms);
        for function in algorithms.iter() {
            if web.call(*function, Value::UNDEFINED, &[reason]).is_err() {
                web.take_exception();
            }
        }
        event::fire(web, *object, "abort", 0);
    }
}

/// Makes a signal that follows others.
///
/// # Errors
///
/// Fails if the argument is no list.
pub fn any(web: &Web, _: Obj, args: &[Value]) -> Result {
    let made = new_signal(web);
    let list = web.to_object(args[0])?;
    for source in list.dense() {
        let Some(source) = source.as_object() else {
            continue;
        };
        if let Some(reason) = reason(source) {
            signal(&made).reason.set(Some(reason));
            return Ok(made.into());
        }
    }
    signal(&made).is_dependent.set(true);
    for source in list.dense() {
        let Some(source) = source.as_object() else {
            continue;
        };
        let origins = if signal(&source).is_dependent.get() {
            signal(&source).sources.borrow().clone()
        } else {
            vec![source]
        };
        for origin in origins {
            let mut sources = signal(&made).sources.borrow_mut();
            if !sources.contains(&origin) {
                sources.push(origin);
                signal(&origin).followers.borrow_mut().push(made);
            }
        }
    }
    Ok(made.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "AbortController",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("AbortController");
                let controller = ControllerData(new_signal(web));
                Ok(web.new_platform_with(proto, interface, controller).into())
            }),
            call("signal", |_, this, _| {
                Ok(data::<ControllerData>(&this).map_or(Value::UNDEFINED, |data| data.0.into()))
            }),
            call("abort", |web, this, args| {
                if let Some(controller) = data::<ControllerData>(&this) {
                    abort(web, controller.0, args[0]);
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "AbortSignal",
        &[
            call("abort", |web, _, args| {
                let made = new_signal(web);
                abort(web, made, args[0]);
                Ok(made.into())
            }),
            call("timeout", |web, _, args| {
                let made = new_signal(web);
                let delay = args[0].as_number().unwrap_or(0.0).min(1e12);
                let delay = Duration::from_millis(delay as u64);
                let realm = web.realm();
                web.queue_timer(delay, 0, vec![made.erase(), realm.erase()], |web, held| {
                    let made: Obj = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
                    let realm = unsafe { gc::Gc::from_ptr(held[1].as_ptr().cast()) };
                    web.in_realm(realm, || {
                        let message = "signal timed out";
                        let error = crate::error::new_exception(web, "TimeoutError", message);
                        abort(web, made, error.into());
                    });
                });
                Ok(made.into())
            }),
            call("any", any),
            call("aborted", |_, this, _| Ok(is_aborted(this).into())),
            call("reason", |_, this, _| {
                Ok(reason(this).unwrap_or(Value::UNDEFINED))
            }),
            call("throwIfAborted", |web, this, _| match reason(this) {
                Some(reason) => Err(web.throw(reason)),
                None => Ok(Value::UNDEFINED),
            }),
        ],
    ),
];

/// Fails if a value is no signal.
///
/// # Errors
///
/// Fails if it is something else than a signal, `null` or `undefined`.
pub fn optional_signal(web: &Web, value: Value) -> Result<Option<Obj>> {
    match value.as_object() {
        None if value.is_nullish() => Ok(None),
        Some(object) if data::<SignalData>(&object).is_some() => Ok(Some(object)),
        _ => Err(web.fail(ErrorKind::Type, "The value is not an AbortSignal")),
    }
}
