//! Base64 and hexadecimal text of `Uint8Array`.

use crate::buffer::{Element, ViewData};
use crate::object::Obj;
use crate::string::{Chars, Str};
use crate::value::{Kind, Result, Thrown, Value};
use crate::vm::{Args, ErrorKind, Proto, Vm};

/// The digits of base64.
const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// What happens to the last digits if they are fewer than four.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Last {
    /// They count with or without padding.
    Loose,
    /// They must have padding.
    Strict,
    /// They are left alone.
    Stop,
}

/// Bytes read from text.
struct Decoded {
    /// The bytes before any error.
    bytes: Vec<u8>,
    /// Number of characters they came from.
    read: usize,
    /// What is wrong with the text.
    error: Option<&'static str>,
}

/// Returns the value of a digit.
fn digit(unit: u16, is_url: bool) -> Option<u32> {
    let c = u8::try_from(unit).ok()?;
    Some(
        match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' if !is_url => 62,
            b'/' if !is_url => 63,
            b'-' if is_url => 62,
            b'_' if is_url => 63,
            _ => return None,
        }
        .into(),
    )
}

/// Returns the first position from `at` on that has no ASCII white space.
fn skip_spaces(chars: Chars, mut at: usize) -> usize {
    while matches!(chars.get(at), Some(9 | 10 | 12 | 13 | 32)) {
        at += 1;
    }
    at
}

/// Reads base64 until there are `limit` bytes.
fn from_base64(chars: Chars, is_url: bool, last: Last, limit: usize) -> Decoded {
    let mut done = Decoded {
        bytes: Vec::with_capacity((chars.len() / 4 * 3 + 3).min(limit)),
        read: 0,
        error: None,
    };
    if limit == 0 {
        return done;
    }
    let (mut chunk, mut count, mut at) = (0u32, 0, 0);
    let add = |bytes: &mut Vec<u8>, chunk: u32, count: usize| {
        let whole = (chunk << (6 * (4 - count))).to_be_bytes();
        bytes.extend_from_slice(&whole[1..count]);
    };
    loop {
        at = skip_spaces(chars, at);
        let Some(unit) = chars.get(at) else {
            if count > 0 {
                match last {
                    Last::Stop => return done,
                    Last::Loose if count > 1 => add(&mut done.bytes, chunk, count),
                    _ => {
                        done.error = Some("The base64 text ends too early");
                        return done;
                    }
                }
            }
            done.read = chars.len();
            return done;
        };
        at += 1;
        if unit == u16::from(b'=') {
            if count < 2 {
                done.error = Some("The base64 text has padding in the wrong place");
                return done;
            }
            at = skip_spaces(chars, at);
            if count == 2 {
                match chars.get(at) {
                    None if last == Last::Stop => return done,
                    Some(61) => at = skip_spaces(chars, at + 1),
                    _ => {
                        done.error = Some("The base64 text has too little padding");
                        return done;
                    }
                }
            }
            if at < chars.len() {
                done.error = Some("The base64 text goes on after its padding");
                return done;
            }
            let unused = if count == 2 { 15 } else { 3 };
            if last == Last::Strict && chunk & unused != 0 {
                done.error = Some("The base64 text has bits that do not count");
                return done;
            }
            add(&mut done.bytes, chunk, count);
            done.read = chars.len();
            return done;
        }
        let Some(value) = digit(unit, is_url) else {
            done.error = Some("The base64 text has a character that is no digit");
            return done;
        };
        let left = limit - done.bytes.len();
        if (left == 1 && count == 2) || (left == 2 && count == 3) {
            return done;
        }
        chunk = chunk << 6 | value;
        count += 1;
        if count == 4 {
            add(&mut done.bytes, chunk, 4);
            (chunk, count) = (0, 0);
            done.read = at;
            if done.bytes.len() == limit {
                return done;
            }
        }
    }
}

/// Reads hexadecimal digits until there are `limit` bytes.
fn from_hex(chars: Chars, limit: usize) -> Decoded {
    let mut done = Decoded {
        bytes: Vec::with_capacity((chars.len() / 2).min(limit)),
        read: 0,
        error: None,
    };
    if !chars.len().is_multiple_of(2) {
        done.error = Some("The number of hexadecimal digits is odd");
        return done;
    }
    let digit = |at: usize| char::from_u32(chars.at(at).into())?.to_digit(16);
    while done.read < chars.len() && done.bytes.len() < limit {
        let (Some(high), Some(low)) = (digit(done.read), digit(done.read + 1)) else {
            done.error = Some("The text has a character that is no hexadecimal digit");
            return done;
        };
        done.bytes.push((high * 16 + low) as u8);
        done.read += 2;
    }
    done
}

