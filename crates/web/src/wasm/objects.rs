//! What modules share with programs: memories, tables, variables, tags and
//! exceptions.

use super::{EXCEPTION, GLOBAL, Handle, MEMORY, TABLE, TAG, handle, known, shown};
use crate::bind::{Class, NEW, both, call};
use crate::object::data;
use crate::web::Web;
use ::wasm::convert::{to_slots, to_value};
use ::wasm::instance::is_visible;
use ::wasm::module::{GlobalType, Limits, MemoryType, TableType};
use ::wasm::store::{Exn, Global, MOST_ELEMENTS, Memory, PAGES, Table, Tag, WIDE_PAGES};
use ::wasm::types::{Func, Heap, Ref, Val, define_func};
use gc::{Gc, Marker, Trace};
use js::bigint::{BigInt, Number};
use js::buffer::Block;
use js::object::Obj;
use js::value::{Result, Thrown, Value};
use js::vm::{ErrorKind, Vm};
use std::cell::Cell;
use std::sync::Arc;

/// The most pages the limit of a memory whose addresses have 64 bits can name.
const MOST_WIDE_PAGES: u64 = 1 << 48;

/// Returns the type a program names, if there is one.
fn type_named(name: Value) -> Option<Val> {
    let name = name.as_string();
    let is = |known: &str| name.is_some_and(|name| name.is(known));
    let known = [
        ("i32", Val::I32),
        ("i64", Val::I64),
        ("f32", Val::F32),
        ("f64", Val::F64),
        ("v128", Val::V128),
        ("externref", Val::Ref(Ref::EXTERN)),
        ("anyfunc", Val::Ref(Ref::FUNC)),
        ("anyref", Val::Ref(Ref::null(Heap::Any))),
        ("eqref", Val::Ref(Ref::null(Heap::Eq))),
        ("i31ref", Val::Ref(Ref::null(Heap::I31))),
        ("structref", Val::Ref(Ref::null(Heap::Struct))),
        ("arrayref", Val::Ref(Ref::null(Heap::Array))),
        ("exnref", Val::Ref(Ref::null(Heap::Exn))),
    ];
    let found = known.iter().find(|(known, _)| is(known));
    found.map(|(_, val)| *val)
}

/// Reads an address or a number of pages or elements.
fn read_address(web: &Web, value: Value, is_wide: bool, title: &str) -> Result<u64> {
    let found = if is_wide {
        let number = web.to_bigint(value)?;
        number
            .to_i128()
            .and_then(|number| u64::try_from(number).ok())
    } else {
        let number = web.to_number(value)?.trunc();
        let fits = number >= 0.0 && number <= f64::from(u32::MAX);
        fits.then_some(number as u64)
    };
    found.ok_or_else(|| {
        let range = if is_wide {
            "unsigned long long"
        } else {
            "unsigned long"
        };
        let message = format!("WebAssembly.{title} must be in the {range} range");
        web.fail(ErrorKind::Type, &message)
    })
}

/// Turns an address into a value.
fn show_address(web: &Web, address: u64, is_wide: bool) -> Value {
    if is_wide {
        BigInt::alloc(&web.heap, Number::from_u64(address))
    } else {
        Value::number(address as f64)
    }
}

/// Fails because a number is out of range.
#[cold]
fn fail_range(web: &Web, message: &str) -> Thrown {
    web.fail(ErrorKind::Range, message)
}

/// Fails because something has the wrong type.
#[cold]
fn fail_type(web: &Web, message: &str) -> Thrown {
    web.fail(ErrorKind::Type, message)
}

/// Reads the limits in a descriptor. The first is at most `most`, the second
/// at most `largest` of the kind of address. Each property is converted before
/// the next one is read.
fn read_limits(
    web: &Web,
    own: Obj,
    title: &str,
    most: [u64; 2],
    largest: [u64; 2],
) -> Result<Limits> {
    let address = web.get(own, web.key("address"))?;
    let is_wide = if address.is_undefined() {
        false
    } else {
        let address = web.to_str(address)?;
        if !address.is("i64") && !address.is("i32") {
            let message = format!(
                "WebAssembly.{title}(): Unknown address type '{}'; pass 'i32' or 'i64'",
                *address
            );
            return Err(fail_type(web, &message));
        }
        address.is("i64")
    };
    let read = |name: &str, least: u64, most: u64| -> Result<Option<u64>> {
        let value = web.get(own, web.key(name))?;
        if value.is_undefined() {
            return Ok(None);
        }
        let number = read_address(
            web,
            value,
            is_wide,
            &format!("{title}(): Property '{name}'"),
        )?;
        let (word, bound) = if number > most {
            ("above the upper", most)
        } else if number < least {
            ("below the lower", least)
        } else {
            return Ok(Some(number));
        };
        let message = format!(
            "WebAssembly.{title}(): Property '{name}': value {number} is {word} bound {bound}"
        );
        Err(fail_range(web, &message))
    };
    let at = usize::from(is_wide);
    let min = read("initial", 0, most[at])?.ok_or_else(|| {
        let message = format!("WebAssembly.{title}(): Property 'initial' is required");
        fail_type(web, &message)
    })?;
    let max = read("maximum", min, largest[at])?;
    Ok(Limits { min, max, is_wide })
}

