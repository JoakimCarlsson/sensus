//! Splitting a stream in two.

use super::bytes::{self, ByteController};
use super::readable::{self, Outcome, Request, Source};
use super::{held, object};
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::{Obj, Object};
use js::value::{Kind, Result, Value};
use std::cell::Cell;

/// The data of a split stream.
struct Tee {
    /// The stream.
    stream: Obj,
    /// Its reader.
    reader: Cell<Obj>,
    /// Whether a chunk is on its way.
    is_reading: Cell<bool>,
    /// Which of the halves want another one after that.
    again: [Cell<bool>; 2],
    /// Why a half wants no more.
    reasons: [Cell<Option<Value>>; 2],
    /// The controllers of the halves.
    halves: [Cell<Option<Obj>>; 2],
    /// The promise for the end of both.
    end: Obj,
    /// Whether the second half gets copies of the chunks, as a body that is
    /// cloned wants.
    copies: bool,
}

unsafe impl Trace for Tee {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
        self.reader.trace(marker);
        for reason in &self.reasons {
            reason.trace(marker);
        }
        for half in &self.halves {
            half.trace(marker);
        }
        self.end.trace(marker);
    }
}

/// Returns the data of a split stream.
fn tee_of(object: &Obj) -> &Tee {
    object.data::<Tee>().expect("the object is a split stream")
}

impl Tee {
    /// Returns the controller of a half.
    fn half(&self, at: usize) -> Obj {
        self.halves[at].get().expect("both halves were made")
    }

    /// Reports whether a half wants no more.
    fn is_gone(&self, at: usize) -> bool {
        self.reasons[at].get().is_some()
    }

    /// Resolves the promise for the end unless both halves gave up.
    fn finish(&self, web: &Web) {
        if !self.is_gone(0) || !self.is_gone(1) {
            web.resolve_promise(self.end, Value::UNDEFINED);
        }
    }
}

impl Tee {
    /// Returns the chunk the second half is given for one that was read: a
    /// copy of its own where that is asked for. Fails both halves and returns
    /// nothing if it cannot be copied.
    fn second_chunk(&self, web: &Web, chunk: Value) -> Option<Value> {
        if !self.copies || self.is_gone(1) {
            return Some(chunk);
        }
        match web.clone_value(chunk) {
            Ok(copy) => Some(copy),
            Err(_) => {
                let error = web.take_exception();
                for at in 0..2 {
                    readable::fail_from_source(web, self.half(at), error);
                }
                let result = readable::cancel(web, self.stream, error);
                web.resolve_promise(self.end, result.into());
                None
            }
        }
    }
}

/// Splits a stream in two.
///
/// # Errors
///
/// Fails if it is locked.
pub fn tee(web: &Web, target: Obj, copies: bool) -> Result<[Obj; 2]> {
    let is_bytes = {
        let controller = readable::stream(&target).controller();
        data::<ByteController>(&controller).is_some()
    };
    let made = Tee {
        stream: target,
        reader: Cell::new(readable::acquire(web, None, target, false)?),
        is_reading: Cell::new(false),
        again: Default::default(),
        reasons: Default::default(),
        halves: Default::default(),
        end: web.new_promise(),
        copies,
    };
    let this = Object::with(web, Kind::Object, web.bare_shape, made);
    let own = tee_of(&this);
    let half = |at: usize| {
        let source = Source::Native {
            pull: if is_bytes { pull_bytes } else { pull },
            cancel,
            held: held([this.into(), Value::from(at as u32)]),
        };
        let (stream, controller) = if is_bytes {
            bytes::new_native(web, source)
        } else {
            readable::new_native(web, source, 1.0)
        };
        own.halves[at].set(Some(controller));
        stream
    };
    let halves = [half(0), half(1)];
    watch(web, this);
    Ok(halves)
}

/// Lets both halves fail once the stream does.
fn watch(web: &Web, this: Obj) {
    let reader = tee_of(&this).reader.get();
    let closed = readable::reader(&reader).closed.get();
    let kept = held([this.into(), reader.into()]);
    web.when_settled(closed, kept, |vm, result, held| {
        let (web, this) = (Web::of(vm), object(held[0]));
        let own = tee_of(&this);
        let Err(error) = result else { return };
        if own.reader.get() != object(held[1]) {
            return;
        }
        for at in 0..2 {
            let half = own.half(at);
            if data::<ByteController>(&half).is_some() {
                bytes::fail_from_source(web, half, error);
            } else {
                readable::fail_from_source(web, half, error);
            }
        }
        own.finish(web);
    });
}

/// Notes that a half wants no more.
fn cancel(web: &Web, kept: &super::Held, reason: Value) -> Obj {
    let this = object(kept[0]);
    let own = tee_of(&this);
    let at = kept[1].as_number().unwrap_or(0.0) as usize;
    own.reasons[at].set(Some(reason));
    if let Some(other) = own.reasons[1 - at].get() {
        let reasons = if at == 0 {
            [reason, other]
        } else {
            [other, reason]
        };
        let reasons = web.new_array(&reasons);
        let result = readable::cancel(web, own.stream, reasons.into());
        web.resolve_promise(own.end, result.into());
    }
    own.end
}

