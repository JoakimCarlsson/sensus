//! Values packed so that another window or thread can have a copy.

use crate::canvas::{Canvas, Link, Offscreen};
use crate::codecs::chunk::Chunk;
use crate::codecs::frame::{FrameData, Shot};
use crate::codecs::sound::{Piece, SoundData};
use crate::error::ExceptionData;
use crate::files::{Blob, BlobData, FileListData, blob_of};
use crate::idl::Interface;
use crate::object::data;
use crate::pixels::{BitmapData, PixelData};
use crate::port::End;
use crate::web::Web;
use ::wasm::module::Module;
use gc::List;
use ipc::{Input, Pack, pack_enum, pack_struct};
use js::DataViewData;
use js::bigint::{BigInt, Number};
use js::buffer::{Block, BufferData, Element, ViewData};
use js::object::Obj;
use js::shape::Attributes;
use js::string::JsStr;
use js::symbol::Key;
use js::value::{Kind, Result, Thrown, Value};
use js::vm::{Descriptor, ErrorKind, Proto, Vm};
use paint::Surface;
use std::rc::Rc;
use std::sync::Arc;

/// A packed value.
#[derive(Clone, Debug)]
enum Item {
    /// `undefined`
    Undefined,
    /// `null`
    Null,
    /// A truth value.
    Bool(bool),
    /// A number.
    Number(f64),
    /// A string.
    Text(Vec<u8>),
    /// A big integer.
    Big(Number),
    /// An object, by its place.
    Object(u32),
    /// Something given away, by its place.
    Moved(u32),
}

impl Pack for Item {
    fn pack(&self, out: &mut Vec<u8>) {
        match self {
            Item::Undefined | Item::Moved(_) => out.push(0),
            Item::Null => out.push(1),
            Item::Bool(is) => (2u8, *is).pack(out),
            Item::Number(number) => (3u8, *number).pack(out),
            Item::Text(text) => {
                out.push(4);
                text.pack(out);
            }
            Item::Big(number) => {
                (5u8, number.negative).pack(out);
                number.digits.pack(out);
            }
            Item::Object(place) => (6u8, *place).pack(out),
        }
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Some(match u8::unpack(input)? {
            0 => Item::Undefined,
            1 => Item::Null,
            2 => Item::Bool(Pack::unpack(input)?),
            3 => Item::Number(Pack::unpack(input)?),
            4 => Item::Text(Pack::unpack(input)?),
            5 => {
                let negative = bool::unpack(input)?;
                let digits: Vec<u32> = Pack::unpack(input)?;
                if digits.last().map_or(negative, |last| *last == 0) {
                    return None;
                }
                Item::Big(Number { negative, digits })
            }
            6 => Item::Object(Pack::unpack(input)?),
            _ => return None,
        })
    }
}

/// The memory of a buffer.
#[derive(Clone)]
struct Memory {
    /// The bytes.
    block: Arc<Block>,
    /// The largest number of bytes it can have, if it can grow.
    max: Option<usize>,
    /// Whether several threads may use it.
    is_shared: bool,
}

impl Pack for Memory {
    fn pack(&self, out: &mut Vec<u8>) {
        let length = self.block.len();
        self.max.pack(out);
        length.pack(out);
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(self.block.start(), length) });
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let max = Option::<usize>::unpack(input)?;
        let length = usize::unpack(input)?;
        let bytes = input.take(length)?;
        let block = Block::new(length, max.unwrap_or(length).max(length))?;
        unsafe {
            block
                .start()
                .copy_from_nonoverlapping(bytes.as_ptr(), length)
        };
        Some(Memory {
            block: Arc::new(block),
            max: max.map(|max| max.max(length)),
            is_shared: false,
        })
    }
}

/// A packed file.
#[derive(Clone)]
struct PackedBlob {
    /// The content.
    blob: Blob,
    /// The name and time of a file.
    file: Option<(String, f64)>,
}

pack_struct!(PackedBlob { blob, file });

/// A packed error.
#[derive(Clone)]
struct PackedError {
    /// The constructor.
    proto: Proto,
    /// The message.
    message: Option<Vec<u8>>,
    /// The cause.
    cause: Option<Item>,
    /// The stack.
    stack: String,
}

impl Pack for PackedError {
    fn pack(&self, out: &mut Vec<u8>) {
        let place = ERRORS.iter().position(|(_, proto)| *proto == self.proto);
        place.pack(out);
        self.message.pack(out);
        self.cause.pack(out);
        self.stack.pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let place = Option::<usize>::unpack(input)?;
        let known = place.and_then(|place| ERRORS.get(place));
        Some(PackedError {
            proto: known.map_or(Proto::Error, |(_, proto)| *proto),
            message: Pack::unpack(input)?,
            cause: Pack::unpack(input)?,
            stack: Pack::unpack(input)?,
        })
    }
}

/// Named values.
type Fields = Vec<(Vec<u8>, Item)>;