/// Turns a value into a reference or number for modules.
fn read_slots(web: &Web, value: Value, val: Val) -> Result<[u64; 2]> {
    let mut slots = [0; 2];
    if !is_visible(val) {
        return Err(fail_type(web, &format!("invalid type {val}")));
    }
    to_slots(web, value, val, &mut slots)?;
    Ok(slots)
}

/// Returns the first value of a table or variable: that a program gave or that
/// of the type.
fn first_slots(web: &Web, value: Value, val: Val) -> Result<[u64; 2]> {
    if value.is_undefined() {
        return default_slots(web, val);
    }
    read_slots(web, value, val)
}

/// Returns what stands for a value a program left out.
fn default_slots(web: &Web, val: Val) -> Result<[u64; 2]> {
    if val == Val::Ref(Ref::EXTERN) {
        return read_slots(web, Value::UNDEFINED, val);
    }
    Ok([0; 2])
}

/// Turns what modules keep into a value.
fn show_slots(web: &Web, val: Val, slots: &[u64]) -> Result {
    if !is_visible(val) {
        return Err(fail_type(web, &format!("invalid type {val}")));
    }
    Ok(to_value(web, web.wasm(), val, slots))
}

/// The members of `WebAssembly.Memory`.
pub const MEMORY_CLASS: Class = (
    "Memory",
    &[
        call(NEW, |web, proto, args| {
            let own = args[0].as_object().expect("the type was checked");
            let most = [PAGES, WIDE_PAGES];
            let limits = read_limits(web, own, "Memory", most, [PAGES, MOST_WIDE_PAGES])?;
            let is_shared = Vm::to_bool(web.get(own, web.key("shared"))?);
            if is_shared && limits.max.is_none() {
                let message =
                    "WebAssembly.Memory(): If shared is true, maximum property should be defined.";
                return Err(fail_type(web, message));
            }
            let memory = Memory::new(web, MemoryType { limits, is_shared });
            let memory = memory.ok_or_else(|| {
                fail_range(web, "WebAssembly.Memory(): could not allocate memory")
            })?;
            let made = web.new_platform_with(proto, MEMORY, Handle(memory));
            memory.object.set(Some(made));
            Ok(made.into())
        }),
        call("grow", |web, this, args| {
            let own = known::<Memory>(&this);
            let is_wide = own.ty.limits.is_wide;
            let delta = read_address(web, args[0], is_wide, "Memory.grow(): Argument 0")?;
            let before = own.grow(delta).ok_or_else(|| {
                fail_range(
                    web,
                    "WebAssembly.Memory.grow(): Maximum memory size exceeded",
                )
            })?;
            Ok(show_address(web, before, is_wide))
        }),
        call("buffer", |web, this, _| {
            let own = known::<Memory>(&this);
            let buffer = own.buffer(web);
            Ok(protect(web, &own, buffer))
        }),
        call("toFixedLengthBuffer", |web, this, _| {
            let own = known::<Memory>(&this);
            let buffer = own.buffer_like(web, false);
            Ok(protect(web, &own, buffer))
        }),
        call("toResizableBuffer", |web, this, _| {
            let own = known::<Memory>(&this);
            if own.ty.limits.max.is_none() {
                let message = "WebAssembly.Memory.toResizableBuffer(): Memory must have a maximum";
                return Err(fail_type(web, message));
            }
            let buffer = own.buffer_like(web, true);
            Ok(protect(web, &own, buffer))
        }),
    ],
);

/// Forbids changes to the buffer object of a shared memory.
fn protect(web: &Web, own: &Memory, buffer: Obj) -> Value {
    if own.ty.is_shared {
        buffer.prevent_extensions(web);
    }
    buffer.into()
}

/// Reads a place in a table.
fn read_index(web: &Web, own: &Table, value: Value, name: &str) -> Result<u64> {
    let title = format!("Table.{name}(): Argument 0");
    read_address(web, value, own.ty.limits.is_wide, &title)
}

