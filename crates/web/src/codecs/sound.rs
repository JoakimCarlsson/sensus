//! `AudioData`: sound with a time.

use super::convert::{Format, Sample};
use super::{Memory, fail_type, gifts, micros, take_gifts};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::RefCell;
use std::sync::Arc;

/// The most channels sound may have.
const MOST_CHANNELS: u32 = 32;
/// The smallest and largest rate sound may have.
pub const RATES: (f64, f64) = (3000.0, 768_000.0);

/// Sound with a time.
#[derive(Clone, Debug)]
pub struct Piece {
    /// How it is stored.
    pub format: Format,
    /// Samples in a second.
    pub rate: u32,
    /// How many samples each channel has.
    pub count: u32,
    /// How many channels there are.
    pub channels: u32,
    /// When it is heard, in microseconds.
    pub time: i64,
    /// The samples.
    pub bytes: Arc<[u8]>,
}

impl Piece {
    /// Makes one of the samples of some channels at a time in microseconds.
    pub fn of_channels(channels: &[&[f32]], rate: u32, time: i64) -> Piece {
        let bytes = channels.iter().copied().flatten();
        Piece {
            format: Format {
                sample: Sample::F32,
                is_planar: true,
            },
            rate,
            count: channels.first().map_or(0, |own| own.len() as u32),
            channels: channels.len() as u32,
            time,
            bytes: bytes.flat_map(|own| own.to_ne_bytes()).collect(),
        }
    }

    /// Returns the samples of its channels.
    pub fn to_sound(&self) -> audio::Sound {
        let kind = self.format.sample;
        let read = |channel| {
            let all = 0..self.count as usize;
            all.map(|at| kind.read(self.sample(channel, at))).collect()
        };
        audio::Sound {
            rate: self.rate,
            channels: (0..self.channels as usize).map(read).collect(),
        }
    }

    /// Returns how long it is, in microseconds.
    fn duration(&self) -> u64 {
        u64::from(self.count) * 1_000_000 / u64::from(self.rate.max(1))
    }

    /// Returns the bytes of a sample of a channel.
    fn sample(&self, channel: usize, at: usize) -> &[u8] {
        let place = match self.format.is_planar {
            true => channel * self.count as usize + at,
            false => at * self.channels as usize + channel,
        };
        let start = place * self.format.sample.size();
        self.bytes.get(start..).unwrap_or_default()
    }

    /// Returns the samples of each channel as fractions.
    pub fn channels(&self) -> Vec<Vec<f32>> {
        let sample = self.format.sample;
        let channel = |channel: usize| {
            let samples = (0..self.count as usize).map(|at| self.sample(channel, at));
            samples.map(|own| sample.read(own)).collect()
        };
        (0..self.channels as usize).map(channel).collect()
    }

    /// Makes the object for programs.
    pub fn to_object(&self, web: &Web) -> Obj {
        let made = SoundData::new(self.clone());
        web.new_platform(Interface::named("AudioData"), made)
    }
}

/// The data of an `AudioData`.
pub struct SoundData {
    /// The sound, until it is closed.
    piece: RefCell<Option<Piece>>,
    /// When it is heard.
    time: i64,
}

unsafe impl Trace for SoundData {
    fn trace(&self, _: &mut Marker) {}
}

impl SoundData {
    /// Makes the data.
    fn new(piece: Piece) -> SoundData {
        SoundData {
            time: piece.time,
            piece: RefCell::new(Some(piece)),
        }
    }

    /// Returns the sound, unless it is closed.
    pub fn piece(&self) -> Option<Piece> {
        self.piece.borrow().clone()
    }

    /// Takes the sound away, which closes it.
    pub fn take(&self) -> Option<Piece> {
        self.piece.take()
    }
}

/// Returns the data of an `AudioData`.
fn sound(object: &Obj) -> &SoundData {
    data::<SoundData>(object).expect("the interface was checked")
}

/// Returns the sound of an `AudioData`.
///
/// # Errors
///
/// Fails with a message if it is closed.
fn open(web: &Web, this: &Obj, message: &str) -> Result<Piece> {
    let piece = sound(this).piece();
    piece.ok_or_else(|| web.fail_dom("InvalidStateError", message))
}