/// A packed object.
#[derive(Clone)]
enum Record {
    /// One that is not packed yet, or cannot go to another process.
    Open,
    /// An object around another value.
    Wrapped(Item),
    /// A date.
    Date(f64),
    /// A regular expression with its flags.
    RegExp(Vec<u8>, Vec<u8>),
    /// A buffer.
    Buffer(Memory),
    /// A typed array, or a data view if there is no type.
    View {
        /// The buffer.
        buffer: Item,
        /// The type of the elements.
        element: Option<Element>,
        /// The first byte.
        offset: usize,
        /// The number of elements, if it does not follow the buffer.
        fixed: Option<usize>,
    },
    /// A map.
    Map(Vec<(Item, Item)>),
    /// A set.
    Set(Vec<Item>),
    /// An error.
    Error(PackedError),
    /// An array with its length.
    Array(u32, Fields),
    /// Any other object.
    Plain(Fields),
    /// A `Blob` or `File`.
    Blob(PackedBlob),
    /// A `FileList`.
    Files(Vec<PackedBlob>),
    /// A point, rectangle, quadrilateral or matrix.
    Geometry(crate::geometry::Packed),
    /// An `ImageData`: its width, height and array, and whether it is wide.
    Pixels(u32, u32, Item, bool),
    /// An `ImageBitmap`.
    Bitmap(Arc<Surface>),
    /// An exception of the platform: its name and message.
    Exception(Vec<u8>, Vec<u8>),
    /// A module of WebAssembly with the programs that may have it.
    Module(Arc<Module>, Cluster),
    /// A shared memory of WebAssembly.
    Memory(crate::wasm::Shared),
    /// A `VideoFrame` with the programs that may have it.
    Frame(Shot, Cluster),
    /// An `AudioData` with the programs that may have it.
    Sound(Piece, Cluster),
    /// An `EncodedVideoChunk` or `EncodedAudioChunk` with the programs that may
    /// have it.
    Chunk(Chunk, Cluster),
}

/// What can go to another process of a [`Record`].
enum Parcel {
    /// Nothing.
    Nothing,
    /// An object around another value.
    Wrapped(Item),
    /// A date.
    Date(f64),
    /// A regular expression with its flags.
    RegExp(Vec<u8>, Vec<u8>),
    /// A buffer.
    Buffer(Memory),
    /// A view: the buffer, the place of the type of its elements, the first
    /// byte and the number of elements.
    View(Item, Option<usize>, usize, Option<usize>),
    /// A map.
    Map(Vec<(Item, Item)>),
    /// A set.
    Set(Vec<Item>),
    /// An error.
    Error(PackedError),
    /// An array.
    Array(u32, Fields),
    /// Any other object.
    Plain(Fields),
    /// A `Blob` or `File`.
    Blob(PackedBlob),
    /// A `FileList`.
    Files(Vec<PackedBlob>),
    /// A point, rectangle, quadrilateral or matrix.
    Geometry(crate::geometry::Packed),
    /// An `ImageData`.
    Pixels(u32, u32, Item, bool),
    /// An `ImageBitmap`: its size and pixels.
    Bitmap(u32, u32, Vec<u8>),
    /// An exception.
    Exception(Vec<u8>, Vec<u8>),
}

pack_enum!(Parcel {
    0 => Nothing,
    1 => Wrapped(inner),
    2 => Date(time),
    3 => RegExp(source, flags),
    4 => Buffer(memory),
    5 => View(buffer, element, offset, fixed),
    6 => Map(entries),
    7 => Set(values),
    8 => Error(error),
    9 => Array(length, fields),
    10 => Plain(fields),
    11 => Blob(blob),
    12 => Files(files),
    13 => Geometry(packed),
    14 => Pixels(width, height, array, is_wide),
    15 => Bitmap(width, height, pixels),
    16 => Exception(name, message),
});

impl Pack for Record {
    fn pack(&self, out: &mut Vec<u8>) {
        let parcel = match self.clone() {
            Record::Wrapped(inner) => Parcel::Wrapped(inner),
            Record::Date(time) => Parcel::Date(time),
            Record::RegExp(source, flags) => Parcel::RegExp(source, flags),
            Record::Buffer(memory) if !memory.is_shared => Parcel::Buffer(memory),
            Record::View {
                buffer,
                element,
                offset,
                fixed,
            } => {
                let place = |own| Element::ALL.iter().position(|known| *known == own);
                Parcel::View(buffer, element.and_then(place), offset, fixed)
            }
            Record::Map(entries) => Parcel::Map(entries),
            Record::Set(values) => Parcel::Set(values),
            Record::Error(error) => Parcel::Error(error),
            Record::Array(length, fields) => Parcel::Array(length, fields),
            Record::Plain(fields) => Parcel::Plain(fields),
            Record::Blob(blob) => Parcel::Blob(blob),
            Record::Files(files) => Parcel::Files(files),
            Record::Geometry(packed) => Parcel::Geometry(packed),
            Record::Pixels(width, height, array, is_wide) => {
                Parcel::Pixels(width, height, array, is_wide)
            }
            Record::Bitmap(own) if own.record.is_none() => {
                Parcel::Bitmap(own.width, own.height, own.pixels.concat())
            }
            Record::Exception(name, message) => Parcel::Exception(name, message),
            _ => Parcel::Nothing,
        };
        parcel.pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Some(match Parcel::unpack(input)? {
            Parcel::Nothing => Record::Open,
            Parcel::Wrapped(inner) => Record::Wrapped(inner),
            Parcel::Date(time) => Record::Date(time),
            Parcel::RegExp(source, flags) => Record::RegExp(source, flags),
            Parcel::Buffer(memory) => Record::Buffer(memory),
            Parcel::View(buffer, element, offset, fixed) => Record::View {
                buffer,
                element: match element {
                    Some(place) => Some(*Element::ALL.get(place)?),
                    None => None,
                },
                offset,
                fixed,
            },
            Parcel::Map(entries) => Record::Map(entries),
            Parcel::Set(values) => Record::Set(values),
            Parcel::Error(error) => Record::Error(error),
            Parcel::Array(length, fields) => Record::Array(length, fields),
            Parcel::Plain(fields) => Record::Plain(fields),
            Parcel::Blob(blob) => Record::Blob(blob),
            Parcel::Files(files) => Record::Files(files),
            Parcel::Geometry(packed) => Record::Geometry(packed),
            Parcel::Pixels(width, height, array, is_wide) => {
                Record::Pixels(width, height, array, is_wide)
            }
            Parcel::Bitmap(width, height, pixels) => {
                let count = (width as usize).checked_mul(height as usize)?;
                let (pixels, rest) = pixels.as_chunks::<4>();
                if pixels.len() != count || !rest.is_empty() {
                    return None;
                }
                Record::Bitmap(Arc::new(Surface {
                    width,
                    height,
                    pixels: pixels.to_vec(),
                    record: None,
                }))
            }
            Parcel::Exception(name, message) => Record::Exception(name, message),
        })
    }
}

