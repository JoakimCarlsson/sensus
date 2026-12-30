//! Keys of databases: how they are ordered, read from values and found in them.

use crate::bind::{Class, call};
use crate::files::blob_of;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use ipc::{Input, Pack};
use js::buffer::BufferData;
use js::object::Obj;
use js::shape::Attributes;
use js::string::{JsStr, Str};
use js::symbol;
use js::value::{Kind, Result, Value};
use js::vm::{Descriptor, Vm};
use std::cmp::Ordering;
use std::ops::Bound;

/// Text the way programs see it.
pub type Units = Vec<u16>;

/// A key of a record.
#[derive(Clone, Debug)]
pub enum Key {
    /// Something before all keys.
    First,
    /// A number.
    Number(f64),
    /// A date.
    Date(f64),
    /// Text.
    Text(Units),
    /// Bytes.
    Binary(Vec<u8>),
    /// Several keys.
    Array(Vec<Key>),
    /// Something after all keys.
    Last,
}

impl Key {
    /// Returns where keys of this type stand among others.
    fn rank(&self) -> u8 {
        match self {
            Key::First => 0,
            Key::Number(_) => 1,
            Key::Date(_) => 2,
            Key::Text(_) => 3,
            Key::Binary(_) => 4,
            Key::Array(_) => 5,
            Key::Last => 6,
        }
    }