/// Fails because a table has no such element.
#[cold]
fn fail_place(web: &Web, own: &Table, index: u64, name: &str) -> Thrown {
    let message = format!(
        "WebAssembly.Table.{name}(): invalid address {index} in {} table of size {}",
        Val::Ref(own.ty.element),
        own.size()
    );
    fail_range(web, &message)
}

/// The members of `WebAssembly.Table`.
pub const TABLE_CLASS: Class = (
    "Table",
    &[
        call(NEW, |web, proto, args| {
            let own = args[0].as_object().expect("the type was checked");
            let element = web.to_str(web.get(own, web.key("element"))?)?;
            let Some(val @ Val::Ref(element)) = type_named(element.into()) else {
                let message = "WebAssembly.Table(): Descriptor property 'element' must be a WebAssembly reference type";
                return Err(fail_type(web, message));
            };
            let largest = [u32::MAX.into(), u64::MAX];
            let limits = read_limits(web, own, "Table", [MOST_ELEMENTS; 2], largest)?;
            let [bits, _] = first_slots(web, args[1], val)?;
            let table = web
                .heap
                .alloc(Table::new(TableType { limits, element }, bits));
            let made = web.new_platform_with(proto, TABLE, Handle(table));
            table.object.set(Some(made));
            Ok(made.into())
        }),
        call("length", |web, this, _| {
            let own = known::<Table>(&this);
            Ok(show_address(web, own.size(), own.ty.limits.is_wide))
        }),
        call("grow", |web, this, args| {
            let own = known::<Table>(&this);
            let delta = read_index(web, &own, args[0], "grow")?;
            let [bits, _] = first_slots(web, args[1], Val::Ref(own.ty.element))?;
            let before = own.grow(delta, bits).ok_or_else(|| {
                let message = format!("WebAssembly.Table.grow(): failed to grow table by {delta}");
                fail_range(web, &message)
            })?;
            Ok(show_address(web, before, own.ty.limits.is_wide))
        }),
        call("get", |web, this, args| {
            let own = known::<Table>(&this);
            let index = read_index(web, &own, args[0], "get")?;
            let bits = own.get(index);
            let bits = bits.ok_or_else(|| fail_place(web, &own, index, "get"))?;
            show_slots(web, Val::Ref(own.ty.element), &[bits])
        }),
        call("set", |web, this, args| {
            let own = known::<Table>(&this);
            let index = read_index(web, &own, args[0], "set")?;
            let val = Val::Ref(own.ty.element);
            let [bits, _] = match args.get(1) {
                Some(value) => read_slots(web, *value, val)?,
                None => default_slots(web, val)?,
            };
            if !own.set(index, bits) {
                return Err(fail_place(web, &own, index, "set"));
            }
            Ok(Value::UNDEFINED)
        }),
    ],
);

/// Returns the value of a variable.
fn read_global(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = known::<Global>(&this);
    show_slots(web, own.ty.val, &own.get())
}

/// The members of `WebAssembly.Global`.
pub const GLOBAL_CLASS: Class = (
    "Global",
    &[
        call(NEW, |web, proto, args| {
            let ty = GlobalType {
                val: type_named(web.field(args[0], "value")).expect("the name was checked"),
                mutable: web.flag(args[0], "mutable"),
            };
            if ty.val == Val::V128 {
                let message =
                    "WebAssembly.Global(): A global of type 'v128' cannot be created in JavaScript";
                return Err(fail_type(web, message));
            }
            let slots = first_slots(web, args[1], ty.val)?;
            let global = web.heap.alloc(Global::new(ty, slots));
            let made = web.new_platform_with(proto, GLOBAL, Handle(global));
            global.object.set(Some(made));
            Ok(made.into())
        }),
        call("valueOf", read_global),
        both("value", read_global, |web, this, args| {
            let own = known::<Global>(&this);
            if !own.ty.mutable {
                let message =
                    "set WebAssembly.Global.value: Can't set the value of an immutable global.";
                return Err(fail_type(web, message));
            }
            own.set(read_slots(web, args[0], own.ty.val)?);
            Ok(Value::UNDEFINED)
        }),
    ],
);

/// The members of `WebAssembly.Tag`.
pub const TAG_CLASS: Class = (
    "Tag",
    &[call(NEW, |web, proto, args| {
        let names = web.field(args[0], "parameters").as_object();
        let names = names.expect("the list is required");
        let params: Vec<Val> = names
            .dense()
            .iter()
            .filter_map(|name| type_named(*name))
            .collect();
        let tag = web.heap.alloc(Tag {
            ty: define_func(&params, &[]),
            object: Cell::new(None),
        });
        let made = web.new_platform_with(proto, TAG, Handle(tag));
        tag.object.set(Some(made));
        Ok(made.into())
    })],
);

