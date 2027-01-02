//! Streams.

pub mod bytes;
pub mod compression;
pub mod cross;
pub mod pipe;
pub mod readable;
pub mod tee;
pub mod transform;
pub mod writable;

use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, ErrorKind, Vm};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

pub use js::{Held, Reactor};

/// Returns up to four values to be kept as as many as are asked for.
pub fn held<const N: usize>(values: [Value; N]) -> Held {
    let mut all = [Value::UNDEFINED; 4];
    all[..N].copy_from_slice(&values);
    all
}

/// Returns the object a kept value is.
///
/// # Panics
///
/// Panics if it is none.
pub fn object(value: Value) -> Obj {
    value.as_object().expect("an object was kept")
}

impl Web {
    /// Returns a new promise resolved with a value.
    pub fn resolved(&self, value: Value) -> Obj {
        let promise = self.new_promise();
        self.resolve_promise(promise, value);
        promise
    }

    /// Returns a new promise rejected with an error.
    pub fn rejected(&self, error: Value) -> Obj {
        let promise = self.new_promise();
        self.reject_promise(promise, error);
        promise
    }

    /// Returns a new promise rejected with an error nobody needs to look at.
    pub fn rejected_quietly(&self, error: Value) -> Obj {
        let promise = self.rejected(error);
        mark_handled(promise);
        promise
    }

    /// Returns what a program returned or threw as a promise.
    pub fn settled(&self, result: Result) -> Obj {
        match result {
            Ok(value) => self.resolved(value),
            Err(_) => {
                let error = self.take_exception();
                self.rejected(error)
            }
        }
    }

    /// Makes a `TypeError`.
    pub fn type_error(&self, message: &str) -> Value {
        self.new_error(ErrorKind::Type, message).into()
    }

    /// Settles a promise once another one is: resolves it with `undefined` or
    /// rejects it with the same error.
    pub fn forward_end(&self, from: Obj, to: Obj) {
        self.when_settled(from, held([to.into()]), |vm, result, held| match result {
            Ok(_) => vm.resolve_promise(object(held[0]), Value::UNDEFINED),
            Err(error) => vm.reject_promise(object(held[0]), error),
        });
    }

    /// Returns a method of an object that a program gave, or `undefined`.
    ///
    /// # Errors
    ///
    /// Fails if it is no function.
    fn algorithm(&self, source: Value, name: &str) -> Result {
        let Some(object) = source.as_object() else {
            return Ok(Value::UNDEFINED);
        };
        let method = self.get(object, self.key(name))?;
        if method.is_undefined() || method.as_object().is_some_and(|it| it.is_callable()) {
            return Ok(method);
        }
        let message = format!("The member {name} is not a function");
        Err(self.fail(ErrorKind::Type, &message))
    }

    /// Calls a method of an object that a program gave, if there is one.
    fn run_algorithm(&self, method: Value, this: Value, list: &[Value]) -> Obj {
        if method.is_undefined() {
            return self.resolved(Value::UNDEFINED);
        }
        self.settled(self.call(method, this, list))
    }

    /// Returns how much a strategy lets wait.
    ///
    /// # Errors
    ///
    /// Fails if that is no sensible number.
    fn high_water_mark(&self, strategy: Value, other: f64) -> Result<f64> {
        let Some(high) = self.field(strategy, "highWaterMark").as_number() else {
            return Ok(other);
        };
        if high.is_nan() || high < 0.0 {
            return Err(self.fail(ErrorKind::Range, "Invalid highWaterMark"));
        }
        Ok(high)
    }
}

/// Notes that nobody needs to look at the error of a promise.
pub fn mark_handled(promise: Obj) {
    if let Some(data) = promise.data::<js::PromiseData>() {
        data.set_handled();
    }
}

/// Reports whether a promise is not settled.
fn is_pending(promise: Obj) -> bool {
    let data = promise.data::<js::PromiseData>();
    data.is_some_and(|data| data.state() == js::PromiseState::Pending)
}

/// Chunks with their sizes.
#[derive(Default)]
struct Queue {
    /// The chunks. Nothing stands for the end.
    chunks: RefCell<VecDeque<(Option<Value>, f64)>>,
    /// The sum of the sizes.
    total: Cell<f64>,
}

unsafe impl Trace for Queue {
    fn trace(&self, marker: &mut Marker) {
        for (chunk, _) in &*self.chunks.borrow() {
            chunk.trace(marker);
        }
    }
}

impl Queue {
    /// Adds a chunk.
    ///
    /// # Errors
    ///
    /// Fails if the size makes no sense.
    fn push(&self, web: &Web, chunk: Option<Value>, size: f64) -> Result<()> {
        if !size.is_finite() || size < 0.0 {
            return Err(web.fail(ErrorKind::Range, "The size of the chunk is invalid"));
        }
        self.chunks.borrow_mut().push_back((chunk, size));
        self.total.set(self.total.get() + size);
        Ok(())
    }

    /// Removes the first chunk.
    fn pop(&self) -> Option<Value> {
        let (chunk, size) = self.chunks.borrow_mut().pop_front()?;
        self.total.set((self.total.get() - size).max(0.0));
        chunk
    }

    /// Returns the first chunk, which is nothing for the end.
    fn first(&self) -> Option<Option<Value>> {
        self.chunks.borrow().front().map(|(chunk, _)| *chunk)
    }

    /// Reports whether there is nothing.
    fn is_empty(&self) -> bool {
        self.chunks.borrow().is_empty()
    }

    /// Forgets everything.
    fn clear(&self) {
        self.chunks.borrow_mut().clear();
        self.total.set(0.0);
    }
}

/// The data of a strategy: how much may wait.
struct Strategy(f64);

unsafe impl Trace for Strategy {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the size of a chunk by its bytes.
fn byte_size(vm: &Vm, args: &Args) -> Result {
    vm.get_value(args.get(0), vm.key("byteLength"))
}

/// Returns the size of any chunk: 1.
fn count_size(_: &Vm, _: &Args) -> Result {
    Ok(Value::from(1u32))
}

/// Makes a strategy.
fn new_strategy(web: &Web, proto: Obj, args: &[Value], name: &'static str) -> Result {
    let high = web.field(args[0], "highWaterMark").as_number();
    let made = Strategy(high.unwrap_or(0.0));
    Ok(web
        .new_platform_with(proto, Interface::named(name), made)
        .into())
}

/// Returns how much a strategy lets wait.
fn high_of(_: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(Value::number(
        data::<Strategy>(&this).map_or(0.0, |strategy| strategy.0),
    ))
}

/// The members of strategies.
pub const CLASSES: &[Class] = &[
    (
        "ByteLengthQueuingStrategy",
        &[
            call(NEW, |web, proto, args| {
                new_strategy(web, proto, args, "ByteLengthQueuingStrategy")
            }),
            call("highWaterMark", high_of),
            call("size", |web, _, _| {
                web.kept(web.realm().global, "byteSize", || {
                    Ok(web.new_native(web.key("size"), 1, byte_size, Vec::new()))
                })
            }),
        ],
    ),
    (
        "CountQueuingStrategy",
        &[
            call(NEW, |web, proto, args| {
                new_strategy(web, proto, args, "CountQueuingStrategy")
            }),
            call("highWaterMark", high_of),
            call("size", |web, _, _| {
                web.kept(web.realm().global, "countSize", || {
                    Ok(web.new_native(web.key("size"), 0, count_size, Vec::new()))
                })
            }),
        ],
    ),
];
