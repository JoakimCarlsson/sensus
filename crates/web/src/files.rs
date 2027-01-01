//! `Blob`, `File`, `FileList` and `FileReader`.

use crate::bind::{Class, NEW, call};
use crate::coding::{from_utf8, to_base64};
use crate::event;
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::mime::Mime;
use crate::object::data;
use crate::shared::lock;
use crate::streams::{self, readable::Source};
use crate::web::Web;
use encoding::Encoding;
use gc::{Gc, Marker, Trace};
use ipc::{Input, Pack};
use js::object::Obj;
use js::value::{Result, Value};
impl Web {
    /// Revokes the `blob:` addresses that the given globals handed out, as
    /// they are gone with them.
    pub(crate) fn drop_blob_urls(&self, globals: &[Obj]) {
        for scope in globals.iter().filter_map(|global| self.scope_of(*global)) {
            for url in std::mem::take(&mut *scope.blob_urls.borrow_mut()) {
                lock(&self.shared.blobs).remove(&url);
            }
        }
    }
}

use std::cell::Cell;
use std::sync::Arc;

/// Bytes with a type.
#[derive(Clone, Debug, Default)]
pub struct Blob {
    /// The bytes, shared with others.
    bytes: Arc<Vec<u8>>,
    /// Where they start.
    start: usize,
    /// Where they end.
    end: usize,
    /// The type.
    pub kind: String,
    /// Whether what it stands for cannot be read.
    is_gone: bool,
}

impl Blob {
    /// Makes a blob of bytes.
    pub fn new(bytes: Vec<u8>, kind: &str) -> Blob {
        Blob {
            start: 0,
            end: bytes.len(),
            bytes: Arc::new(bytes),
            kind: kind.to_owned(),
            is_gone: false,
        }
    }

    /// Makes one for a file that cannot be read.
    pub fn gone(kind: &str) -> Blob {
        Blob {
            is_gone: true,
            ..Blob::new(Vec::new(), kind)
        }
    }

    /// Returns the bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }
}

impl Pack for Blob {
    fn pack(&self, out: &mut Vec<u8>) {
        self.kind.pack(out);
        self.is_gone.pack(out);
        self.bytes().len().pack(out);
        out.extend_from_slice(self.bytes());
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let kind = String::unpack(input)?;
        let is_gone = bool::unpack(input)?;
        let bytes = Vec::unpack(input)?;
        Some(Blob {
            is_gone,
            ..Blob::new(bytes, &kind)
        })
    }
}

/// The data of a `Blob` or `File`.
pub struct BlobData {
    /// The content.
    pub blob: Blob,
    /// The name of a file.
    pub name: String,
    /// When a file was changed, in milliseconds.
    pub modified: f64,
    /// Its path in the folder a user chose, if one did.
    pub path: String,
}

unsafe impl Trace for BlobData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the data of an object if it is a `Blob`.
pub fn blob_of(object: &Obj) -> Option<&BlobData> {
    data::<BlobData>(object)
}

/// Returns the data of a `Blob`.
fn known(object: &Obj) -> &BlobData {
    blob_of(object).expect("the interface was checked")
}

impl Web {
    /// Makes a `Blob`.
    pub fn new_blob(&self, blob: Blob) -> Obj {
        let made = BlobData {
            blob,
            name: String::new(),
            modified: 0.0,
            path: String::new(),
        };
        self.new_platform(Interface::named("Blob"), made)
    }

    /// Makes a `File` that was changed now.
    pub fn new_file(&self, blob: Blob, name: &str) -> Obj {
        self.new_file_of(blob, name, wall_time())
    }

    /// Makes a `File` that was changed at a time.
    pub fn new_file_of(&self, blob: Blob, name: &str, modified: f64) -> Obj {
        self.new_file_in(blob, name, modified, "")
    }

    /// Makes a `File` with its path in the folder a user chose.
    pub fn new_file_in(&self, blob: Blob, name: &str, modified: f64, path: &str) -> Obj {
        let made = BlobData {
            blob,
            name: name.to_owned(),
            modified,
            path: path.to_owned(),
        };
        self.new_platform(Interface::named("File"), made)
    }

    /// Makes a `FileList`.
    pub fn new_file_list(&self, files: Vec<Obj>) -> Obj {
        let interface = Interface::named("FileList");
        self.new_exotic(interface, &FILES, FileListData(files))
    }
}

impl Web {
    /// Returns the files a control for files holds.
    pub fn files_of(&self, node: dom::NodeRef) -> Vec<Obj> {
        let list = self.info(node).files.get();
        list.as_ref().map(files_of).unwrap_or_default().to_vec()
    }

