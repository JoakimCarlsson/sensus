//! `VideoDecoder` and `AudioDecoder`.

use super::chunk::chunk;
use super::config::{self, Config};
use super::engine::{Decoding, Work};
use super::line::{self, Line, Member, News, State, of};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use media::Codec;
use std::cell::Cell;
use std::sync::Arc;

/// The data of a decoder.
pub struct Decoder {
    /// Whether it decodes pictures.
    is_video: bool,
    /// What it shares with other codecs.
    line: Line<Work>,
    /// Whether the next chunk must be one to start with.
    needs_key: Cell<bool>,
    /// The codec, and whether data has start codes.
    codec: Cell<Option<(Codec, bool)>>,
    /// How many bytes the length of a part of the data has.
    length: Cell<usize>,
}

unsafe impl Trace for Decoder {
    fn trace(&self, marker: &mut Marker) {
        self.line.trace(marker);
    }
}

impl Member for Decoder {
    type Job = Decoding;

    fn line(&self) -> &Line<Work> {
        &self.line
    }

    fn job() -> Decoding {
        Decoding::default()
    }

    fn take(&self, web: &Web, news: News) {
        let made = match news {
            News::Picture(shot) => shot.to_object(web),
            News::Sound(piece) => piece.to_object(web),
            _ => return,
        };
        web.invoke(self.line.output, Value::UNDEFINED, &[made.into()]);
    }
}

impl Decoder {
    /// Reports whether decoding can start with a chunk.
    fn is_start(&self, bytes: &[u8]) -> bool {
        match self.codec.get() {
            Some((Codec::Vp8, _)) => {
                matches!(bytes, [first, _, _, 0x9d, 0x01, 0x2a, ..] if first & 1 == 0)
            }
            Some((Codec::Vp9, _)) => is_vp9_start(bytes),
            Some((Codec::Av1, _)) => is_av1_start(bytes).unwrap_or(false),
            Some((Codec::H264, true)) => {
                let starts = bytes.windows(4).enumerate();
                let mut units = starts.filter(|(_, own)| own[..3] == [0, 0, 1]);
                units.any(|(at, _)| is_h264_start(&bytes[at + 3..]))
            }
            Some((Codec::H264, false)) => {
                let mut rest = bytes;
                while let Some((head, more)) = rest.split_at_checked(self.length.get()) {
                    let size = head.iter().fold(0, |sum, own| sum << 8 | usize::from(*own));
                    if is_h264_start(&more[..size.min(more.len())]) {
                        return true;
                    }
                    rest = more.get(size..).unwrap_or_default();
                }
                false
            }
            _ => true,
        }
    }
}

/// Reports whether a unit of H.264 begins a picture to start with, or says that
/// one follows from which on others can be decoded.
fn is_h264_start(unit: &[u8]) -> bool {
    match unit {
        [head, ..] if head & 31 == 5 => true,
        [head, 6, ..] => head & 31 == 6,
        _ => false,
    }
}

/// Reports whether a frame of VP9 is a key frame.
fn is_vp9_start(bytes: &[u8]) -> bool {
    let Some(first) = bytes.first() else {
        return false;
    };
    let profile = (first >> 5 & 1) | (first >> 3 & 2);
    let rest = if profile == 3 { first << 5 } else { first << 4 };
    first >> 6 == 2 && rest & 0xc0 == 0
}

/// Reports whether the first frame of AV1 is a key frame. Returns nothing if
/// there is none.
fn is_av1_start(mut bytes: &[u8]) -> Option<bool> {
    let mut is_still = false;
    loop {
        let (head, mut rest) = bytes.split_first()?;
        if head & 4 != 0 {
            rest = rest.get(1..)?;
        }
        let mut size = rest.len();
        if head & 2 != 0 {
            let mut shift = 0;
            size = 0;
            loop {
                let (byte, more) = rest.split_first()?;
                rest = more;
                size |= usize::from(byte & 0x7f) << shift;
                shift += 7;
                if byte & 0x80 == 0 {
                    break;
                }
                if shift > 49 {
                    return None;
                }
            }
        }
        let body = rest.get(..size)?;
        match head >> 3 & 15 {
            1 => is_still = body.first()? >> 3 & 1 == 1,
            3 | 6 => return Some(is_still || body.first()? & 0xe0 == 0),
            _ => {}
        }
        bytes = &rest[size..];
    }
}

