//! `CompressionStream` and `DecompressionStream`.

use super::transform::{end_of, enqueue, new_platform_stream, state};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::web::Web;
use compress::{Packer, Unpacker, Wrapper};
use gc::{Marker, Trace};
use js::buffer::BufferData;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::RefCell;

/// The state of a `CompressionStream`, which is empty once it is over.
struct Packing(RefCell<Option<Packer>>);

unsafe impl Trace for Packing {
    fn trace(&self, _: &mut Marker) {}
}

/// The state of a `DecompressionStream`.
struct Unpacking(RefCell<Unpacker>);

unsafe impl Trace for Unpacking {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns what a format puts around the data.
///
/// # Errors
///
/// Fails if the format is not supported, as Brotli.
fn wrapper(web: &Web, format: Value, interface: &str) -> Result<Wrapper> {
    match web.string(format).as_str() {
        "gzip" => Ok(Wrapper::Gzip),
        "deflate" => Ok(Wrapper::Zlib),
        "deflate-raw" => Ok(Wrapper::Raw),
        other => {
            let message = format!(
                "Failed to construct '{interface}': Unsupported compression format: '{other}'"
            );
            Err(web.fail(ErrorKind::Type, &message))
        }
    }
}

/// Returns a copy of the bytes of a chunk.
///
/// # Errors
///
/// Fails if it is no buffer and no view of one, or memory that is
/// shared.
fn bytes_of(web: &Web, chunk: Value) -> Result<Vec<u8>> {
    let is_shared = web
        .bytes_of(chunk)
        .and_then(|(buffer, ..)| buffer.data::<BufferData>().map(|data| data.is_shared));
    web.copy_bytes(chunk)
        .filter(|_| is_shared == Some(false))
        .ok_or_else(|| web.fail(ErrorKind::Type, "The chunk is not a buffer or view"))
}

/// Passes bytes on, unless there are none.
///
/// # Errors
///
/// Fails if the stream takes no more.
fn give(web: &Web, target: Obj, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    enqueue(web, target, web.new_byte_array(bytes)?)
}

/// Compresses a chunk.
fn pack(web: &Web, target: Obj, owner: Obj, chunk: Value) -> Result<()> {
    let bytes = bytes_of(web, chunk)?;
    let done = match &mut *state::<Packing>(&owner).0.borrow_mut() {
        Some(packer) => {
            packer.write(&bytes);
            packer.take()
        }
        None => Vec::new(),
    };
    give(web, target, &done)
}

/// Passes on what is left to compress at the end.
fn finish_packing(web: &Web, target: Obj, owner: Obj, _: Value) -> Result<()> {
    let packer = state::<Packing>(&owner).0.take();
    let rest = packer.map(Packer::finish).unwrap_or_default();
    give(web, target, &rest)
}

/// Decompresses a chunk.
fn unpack(web: &Web, target: Obj, owner: Obj, chunk: Value) -> Result<()> {
    let bytes = bytes_of(web, chunk)?;
    let unpacker = &state::<Unpacking>(&owner).0;
    unpacker.borrow_mut().feed(&bytes);
    loop {
        let piece = unpacker.borrow_mut().next_piece();
        match piece {
            Ok(Some(piece)) => give(web, target, &piece)?,
            Ok(None) => return Ok(()),
            Err(error) => return Err(web.fail(ErrorKind::Type, &error.to_string())),
        }
    }
}

/// Checks that nothing is missing at the end.
fn finish_unpacking(web: &Web, _: Obj, owner: Obj, _: Value) -> Result<()> {
    let end = state::<Unpacking>(&owner).0.borrow().finish();
    end.map_err(|error| web.fail(ErrorKind::Type, &error.to_string()))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "CompressionStream",
        &[
            call(NEW, |web, proto, args| {
                let interface = Interface::named("CompressionStream");
                let packer = Packer::new(wrapper(web, args[0], "CompressionStream")?);
                let state = Packing(RefCell::new(Some(packer)));
                new_platform_stream(web, proto, interface, state, pack, finish_packing)
            }),
            call("readable", |_, this, _| end_of::<Packing>(this, true)),
            call("writable", |_, this, _| end_of::<Packing>(this, false)),
        ],
    ),
    (
        "DecompressionStream",
        &[
            call(NEW, |web, proto, args| {
                let interface = Interface::named("DecompressionStream");
                let unpacker = Unpacker::new(wrapper(web, args[0], "DecompressionStream")?);
                let state = Unpacking(RefCell::new(unpacker));
                new_platform_stream(web, proto, interface, state, unpack, finish_unpacking)
            }),
            call("readable", |_, this, _| end_of::<Unpacking>(this, true)),
            call("writable", |_, this, _| end_of::<Unpacking>(this, false)),
        ],
    ),
];
