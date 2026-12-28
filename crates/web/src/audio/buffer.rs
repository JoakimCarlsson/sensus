//! `AudioBuffer` and what turns files into some.

use super::number;
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use audio::Sound;
use audio::graph::MOST_CHANNELS;
use audio::graph::buffer::{Clip, Samples};
use gc::{List, Marker, Trace};
use js::buffer::{Block, BufferData, Element, ViewData};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::ops::RangeInclusive;
use std::sync::Arc;

/// The rates sound may have.
pub const RATES: RangeInclusive<f32> = 3_000.0..=768_000.0;

/// The memory of a typed array, which programs may change meanwhile.
struct Memory(Arc<Block>);

impl Samples for Memory {
    fn samples(&self) -> &[f32] {
        let count = self.0.len() / size_of::<f32>();
        unsafe { std::slice::from_raw_parts(self.0.start().cast(), count) }
    }
}

/// The data of an `AudioBuffer`.
pub struct BufferParts {
    /// Samples in a second.
    pub rate: f32,
    /// The number of samples of each channel.
    pub length: usize,
    /// The samples of each channel as typed arrays.
    channels: Vec<Obj>,
}

unsafe impl Trace for BufferParts {
    fn trace(&self, marker: &mut Marker) {
        self.channels.trace(marker);
    }
}

/// Returns the data of an `AudioBuffer`.
///
/// # Panics
///
/// Panics if the object is something else.
pub fn parts(object: &Obj) -> &BufferParts {
    data::<BufferParts>(object).expect("the interface was checked")
}

impl BufferParts {
    /// Returns what the engine plays, which shares the memory.
    pub fn clip(&self) -> Clip {
        let memory = |array: &Obj| -> Arc<dyn Samples> {
            let block = view(array).and_then(|view| view.buffer().block.borrow().clone());
            match block {
                Some(block) => Arc::new(Memory(block)),
                None => Arc::new(Vec::new()),
            }
        };
        Clip {
            rate: self.rate.into(),
            length: self.length,
            channels: self.channels.iter().map(memory).collect(),
        }
    }

    /// Returns a copy of the samples.
    pub fn samples(&self) -> Vec<Vec<f32>> {
        let read = |array: &Obj| {
            let mut own = floats((*array).into());
            own.resize(self.length, 0.0);
            own
        };
        self.channels.iter().map(read).collect()
    }
}

/// Returns what a typed array shows.
fn view(array: &Obj) -> Option<&ViewData> {
    array.data::<ViewData>()
}

/// Returns the place and number of the samples of a `Float32Array`.
fn place_of(value: Value) -> Option<(*mut f32, usize)> {
    let object = value.as_object()?;
    let view = view(&object)?;
    let count = view.count()?;
    let start = unsafe { view.buffer().start().add(view.offset) };
    Some((start.cast(), count))
}

/// Copies the samples of a `Float32Array`.
pub fn floats(value: Value) -> Vec<f32> {
    let Some((start, count)) = place_of(value) else {
        return Vec::new();
    };
    let read = |at: usize| unsafe { start.add(at).read_unaligned() };
    (0..count).map(read).collect()
}

/// Stores samples in a `Float32Array` from its start on, as many as fit.
pub fn put_floats(value: Value, samples: &[f32]) {
    if let Some((start, count)) = place_of(value) {
        for (at, sample) in samples.iter().enumerate().take(count) {
            unsafe { start.add(at).write_unaligned(*sample) };
        }
    }
}

/// Makes a `Float32Array` with samples.
///
/// # Errors
///
/// Fails if there is not enough memory.
pub fn new_floats(web: &Web, samples: &[f32]) -> Result<Obj> {
    let made = web.new_typed_of(Element::Float32, samples.len(), None)?;
    put_floats(made.into(), samples);
    Ok(made)
}

/// Makes an `AudioBuffer` whose channels are arrays a function makes.
fn build(
    web: &Web,
    proto: Option<Obj>,
    (count, length, rate): (usize, usize, f32),
    make: impl Fn(usize) -> Result<Obj>,
) -> Result<Obj> {
    let interface = Interface::named("AudioBuffer");
    let mut channels = List::new(&web.heap);
    for at in 0..count {
        channels.push(make(at)?);
    }
    let made = BufferParts {
        rate,
        length,
        channels: channels.to_vec(),
    };
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    Ok(web.new_platform_with(proto, interface, made))
}