/// Something that was given away.
enum Moved {
    /// The memory of a buffer.
    Buffer(Memory),
    /// A port.
    Port(End),
    /// A stream that is read, with the port its chunks come from.
    Readable(End),
    /// A stream that is written, with the port its chunks go to.
    Writable(End),
    /// Both ends of a transformation.
    Transform(End, End),
    /// The pixels of an `ImageBitmap` and whether programs may look at them.
    Bitmap(Arc<Surface>, bool),
    /// A `MediaSourceHandle`.
    Handle(Arc<crate::media::source::Link>),
    /// An `OffscreenCanvas`: its size and what it draws on.
    Canvas(u32, u32, Option<Link>),
    /// A `VideoFrame` with the programs that may have it.
    Frame(Shot, Cluster),
    /// An `AudioData` with the programs that may have it.
    Sound(Piece, Cluster),
}

/// A packed value with everything it needs.
pub struct Message {
    /// The value.
    root: Item,
    /// The objects.
    records: Vec<Record>,
    /// What was given away with it.
    moved: Vec<Moved>,
}

impl Pack for Message {
    fn pack(&self, out: &mut Vec<u8>) {
        self.root.pack(out);
        self.records.pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let message = Message {
            root: Pack::unpack(input)?,
            records: Pack::unpack(input)?,
            moved: Vec::new(),
        };
        let mut records = message.records.iter();
        let is_fine = message.has(&message.root) && records.all(|own| message.is_sound(own));
        is_fine.then_some(message)
    }
}

impl Message {
    /// Reports whether an object is there, if a value is one.
    fn has(&self, item: &Item) -> bool {
        match item {
            Item::Object(place) => (*place as usize) < self.records.len(),
            _ => true,
        }
    }

    /// Returns the record of a value that is an object.
    fn record(&self, item: &Item) -> Option<&Record> {
        match item {
            Item::Object(place) => self.records.get(*place as usize),
            _ => None,
        }
    }

    /// Reports whether an object another process packed fits to the others, so
    /// that nothing outside of buffers can be reached.
    fn is_sound(&self, record: &Record) -> bool {
        let has_all = |fields: &Fields| fields.iter().all(|(_, item)| self.has(item));
        match record {
            Record::Wrapped(inner) => self.has(inner),
            Record::Map(entries) => entries.iter().all(|(a, b)| self.has(a) && self.has(b)),
            Record::Set(values) => values.iter().all(|item| self.has(item)),
            Record::Error(error) => error.cause.as_ref().is_none_or(|item| self.has(item)),
            Record::Array(_, fields) | Record::Plain(fields) => has_all(fields),
            Record::View {
                buffer,
                element,
                offset,
                fixed,
            } => {
                let Some(Record::Buffer(memory)) = self.record(buffer) else {
                    return false;
                };
                let size = element.map_or(1, Element::size);
                let end = fixed.unwrap_or(0).checked_mul(size);
                let end = end.and_then(|length| length.checked_add(*offset));
                offset % size == 0 && end.is_some_and(|end| end <= memory.block.len())
            }
            Record::Pixels(width, height, array, is_wide) => {
                let Some(Record::View { element, fixed, .. }) = self.record(array) else {
                    return false;
                };
                let wanted = match is_wide {
                    true => Element::Float16,
                    false => Element::Uint8Clamped,
                };
                let count = u64::from(*width) * u64::from(*height);
                let count = count.checked_mul(4).map(|count| count as usize);
                *element == Some(wanted) && fixed.is_some() && *fixed == count
            }
            _ => true,
        }
    }
}

/// The exposure of workers that belong to no single page.
const LONE_WORKERS: u8 = 12;

/// What tells programs apart that never share memory: what their threads share,
/// whether they are workers of no single page, and their site, which workers of
/// a page do not have if they have no origin.
#[derive(Clone, PartialEq, Eq)]
struct Cluster {
    /// The address of what their threads share.
    shared: usize,
    /// The bits of the kinds of workers of no single page.
    lone: u8,
    /// The site.
    site: Option<String>,
    /// The origin, and whether they share nothing with others of the site.
    origin: (String, bool),
}