/// Fails because a method wants something else.
fn wrong_type(vm: &Vm, message: &str) -> Thrown {
    vm.fail(ErrorKind::Type, message)
}

/// Returns the array of bytes a method was called on.
fn this_bytes(vm: &Vm, args: &Args) -> Result<Obj> {
    args.this
        .as_object()
        .filter(|object| {
            object.kind() == Kind::TypedArray
                && unsafe { object.data_unchecked::<ViewData>() }.element == Element::Uint8
        })
        .ok_or_else(|| wrong_type(vm, "this is not a Uint8Array"))
}

/// Returns a string argument, which nothing is converted to.
fn text_argument(vm: &Vm, args: &Args) -> Result<crate::string::JsStr> {
    let text = args.get(0).as_string();
    text.ok_or_else(|| wrong_type(vm, "The first argument must be a string"))
}

/// Returns the options of a method, which must be an object if there are any.
fn options(vm: &Vm, value: Value) -> Result<Option<Obj>> {
    if value.is_undefined() {
        return Ok(None);
    }
    let object = value.as_object();
    object
        .map(Some)
        .ok_or_else(|| wrong_type(vm, "The options must be an object"))
}

/// Reads whether the option `alphabet` asks for the digits of addresses.
fn is_url_alphabet(vm: &Vm, options: Option<Obj>) -> Result<bool> {
    let Some(options) = options else {
        return Ok(false);
    };
    let alphabet = vm.get(options, vm.key("alphabet"))?;
    let is = |text: &str| alphabet.as_string().is_some_and(|known| known.is(text));
    if alphabet.is_undefined() || is("base64") {
        return Ok(false);
    }
    if is("base64url") {
        return Ok(true);
    }
    let message = "The alphabet must be \"base64\" or \"base64url\"";
    Err(wrong_type(vm, message))
}

/// Reads the option `lastChunkHandling`.
fn last_option(vm: &Vm, options: Option<Obj>) -> Result<Last> {
    let Some(options) = options else {
        return Ok(Last::Loose);
    };
    let last = vm.get(options, vm.key("lastChunkHandling"))?;
    let is = |text: &str| last.as_string().is_some_and(|known| known.is(text));
    if last.is_undefined() || is("loose") {
        Ok(Last::Loose)
    } else if is("strict") {
        Ok(Last::Strict)
    } else if is("stop-before-partial") {
        Ok(Last::Stop)
    } else {
        let message =
            "The lastChunkHandling must be \"loose\", \"strict\" or \"stop-before-partial\"";
        Err(wrong_type(vm, message))
    }
}

/// Makes an array of bytes read from text.
fn made(vm: &Vm, decoded: &Decoded) -> Result {
    if let Some(error) = decoded.error {
        return Err(vm.fail(ErrorKind::Syntax, error));
    }
    let view = ViewData {
        buffer: vm.new_buffer_of(&decoded.bytes)?,
        element: Element::Uint8,
        offset: 0,
        fixed: Some(decoded.bytes.len()),
    };
    Ok(vm.new_typed(Element::Uint8, view, None).into())
}

/// Returns the number of elements of an array that can be written to.
fn room(vm: &Vm, array: Obj) -> Result<usize> {
    let view = unsafe { array.data_unchecked::<ViewData>() };
    let length = view.count();
    length.ok_or_else(|| wrong_type(vm, "The buffer of the array is detached"))
}

/// Writes bytes read from text into an array. Returns how much was read and
/// written.
fn written(vm: &Vm, array: Obj, decoded: &Decoded) -> Result {
    let view = unsafe { array.data_unchecked::<ViewData>() };
    if let Some(place) = view.place(0) {
        let (from, count) = (decoded.bytes.as_ptr(), decoded.bytes.len());
        unsafe { place.copy_from_nonoverlapping(from, count) };
    }
    if let Some(error) = decoded.error {
        return Err(vm.fail(ErrorKind::Syntax, error));
    }
    let entries = [
        ("read", decoded.read.into()),
        ("written", decoded.bytes.len().into()),
    ];
    Ok(vm.object_with(&entries).into())
}

