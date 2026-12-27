//! `WebAssembly.Instance` and what programs give to modules.

use super::module::module_of;
use super::{INSTANCE, handle, show};
use crate::bind::{Class, NEW, call};
use crate::object::data;
use crate::web::Web;
use ::wasm::convert::{func_of, throw, to_slots};
use ::wasm::instance::{Refusal, fits, host_func, instantiate as run, is_visible, own_item};
use ::wasm::module::{External, GlobalType, Import, Module};
use ::wasm::store::{Global, Instance, Item};
use ::wasm::types::Val;
use gc::{Gc, List, Marker, Trace};
use js::object::{Obj, Object};
use js::shape::Attributes;
use js::symbol::Key;
use js::value::{Result, Thrown, Value};
use js::vm::ErrorKind;
use std::sync::Arc;

/// The data of a `WebAssembly.Instance`.
struct InstanceData {
    /// What it stands for.
    instance: Gc<Instance>,
    /// The object with what it exports.
    exports: Obj,
}

unsafe impl Trace for InstanceData {
    fn trace(&self, marker: &mut Marker) {
        self.instance.trace(marker);
        self.exports.trace(marker);
    }
}

/// Returns the key for a name in a module, which may have any characters.
fn key_for(web: &Web, name: &str) -> Key {
    web.to_key(web.text(name)).expect("strings are keys")
}

/// Describes an import for messages.
fn title(name: &str, at: usize, import: &Import) -> String {
    format!(
        "WebAssembly.{name}(): Import #{at} \"{}\" \"{}\"",
        import.module, import.name
    )
}

/// Returns the variable a value given for one stands for.
fn global_for(web: &Web, value: Value, ty: GlobalType) -> Option<Global> {
    let is_right = match ty.val {
        Val::I64 => value.is_bigint(),
        Val::I32 | Val::F32 | Val::F64 => value.is_number(),
        Val::Ref(_) => is_visible(ty.val),
        Val::V128 | Val::Bottom => false,
    };
    if !is_right || ty.mutable {
        return None;
    }
    let mut slots = [0; 2];
    if to_slots(web, value, ty.val, &mut slots).is_err() {
        web.take_exception();
        return None;
    }
    Some(Global::new(ty, slots))
}

/// Returns what a value given for an import stands for, or why it does not fit.
fn item_for(web: &Web, value: Value, wanted: &External) -> std::result::Result<Item, &'static str> {
    let object = value.as_object();
    let object = object.as_ref();
    let item = match wanted {
        External::Func(ty) => {
            if !object.is_some_and(|object| object.is_callable()) {
                return Err("function import requires a callable");
            }
            match func_of(value) {
                Some(own) => Item::Func(own),
                None => Item::Func(host_func(web, *ty, value)),
            }
        }
        External::Table(_) => {
            let table = object.and_then(handle).map(Item::Table);
            table.ok_or("table import requires a WebAssembly.Table")?
        }
        External::Memory(_) => {
            let memory = object.and_then(handle).map(Item::Memory);
            memory.ok_or("memory import must be a WebAssembly.Memory object")?
        }
        External::Tag(_) => {
            let tag = object.and_then(handle).map(Item::Tag);
            tag.ok_or("tag import requires a WebAssembly.Tag")?
        }
        External::Global(ty) => match object.and_then(handle) {
            Some(own) => Item::Global(own),
            None => {
                let made = global_for(web, value, *ty);
                let made = made.map(|own| Item::Global(web.heap.alloc(own)));
                made.ok_or(
                    "global import must be a number, valid Wasm reference, or WebAssembly.Global object",
                )?
            }
        },
    };
    if fits(&item, wanted) {
        return Ok(item);
    }
    Err(match wanted {
        External::Func(_) => "imported function does not match the expected type",
        External::Table(_) => "imported table does not match the expected type",
        External::Memory(_) => "imported memory does not match the expected type",
        External::Tag(_) => "imported tag does not match the expected type",
        External::Global(_) => "imported global does not match the expected type",
    })
}

/// Reads what a module needs from the object a program gave.
fn read_imports<'w>(
    web: &'w Web,
    module: &Module,
    imports: Value,
    name: &str,
) -> Result<List<'w, Item>> {
    let mut items = List::new(&web.heap);
    for (at, import) in module.imports.iter().enumerate() {
        if let Some(own) = import.own {
            items.push(own_item(web, own, &import.name, &import.kind));
            continue;
        }
        let Some(imports) = imports.as_object() else {
            let message = format!(
                "WebAssembly.{name}(): Imports argument must be present and must be an object"
            );
            return Err(web.fail(ErrorKind::Type, &message));
        };
        let from = web.get(imports, key_for(web, &import.module))?;
        let Some(from) = from.as_object() else {
            let message = format!(
                "WebAssembly.{name}(): Import #{at} \"{}\": module is not an object or function",
                import.module
            );
            return Err(web.fail(ErrorKind::Type, &message));
        };
        let value = web.get(from, key_for(web, &import.name))?;
        match item_for(web, value, &import.kind) {
            Ok(item) => items.push(item),
            Err(reason) => {
                let message = format!("{}: {reason}", title(name, at, import));
                return Err(web.fail(ErrorKind::Link, &message));
            }
        }
    }
    Ok(items)
}

/// Fails because an instance could not be made.
#[cold]
fn refuse(web: &Web, refusal: Refusal, name: &str) -> Thrown {
    match refusal {
        Refusal::Memory => {
            let message = format!(
                "WebAssembly.{name}(): Out of memory: Cannot allocate Wasm memory for new instance"
            );
            web.fail(ErrorKind::Range, &message)
        }
        Refusal::Failure(failure) => throw(web, web.wasm(), failure),
    }
}

/// Makes an instance of a module for a function of a program.
///
/// # Errors
///
/// Fails when something it needs is not there or its first function throws.
pub fn instantiate(
    web: &Web,
    module: &Arc<Module>,
    imports: Value,
    name: &str,
) -> Result<Gc<Instance>> {
    let items = read_imports(web, module, imports, name)?;
    run(web, web.wasm(), module, &items).map_err(|refusal| refuse(web, refusal, name))
}

/// Makes the object with what an instance exports.
fn show_exports(web: &Web, instance: Gc<Instance>) -> Obj {
    let exports = Object::plain(web, web.bare_shape, 0);
    for export in &instance.module.exports {
        let item = Instance::item(instance, web, export.kind, export.index);
        let value = show(web, item).into();
        web.put(
            exports,
            key_for(web, &export.name),
            value,
            Attributes::ENUMERABLE,
        );
    }
    exports.prevent_extensions(web);
    exports
}

/// Makes the object for an instance.
pub fn new_instance(web: &Web, instance: Gc<Instance>) -> Obj {
    let exports = show_exports(web, instance);
    web.new_platform(INSTANCE, InstanceData { instance, exports })
}

/// The members of `WebAssembly.Instance`.
pub const INSTANCE_CLASS: Class = (
    "Instance",
    &[
        call(NEW, |web, proto, args| {
            let object = args[0].as_object();
            let module = object.as_ref().and_then(module_of);
            let module = module.expect("the interface was checked");
            let instance = instantiate(web, module, args[1], "Instance")?;
            let exports = show_exports(web, instance);
            let made = InstanceData { instance, exports };
            Ok(web.new_platform_with(proto, INSTANCE, made).into())
        }),
        call("exports", |_, this, _| {
            let own = data::<InstanceData>(&this).expect("the interface was checked");
            Ok(own.exports.into())
        }),
    ],
);