impl Cluster {
    /// Reports whether programs of one may have what the other shares.
    fn is_near(&self, other: &Cluster) -> bool {
        let is_keyed = self.origin.1 || other.origin.1;
        let sites = self.site.as_ref().zip(other.site.as_ref());
        (self.shared, self.lone) == (other.shared, other.lone)
            && sites.is_none_or(|(own, other)| own == other)
            && (!is_keyed || sites.is_none() || self.origin.0 == other.origin.0)
    }
}

/// Returns the cluster the running program belongs to.
fn cluster(web: &Web) -> Cluster {
    let shared = Arc::as_ptr(&web.shared) as usize;
    let scope = web.scope();
    let origin = scope.origin.borrow();
    let is_inner = scope.window.is_none() && origin.is_opaque();
    Cluster {
        shared,
        lone: scope.exposure & LONE_WORKERS,
        site: (!is_inner).then(|| origin.site()),
        origin: (
            origin.text().to_owned(),
            scope
                .window
                .as_ref()
                .is_some_and(|window| window.is_keyed.get()),
        ),
    }
}

/// Where a packed value goes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    /// To a database or the history, which cannot keep code or shared memory.
    Storage,
    /// To programs that may not share memory.
    Programs,
    /// To programs that may.
    Isolated,
}

/// Packs values.
struct Packer<'w> {
    /// The engine.
    web: &'w Web,
    /// The objects.
    records: Vec<Record>,
    /// The objects that were seen, which keeps them alive.
    seen: List<'w, Obj>,
    /// Where they are.
    places: dom::FastMap<Obj, Item>,
    /// Where the value goes.
    reach: Reach,
}

/// Packs a blob.
fn pack_blob(object: Obj, given: &BlobData) -> PackedBlob {
    let is_file = crate::object::is_a(object, crate::idl::Interface::named("File"));
    PackedBlob {
        blob: given.blob.clone(),
        file: is_file.then(|| (given.name.clone(), given.modified)),
    }
}

/// Returns the names of errors that keep their type.
const ERRORS: [(&str, Proto); 6] = [
    ("EvalError", Proto::EvalError),
    ("RangeError", Proto::RangeError),
    ("ReferenceError", Proto::ReferenceError),
    ("SyntaxError", Proto::SyntaxError),
    ("TypeError", Proto::TypeError),
    ("URIError", Proto::UriError),
];

