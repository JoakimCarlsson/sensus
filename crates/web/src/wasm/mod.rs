//! `WebAssembly`: modules, their instances and what they share with programs.

mod instance;
mod module;
mod objects;

pub use module::{module_of, new_module};
pub use objects::{Shared, shared_of};

use crate::bind::Class;
use crate::idl::Interface;
use crate::object::data;
use crate::web::{Scope, Web};
use ::wasm::store::{Hooks, Item, Store};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::shape::Attributes;
use js::vm::Proto;
use std::cell::Cell;
use std::rc::Rc;

/// The interface of modules.
const MODULE: Interface = Interface::named("Module");
/// The interface of instances.
const INSTANCE: Interface = Interface::named("Instance");
/// The interface of memories.
const MEMORY: Interface = Interface::named("Memory");
/// The interface of tables.
const TABLE: Interface = Interface::named("Table");
/// The interface of variables.
const GLOBAL: Interface = Interface::named("Global");
/// The interface of tags.
const TAG: Interface = Interface::named("Tag");
/// The interface of exceptions.
const EXCEPTION: Interface = Interface::named("Exception");
/// The namespace with all of them.
pub const NAMESPACE: Interface = Interface::named("WebAssembly");

/// What programs can use.
pub static CLASSES: &[Class] = &[
    module::NAMESPACE_CLASS,
    module::MODULE_CLASS,
    instance::INSTANCE_CLASS,
    objects::MEMORY_CLASS,
    objects::TABLE_CLASS,
    objects::GLOBAL_CLASS,
    objects::TAG_CLASS,
    objects::EXCEPTION_CLASS,
];

/// The data of an object that stands for something modules work on.
struct Handle<T: Trace>(Gc<T>);

unsafe impl<T: Trace> Trace for Handle<T> {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns what an object stands for.
fn handle<T: Trace>(object: &Obj) -> Option<Gc<T>> {
    data::<Handle<T>>(object).map(|handle| handle.0)
}

/// Returns what an object whose interface was checked stands for.
fn known<T: Trace>(object: &Obj) -> Gc<T> {
    handle(object).expect("the interface was checked")
}

/// Returns the object kept in a place, which is made first if there is none.
fn shown<T: Trace>(web: &Web, own: Gc<T>, place: &Cell<Option<Obj>>, interface: Interface) -> Obj {
    place.get().unwrap_or_else(|| {
        let object = web.new_platform(interface, Handle(own));
        place.set(Some(object));
        object
    })
}

/// Returns what programs see of something a module exports.
fn show(web: &Web, item: Item) -> Obj {
    match item {
        Item::Func(own) => ::wasm::convert::func_object(web, web.wasm(), own),
        Item::Table(own) => shown(web, own, &own.object, TABLE),
        Item::Memory(own) => shown(web, own, &own.object, MEMORY),
        Item::Global(own) => shown(web, own, &own.object, GLOBAL),
        Item::Tag(own) => shown(web, own, &own.object, TAG),
    }
}

/// Adds the constructors and the tag of the language to the namespace.
pub fn install(web: &Web, scope: &Scope, namespace: Obj) {
    for interface in [MODULE, INSTANCE, TABLE, MEMORY, GLOBAL, TAG, EXCEPTION] {
        let class = web.class_in(scope, interface);
        let key = web.key(interface.name());
        web.put(namespace, key, class.into(), Attributes::HIDDEN);
    }
    let constructor = web.state.keys.constructor;
    for (name, proto) in [
        ("CompileError", Proto::CompileError),
        ("LinkError", Proto::LinkError),
        ("RuntimeError", Proto::RuntimeError),
    ] {
        let proto = scope.realm().proto(proto);
        if let Some(place) = proto.find(constructor) {
            let class = proto.load(place.slot);
            web.put(namespace, web.key(name), class, Attributes::HIDDEN);
        }
    }
    let tag = web.in_realm(scope.realm(), || show(web, Item::Tag(web.wasm().tag)));
    let key = web.key("JSTag");
    web.put(namespace, key, tag.into(), Attributes::CONFIGURABLE);
}

impl Web {
    /// Returns what all instances of modules share.
    fn wasm(&self) -> &Store {
        const HOOKS: Hooks = Hooks {
            wrap: objects::show_exception,
            unwrap: objects::exception_of,
        };
        self.instances.get_or_init(|| Store::new(self, HOOKS))
    }
}

/// Where what instances share is kept once there are any.
pub type Place = std::cell::OnceCell<Rc<Store>>;