/// Makes an `AudioData` for a program.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let init = args[0];
    let number = |name: &str| web.field(init, name).as_number().unwrap_or(0.0);
    let unsupported = |message: String| Err(web.fail_dom("NotSupportedError", &message));
    let gifts = gifts(web, init)?;
    let (count, channels) = (
        number("numberOfFrames") as u32,
        number("numberOfChannels") as u32,
    );
    for (name, own) in [("numberOfFrames", count), ("numberOfChannels", channels)] {
        if own == 0 {
            return Err(fail_type(web, &format!("{name} must be greater than 0.")));
        }
    }
    if channels > MOST_CHANNELS {
        return unsupported(format!(
            "numberOfChannels exceeds supported implementation limits: {channels} vs \
             {MOST_CHANNELS}."
        ));
    }
    let rate = number("sampleRate");
    if !(RATES.0..=RATES.1).contains(&rate) {
        return unsupported(format!(
            "sampleRate is outside of supported implementation limits: need between {} and {}, \
             received {rate}.",
            RATES.0, RATES.1
        ));
    }
    let format = web.string_field(init, "format").unwrap_or_default();
    let format = Format::named(&format).expect("it was converted");
    let memory = Memory::of(web, web.field(init, "data"), "data")?;
    let size = u64::from(count) * u64::from(channels) * format.sample.size() as u64;
    if (memory.count as u64) < size {
        return Err(fail_type(
            web,
            &format!(
                "data is too small: needs {size} bytes, received {}.",
                memory.count
            ),
        ));
    }
    let mut bytes = memory.to_vec();
    bytes.truncate(size as usize);
    take_gifts(&gifts);
    let made = Piece {
        format,
        rate: rate as u32,
        count,
        channels,
        time: micros(web, init, "timestamp").unwrap_or(0),
        bytes: bytes.into(),
    };
    let interface = Interface::named("AudioData");
    let made = SoundData::new(made);
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// How a program wants to have samples.
struct Wish {
    /// The plane.
    plane: usize,
    /// The first sample.
    start: usize,
    /// How many samples of each channel.
    count: usize,
    /// How they are to be stored.
    format: Format,
    /// How many bytes that takes.
    size: usize,
}

/// Reads how a program wants to have samples.
fn read_wish(web: &Web, piece: &Piece, options: Value) -> Result<Wish> {
    let number = |name: &str| web.field(options, name).as_number().map(|own| own as u32);
    let fail = |message: String| Err(web.fail(ErrorKind::Range, &message));
    let format = web.string_field(options, "format");
    let format = format.and_then(|name| Format::named(&name));
    let format = format.unwrap_or(piece.format);
    let plane = number("planeIndex").unwrap_or(0);
    if plane >= if format.is_planar { piece.channels } else { 1 } {
        return fail("Invalid planeIndex.".to_owned());
    }
    let start = number("frameOffset").unwrap_or(0);
    if start >= piece.count {
        return fail(format!(
            "Frame offset exceeds total frames ({start} >= {}).",
            piece.count
        ));
    }
    let left = piece.count - start;
    let count = number("frameCount").unwrap_or(left);
    if count > left {
        return fail(format!(
            "Frame count exceeds available_frames frames ({count} > {left})."
        ));
    }
    let channels = if format.is_planar { 1 } else { piece.channels };
    let size = u64::from(count) * u64::from(channels) * format.sample.size() as u64;
    if size > u64::from(u32::MAX) {
        return fail("The copy would be too large.".to_owned());
    }
    Ok(Wish {
        plane: plane as usize,
        start: start as usize,
        count: count as usize,
        format,
        size: size as usize,
    })
}

/// Copies samples into memory of a program.
fn copy_to(web: &Web, this: Obj, args: &[Value]) -> Result {
    let piece = open(web, &this, "Cannot copy closed AudioData.")?;
    let wish = read_wish(web, &piece, args[1])?;
    let to = Memory::of(web, args[0], "destination")?;
    if to.count < wish.size {
        let message = "destination is not large enough.";
        return Err(web.fail(ErrorKind::Range, message));
    }
    let (own, wanted) = (piece.format.sample, wish.format.sample);
    let channels = match wish.format.is_planar {
        true => wish.plane..wish.plane + 1,
        false => 0..piece.channels as usize,
    };
    let mut made = Vec::with_capacity(wish.size);
    for at in wish.start..wish.start + wish.count {
        for channel in channels.clone() {
            let sample = piece.sample(channel, at);
            match own == wanted {
                true => made.extend_from_slice(sample.get(..own.size()).unwrap_or(&[0; 4])),
                false => wanted.write(own.read(sample), &mut made),
            }
        }
    }
    to.write(0, &made);
    Ok(Value::UNDEFINED)
}

/// Returns a number of a sound, which is 0 once it is closed.
fn number(this: Obj, pick: fn(&Piece) -> f64) -> Result {
    let piece = sound(&this).piece.borrow();
    Ok(Value::number(piece.as_ref().map_or(0.0, pick)))
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "AudioData",
    &[
        call(NEW, construct),
        call("format", |web, this, _| {
            let piece = sound(&this).piece.borrow();
            let name = piece.as_ref().map(|own| own.format.name());
            Ok(name.map_or(Value::NULL, |name| web.text(name)))
        }),
        call("sampleRate", |_, this, _| {
            number(this, |own| own.rate.into())
        }),
        call("numberOfFrames", |_, this, _| {
            number(this, |own| own.count.into())
        }),
        call("numberOfChannels", |_, this, _| {
            number(this, |own| own.channels.into())
        }),
        call("duration", |_, this, _| {
            number(this, |own| own.duration() as f64)
        }),
        call("timestamp", |_, this, _| {
            Ok(Value::number(sound(&this).time as f64))
        }),
        call("allocationSize", |web, this, args| {
            let piece = open(web, &this, "AudioData is closed.")?;
            let wish = read_wish(web, &piece, args[0])?;
            Ok(Value::number(wish.size as f64))
        }),
        call("copyTo", copy_to),
        call("clone", |web, this, _| {
            let piece = open(web, &this, "Cannot clone closed AudioData.")?;
            Ok(piece.to_object(web).into())
        }),
        call("close", |_, this, _| {
            sound(&this).take();
            Ok(Value::UNDEFINED)
        }),
    ],
)];