impl Packer<'_> {
    /// Fails because a value cannot be copied.
    fn fail(&self, value: Value) -> Thrown {
        let shown = match value.as_symbol() {
            Some(_) => "The symbol".to_owned(),
            None => self.web.show(value),
        };
        let message = format!("{shown} could not be cloned.");
        self.web.fail_dom("DataCloneError", &message)
    }

    /// Packs a value.
    fn pack(&mut self, value: Value) -> Result<Item> {
        if let Some(number) = value.as_number() {
            return Ok(Item::Number(number));
        }
        if let Some(text) = value.as_string() {
            return Ok(Item::Text(text.to_wtf8()));
        }
        if let Some(big) = BigInt::of(value) {
            return Ok(Item::Big(big.number.clone()));
        }
        let Some(object) = value.as_object() else {
            return match value {
                Value::UNDEFINED => Ok(Item::Undefined),
                Value::NULL => Ok(Item::Null),
                Value::TRUE => Ok(Item::Bool(true)),
                Value::FALSE => Ok(Item::Bool(false)),
                _ => Err(self.fail(value)),
            };
        };
        if let Some(known) = self.places.get(&object) {
            return Ok(known.clone());
        }
        self.web.check_stack()?;
        let place = self.records.len();
        self.records.push(Record::Open);
        self.seen.push(object);
        let item = Item::Object(place as u32);
        self.places.insert(object, item.clone());
        self.records[place] = self.pack_object(object)?;
        Ok(item)
    }

    /// Packs an object.
    fn pack_object(&mut self, object: Obj) -> Result<Record> {
        let web = self.web;
        if object.is_callable() {
            return Err(self.fail(object.into()));
        }
        match object.kind() {
            Kind::Array => return self.pack_array(object),
            Kind::Arguments => return self.pack_fields(object).map(Record::Plain),
            Kind::TypedArray | Kind::Object | Kind::StringObject => {}
            Kind::Platform | Kind::Host => return self.pack_platform(object),
            _ => return Err(self.fail(object.into())),
        }
        if object.is_plain() || object == web.proto(Proto::Object) {
            return self.pack_fields(object).map(Record::Plain);
        }
        if let Some(inner) = object.data::<Value>() {
            return self.pack(*inner).map(Record::Wrapped);
        }
        if let Some(time) = Vm::date_of(object.into()) {
            return Ok(Record::Date(time));
        }
        if let Some((source, flags)) = Vm::regexp_parts(object) {
            return Ok(Record::RegExp(source.to_wtf8(), flags.to_wtf8()));
        }
        if let Some(buffer) = object.data::<BufferData>() {
            return self.pack_buffer(object, buffer).map(Record::Buffer);
        }
        if let Some(view) = object.data::<ViewData>() {
            return self.pack_view(object, view, Some(view.element));
        }
        if let Some(view) = object.data::<DataViewData>() {
            return self.pack_view(object, &view.0, None);
        }
        if let Some((is_map, entries)) = web.collection_entries(object) {
            if !is_map {
                let values: Result<Vec<Item>> =
                    entries.iter().map(|(key, _)| self.pack(*key)).collect();
                return values.map(Record::Set);
            }
            let mut packed = Vec::with_capacity(entries.len());
            for (key, value) in entries.iter() {
                packed.push((self.pack(*key)?, self.pack(*value)?));
            }
            return Ok(Record::Map(packed));
        }
        match web.stack_of(object) {
            Some(stack) => self.pack_error(object, stack).map(Record::Error),
            None => Err(self.fail(object.into())),
        }
    }

    /// Packs an array.
    fn pack_array(&mut self, array: Obj) -> Result<Record> {
        let length = self.web.get(array, self.web.key("length"))?;
        let length = length.as_number().unwrap_or(0.0) as u32;
        Ok(Record::Array(length, self.pack_fields(array)?))
    }

    /// Packs the properties programs see when they list them.
    fn pack_fields(&mut self, object: Obj) -> Result<Fields> {
        let web = self.web;
        let mut fields = Vec::new();
        for key in web.own_keys(object)?.iter() {
            if key.as_symbol().is_some() {
                continue;
            }
            let there = web.own_property(object, *key)?;
            if !there.is_some_and(|there| there.attributes.is_enumerable()) {
                continue;
            }
            let value = web.get(object, *key)?;
            let name = key.to_value(&web.heap).as_string();
            let name = name.expect("the key is no symbol").to_wtf8();
            fields.push((name, self.pack(value)?));
        }
        Ok(fields)
    }

    /// Packs a buffer.
    fn pack_buffer(&self, object: Obj, buffer: &BufferData) -> Result<Memory> {
        let web = self.web;
        let Some(block) = buffer.block.borrow().clone() else {
            let message = "An ArrayBuffer is detached and could not be cloned.";
            return Err(web.fail_dom("DataCloneError", message));
        };
        if buffer.is_shared {
            if self.reach != Reach::Isolated {
                return Err(self.fail(object.into()));
            }
            return Ok(Memory {
                block,
                max: buffer.max,
                is_shared: true,
            });
        }
        let length = block.len();
        let Some(copy) = Block::new(length, buffer.max.unwrap_or(length)) else {
            let message = "There is not enough memory to clone an ArrayBuffer.";
            return Err(web.fail_dom("DataCloneError", message));
        };
        unsafe {
            copy.start().copy_from_nonoverlapping(block.start(), length);
        };
        Ok(Memory {
            block: Arc::new(copy),
            max: buffer.max,
            is_shared: false,
        })
    }

    /// Packs a typed array or data view.
    fn pack_view(
        &mut self,
        object: Obj,
        view: &ViewData,
        element: Option<Element>,
    ) -> Result<Record> {
        if view.count().is_none() {
            return Err(self.fail(object.into()));
        }
        Ok(Record::View {
            buffer: self.pack(view.buffer.into())?,
            element,
            offset: view.offset,
            fixed: view.fixed,
        })
    }

    /// Packs an error.
    fn pack_error(&mut self, object: Obj, stack: String) -> Result<PackedError> {
        let web = self.web;
        let name = web.get(object, web.key("name"))?;
        let name = if name.is_undefined() {
            "Error".to_owned()
        } else {
            web.to_str(name)?.to_string()
        };
        let known = ERRORS.iter().find(|(known, _)| *known == name);
        let own = |name: &str| -> Result<Option<Value>> {
            let there = web.own_property(object, web.key(name))?;
            Ok(there.and_then(|there| there.data_value()))
        };
        let message = match own("message")? {
            Some(message) => Some(web.to_str(message)?.to_wtf8()),
            None => None,
        };
        let cause = match own("cause")? {
            Some(cause) => Some(self.pack(cause)?),
            None => None,
        };
        Ok(PackedError {
            proto: known.map_or(Proto::Error, |(_, proto)| *proto),
            message,
            cause,
            stack,
        })
    }

    /// Packs an object of the platform.
    fn pack_platform(&mut self, object: Obj) -> Result<Record> {
        if let Some(pixels) = data::<PixelData>(&object) {
            let array = self.pack(pixels.array.into())?;
            let (width, height) = (pixels.width, pixels.height);
            return Ok(Record::Pixels(width, height, array, pixels.is_wide));
        }
        if let Some(bitmap) = data::<BitmapData>(&object) {
            let surface = bitmap.surface.borrow().clone();
            let surface = surface.filter(|_| bitmap.is_clean.get());
            let surface = surface.ok_or_else(|| self.fail(object.into()))?;
            return Ok(Record::Bitmap(surface));
        }
        if let Some(record) = self.pack_decoded(&object)? {
            return Ok(record);
        }
        if let Some(given) = blob_of(&object) {
            return Ok(Record::Blob(pack_blob(object, given)));
        }
        if let Some(files) = data::<FileListData>(&object) {
            let files = files.0.iter();
            let files = files.filter_map(|file| blob_of(file).map(|given| pack_blob(*file, given)));
            return Ok(Record::Files(files.collect()));
        }
        if let Some(error) = data::<ExceptionData>(&object) {
            let (name, message) = (error.name.to_wtf8(), error.message.to_wtf8());
            return Ok(Record::Exception(name, message));
        }
        if let Some(module) = crate::wasm::module_of(&object)
            && self.reach != Reach::Storage
        {
            return Ok(Record::Module(module.clone(), cluster(self.web)));
        }
        if let Some(memory) = crate::wasm::shared_of(&object)
            && self.reach == Reach::Isolated
        {
            return Ok(Record::Memory(memory));
        }
        crate::geometry::pack(object)
            .map(Record::Geometry)
            .ok_or_else(|| self.fail(object.into()))
    }
}