/// Makes an `AudioBuffer` of samples.
///
/// # Errors
///
/// Fails if there is not enough memory.
pub fn new_buffer(web: &Web, sound: &[Vec<f32>], length: usize, rate: f32) -> Result<Obj> {
    build(web, None, (sound.len(), length, rate), |at| {
        new_floats(web, &sound[at])
    })
}

/// Makes a silent `AudioBuffer` as a program wants it.
///
/// # Errors
///
/// Fails if there cannot be such a buffer.
pub fn silent(web: &Web, proto: Option<Obj>, count: f64, length: f64, rate: f64) -> Result {
    let message = if !(1.0..=MOST_CHANNELS as f64).contains(&count) {
        format!("The number of channels provided ({count}) is outside the range [1, 32].")
    } else if !RATES.contains(&(rate as f32)) {
        format!("The sample rate provided ({rate}) is outside the range [3000, 768000].")
    } else if length < 1.0 {
        "The number of frames provided (0) is less than or equal to the minimum bound (0)."
            .to_owned()
    } else {
        let size = (count as usize, length as usize, rate as f32);
        let made = build(web, proto, size, |_| {
            web.new_typed_of(Element::Float32, length as usize, None)
        });
        if let Ok(made) = made {
            return Ok(made.into());
        }
        web.take_exception();
        format!("createBuffer({count}, {length}, {rate}) failed.")
    };
    Err(web.fail_dom("NotSupportedError", &message))
}

/// Returns a channel a program names.
fn channel(web: &Web, this: Obj, index: Value) -> Result {
    let own = parts(&this);
    let index = index.as_number().unwrap_or(0.0);
    if let Some(array) = own.channels.get(index as usize) {
        return Ok((*array).into());
    }
    let count = own.channels.len();
    let message = format!("The channel index ({index}) is not less than {count}.");
    Err(web.fail_dom("IndexSizeError", &message))
}