/// Reads a chunk of any kind for both halves.
fn pull(web: &Web, kept: &super::Held, _: Obj) -> Obj {
    let this = object(kept[0]);
    let own = tee_of(&this);
    let done = web.resolved(Value::UNDEFINED);
    if own.is_reading.replace(true) {
        own.again[0].set(true);
        return done;
    }
    let request = Request::Native(
        |web, outcome, held| {
            let this = object(held[0]);
            let own = tee_of(&this);
            match outcome {
                Outcome::Chunk(chunk) => {
                    let kept = super::held([this.into(), chunk]);
                    let now = web.resolved(Value::UNDEFINED);
                    web.when_settled(now, kept, |vm, _, held| {
                        let (web, this) = (Web::of(vm), object(held[0]));
                        let own = tee_of(&this);
                        own.again[0].set(false);
                        let Some(second) = own.second_chunk(web, held[1]) else {
                            return;
                        };
                        for (at, chunk) in [held[1], second].into_iter().enumerate() {
                            if !own.is_gone(at)
                                && readable::enqueue(web, own.half(at), chunk).is_err()
                            {
                                web.take_exception();
                            }
                        }
                        own.is_reading.set(false);
                        if own.again[0].get() {
                            pull(web, held, own.half(0));
                        }
                    });
                }
                Outcome::Close(_) => {
                    own.is_reading.set(false);
                    for at in 0..2 {
                        if !own.is_gone(at) {
                            readable::close_from_source(web, own.half(at));
                        }
                    }
                    own.finish(web);
                }
                Outcome::Error(_) => own.is_reading.set(false),
            }
        },
        held([this.into()]),
    );
    readable::read(web, own.stream, request);
    done
}

/// Reads bytes for both halves, into the memory of the half that asks if it has
/// some.
fn pull_bytes(web: &Web, kept: &super::Held, _: Obj) -> Obj {
    let this = object(kept[0]);
    let own = tee_of(&this);
    let at = kept[1].as_number().unwrap_or(0.0) as usize;
    let done = web.resolved(Value::UNDEFINED);
    if own.is_reading.replace(true) {
        own.again[at].set(true);
        return done;
    }
    let view = bytes::view_of(bytes::request_of(web, own.half(at)));
    let fills = !view.is_null();
    if readable::reader(&own.reader.get()).fills != fills {
        readable::release(web, own.reader.get());
        let reader = readable::acquire(web, None, own.stream, fills);
        own.reader
            .set(reader.expect("the stream was just unlocked"));
        watch(web, this);
    }
    let request = Request::Native(on_bytes, held([this.into(), kept[1], fills.into()]));
    if fills {
        bytes::read_into(web, own.stream, view, 1, request);
    } else {
        readable::read(web, own.stream, request);
    }
    done
}

/// Hands bytes to both halves.
fn on_bytes(web: &Web, outcome: Outcome, kept: &super::Held) {
    let this = object(kept[0]);
    let own = tee_of(&this);
    match outcome {
        Outcome::Chunk(chunk) => {
            let kept = held([kept[0], kept[1], kept[2], chunk]);
            let now = web.resolved(Value::UNDEFINED);
            web.when_settled(now, kept, |vm, _, held| share_bytes(Web::of(vm), held));
        }
        Outcome::Close(chunk) => {
            own.is_reading.set(false);
            let at = kept[1].as_number().unwrap_or(0.0) as usize;
            for half in 0..2 {
                if !own.is_gone(half) && bytes::close_from_source(web, own.half(half)).is_err() {
                    web.take_exception();
                }
            }
            if !chunk.is_undefined() && !own.is_gone(at) {
                forget_error(web, bytes::respond_with_view(web, own.half(at), chunk));
            }
            let others = if chunk.is_undefined() {
                0..2
            } else {
                1 - at..2 - at
            };
            for half in others {
                if !own.is_gone(half) && !bytes::request_of(web, own.half(half)).is_null() {
                    forget_error(web, bytes::respond_checked(web, own.half(half), 0));
                }
            }
            own.finish(web);
        }
        Outcome::Error(_) => own.is_reading.set(false),
    }
}

/// Forgets an error that cannot matter to anybody.
fn forget_error(web: &Web, result: Result<()>) {
    if result.is_err() {
        web.take_exception();
    }
}

/// Gives both halves the same bytes, one of them as a copy.
fn share_bytes(web: &Web, kept: &super::Held) {
    let this = object(kept[0]);
    let own = tee_of(&this);
    let at = kept[1].as_number().unwrap_or(0.0) as usize;
    let (fills, chunk) = (kept[2] == Value::TRUE, kept[3]);
    own.again.iter().for_each(|again| again.set(false));
    let other = if fills { 1 - at } else { 1 };
    let first = 1 - other;
    let mut copy = chunk;
    if !own.is_gone(other) && (fills || !own.is_gone(first)) {
        let copied = web.new_byte_array(&web.copy_bytes(chunk).unwrap_or_default());
        copy = match copied {
            Ok(copy) => copy,
            Err(_) => {
                let error = web.take_exception();
                bytes::fail_from_source(web, own.half(0), error);
                bytes::fail_from_source(web, own.half(1), error);
                let result = readable::cancel(web, own.stream, error);
                return web.resolve_promise(own.end, result.into());
            }
        };
    }
    if !own.is_gone(first) {
        let half = own.half(first);
        let result = if fills {
            bytes::respond_with_view(web, half, chunk)
        } else {
            bytes::enqueue(web, half, chunk)
        };
        forget_error(web, result);
    }
    if !own.is_gone(other) {
        forget_error(web, bytes::enqueue(web, own.half(other), copy));
    }
    own.is_reading.set(false);
    for half in 0..2 {
        if own.again[half].get() {
            let kept = held([this.into(), Value::from(half as u32)]);
            pull_bytes(web, &kept, own.half(half));
            return;
        }
    }
}