impl Packer<'_> {
    /// Packs a picture, sound or chunk of WebCodecs. Returns nothing if the
    /// object is something else.
    fn pack_decoded(&self, object: &Obj) -> Result<Option<Record>> {
        let web = self.web;
        let fail = |message: &str| web.fail_dom("DataCloneError", message);
        let is_stored = self.reach == Reach::Storage;
        if let Some(frame) = data::<FrameData>(object) {
            if is_stored {
                return Err(fail("A VideoFrame cannot be serialized for storage."));
            }
            let message = "A VideoFrame could not be cloned because it was closed.";
            let shot = frame.shot().ok_or_else(|| fail(message))?;
            return Ok(Some(Record::Frame(shot, cluster(web))));
        }
        if let Some(sound) = data::<SoundData>(object) {
            if is_stored {
                return Err(fail("AudioData cannot be serialized for storage."));
            }
            let message = "AudioData could not be cloned because it was closed.";
            let piece = sound.piece().ok_or_else(|| fail(message))?;
            return Ok(Some(Record::Sound(piece, cluster(web))));
        }
        let Some(chunk) = data::<Chunk>(object) else {
            return Ok(None);
        };
        match is_stored {
            true => Err(fail("Encoded chunks cannot be serialized for storage.")),
            false => Ok(Some(Record::Chunk(chunk.clone(), cluster(web)))),
        }
    }
}

/// Fails because decoded data came to programs that may not have it.
fn fail_cluster(web: &Web) -> Thrown {
    let message = "Decoded data cannot be sent to these programs.";
    web.fail_dom("DataCloneError", message)
}

/// Unpacks values.
struct Unpacker<'w, 'm> {
    /// The engine.
    web: &'w Web,
    /// The packed objects.
    records: &'m [Record],
    /// The objects, or nothing for those that were not made yet.
    made: List<'w, Option<Obj>>,
    /// What was given away.
    moved: List<'w, Obj>,
}

impl Unpacker<'_, '_> {
    /// Returns a string.
    fn text(&self, text: &[u8]) -> JsStr {
        js::string::Str::from_wtf8(&self.web.heap, text)
    }

    /// Returns the copy of a value.
    fn unpack(&mut self, item: &Item) -> Result {
        Ok(match item {
            Item::Undefined => Value::UNDEFINED,
            Item::Null => Value::NULL,
            Item::Bool(is) => (*is).into(),
            Item::Number(number) => Value::number(*number),
            Item::Text(text) => self.text(text).into(),
            Item::Big(number) => BigInt::alloc(&self.web.heap, number.clone()),
            Item::Moved(place) => self.moved[*place as usize].into(),
            Item::Object(place) => {
                let place = *place as usize;
                if let Some(object) = self.made[place] {
                    return Ok(object.into());
                }
                self.web.check_stack()?;
                self.unpack_object(place)?.into()
            }
        })
    }

    /// Stores the properties of an object.
    fn unpack_fields(&mut self, object: Obj, fields: &Fields) -> Result<()> {
        for (name, value) in fields {
            let value = self.unpack(value)?;
            let key: Key = self.web.key_of(self.text(name));
            let wanted = Descriptor::data(value, Attributes::ALL);
            self.web.define(object, key, wanted)?;
        }
        Ok(())
    }