    /// Tells programs that the user chose no files for a control, or the same.
    pub fn cancel_choice(&self, node: dom::NodeRef) {
        event::fire_at(self, node, "cancel", event::flag::BUBBLES);
    }

    /// Gives a control the files a user chose and tells programs.
    pub fn choose_files(&self, node: dom::NodeRef, files: Vec<Obj>) {
        self.info(node).files.set(Some(self.new_file_list(files)));
        node.touch();
        let flags = event::flag::BUBBLES | event::flag::COMPOSED;
        event::fire_at(self, node, "input", flags);
        event::fire_at(self, node, "change", event::flag::BUBBLES);
    }
}

/// Returns the milliseconds since 1970.
pub fn wall_time() -> f64 {
    time::clock::date().as_millis() as f64
}

/// Joins the parts a program gives.
fn gather(web: &Web, parts: Value, options: Value) -> Blob {
    let mut bytes = Vec::new();
    let is_native = web.string_field(options, "endings").as_deref() == Some("native");
    let parts = parts.as_object();
    for part in parts.iter().flat_map(|parts| parts.dense()) {
        let blob = part.as_object();
        if let Some(blob) = blob.as_ref().and_then(blob_of) {
            bytes.extend_from_slice(blob.blob.bytes());
        } else if let Some(given) = web.copy_bytes(*part) {
            bytes.extend_from_slice(&given);
        } else {
            let text = web.string(*part);
            if is_native {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                bytes.extend_from_slice(text.as_bytes());
            } else {
                bytes.extend_from_slice(text.as_bytes());
            }
        }
    }
    let kind = web.string_field(options, "type").unwrap_or_default();
    Blob::new(bytes, &clean_kind(&kind))
}