/// The data of a `WebAssembly.Exception`.
struct ExceptionData {
    /// The exception.
    exn: Gc<Exn>,
    /// Where it was made, if the program wanted to know.
    stack: Option<String>,
}

unsafe impl Trace for ExceptionData {
    fn trace(&self, marker: &mut Marker) {
        self.exn.trace(marker);
    }
}

/// Makes the object for an exception a module threw.
pub fn show_exception(vm: &Vm, exn: Gc<Exn>) -> Obj {
    let made = ExceptionData { exn, stack: None };
    let object = Web::of(vm).new_platform(EXCEPTION, made);
    exn.object.set(Some(object));
    object
}

/// Returns the exception an object stands for.
pub fn exception_of(object: Obj) -> Option<Gc<Exn>> {
    data::<ExceptionData>(&object).map(|own| own.exn)
}

/// Returns the types of what exceptions with a tag carry.
fn params(tag: &Tag) -> &[Val] {
    tag.ty.as_func().map_or(&[], |ty| &ty.params)
}

/// Returns the tag given to a member.
fn tag_of(value: Value) -> Gc<Tag> {
    let object = value.as_object().expect("the interface was checked");
    known(&object)
}

/// Makes a `WebAssembly.Exception`.
fn new_exception(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let tag = tag_of(args[0]);
    if tag.ptr_eq(web.wasm().tag) {
        let message = "WebAssembly.Exception(): Argument 0 cannot be WebAssembly.JSTag";
        return Err(fail_type(web, message));
    }
    let list = args[1].as_object().expect("a list is required");
    let params = params(&tag);
    if list.dense().len() != params.len() {
        let message =
            "WebAssembly.Exception(): Number of exception values does not match signature length";
        return Err(fail_type(web, message));
    }
    let mut slots = Vec::with_capacity(params.len());
    for (value, param) in list.dense().iter().zip(params) {
        let [bits, _] = read_slots(web, *value, *param)?;
        slots.push(bits);
    }
    let exn = web.heap.alloc(Exn {
        tag,
        slots: slots.into(),
        object: Cell::new(None),
    });
    let stack = web.flag(args[2], "traceStack").then(|| {
        let error = web.new_error(ErrorKind::Plain, "");
        web.stack_of(error).unwrap_or_default()
    });
    let made = web.new_platform_with(proto, EXCEPTION, ExceptionData { exn, stack });
    exn.object.set(Some(made));
    Ok(made.into())
}

/// The members of `WebAssembly.Exception`.
pub const EXCEPTION_CLASS: Class = (
    "Exception",
    &[
        call(NEW, new_exception),
        call("getArg", |web, this, args| {
            let exn = exception_of(this).expect("the interface was checked");
            if !exn.tag.ptr_eq(tag_of(args[0])) {
                let message = "WebAssembly.Exception.getArg(): First argument does not match the exception tag";
                return Err(fail_type(web, message));
            }
            let params = params(&exn.tag);
            let at = args[1].as_number().unwrap_or(0.0) as usize;
            let Some(val) = params.get(at) else {
                let message = "WebAssembly.Exception.getArg(): Index out of range";
                return Err(fail_range(web, message));
            };
            let start = Func::slots(&params[..at]) as usize;
            show_slots(web, *val, &exn.slots[start..])
        }),
        call("is", |_, this, args| {
            let exn = exception_of(this).expect("the interface was checked");
            Ok(exn.tag.ptr_eq(tag_of(args[0])).into())
        }),
        call("stack", |web, this, _| {
            let own = data::<ExceptionData>(&this).expect("the interface was checked");
            let stack = own.stack.as_deref();
            Ok(stack.map_or(Value::UNDEFINED, |stack| web.text(stack)))
        }),
    ],
);

/// A memory several threads use.
#[derive(Clone)]
pub struct Shared {
    /// Its type.
    ty: MemoryType,
    /// The bytes.
    block: Arc<Block>,
}

/// Returns the shared memory an object stands for.
pub fn shared_of(object: &Obj) -> Option<Shared> {
    let own = handle::<Memory>(object).filter(|own| own.ty.is_shared)?;
    Some(Shared {
        ty: own.ty,
        block: own.block.clone(),
    })
}

impl Shared {
    /// Makes the object for the memory in another realm or thread.
    pub fn show(&self, web: &Web) -> Obj {
        let own = Memory::around(web, self.ty, self.block.clone());
        shown(web, own, &own.object, MEMORY)
    }
}
