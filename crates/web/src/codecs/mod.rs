//! WebCodecs: chunks of files become pictures and sound, which programs can look
//! at, draw and hand to others, and sound becomes chunks.

pub mod audio_encoder;
pub mod chunk;
pub mod color;
mod config;
mod convert;
pub mod decoder;
mod engine;
pub mod frame;
mod layout;
pub mod picture;
pub mod sound;
mod store;

use crate::web::Web;
use js::buffer::{Block, BufferData};
use js::object::Obj;
use js::value::{Result, Thrown, Value};
use js::vm::ErrorKind;
use std::sync::Arc;

/// What a decoder tells its page.
pub struct Note {
    /// The number of the decoder.
    pub number: u32,
    /// How often it had been reset when it was given what this is about.
    pub epoch: u32,
    /// What happened.
    pub news: engine::News,
}

/// Memory of a program that is read or written.
struct Memory {
    /// The memory of the whole buffer.
    block: Arc<Block>,
    /// The first byte that is meant.
    start: usize,
    /// How many bytes are meant.
    count: usize,
}

impl Memory {
    /// Finds what a buffer or view shows, which is called `what` if it is gone.
    ///
    /// # Errors
    ///
    /// Fails if the memory was given away.
    fn of(web: &Web, value: Value, what: &str) -> Result<Memory> {
        let found = web.bytes_of(value).and_then(|(buffer, start, count)| {
            let block = buffer.data::<BufferData>()?.block.borrow().clone()?;
            let count = count.min(block.len().saturating_sub(start));
            Some(Memory {
                block,
                start,
                count,
            })
        });
        found.ok_or_else(|| web.fail(ErrorKind::Type, &format!("{what} is detached.")))
    }

    /// Returns a copy of the bytes.
    fn to_vec(&self) -> Vec<u8> {
        let mut made = vec![0; self.count];
        let from = unsafe { self.block.start().add(self.start) };
        unsafe { from.copy_to_nonoverlapping(made.as_mut_ptr(), self.count) };
        made
    }

    /// Changes bytes from a place on. What does not fit is left out.
    fn write(&self, at: usize, bytes: &[u8]) {
        let count = bytes.len().min(self.count.saturating_sub(at));
        if count > 0 {
            let to = unsafe { self.block.start().add(self.start + at) };
            unsafe { to.copy_from_nonoverlapping(bytes.as_ptr(), count) };
        }
    }
}

/// Fails because an argument is wrong.
fn fail_type(web: &Web, message: &str) -> Thrown {
    web.fail(ErrorKind::Type, message)
}

/// Returns the buffers a program gives away with what it passes.
///
/// # Errors
///
/// Fails if one is there twice or cannot be given away.
fn gifts(web: &Web, init: Value) -> Result<Vec<Obj>> {
    let list = web.field(init, "transfer").as_object();
    let list = list.map_or_else(Vec::new, |list| list.dense().to_vec());
    let mut made: Vec<Obj> = Vec::with_capacity(list.len());
    for object in list.iter().filter_map(|own| own.as_object()) {
        if made.contains(&object) {
            let message = "Duplicate ArrayBuffers in the transfer list";
            return Err(web.fail_dom("DataCloneError", message));
        }
        let own = object.data::<BufferData>();
        let is_free = |own: &BufferData| {
            !own.is_detached() && !own.is_reserved() && !own.is_shared && !own.is_immutable
        };
        if !own.is_some_and(is_free) {
            let message = "Cannot transfer a detached or non-transferable ArrayBuffer";
            return Err(web.fail_dom("DataCloneError", message));
        }
        made.push(object);
    }
    Ok(made)
}

/// Takes buffers from a program that gave them away.
fn take_gifts(gifts: &[Obj]) {
    for own in gifts.iter().filter_map(|own| own.data::<BufferData>()) {
        own.block.borrow_mut().take();
    }
}

/// Returns a time or duration of a dictionary in microseconds, if it is there.
fn micros(web: &Web, init: Value, name: &str) -> Option<i64> {
    web.field(init, name).as_number().map(|own| own as i64)
}

/// Returns a duration as programs see it.
fn shown_duration(duration: Option<u64>) -> Value {
    duration.map_or(Value::NULL, |own| Value::number(own as f64))
}

/// Follows what a decoder told.
pub fn follow(web: &Web, note: Note) {
    decoder::follow(web, note);
}