    /// Returns the key as a value of the current realm.
    ///
    /// # Errors
    ///
    /// Fails when there is not enough memory.
    pub fn show(&self, web: &Web) -> Result {
        Ok(match self {
            Key::First | Key::Last => Value::UNDEFINED,
            Key::Number(number) => Value::number(*number),
            Key::Date(time) => web.new_date(*time).into(),
            Key::Text(text) => show_units(web, text),
            Key::Binary(bytes) => web.new_bytes(bytes)?,
            Key::Array(keys) => {
                let list = web.new_array(&[]);
                for key in keys {
                    let key = key.show(web)?;
                    web.push(list, key);
                }
                list.into()
            }
        })
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Key) -> Ordering {
        match (self, other) {
            (Key::Number(a), Key::Number(b)) | (Key::Date(a), Key::Date(b)) => {
                a.partial_cmp(b).unwrap_or(Ordering::Equal)
            }
            (Key::Text(a), Key::Text(b)) => a.cmp(b),
            (Key::Binary(a), Key::Binary(b)) => a.cmp(b),
            (Key::Array(a), Key::Array(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Key) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Key {}

/// How deep lists can be in the key of another process.
const DEEPEST: u32 = 2000;

impl Key {
    /// Reads a key with lists that are at most so deep.
    fn unpack_in(input: &mut Input, depth: u32) -> Option<Key> {
        Some(match u8::unpack(input)? {
            0 => Key::First,
            1 => Key::Number(Pack::unpack(input)?),
            2 => Key::Date(Pack::unpack(input)?),
            3 => Key::Text(Pack::unpack(input)?),
            4 => Key::Binary(Pack::unpack(input)?),
            5 => {
                let depth = depth.checked_sub(1)?;
                let mut keys = Vec::new();
                for _ in 0..usize::unpack(input)? {
                    keys.push(Key::unpack_in(input, depth)?);
                }
                Key::Array(keys)
            }
            6 => Key::Last,
            _ => return None,
        })
    }
}

impl Pack for Key {
    fn pack(&self, out: &mut Vec<u8>) {
        out.push(self.rank());
        match self {
            Key::First | Key::Last => {}
            Key::Number(number) | Key::Date(number) => number.pack(out),
            Key::Text(text) => text.pack(out),
            Key::Binary(bytes) => bytes.pack(out),
            Key::Array(keys) => keys.pack(out),
        }
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Key::unpack_in(input, DEEPEST)
    }
}

/// Returns text as a value.
pub fn show_units(web: &Web, text: &[u16]) -> Value {
    Str::wide(&web.heap, text).into()
}

/// Returns the text of a value that is a string.
pub fn units(value: Value) -> Units {
    let text = value.as_string();
    text.map_or_else(Units::new, |text: JsStr| text.chars().to_units())
}

/// Reads a key from a value. Returns nothing if it is none.
///
/// # Errors
///
/// Fails when reading the value does.
pub fn read(web: &Web, value: Value) -> Result<Option<Key>> {
    read_in(web, value, &mut Vec::new())
}

/// Reads a key from a value inside of others.
fn read_in(web: &Web, value: Value, around: &mut Vec<Obj>) -> Result<Option<Key>> {
    if let Some(number) = value.as_number() {
        return Ok((!number.is_nan()).then_some(Key::Number(number)));
    }
    if value.as_string().is_some() {
        return Ok(Some(Key::Text(units(value))));
    }
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    if let Some(time) = Vm::date_of(value) {
        return Ok((!time.is_nan()).then_some(Key::Date(time)));
    }
    if let Some((buffer, _, _)) = web.bytes_of(value) {
        let buffer = buffer.data::<BufferData>();
        let is_there = buffer.is_some_and(|buffer| buffer.block.borrow().is_some());
        return Ok(web.copy_bytes(value).filter(|_| is_there).map(Key::Binary));
    }
    if object.kind() != Kind::Array || around.contains(&object) {
        return Ok(None);
    }
    web.check_stack()?;
    around.push(object);
    let count = web.get(object, web.key("length"))?;
    let count = count.as_number().unwrap_or(0.0) as u32;
    let mut keys = Vec::new();
    for at in 0..count {
        let place = symbol::Key::index(at);
        if web.own_property(object, place)?.is_none() {
            return Ok(None);
        }
        let item = web.get(object, place)?;
        match read_in(web, item, around)? {
            Some(key) => keys.push(key),
            None => return Ok(None),
        }
    }
    around.pop();
    Ok(Some(Key::Array(keys)))
}

/// Reads a key a program passed.
///
/// # Errors
///
/// Fails if it is none.
pub fn need(web: &Web, value: Value) -> Result<Key> {
    read(web, value)?.ok_or_else(|| {
        let message = "The parameter is not a valid key.";
        web.fail_dom("DataError", message)
    })
}

/// Where the key of a record is in its value.
#[derive(Clone, Debug, PartialEq)]
pub enum Path {
    /// At one place.
    One(Units),
    /// At several.
    Many(Vec<Units>),
}

ipc::pack_enum!(Path {
    0 => One(place),
    1 => Many(places),
});

/// Reports whether text says where a key is.
fn is_path(text: &[u16]) -> bool {
    if text.is_empty() {
        return true;
    }
    text.split(|unit| *unit == u16::from(b'.')).all(|name| {
        let Ok(name) = String::from_utf16(name) else {
            return false;
        };
        let is_mark = |c: char| c == '$' || c == '_';
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| is_mark(c) || unicode::is_id_start(c))
            && chars.all(|c| {
                is_mark(c) || matches!(c, '\u{200c}' | '\u{200d}') || unicode::is_id_continue(c)
            })
    })
}

impl Path {
    /// Reads a path a program passed, a string or a list of them.
    ///
    /// # Errors
    ///
    /// Fails if it is none.
    pub fn read(web: &Web, value: Value) -> Result<Path> {
        let path = match value.as_object() {
            Some(list) => Path::Many(list.dense().iter().map(|item| units(*item)).collect()),
            None => Path::One(units(value)),
        };
        let is_fine = match &path {
            Path::One(text) => is_path(text),
            Path::Many(list) => !list.is_empty() && list.iter().all(|text| is_path(text)),
        };
        if is_fine {
            return Ok(path);
        }
        let message = "The keyPath argument contains an invalid key path.";
        Err(web.fail_dom("SyntaxError", message))
    }

    /// Returns the path as a value.
    pub fn show(&self, web: &Web) -> Value {
        match self {
            Path::One(text) => show_units(web, text),
            Path::Many(list) => {
                let made = web.new_array(&[]);
                for text in list {
                    let text = show_units(web, text);
                    web.push(made, text);
                }
                made.into()
            }
        }
    }
}

/// Returns a part of a value that all values of its type have.
fn known_part(web: &Web, value: Value, name: &str) -> Option<Value> {
    if name == "length" {
        if let Some(text) = value.as_string() {
            return Some(Value::from(text.len() as u32));
        }
        let list = value.as_object().filter(|list| list.kind() == Kind::Array);
        return web.get(list?, web.key("length")).ok();
    }
    let object = value.as_object()?;
    blob_of(&object)?;
    let is_file = crate::object::is_a(object, Interface::named("File"));
    let is_known = matches!(name, "size" | "type");
    if is_known || is_file && matches!(name, "name" | "lastModified") {
        return web.get(object, web.key(name)).ok();
    }
    None
}

/// Returns what is at a place in a value.
fn follow(web: &Web, value: Value, path: &[u16]) -> Result<Option<Value>> {
    if path.is_empty() {
        return Ok(Some(value));
    }
    let mut value = value;
    for name in path.split(|unit| *unit == u16::from(b'.')) {
        if let Some(part) = known_part(web, value, &String::from_utf16_lossy(name)) {
            value = part;
            continue;
        }
        let Some(object) = value.as_object() else {
            return Ok(None);
        };
        let key = web.key_of(Str::wide(&web.heap, name));
        if web.own_property(object, key)?.is_none() {
            return Ok(None);
        }
        value = web.get(object, key)?;
        if value.is_undefined() {
            return Ok(None);
        }
    }
    Ok(Some(value))
}

/// What was found at a path.
pub enum Found {
    /// Nothing.
    Nothing,
    /// Something that is no key.
    Invalid,
    /// Keys: one unless several were asked for.
    Keys(Vec<Key>),
}

/// Reads the keys at a path in a value. If `is_multi` is set, every item of a
/// list is a key by itself.
///
/// # Errors
///
/// Fails when reading the value does.
pub fn extract(web: &Web, value: Value, path: &Path, is_multi: bool) -> Result<Found> {
    let place = match path {
        Path::One(place) => place,
        Path::Many(places) => {
            let mut keys = Vec::with_capacity(places.len());
            for place in places {
                let Some(found) = follow(web, value, place)? else {
                    return Ok(Found::Nothing);
                };
                match read(web, found)? {
                    Some(key) => keys.push(key),
                    None => return Ok(Found::Invalid),
                }
            }
            return Ok(Found::Keys(vec![Key::Array(keys)]));
        }
    };
    let Some(found) = follow(web, value, place)? else {
        return Ok(Found::Nothing);
    };
    let list = found.as_object().filter(|list| list.kind() == Kind::Array);
    if let Some(list) = list.filter(|_| is_multi) {
        let count = web.get(list, web.key("length"))?;
        let count = count.as_number().unwrap_or(0.0) as u32;
        let mut keys = Vec::new();
        for at in 0..count {
            let item = web.get(list, symbol::Key::index(at))?;
            keys.extend(read(web, item)?);
        }
        keys.sort();
        keys.dedup();
        return Ok(Found::Keys(keys));
    }
    Ok(match read(web, found)? {
        Some(key) => Found::Keys(vec![key]),
        None => Found::Invalid,
    })
}

/// Reports whether a key can be stored at a place in a value.
///
/// # Errors
///
/// Fails when reading the value does.
pub fn can_store(web: &Web, value: Value, path: &[u16]) -> Result<bool> {
    let names: Vec<&[u16]> = path.split(|unit| *unit == u16::from(b'.')).collect();
    let mut value = value;
    for name in &names[..names.len() - 1] {
        let Some(object) = value.as_object() else {
            return Ok(false);
        };
        let key = web.key_of(Str::wide(&web.heap, name));
        if web.own_property(object, key)?.is_none() {
            return Ok(true);
        }
        value = web.get(object, key)?;
    }
    Ok(value.is_object())
}

/// Stores a key at a place in a value.
///
/// # Errors
///
/// Fails when changing the value does.
pub fn store(web: &Web, value: Value, path: &[u16], key: &Key) -> Result<()> {
    let names: Vec<&[u16]> = path.split(|unit| *unit == u16::from(b'.')).collect();
    let mut value = value;
    let mut names = names.into_iter().peekable();
    while let Some(name) = names.next() {
        let Some(object) = value.as_object() else {
            return Ok(());
        };
        let place = web.key_of(Str::wide(&web.heap, name));
        let is_last = names.peek().is_none();
        if is_last || web.own_property(object, place)?.is_none() {
            let made = if is_last {
                key.show(web)?
            } else {
                web.new_object().into()
            };
            web.define(object, place, Descriptor::data(made, Attributes::ALL))?;
        }
        value = web.get(object, place)?;
    }
    Ok(())
}

/// Keys between two others.
#[derive(Clone, Debug)]
pub struct Range {
    /// The first key.
    pub lower: Bound<Key>,
    /// The last key.
    pub upper: Bound<Key>,
}

impl Range {
    /// All keys.
    pub const ALL: Range = Range {
        lower: Bound::Unbounded,
        upper: Bound::Unbounded,
    };

    /// Returns the range with one key.
    pub fn only(key: Key) -> Range {
        Range {
            lower: Bound::Included(key.clone()),
            upper: Bound::Included(key),
        }
    }

    /// Reports whether a key is in the range.
    fn holds(&self, key: &Key) -> bool {
        std::ops::RangeBounds::contains(&(self.lower.as_ref(), self.upper.as_ref()), key)
    }

    /// Reads a range or key a program passed. Nothing stands for all keys
    /// unless something is needed.
    ///
    /// # Errors
    ///
    /// Fails if it is neither.
    pub fn read(web: &Web, value: Value, is_needed: bool) -> Result<Range> {
        if let Some(object) = value.as_object()
            && let Some(own) = data::<RangeData>(&object)
        {
            return Ok(own.range.clone());
        }
        if value.is_nullish() {
            if is_needed {
                let message = "No key or key range specified.";
                return Err(web.fail_dom("DataError", message));
            }
            return Ok(Range::ALL);
        }
        need(web, value).map(Range::only)
    }
}

/// Reports whether a value could stand for keys and is no dictionary.
pub fn is_query(web: &Web, value: Value) -> bool {
    let Some(object) = value.as_object() else {
        return !value.is_undefined();
    };
    data::<RangeData>(&object).is_some()
        || object.kind() == Kind::Array
        || Vm::date_of(value).is_some()
        || web.bytes_of(value).is_some()
}

/// The data of an `IDBKeyRange`.
struct RangeData {
    /// The keys.
    range: Range,
    /// The first key as programs see it.
    lower: Value,
    /// The last key as programs see it.
    upper: Value,
}

unsafe impl Trace for RangeData {
    fn trace(&self, marker: &mut Marker) {
        self.lower.trace(marker);
        self.upper.trace(marker);
    }
}

/// Returns the data of a range.
fn range(object: &Obj) -> &RangeData {
    data::<RangeData>(object).expect("the interface was checked")
}

/// Makes a range object from the values of its ends, if there are any, and
/// whether they are left out.
fn make(web: &Web, lower: Option<(Value, bool)>, upper: Option<(Value, bool)>) -> Result {
    let read = |end: Option<(Value, bool)>| -> Result<Bound<Key>> {
        Ok(match end {
            None => Bound::Unbounded,
            Some((value, true)) => Bound::Excluded(need(web, value)?),
            Some((value, false)) => Bound::Included(need(web, value)?),
        })
    };
    let range = Range {
        lower: read(lower)?,
        upper: read(upper)?,
    };
    if let (
        Bound::Included(low) | Bound::Excluded(low),
        Bound::Included(high) | Bound::Excluded(high),
    ) = (&range.lower, &range.upper)
    {
        let is_open = !matches!(
            (&range.lower, &range.upper),
            (Bound::Included(_), Bound::Included(_))
        );
        let message = match low.cmp(high) {
            Ordering::Greater => "The lower key is greater than the upper key.",
            Ordering::Equal if is_open => {
                "The lower key and upper key are equal and one of the bounds is open."
            }
            _ => "",
        };
        if !message.is_empty() {
            return Err(web.fail_dom("DataError", message));
        }
    }
    let show = |end: &Bound<Key>| match end {
        Bound::Included(key) | Bound::Excluded(key) => key.show(web),
        Bound::Unbounded => Ok(Value::UNDEFINED),
    };
    let lower = show(&range.lower)?;
    let upper = show(&range.upper)?;
    let made = RangeData {
        range,
        lower,
        upper,
    };
    Ok(web
        .new_platform(Interface::named("IDBKeyRange"), made)
        .into())
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "IDBKeyRange",
    &[
        call("lower", |_, this, _| Ok(range(&this).lower)),
        call("upper", |_, this, _| Ok(range(&this).upper)),
        call("lowerOpen", |_, this, _| {
            Ok((!matches!(range(&this).range.lower, Bound::Included(_))).into())
        }),
        call("upperOpen", |_, this, _| {
            Ok((!matches!(range(&this).range.upper, Bound::Included(_))).into())
        }),
        call("static only", |web, _, args| {
            let end = Some((args[0], false));
            make(web, end, end)
        }),
        call("static lowerBound", |web, _, args| {
            make(web, Some((args[0], args[1] == Value::TRUE)), None)
        }),
        call("static upperBound", |web, _, args| {
            make(web, None, Some((args[0], args[1] == Value::TRUE)))
        }),
        call("static bound", |web, _, args| {
            let lower = (args[0], args[2] == Value::TRUE);
            make(web, Some(lower), Some((args[1], args[3] == Value::TRUE)))
        }),
        call("includes", |web, this, args| {
            let key = need(web, args[0])?;
            Ok(range(&this).range.holds(&key).into())
        }),
    ],
)];