    /// Makes the copy of an object.
    fn unpack_object(&mut self, place: usize) -> Result<Obj> {
        let web = self.web;
        let records = self.records;
        let kind = match &records[place] {
            Record::Pixels(..) => Some("ImageData"),
            Record::Bitmap(_) => Some("ImageBitmap"),
            Record::Blob(_) | Record::Files(_) => Some("Blob"),
            _ => None,
        };
        if let Some(kind) =
            kind.filter(|kind| !web.sees_interface(web.scope(), Interface::named(kind)))
        {
            let message = format!("{kind} is not available to these programs.");
            return Err(web.fail_dom("DataCloneError", &message));
        }
        let object = match &records[place] {
            Record::Open => return Err(fail_cluster(web)),
            Record::Wrapped(inner) => {
                let inner = self.unpack(inner)?;
                web.to_object(inner)?
            }
            Record::Date(time) => web.new_date(*time),
            Record::RegExp(source, flags) => web.new_regexp(self.text(source), self.text(flags))?,
            Record::Buffer(memory) => unpack_buffer(web, memory),
            Record::View {
                buffer,
                element,
                offset,
                fixed,
            } => {
                let buffer = self.unpack(buffer)?.as_object();
                let view = ViewData {
                    buffer: buffer.expect("views have buffers"),
                    element: element.unwrap_or(Element::Uint8),
                    offset: *offset,
                    fixed: *fixed,
                };
                match element {
                    Some(element) => web.new_typed(*element, view, None),
                    None => web.new_data_view(view),
                }
            }
            Record::Map(entries) => {
                let map = web.new_collection(true);
                self.made[place] = Some(map);
                for (key, value) in entries {
                    let key = self.unpack(key)?;
                    let value = self.unpack(value)?;
                    web.add_entry(map, key, value);
                }
                map
            }
            Record::Set(values) => {
                let set = web.new_collection(false);
                self.made[place] = Some(set);
                for value in values {
                    let value = self.unpack(value)?;
                    web.add_entry(set, value, value);
                }
                set
            }
            Record::Error(packed) => {
                let error = web.new_error_object(web.proto(packed.proto));
                self.made[place] = Some(error);
                if let Some(message) = &packed.message {
                    let message = self.text(message).into();
                    web.put(error, web.key("message"), message, Attributes::HIDDEN);
                }
                if let Some(cause) = &packed.cause {
                    let cause = self.unpack(cause)?;
                    web.put(error, web.key("cause"), cause, Attributes::HIDDEN);
                }
                Vm::set_stack(error, &packed.stack);
                error
            }
            Record::Array(length, fields) => {
                let array = web.new_array(&[]);
                self.made[place] = Some(array);
                self.unpack_fields(array, fields)?;
                let length = Value::from(*length);
                web.set(array, web.key("length"), length, array.into())?;
                array
            }
            Record::Plain(fields) => {
                let object = web.new_object();
                self.made[place] = Some(object);
                self.unpack_fields(object, fields)?;
                object
            }
            Record::Pixels(width, height, array, is_wide) => {
                let array = self.unpack(array)?.as_object();
                let array = array.expect("it is a typed array");
                web.image_data_around(*width, *height, array, *is_wide)
            }
            Record::Bitmap(surface) => web.new_image_bitmap(surface.clone(), true),
            Record::Blob(packed) => unpack_blob(web, packed),
            Record::Module(module, own) if own.is_near(&cluster(web)) => {
                crate::wasm::new_module(web, module.clone())
            }
            Record::Module(..) => {
                let message = "A WebAssembly.Module cannot be sent to these programs.";
                return Err(web.fail_dom("DataCloneError", message));
            }
            Record::Memory(memory) => memory.show(web),
            Record::Frame(shot, own) if own.is_near(&cluster(web)) => shot.to_object(web),
            Record::Sound(piece, own) if own.is_near(&cluster(web)) => piece.to_object(web),
            Record::Chunk(chunk, own) if own.is_near(&cluster(web)) => chunk.to_object(web),
            Record::Frame(..) | Record::Sound(..) | Record::Chunk(..) => {
                return Err(fail_cluster(web));
            }
            Record::Geometry(packed) => crate::geometry::unpack(web, packed),
            Record::Files(files) => {
                let mut list = List::new(&web.heap);
                list.extend(files.iter().map(|file| unpack_blob(web, file)));
                web.new_file_list(list.to_vec())
            }
            Record::Exception(name, message) => {
                let (name, message) = (self.text(name).into(), self.text(message).into());
                crate::error::copy(web, name, message)?
            }
        };
        self.made[place] = Some(object);
        Ok(object)
    }
}

/// Makes a buffer around packed memory.
fn unpack_buffer(web: &Web, memory: &Memory) -> Obj {
    let proto = if memory.is_shared {
        Proto::SharedArrayBuffer
    } else {
        Proto::ArrayBuffer
    };
    let block = memory.block.clone();
    web.buffer_from(web.proto(proto), block, memory.max, memory.is_shared)
}

/// Makes a `Blob` or `File`.
fn unpack_blob(web: &Web, packed: &PackedBlob) -> Obj {
    match &packed.file {
        Some((name, modified)) => web.new_file_of(packed.blob.clone(), name, *modified),
        None => web.new_blob(packed.blob.clone()),
    }
}

/// Reports whether an object can be given away.
fn is_movable(object: &Obj) -> bool {
    let buffer = object.data::<BufferData>();
    buffer.is_some_and(|buffer| !buffer.is_shared && !buffer.is_immutable)
        || crate::port::is_port(object)
        || data::<BitmapData>(object).is_some()
        || data::<FrameData>(object).is_some()
        || data::<SoundData>(object).is_some()
        || data::<Offscreen>(object).is_some()
        || crate::media::source::is_handle(object)
        || crate::streams::cross::is_stream(object)
}

/// Gives an object away.
fn give(web: &Web, object: Obj) -> Result<Moved> {
    let gone = || {
        let message = "Value at index 0 of the transfer list is already detached.";
        web.fail_dom("DataCloneError", message)
    };
    if let Some(buffer) = object.data::<BufferData>() {
        if buffer.is_reserved() {
            let message = "ArrayBuffer at index 0 is not detachable and could not be transferred.";
            return Err(web.fail(ErrorKind::Type, message));
        }
        let block = buffer.block.borrow_mut().take().ok_or_else(gone)?;
        return Ok(Moved::Buffer(Memory {
            block,
            max: buffer.max,
            is_shared: false,
        }));
    }
    if crate::port::is_port(&object) {
        let end = crate::port::detach(web, object).ok_or_else(gone)?;
        return Ok(Moved::Port(end));
    }
    if let Some(bitmap) = data::<BitmapData>(&object) {
        let surface = bitmap.surface.borrow_mut().take().ok_or_else(gone)?;
        return Ok(Moved::Bitmap(surface, bitmap.is_clean.get()));
    }
    if let Some(frame) = data::<FrameData>(&object) {
        let shot = frame.take().ok_or_else(gone)?;
        return Ok(Moved::Frame(shot, cluster(web)));
    }
    if let Some(sound) = data::<SoundData>(&object) {
        let piece = sound.take().ok_or_else(gone)?;
        return Ok(Moved::Sound(piece, cluster(web)));
    }
    if let Some(Offscreen(canvas)) = data::<Offscreen>(&object) {
        if canvas.is_given.get() {
            return Err(gone());
        }
        if canvas.context.get().is_some() {
            let message =
                "An OffscreenCanvas could not be transferred because it had a rendering context.";
            return Err(web.fail_dom("InvalidStateError", message));
        }
        let (width, height) = canvas.size();
        let link = canvas.link();
        canvas.reset(0, 0);
        canvas.is_given.set(true);
        return Ok(Moved::Canvas(width, height, link));
    }
    if crate::media::source::is_handle(&object) {
        let link = crate::media::source::give(&object).ok_or_else(gone)?;
        return Ok(Moved::Handle(link));
    }
    let mut ends = crate::streams::cross::give(web, object)?.into_iter();
    let mut end = || ends.next().expect("streams have an end or two");
    let name = crate::object::head(&object).map_or("", |head| head.interface.get().name());
    Ok(match name {
        "ReadableStream" => Moved::Readable(end()),
        "WritableStream" => Moved::Writable(end()),
        _ => Moved::Transform(end(), end()),
    })
}