/// Makes a decoder for a program, given the name of its interface.
fn construct(web: &Web, proto: Obj, args: &[Value], name: &str) -> Result {
    let made = Decoder {
        is_video: name == "VideoDecoder",
        line: Line::new(web, args[0]),
        needs_key: Cell::new(true),
        codec: Cell::new(None),
        length: Cell::new(4),
    };
    let interface = Interface::named(name);
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Reads a configuration for a kind of decoder.
fn read(web: &Web, given: Value, is_video: bool) -> Result<Config> {
    match is_video {
        true => config::read_video(web, given),
        false => config::read_audio(web, given),
    }
}

/// Tells a decoder what it is going to get.
fn configure(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = of::<Decoder>(&this);
    let config = read(web, args[0], own.is_video)?;
    own.line.check(web, "configure", false)?;
    own.line.state.set(State::Configured);
    own.needs_key.set(true);
    let has_codes = config.setup.is_empty();
    own.codec.set(config.codec.map(|codec| (codec, has_codes)));
    let length = config
        .setup
        .get(4)
        .map_or(4, |own| usize::from(own & 3) + 1);
    own.length.set(length);
    line::send::<Decoder>(web, this, Work::Setup(Box::new(config)));
    Ok(Value::UNDEFINED)
}

/// Gives a decoder a chunk.
fn decode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = of::<Decoder>(&this);
    own.line.check(web, "decode", true)?;
    let object = args[0].as_object().expect("it was converted");
    let chunk = chunk(&object);
    if own.needs_key.get() {
        const NEEDED: &str = "A key frame is required after configure() or flush().";
        let has_codes = matches!(own.codec.get(), Some((Codec::H264, true)));
        let message = match (chunk.is_key, own.is_start(&chunk.bytes)) {
            (true, true) => None,
            _ if has_codes => Some(format!(
                "{NEEDED} If you're using AVC formatted H.264 you must fill out the description \
                 field in the VideoDecoderConfig."
            )),
            (false, _) => Some(NEEDED.to_owned()),
            (true, false) => Some(format!(
                "An EncodedVideoChunk was marked as type `key` but wasn't a key frame. {NEEDED}"
            )),
        };
        if let Some(message) = message {
            return Err(web.fail_dom("DataError", &message));
        }
        own.needs_key.set(false);
    }
    own.line.waiting.set(own.line.waiting.get() + 1);
    let work = Work::Chunk(Arc::clone(&chunk.bytes), chunk.time, chunk.duration);
    line::send::<Decoder>(web, this, work);
    Ok(Value::UNDEFINED)
}

/// Lets a decoder hand over all it was given, and returns a promise for that.
fn flush(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = of::<Decoder>(&this);
    own.line.check(web, "flush", true)?;
    own.needs_key.set(true);
    Ok(line::flush::<Decoder>(web, this, Work::Flush))
}

/// Answers whether a configuration is supported.
fn is_supported(web: &Web, args: &[Value], is_video: bool) -> Result {
    let config = read(web, args[0], is_video)?;
    Ok(config::answer(web, args[0], &config)?.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "VideoDecoder",
        &[
            call(NEW, |web, proto, args| {
                construct(web, proto, args, "VideoDecoder")
            }),
            call("isConfigSupported", |web, _, args| {
                is_supported(web, args, true)
            }),
        ],
    ),
    (
        "AudioDecoder",
        &[
            call(NEW, |web, proto, args| {
                construct(web, proto, args, "AudioDecoder")
            }),
            call("isConfigSupported", |web, _, args| {
                is_supported(web, args, false)
            }),
        ],
    ),
    (
        "VideoDecoder AudioDecoder",
        &[
            call("state", line::state::<Decoder>),
            call("decodeQueueSize", line::queue_size::<Decoder>),
            call("configure", configure),
            call("decode", decode),
            call("flush", flush),
            call("reset", line::reset::<Decoder>),
            call("close", line::close::<Decoder>),
        ],
    ),
];