/// Returns a type in lower case, or nothing if it has strange characters.
fn clean_kind(kind: &str) -> String {
    if kind.chars().all(|c| (' '..='~').contains(&c)) {
        kind.to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// Returns a part of a `Blob`.
fn slice(web: &Web, this: Obj, args: &[Value]) -> Result {
    let blob = &known(&this).blob;
    let size = blob.bytes().len();
    let place = |value: Value, fallback: usize| match value.as_number() {
        None => fallback,
        Some(at) if at < 0.0 => (size as f64 + at).max(0.0) as usize,
        Some(at) => (at as usize).min(size),
    };
    let start = place(args[0], 0);
    let end = place(args[1], size).max(start);
    let kind = args[2].as_string().map(|kind| kind.to_string());
    let part = Blob {
        bytes: blob.bytes.clone(),
        start: blob.start + start,
        end: blob.start + end,
        kind: clean_kind(&kind.unwrap_or_default()),
        is_gone: blob.is_gone,
    };
    Ok(web.new_blob(part).into())
}

/// The data of a `FileList`.
pub struct FileListData(pub Vec<Obj>);

unsafe impl Trace for FileListData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the files of a `FileList`.
pub fn files_of(object: &Obj) -> &[Obj] {
    data::<FileListData>(object).map_or(&[], |list| &list.0)
}

/// The properties of a `FileList`.
static FILES: Rules = Rules {
    item: Some(|_, object, index| {
        let file = files_of(&object).get(index as usize)?;
        Some((*file).into())
    }),
    count: Some(|_, object| files_of(&object).len() as u32),
    ..Rules::NONE
};

/// The data of a `FileReader`.
struct ReaderData {
    /// 0 before anything was read, 1 while something is and 2 afterwards.
    state: Cell<u8>,
    /// The result.
    result: Cell<Value>,
    /// Why there is none.
    error: Cell<Value>,
    /// The number of the reading, so that one that was stopped says nothing.
    turn: Cell<u32>,
}

unsafe impl Trace for ReaderData {
    fn trace(&self, marker: &mut Marker) {
        self.result.trace(marker);
        self.error.trace(marker);
    }
}

/// Returns the data of a `FileReader`.
fn reader(object: &Obj) -> &ReaderData {
    data::<ReaderData>(object).expect("the interface was checked")
}

/// What a reader turns bytes into.
#[derive(Clone)]
enum Wanted {
    /// An `ArrayBuffer`.
    Buffer,
    /// A character for each byte.
    Binary,
    /// Text, in an encoding if one was named.
    Text(Option<String>),
    /// An address with all in it.
    Address,
}

/// Turns the bytes of a blob into what was asked for.
fn package(web: &Web, blob: &Blob, wanted: &Wanted) -> Result {
    let bytes = blob.bytes();
    match wanted {
        Wanted::Buffer => web.new_bytes(bytes),
        Wanted::Binary => Ok(js::string::Str::latin1(&web.heap, bytes).into()),
        Wanted::Text(label) => {
            let own = || {
                let kind = Mime::parse(&blob.kind)?;
                Encoding::for_label(kind.parameter("charset")?)
            };
            let given = label.as_deref().and_then(Encoding::for_label);
            let encoding = given.or_else(own).unwrap_or(Encoding::UTF_8);
            Ok(web.text(&encoding::decode(bytes, encoding)))
        }
        Wanted::Address => {
            let kind = if blob.kind.is_empty() {
                "application/octet-stream"
            } else {
                &blob.kind
            };
            Ok(web.text(&format!("data:{kind};base64,{}", to_base64(bytes))))
        }
    }
}

/// Reads a blob at once, as `FileReaderSync` does.
///
/// # Errors
///
/// Fails with a `NotFoundError` for a blob whose bytes cannot be read.
fn read_now(web: &Web, value: Value, wanted: &Wanted) -> Result {
    let object = value.as_object().expect("the argument was converted");
    let blob = &known(&object).blob;
    if blob.is_gone {
        return Err(fail_gone(web));
    }
    package(web, blob, wanted)
}

/// Fails because the bytes of a blob cannot be read.
fn fail_gone(web: &Web) -> js::value::Thrown {
    let message = "A requested file or directory could not be found at the time an operation was \
                   processed.";
    web.fail_dom("NotFoundError", message)
}

/// Tells an object how far something has come.
pub fn fire_progress(web: &Web, target: Obj, kind: &str, loaded: usize, total: Option<usize>) {
    let fields = [
        ("lengthComputable", total.is_some().into()),
        ("loaded", Value::number(loaded as f64)),
        ("total", Value::number(total.unwrap_or(0) as f64)),
    ];
    let interface = Interface::named("ProgressEvent");
    let made = event::new_event(web, interface, kind, 0, &fields);
    event::dispatch(web, target, made);
}

/// Starts to read a blob.
fn read(web: &Web, this: Obj, value: Value, wanted: Wanted) -> Result {
    let own = reader(&this);
    if own.state.get() == 1 {
        let message = "The object is already busy reading Blobs.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let object = value.as_object().expect("the argument was converted");
    let blob = known(&object).blob.clone();
    own.state.set(1);
    own.result.set(Value::NULL);
    own.error.set(Value::NULL);
    let turn = own.turn.get() + 1;
    own.turn.set(turn);
    let held = vec![this.erase(), web.realm().erase()];
    web.queue_task(held.clone(), move |web, held| {
        let this: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let realm = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let size = blob.bytes().len();
        let is_current = || reader(&this).turn.get() == turn;
        web.in_realm(realm, || {
            if is_current() {
                fire_progress(web, this, "loadstart", 0, Some(size));
            }
            if is_current() && size > 0 {
                fire_progress(web, this, "progress", size, Some(size));
            }
        });
        web.queue_task(held.to_vec(), move |web, held| {
            let this: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let realm = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            let own = reader(&this);
            if own.turn.get() != turn {
                return;
            }
            web.in_realm(realm, || {
                own.state.set(2);
                let made = if blob.is_gone {
                    Err(fail_gone(web))
                } else {
                    package(web, &blob, &wanted)
                };
                let kind = match made {
                    Ok(result) => {
                        own.result.set(result);
                        "load"
                    }
                    Err(_) => {
                        own.error.set(web.take_exception());
                        "error"
                    }
                };
                fire_progress(web, this, kind, size, Some(size));
                if own.state.get() != 1 {
                    fire_progress(web, this, "loadend", size, Some(size));
                }
            });
        });
    });
    Ok(Value::UNDEFINED)
}

/// Stops reading.
fn abort(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = reader(&this);
    if own.state.get() != 1 {
        own.result.set(Value::NULL);
        return Ok(Value::UNDEFINED);
    }
    own.state.set(2);
    own.result.set(Value::NULL);
    own.turn.set(own.turn.get() + 1);
    let error = crate::error::new_exception(web, "AbortError", "The reading was aborted.");
    own.error.set(error.into());
    fire_progress(web, this, "abort", 0, None);
    if own.state.get() != 1 {
        fire_progress(web, this, "loadend", 0, None);
    }
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Blob",
        &[
            call(NEW, |web, proto, args| {
                let made = BlobData {
                    blob: gather(web, args[0], args[1]),
                    name: String::new(),
                    modified: 0.0,
                    path: String::new(),
                };
                let interface = Interface::named("Blob");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("size", |_, this, _| {
                Ok(Value::number(known(&this).blob.bytes().len() as f64))
            }),
            call("type", |web, this, _| Ok(web.text(&known(&this).blob.kind))),
            call("slice", slice),
            call("text", |web, this, _| {
                Ok(web.text(&from_utf8(known(&this).blob.bytes())))
            }),
            call("stream", |web, this, _| {
                let source = Source::Native {
                    pull: |web, held, target| {
                        let this = streams::object(held[0]);
                        streams::bytes::give_all(web, target, known(&this).blob.bytes())
                    },
                    cancel: |web, _, _| web.resolved(Value::UNDEFINED),
                    held: streams::held([this.into()]),
                };
                Ok(streams::bytes::new_native(web, source).0.into())
            }),
            call("textStream", |web, this, _| {
                let stream = streams::bytes::of_bytes(web, known(&this).blob.bytes());
                streams::transform::decoded(web, stream)
            }),
            call("arrayBuffer", |web, this, _| {
                web.new_bytes(known(&this).blob.bytes())
            }),
            call("bytes", |web, this, _| {
                web.new_byte_array(known(&this).blob.bytes())
            }),
        ],
    ),
    (
        "File",
        &[
            call(NEW, |web, proto, args| {
                let modified = web.field(args[2], "lastModified").as_number();
                let made = BlobData {
                    blob: gather(web, args[0], args[2]),
                    name: web.string(args[1]),
                    modified: modified.unwrap_or_else(wall_time),
                    path: String::new(),
                };
                let interface = Interface::named("File");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("name", |web, this, _| Ok(web.text(&known(&this).name))),
            call("lastModified", |_, this, _| {
                Ok(Value::number(known(&this).modified))
            }),
            call("webkitRelativePath", |web, this, _| {
                Ok(web.text(&known(&this).path))
            }),
        ],
    ),
    (
        "FileList",
        &[
            call("length", |_, this, _| {
                Ok((files_of(&this).len() as u32).into())
            }),
            call("item", |_, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                let file = files_of(&this).get(index);
                Ok(file.map_or(Value::NULL, |file| (*file).into()))
            }),
        ],
    ),
    (
        "FileReader",
        &[
            call(NEW, |web, proto, _| {
                let made = ReaderData {
                    state: Cell::new(0),
                    result: Cell::new(Value::NULL),
                    error: Cell::new(Value::NULL),
                    turn: Cell::new(0),
                };
                let interface = Interface::named("FileReader");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("readyState", |_, this, _| {
                Ok(u32::from(reader(&this).state.get()).into())
            }),
            call("result", |_, this, _| Ok(reader(&this).result.get())),
            call("error", |_, this, _| Ok(reader(&this).error.get())),
            call("readAsArrayBuffer", |web, this, args| {
                read(web, this, args[0], Wanted::Buffer)
            }),
            call("readAsBinaryString", |web, this, args| {
                read(web, this, args[0], Wanted::Binary)
            }),
            call("readAsText", |web, this, args| {
                let label = args[1].as_string().map(|label| label.to_string());
                read(web, this, args[0], Wanted::Text(label))
            }),
            call("readAsDataURL", |web, this, args| {
                read(web, this, args[0], Wanted::Address)
            }),
            call("abort", abort),
        ],
    ),
    (
        "FileReaderSync",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("FileReaderSync");
                Ok(web.new_platform_with(proto, interface, ()).into())
            }),
            call("readAsArrayBuffer", |web, _, args| {
                read_now(web, args[0], &Wanted::Buffer)
            }),
            call("readAsBinaryString", |web, _, args| {
                read_now(web, args[0], &Wanted::Binary)
            }),
            call("readAsText", |web, _, args| {
                let label = args[1].as_string().map(|label| label.to_string());
                read_now(web, args[0], &Wanted::Text(label))
            }),
            call("readAsDataURL", |web, _, args| {
                read_now(web, args[0], &Wanted::Address)
            }),
        ],
    ),
    (
        "URL",
        &[
            call("createObjectURL", |web, _, args| {
                let object = args[0].as_object().expect("the argument was converted");
                let origin = web.origin_of(web.realm().global);
                let url = format!("blob:{origin}/{}", crate::random::uuid());
                if !crate::media::source::publish(web, &object, &url) {
                    let blob = known(&object).blob.clone();
                    lock(&web.shared.blobs).insert(url.clone(), blob);
                    if let Some(scope) = web.scope_of(web.realm().global) {
                        scope.blob_urls.borrow_mut().push(url.clone());
                    }
                }
                Ok(web.text(&url))
            }),
            call("revokeObjectURL", |web, _, args| {
                let url = web.string(args[0]);
                let origin = web.origin_of(web.realm().global);
                if url.starts_with(&format!("blob:{origin}/")) {
                    lock(&web.shared.blobs).remove(&url);
                    crate::media::source::revoke(web, &url);
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