/// Copies samples between a channel and an array of a program.
fn copy(web: &Web, this: Obj, args: &[Value], is_in: bool) -> Result {
    let own = channel(web, this, args[1])?;
    let given = args[0].as_object();
    if given.is_some_and(|own| view(&own).is_some_and(|own| own.buffer().is_shared)) {
        let message = "The provided Float32Array value must not be shared.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let skipped = args[2].as_number().unwrap_or(0.0) as usize;
    let (from, to) = if is_in {
        (args[0], own)
    } else {
        (own, args[0])
    };
    let (Some(from), Some(to)) = (place_of(from), place_of(to)) else {
        return Ok(Value::UNDEFINED);
    };
    let (long, short) = if is_in {
        (to.1, from.1)
    } else {
        (from.1, to.1)
    };
    let count = short.min(long.saturating_sub(skipped));
    let shift = |used: bool| if used { skipped.min(long) } else { 0 };
    unsafe {
        let start = from.0.add(shift(!is_in)).cast::<u8>();
        let end = to.0.add(shift(is_in)).cast::<u8>();
        std::ptr::copy(start, end, count * size_of::<f32>());
    }
    Ok(Value::UNDEFINED)
}

/// Reads little numbers of a WAVE file.
fn little(bytes: &[u8], place: usize, count: usize) -> Option<u32> {
    let own = bytes.get(place..place + count)?;
    let add = |sum: u32, byte: &u8| sum << 8 | u32::from(*byte);
    Some(own.iter().rev().fold(0, add))
}

/// Reads a sample of a WAVE file.
fn sample(bytes: &[u8], is_float: bool) -> f32 {
    match (bytes, is_float) {
        (&[one], _) => (f32::from(one) - 128.0) / 128.0,
        (&[a, b], _) => f32::from(i16::from_le_bytes([a, b])) / 32_768.0,
        (&[a, b, c], _) => (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0,
        (&[a, b, c, d], true) => f32::from_le_bytes([a, b, c, d]),
        (&[a, b, c, d], false) => i32::from_le_bytes([a, b, c, d]) as f32 / 2_147_483_648.0,
        _ => 0.0,
    }
}

/// Decodes a whole file. Returns nothing if it is no sound.
pub fn decode_file(bytes: &[u8]) -> Option<Sound> {
    const PLAIN: u32 = 1;
    const FLOAT: u32 = 3;
    const EXTENDED: u32 = 0xFFFE;
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut place = 12;
    let mut format = None;
    loop {
        let name = bytes.get(place..place + 4)?;
        let size = little(bytes, place + 4, 4)? as usize;
        let start = place + 8;
        if name == b"fmt " {
            let mut kind = little(bytes, start, 2)?;
            if kind == EXTENDED {
                kind = little(bytes, start + 24, 2)?;
            }
            let count = little(bytes, start + 2, 2)? as usize;
            let rate = little(bytes, start + 4, 4)?;
            let width = little(bytes, start + 14, 2)? as usize / 8;
            let is_known = (kind == PLAIN || kind == FLOAT && width == 4)
                && (1..=4).contains(&width)
                && (1..=MOST_CHANNELS).contains(&count)
                && rate > 0;
            format = is_known.then_some((kind == FLOAT, count, rate, width));
        } else if name == b"data" {
            let (is_float, count, rate, width) = format?;
            let end = start.saturating_add(size).min(bytes.len());
            let data = &bytes[start..end];
            let frames = data.chunks_exact(count * width);
            let mut channels = vec![Vec::with_capacity(frames.len()); count];
            for frame in frames {
                for (own, bytes) in channels.iter_mut().zip(frame.chunks_exact(width)) {
                    own.push(sample(bytes, is_float));
                }
            }
            return Some(Sound { rate, channels });
        }
        place = start.checked_add(size + size % 2)?;
    }
}

/// Changes the rate of sound. Each new sample is made of those around its
/// place, without what the new rate cannot hold.
pub fn resample(sound: Sound, rate: f32) -> Sound {
    const REACH: f64 = 16.0;
    let old = f64::from(sound.rate);
    let step = old / f64::from(rate);
    if (step - 1.0).abs() < 1e-9 {
        return sound;
    }
    let narrow = (1.0 / step).min(1.0);
    let reach = REACH / narrow;
    let length = (sound.len() as f64 / step).ceil() as usize;
    let weight = |far: f64| {
        let turn = std::f64::consts::PI * far * narrow;
        let round = if turn.abs() < 1e-9 {
            1.0
        } else {
            turn.sin() / turn
        };
        let edge = std::f64::consts::PI * far / reach;
        round * narrow * (0.42 + 0.5 * edge.cos() + 0.08 * (2.0 * edge).cos())
    };
    let change = |own: &Vec<f32>| {
        let one = |at: usize| {
            let place = at as f64 * step;
            let first = (place - reach).ceil().max(0.0) as usize;
            let last = ((place + reach).floor() as usize).min(own.len().saturating_sub(1));
            let near = own.get(first..=last).unwrap_or_default();
            let parts = near.iter().zip(first..);
            parts
                .map(|(own, at)| f64::from(*own) * weight(at as f64 - place))
                .sum::<f64>() as f32
        };
        (0..length).map(one).collect()
    };
    Sound {
        rate: rate as u32,
        channels: sound.channels.iter().map(change).collect(),
    }
}

/// Takes the bytes of a buffer, which has none then. Returns nothing if it had
/// none before.
pub fn take_bytes(value: Value) -> Option<Vec<u8>> {
    let object = value.as_object()?;
    let buffer = object.data::<BufferData>()?;
    if buffer.is_detached() {
        return None;
    }
    let bytes = unsafe { buffer.bytes() }.to_vec();
    buffer.block.borrow_mut().take();
    Some(bytes)
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "AudioBuffer",
    &[
        call(NEW, |web, proto, args| {
            let read = |name: &str| number(web, args[0], name, 1.0);
            let (count, length) = (read("numberOfChannels"), read("length"));
            silent(web, Some(proto), count, length, read("sampleRate"))
        }),
        call("sampleRate", |_, this, _| {
            Ok(Value::number(parts(&this).rate.into()))
        }),
        call("length", |_, this, _| Ok(parts(&this).length.into())),
        call("duration", |_, this, _| {
            let own = parts(&this);
            Ok(Value::number(own.length as f64 / f64::from(own.rate)))
        }),
        call("numberOfChannels", |_, this, _| {
            Ok(parts(&this).channels.len().into())
        }),
        call("getChannelData", |web, this, args| {
            channel(web, this, args[0])
        }),
        call("copyFromChannel", |web, this, args| {
            copy(web, this, args, false)
        }),
        call("copyToChannel", |web, this, args| {
            copy(web, this, args, true)
        }),
    ],
)];
