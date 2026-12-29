//! Looking at values from outside, without running programs.

use super::collection::{TableIterator, WeakData};
use super::error::ErrorData;
use super::iterator::ArrayIterator;
use super::promise::PromiseData;
use super::regexp::RegExpData;
use super::typed::DataViewData;
use crate::buffer::{BufferData, ViewData};
use crate::object::{Accessor, Obj};
use crate::symbol::Key;
use crate::value::{Kind, Value};
use crate::vm::{FunctionData, GeneratorData, Place, ProxyData, Vm};
use gc::Gc;

/// What an object is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nature {
    /// Nothing special.
    Plain,
    /// An array.
    Array,
    /// Something that can be called.
    Function,
    /// An error.
    Error,
    /// A point in time.
    Date,
    /// A regular expression.
    RegExp,
    /// A map.
    Map,
    /// A set.
    Set,
    /// A weak map.
    WeakMap,
    /// A weak set.
    WeakSet,
    /// An iterator.
    Iterator,
    /// A generator.
    Generator,
    /// A promise.
    Promise,
    /// A proxy.
    Proxy,
    /// A typed array.
    TypedArray,
    /// Memory.
    Buffer,
    /// A view of memory.
    DataView,
    /// An object around another value.
    Boxed,
    /// An object of the host.
    Host,
}

/// Where a program was: the function, script, and line and column, which count
/// from 1.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spot {
    /// The name of the function.
    pub function: String,
    /// The number of the script.
    pub script: u32,
    /// The name of the script.
    pub name: String,
    /// The line.
    pub line: u32,
    /// The column.
    pub column: u32,
}

impl Spot {
    /// Reads a place in a function.
    fn of(place: &Place) -> Spot {
        let (function, script, line, column) = place.describe();
        Spot {
            function,
            script: script.id,
            name: script.shown_name().to_owned(),
            line,
            column,
        }
    }
}

impl Vm {
    /// Returns what an object is.
    pub fn nature(object: Obj) -> Nature {
        match object.kind() {
            Kind::Array => return Nature::Array,
            Kind::Proxy => return Nature::Proxy,
            Kind::TypedArray => return Nature::TypedArray,
            Kind::StringObject => return Nature::Boxed,
            Kind::Platform | Kind::Host | Kind::Outer => return Nature::Host,
            _ if object.is_callable() => return Nature::Function,
            _ => {}
        }
        if object.data::<ErrorData>().is_some() {
            Nature::Error
        } else if Vm::date_of(object.into()).is_some() {
            Nature::Date
        } else if object.data::<RegExpData>().is_some() {
            Nature::RegExp
        } else if let Some(table) = object.data::<super::collection::TableData>() {
            match table.is_map() {
                true => Nature::Map,
                false => Nature::Set,
            }
        } else if let Some(weak) = object.data::<WeakData>() {
            match weak.is_map() {
                true => Nature::WeakMap,
                false => Nature::WeakSet,
            }
        } else if object.data::<PromiseData>().is_some() {
            Nature::Promise
        } else if object.data::<GeneratorData>().is_some() {
            Nature::Generator
        } else if object.data::<TableIterator>().is_some()
            || object.data::<ArrayIterator>().is_some()
        {
            Nature::Iterator
        } else if object.data::<BufferData>().is_some() {
            Nature::Buffer
        } else if object.data::<DataViewData>().is_some() {
            Nature::DataView
        } else if object.data::<Value>().is_some() {
            Nature::Boxed
        } else {
            Nature::Plain
        }
    }

    /// Returns the value an object is around.
    pub fn boxed(object: Obj) -> Option<Value> {
        object.data::<Value>().copied()
    }

    /// Returns the source of a function as text.
    pub fn source_of(&self, function: Obj) -> String {
        if let Some(data) = function.data::<FunctionData>() {
            let template = data.template;
            let source = &template.script.source;
            let text = &source[template.start as usize..template.end as usize];
            return String::from_utf8_lossy(text).into_owned();
        }
        let own = self.own_ordinary(function, self.state.keys.name);
        let name = own.and_then(|own| own.value.as_string());
        let name = name.map(|name| name.to_string()).unwrap_or_default();
        format!("function {name}() {{ [native code] }}")
    }

