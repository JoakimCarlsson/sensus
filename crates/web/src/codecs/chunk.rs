//! `EncodedVideoChunk` and `EncodedAudioChunk`: pieces of compressed data.

use super::{Memory, fail_type, gifts, micros, shown_duration, take_gifts};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::sync::Arc;

/// A piece of compressed data.
#[derive(Clone, Debug)]
pub struct Chunk {
    /// Whether it is one of pictures.
    is_video: bool,
    /// Whether decoding can start with it.
    pub is_key: bool,
    /// When it is shown or heard, in microseconds.
    pub time: i64,
    /// For how long, in microseconds.
    pub duration: Option<u64>,
    /// The data.
    pub bytes: Arc<[u8]>,
}

unsafe impl Trace for Chunk {
    fn trace(&self, _: &mut Marker) {}
}

impl Chunk {
    /// Makes one of sound.
    pub fn of_sound(time: i64, duration: u64, bytes: Vec<u8>) -> Chunk {
        Chunk {
            is_video: false,
            is_key: true,
            time,
            duration: Some(duration),
            bytes: bytes.into(),
        }
    }

    /// Makes one of pictures.
    pub fn video(is_key: bool, time: i64, duration: Option<u64>, bytes: Vec<u8>) -> Chunk {
        Chunk {
            is_video: true,
            is_key,
            time,
            duration,
            bytes: bytes.into(),
        }
    }

    /// Returns its interface.
    fn interface(&self) -> Interface {
        Interface::named(match self.is_video {
            true => "EncodedVideoChunk",
            false => "EncodedAudioChunk",
        })
    }

    /// Makes the object for programs.
    pub fn to_object(&self, web: &Web) -> Obj {
        web.new_platform(self.interface(), self.clone())
    }
}

/// Returns the data of a chunk.
pub fn chunk(object: &Obj) -> &Chunk {
    data::<Chunk>(object).expect("the interface was checked")
}

/// Makes a chunk for a program.
fn construct(web: &Web, proto: Obj, args: &[Value], is_video: bool) -> Result {
    let init = args[0];
    let gifts = gifts(web, init)?;
    let bytes = Memory::of(web, web.field(init, "data"), "data")?.to_vec();
    take_gifts(&gifts);
    let made = Chunk {
        is_video,
        is_key: web.string_field(init, "type").as_deref() == Some("key"),
        time: micros(web, init, "timestamp").unwrap_or(0),
        duration: web
            .field(init, "duration")
            .as_number()
            .map(|own| own as u64),
        bytes: bytes.into(),
    };
    let interface = made.interface();
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Copies the data of a chunk into memory of a program.
fn copy_to(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = chunk(&this);
    let to = Memory::of(web, args[0], "destination")?;
    if to.count < own.bytes.len() {
        return Err(fail_type(web, "destination is not large enough."));
    }
    to.write(0, &own.bytes);
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "EncodedVideoChunk",
        &[call(NEW, |web, proto, args| {
            construct(web, proto, args, true)
        })],
    ),
    (
        "EncodedAudioChunk",
        &[call(NEW, |web, proto, args| {
            construct(web, proto, args, false)
        })],
    ),
    (
        "EncodedVideoChunk EncodedAudioChunk",
        &[
            call("type", |web, this, _| {
                Ok(web.text(if chunk(&this).is_key { "key" } else { "delta" }))
            }),
            call("timestamp", |_, this, _| {
                Ok(Value::number(chunk(&this).time as f64))
            }),
            call("duration", |_, this, _| {
                Ok(shown_duration(chunk(&this).duration))
            }),
            call("byteLength", |_, this, _| {
                Ok((chunk(&this).bytes.len() as u32).into())
            }),
            call("copyTo", copy_to),
        ],
    ),
];
