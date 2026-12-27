//! `TextEncoder`, `TextDecoder` and bytes as text.

use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use encoding::{Decoder, Encoding};
use gc::{Marker, Trace};
use js::buffer::{BufferData, Element};
use js::object::Obj;
use js::string::JsStr;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};

/// The digits of base64.
const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Writes bytes as base64.
pub fn to_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |at: usize| u32::from(chunk.get(at).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for at in 0..4 {
            let digit = DIGITS[(bits >> (18 - 6 * at) & 63) as usize];
            out.push(if at <= chunk.len() {
                char::from(digit)
            } else {
                '='
            });
        }
    }
    out
}

/// Reads base64 the way the web does: with blanks and without padding.
pub fn from_base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut clean: Vec<u8> = text
        .iter()
        .copied()
        .filter(|byte| !b"\t\n\x0c\r ".contains(byte))
        .collect();
    if clean.len().is_multiple_of(4) {
        for _ in 0..2 {
            if clean.last() == Some(&b'=') {
                clean.pop();
            }
        }
    }
    let digit = |byte: u8| match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let digits: Option<Vec<u8>> = clean.iter().map(|byte| digit(*byte)).collect();
    let digits = digits.filter(|digits| digits.len() % 4 != 1)?;
    let mut bytes = Vec::with_capacity(digits.len() * 3 / 4);
    for chunk in digits.chunks(4) {
        let bits = chunk
            .iter()
            .fold(0u32, |bits, digit| bits << 6 | u32::from(*digit));
        let bits = bits << (6 * (4 - chunk.len()));
        bytes.extend((0..chunk.len() - 1).map(|at| (bits >> (16 - 8 * at)) as u8));
    }
    Some(bytes)
}