    /// Returns where a function begins, if it is one of a script.
    pub fn place_of(&self, function: Obj) -> Option<Spot> {
        let data = function.data::<FunctionData>()?;
        let script = &data.template.script;
        let (line, column) = script.position(data.template.start);
        Some(Spot {
            function: data.template.name.display(),
            script: script.id,
            name: script.shown_name().to_owned(),
            line,
            column,
        })
    }

    /// Returns the target and handler of a proxy.
    pub fn proxy_parts(object: Obj) -> Option<(Value, Value)> {
        let (target, handler) = object.data::<ProxyData>()?.parts.get()?;
        Some((target.into(), handler.into()))
    }

    /// Returns the size of a typed array or some memory.
    pub fn size_of(object: Obj) -> Option<usize> {
        if let Some(view) = object.data::<ViewData>() {
            return view.count();
        }
        if let Some(buffer) = object.data::<BufferData>() {
            return Some(buffer.len());
        }
        object.data::<DataViewData>()?.0.count()
    }

    /// Returns a property an object has, without running programs. It comes
    /// with the object that has it.
    pub fn peek(&self, object: Obj, key: Key) -> Option<Value> {
        let mut at = Some(object);
        while let Some(object) = at {
            if matches!(object.kind(), Kind::Proxy) {
                return None;
            }
            if let Some(own) = self.own_ordinary(object, key) {
                return own.data_value();
            }
            at = object.proto();
        }
        None
    }

    /// Returns the name of the class of an object.
    pub fn class_name(&self, object: Obj) -> String {
        match object.kind() {
            Kind::Proxy => return "Object".to_owned(),
            Kind::Outer => return "Window".to_owned(),
            _ => {}
        }
        let tag = self.peek(object, self.state.keys.to_string_tag);
        let by_tag = tag.and_then(|tag| tag.as_string());
        let mut at = Some(object);
        while let Some(holder) = at {
            let own = self.own_ordinary(holder, self.state.keys.constructor);
            let class = own.and_then(|own| own.data_value());
            if let Some(class) = class.and_then(|class| class.as_object())
                && class.is_callable()
            {
                let name = self.own_ordinary(class, self.state.keys.name);
                let name = name.and_then(|name| name.data_value());
                let name = name.and_then(|name| name.as_string());
                if let Some(name) = name.filter(|name| !name.is_empty()) {
                    return name.to_string();
                }
            }
            if matches!(holder.kind(), Kind::Proxy) {
                break;
            }
            at = holder.proto();
        }
        by_tag.map_or_else(|| "Object".to_owned(), |tag| tag.to_string())
    }

    /// Returns where an error was made, the innermost function first.
    pub fn error_spots(object: Obj) -> Vec<Spot> {
        let Some(data) = object.data::<ErrorData>() else {
            return Vec::new();
        };
        data.places().iter().map(Spot::of).collect()
    }

    /// Returns where the running functions are, the innermost one first.
    pub fn spots(&self) -> Vec<Spot> {
        self.places().iter().map(Spot::of).collect()
    }

    /// Returns all objects that are alive, kept alive as long as the list is.
    pub fn live_objects(&self) -> gc::List<'_, Obj> {
        let mut found = Vec::new();
        self.heap.each_live(crate::object::OBJECT, |cell| {
            found.push(unsafe { Gc::from_ptr(cell.as_ptr().cast()) });
        });
        gc::List::from_vec(&self.heap, found)
    }

    /// Returns all objects that inherit from another one.
    pub fn objects_with(&self, proto: Obj) -> Vec<Value> {
        let mut found = Vec::new();
        self.heap.each_live(crate::object::OBJECT, |cell| {
            let object: Obj = unsafe { Gc::from_ptr(cell.as_ptr().cast()) };
            let mut above = std::iter::successors(object.proto(), |object| object.proto());
            if above.any(|above| above == proto) {
                found.push(object.into());
            }
        });
        found
    }

    /// Returns the getter and setter of a property that has them.
    pub fn accessor_parts(value: Value) -> Option<(Value, Value)> {
        let cell = value.as_cell()?;
        (value.kind() == Some(Kind::Accessor)).then(|| {
            let accessor: Gc<Accessor> = unsafe { Gc::from_ptr(cell.as_ptr().cast()) };
            (accessor.getter, accessor.setter)
        })
    }
}