impl Message {
    /// Packs a value and gives away what is listed.
    ///
    /// # Errors
    ///
    /// Fails if there is something in it that cannot be copied or given away.
    pub fn pack(web: &Web, value: Value, given: &[Value]) -> Result<Message> {
        let reach = if web.is_isolated() {
            Reach::Isolated
        } else {
            Reach::Programs
        };
        Message::pack_for(web, value, given, reach)
    }

    /// Packs a value for programs or a storage.
    ///
    /// # Errors
    ///
    /// Fails if there is something in it that cannot be copied or given away.
    pub fn pack_for(web: &Web, value: Value, given: &[Value], reach: Reach) -> Result<Message> {
        let mut packer = Packer {
            web,
            records: Vec::new(),
            seen: List::new(&web.heap),
            places: dom::FastMap::default(),
            reach,
        };
        for (place, value) in given.iter().enumerate() {
            let object = value.as_object().filter(is_movable);
            let Some(object) = object else {
                let message = "A value of the transfer list is not transferable.";
                return Err(web.fail_dom("DataCloneError", message));
            };
            let item = Item::Moved(place as u32);
            if packer.places.insert(object, item).is_some() {
                let message = "The transfer list contains an object twice.";
                return Err(web.fail_dom("DataCloneError", message));
            }
        }
        let root = packer.pack(value)?;
        let mut moved = Vec::with_capacity(given.len());
        for value in given {
            let object = value.as_object().expect("it was checked");
            moved.push(give(web, object)?);
        }
        Ok(Message {
            root,
            records: packer.records,
            moved,
        })
    }

    /// Packs text.
    pub fn text(text: &str) -> Message {
        Message {
            root: Item::Text(text.as_bytes().to_vec()),
            records: Vec::new(),
            moved: Vec::new(),
        }
    }

    /// Makes the copy in the current realm. Returns it with the ports that
    /// were given away.
    ///
    /// # Errors
    ///
    /// Fails when there is not enough memory.
    pub fn unpack(&self, web: &Web) -> Result<(Value, Obj)> {
        let mut made = List::new(&web.heap);
        made.extend(self.records.iter().map(|_| None));
        let mut unpacker = Unpacker {
            web,
            records: &self.records,
            made,
            moved: List::new(&web.heap),
        };
        let ports = web.new_array(&[]);
        for moved in &self.moved {
            let object = match moved {
                Moved::Buffer(memory) => unpack_buffer(web, memory),
                Moved::Port(end) => {
                    let port = crate::port::attach(web, end.clone());
                    web.push(ports, port.into());
                    port
                }
                Moved::Readable(end) => crate::streams::cross::readable(web, end.clone())?,
                Moved::Writable(end) => crate::streams::cross::writable(web, end.clone())?,
                Moved::Bitmap(surface, is_clean) => {
                    web.new_image_bitmap(surface.clone(), *is_clean)
                }
                Moved::Frame(shot, own) if own.is_near(&cluster(web)) => shot.to_object(web),
                Moved::Sound(piece, own) if own.is_near(&cluster(web)) => piece.to_object(web),
                Moved::Frame(..) | Moved::Sound(..) => return Err(fail_cluster(web)),
                Moved::Handle(_) if web.scope().exposure & LONE_WORKERS != 0 => {
                    let message = "A MediaSourceHandle cannot be used here.";
                    return Err(web.fail_dom("DataCloneError", message));
                }
                Moved::Handle(link) => crate::media::source::take(web, Arc::clone(link)),
                Moved::Canvas(width, height, link) => {
                    let canvas = Canvas::linked(*width, *height, link.clone());
                    web.new_offscreen(Rc::new(canvas))
                }
                Moved::Transform(input, output) => {
                    crate::streams::cross::transform(web, input.clone(), output.clone())?
                }
            };
            unpacker.moved.push(object);
        }
        let value = unpacker.unpack(&self.root)?;
        Ok((value, ports))
    }
}

/// Returns the objects to give away from what a program passed: a list or a
/// dictionary with one.
pub fn given_in(web: &Web, options: Value) -> Vec<Value> {
    let Some(object) = options.as_object() else {
        return Vec::new();
    };
    let list = if object.kind() == Kind::Array {
        Some(object)
    } else {
        web.field(options, "transfer").as_object()
    };
    list.map_or_else(Vec::new, |list| list.dense().to_vec())
}

impl Web {
    /// Copies a value for the running program.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be copied.
    pub fn clone_value(&self, value: Value) -> Result {
        let packed = Message::pack_for(self, value, &[], Reach::Isolated)?;
        packed.unpack(self).map(|(value, _)| value)
    }
}