/// Fails if the bytes of an array can never change.
fn check_mutable(vm: &Vm, array: Obj) -> Result<()> {
    let view = unsafe { array.data_unchecked::<ViewData>() };
    if view.buffer().is_immutable {
        return Err(wrong_type(vm, "The buffer of the array is immutable"));
    }
    Ok(())
}

/// `Uint8Array.fromBase64`
fn make_from_base64(vm: &Vm, args: &Args) -> Result {
    let text = text_argument(vm, args)?;
    let options = options(vm, args.get(1))?;
    let is_url = is_url_alphabet(vm, options)?;
    let last = last_option(vm, options)?;
    made(vm, &from_base64(text.chars(), is_url, last, usize::MAX))
}

/// `Uint8Array.fromHex`
fn make_from_hex(vm: &Vm, args: &Args) -> Result {
    let text = text_argument(vm, args)?;
    made(vm, &from_hex(text.chars(), usize::MAX))
}

/// `Uint8Array.prototype.setFromBase64`
fn set_from_base64(vm: &Vm, args: &Args) -> Result {
    let array = this_bytes(vm, args)?;
    check_mutable(vm, array)?;
    let text = text_argument(vm, args)?;
    let options = options(vm, args.get(1))?;
    let is_url = is_url_alphabet(vm, options)?;
    let last = last_option(vm, options)?;
    let limit = room(vm, array)?;
    let decoded = from_base64(text.chars(), is_url, last, limit);
    written(vm, array, &decoded)
}

/// `Uint8Array.prototype.setFromHex`
fn set_from_hex(vm: &Vm, args: &Args) -> Result {
    let array = this_bytes(vm, args)?;
    check_mutable(vm, array)?;
    let text = text_argument(vm, args)?;
    let limit = room(vm, array)?;
    written(vm, array, &from_hex(text.chars(), limit))
}

/// Returns a copy of the bytes of an array.
fn copied(vm: &Vm, array: Obj) -> Result<Vec<u8>> {
    let count = room(vm, array)?;
    let view = unsafe { array.data_unchecked::<ViewData>() };
    Ok(view.place(0).map_or_else(Vec::new, |place| {
        unsafe { std::slice::from_raw_parts(place, count) }.to_vec()
    }))
}

/// Writes bytes as base64.
pub(crate) fn to_base64(bytes: &[u8], is_url: bool, has_padding: bool) -> Vec<u8> {
    let mut text = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut whole = [0; 4];
        whole[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(whole);
        for at in 0..4 {
            if at <= chunk.len() {
                let digit = DIGITS[(bits >> (18 - 6 * at) & 63) as usize];
                text.push(match digit {
                    b'+' if is_url => b'-',
                    b'/' if is_url => b'_',
                    digit => digit,
                });
            } else if has_padding {
                text.push(b'=');
            }
        }
    }
    text
}

/// `Uint8Array.prototype.toBase64`
fn make_base64(vm: &Vm, args: &Args) -> Result {
    let array = this_bytes(vm, args)?;
    let options = options(vm, args.get(0))?;
    let is_url = is_url_alphabet(vm, options)?;
    let has_padding = match options {
        Some(options) => !Vm::to_bool(vm.get(options, vm.key("omitPadding"))?),
        None => true,
    };
    let bytes = copied(vm, array)?;
    Ok(Str::latin1(&vm.heap, &to_base64(&bytes, is_url, has_padding)).into())
}

/// `Uint8Array.prototype.toHex`
fn make_hex(vm: &Vm, args: &Args) -> Result {
    let bytes = copied(vm, this_bytes(vm, args)?)?;
    let digits = b"0123456789abcdef";
    let text: Vec<u8> = bytes
        .iter()
        .flat_map(|byte| {
            [
                digits[usize::from(byte >> 4)],
                digits[usize::from(byte & 15)],
            ]
        })
        .collect();
    Ok(Str::latin1(&vm.heap, &text).into())
}

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    let proto = vm.proto(Proto::Uint8Array);
    vm.add_methods(
        proto,
        &[
            ("setFromBase64", 1, set_from_base64),
            ("setFromHex", 1, set_from_hex),
            ("toBase64", 0, make_base64),
            ("toHex", 0, make_hex),
        ],
    );
    let class = vm.own_ordinary(proto, vm.state.keys.constructor);
    if let Some(class) = class.and_then(|own| own.value.as_object()) {
        vm.add_methods(
            class,
            &[
                ("fromBase64", 1, make_from_base64),
                ("fromHex", 1, make_from_hex),
            ],
        );
    }
}