/// Returns UTF-8 as text without the mark at its start.
pub fn from_utf8(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

impl Web {
    /// Returns a copy of the bytes of a buffer or view.
    pub fn copy_bytes(&self, value: Value) -> Option<Vec<u8>> {
        let (buffer, start, count) = self.bytes_of(value)?;
        let buffer = buffer.data::<BufferData>()?;
        let bytes = unsafe { buffer.bytes() };
        Some(bytes.get(start..start + count).unwrap_or_default().to_vec())
    }

    /// Makes an `ArrayBuffer`.
    ///
    /// # Errors
    ///
    /// Fails when there is not enough memory.
    pub fn new_bytes(&self, bytes: &[u8]) -> Result {
        self.new_buffer_of(bytes).map(Value::from)
    }

    /// Makes an `Uint8Array`.
    ///
    /// # Errors
    ///
    /// Fails when there is not enough memory.
    pub fn new_byte_array(&self, bytes: &[u8]) -> Result {
        let view = js::buffer::ViewData {
            buffer: self.new_buffer_of(bytes)?,
            element: Element::Uint8,
            offset: 0,
            fixed: Some(bytes.len()),
        };
        Ok(self.new_typed(Element::Uint8, view, None).into())
    }
}

/// The data of a `TextDecoder`.
pub struct DecoderData {
    /// The decoder for what comes next.
    decoder: RefCell<Decoder>,
    /// Whether errors throw.
    pub is_fatal: bool,
    /// Whether a mark at the start is kept.
    pub keeps_mark: bool,
    /// Whether the start is over.
    is_started: Cell<bool>,
}

unsafe impl Trace for DecoderData {
    fn trace(&self, _: &mut Marker) {}
}

impl DecoderData {
    /// Makes a decoder from the arguments of the constructor.
    ///
    /// # Errors
    ///
    /// Fails for encodings nobody knows.
    pub fn new(web: &Web, args: &[Value]) -> Result<DecoderData> {
        let label = web.string(args[0]);
        let encoding = Encoding::for_label(&label).filter(|found| found.name() != "replacement");
        let Some(encoding) = encoding else {
            let message = format!("The encoding label provided ('{label}') is invalid.");
            return Err(web.fail(ErrorKind::Range, &message));
        };
        Ok(DecoderData {
            decoder: RefCell::new(Decoder::new(encoding)),
            is_fatal: web.flag(args[1], "fatal"),
            keeps_mark: web.flag(args[1], "ignoreBOM"),
            is_started: Cell::new(false),
        })
    }

    /// Returns the name of the encoding as programs see it.
    pub fn name(&self) -> String {
        let name = self.decoder.borrow().encoding().name();
        name.to_ascii_lowercase()
    }

    /// Decodes some bytes.

    /// # Errors
    ///
    /// Fails for bytes that are no text if errors throw.
    pub fn decode(&self, web: &Web, bytes: &[u8], is_last: bool) -> Result<String> {
        let mut out = String::with_capacity(bytes.len());
        let mut decoder = self.decoder.borrow_mut();
        let is_clean = decoder.decode(bytes, is_last, &mut out);
        let encoding = decoder.encoding();
        if !is_clean && self.is_fatal {
            *decoder = Decoder::new(encoding);
            self.is_started.set(false);
            let message = "The encoded data was not valid.";
            return Err(web.fail(ErrorKind::Type, message));
        }
        if !self.is_started.get() && !out.is_empty() {
            self.is_started.set(true);
            let has_mark = ["UTF-8", "UTF-16LE", "UTF-16BE"].contains(&encoding.name());
            if has_mark && !self.keeps_mark && out.starts_with('\u{feff}') {
                out.drain(..3);
            }
        }
        if is_last {
            *decoder = Decoder::new(encoding);
            self.is_started.set(false);
        }
        Ok(out)
    }
}

/// Returns the data of a `TextDecoder`.
fn decoder(object: &Obj) -> &DecoderData {
    data::<DecoderData>(object).expect("the interface was checked")
}

/// Writes a text into an array as far as it fits.
fn encode_into(web: &Web, _: Obj, args: &[Value]) -> Result {
    let text: JsStr = web.to_str(args[0])?;
    let (mut read, mut bytes) = (0u32, Vec::new());
    let space = web.bytes_of(args[1]).map_or(0, |(_, _, count)| count);
    for c in text.chars().code_points() {
        let c = char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER);
        if bytes.len() + c.len_utf8() > space {
            break;
        }
        read += c.len_utf16() as u32;
        bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
    if let Some((buffer, start, _)) = web.bytes_of(args[1])
        && let Some(buffer) = buffer.data::<BufferData>()
        && !bytes.is_empty()
    {
        let to = unsafe { buffer.start().add(start) };
        unsafe { to.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
    }
    let written = bytes.len() as u32;
    let result = web.object_with(&[("read", read.into()), ("written", written.into())]);
    Ok(result.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "TextEncoder",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("TextEncoder");
                Ok(web.new_platform_with(proto, interface, ()).into())
            }),
            call("encoding", |web, _, _| Ok(web.text("utf-8"))),
            call("encode", |web, _, args| {
                web.new_byte_array(web.string(args[0]).as_bytes())
            }),
            call("encodeInto", encode_into),
        ],
    ),
    (
        "TextDecoder",
        &[
            call(NEW, |web, proto, args| {
                let made = DecoderData::new(web, args)?;
                let interface = Interface::named("TextDecoder");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("encoding", |web, this, _| {
                Ok(web.text(&decoder(&this).name()))
            }),
            call("fatal", |_, this, _| Ok(decoder(&this).is_fatal.into())),
            call("ignoreBOM", |_, this, _| {
                Ok(decoder(&this).keeps_mark.into())
            }),
            call("decode", |web, this, args| {
                let bytes = web.copy_bytes(args[0]).unwrap_or_default();
                let is_last = !web.flag(args[1], "stream");
                let text = decoder(&this).decode(web, &bytes, is_last)?;
                Ok(web.text(&text))
            }),
        ],
    ),
];
