//! How the interfaces become prototypes, constructors and functions. Members
//! are made when a program asks for them first.

use crate::exotic::Rules;
use crate::idl::{COUNT, Interface, Member, MemberKind, tag};
use crate::object::{Head, Platform, head, is_a};
use crate::watch::main_of;
use crate::web::{Scope, Web};
use crate::{event, iterate, reflect, wasm};
use gc::{List, Marker, Trace};
use js::object::{Accessor, Obj, Object};
use js::shape::Attributes;
use js::string::Chars;
use js::symbol::Key;
use js::value::{Kind, Result, Thrown, Value};
use js::vm::{Args, Descriptor, ErrorKind, Hooks, Property, Proto, Vm};
use std::cell::Cell;
use std::sync::OnceLock;

/// What a member does. It is given the object, whose interface was checked, and
/// the arguments, which were converted; those missing are `undefined`. A
/// constructor is given the prototype for the new object.
pub type Func = fn(&Web, Obj, &[Value]) -> Result;

/// The functions of a member.
#[derive(Clone, Copy)]
pub struct Part {
    /// The name of the member.
    name: &'static str,
    /// The method or getter.
    pub main: Option<Func>,
    /// The setter.
    set: Option<Func>,
}

/// Names of interfaces, separated by spaces, with members they share.
pub type Class = (&'static str, &'static [Part]);

/// Describes a method or an attribute that cannot be changed.
pub const fn call(name: &'static str, main: Func) -> Part {
    Part {
        name,
        main: Some(main),
        set: None,
    }
}

/// Describes an attribute.
pub const fn both(name: &'static str, get: Func, set: Func) -> Part {
    Part {
        name,
        main: Some(get),
        set: Some(set),
    }
}

/// Describes the setter of an attribute whose getter is known otherwise.
pub const fn setter(name: &'static str, set: Func) -> Part {
    Part {
        name,
        main: None,
        set: Some(set),
    }
}

/// The name under which a constructor is described.
pub const NEW: &str = "constructor";

/// Returns the functions of a member. The first are those of the interface's
/// own description.
pub fn find_part(interface: Interface, name: &str) -> Option<Part> {
    let mut found: Option<Part> = None;
    for class in classes_of(interface) {
        for part in class.1.iter().filter(|part| part.name == name) {
            let before = found.unwrap_or(Part {
                name: part.name,
                main: None,
                set: None,
            });
            found = Some(Part {
                name: part.name,
                main: before.main.or(part.main),
                set: before.set.or(part.set),
            });
        }
    }
    found
}

/// Returns the classes that describe an interface.
fn classes_of(interface: Interface) -> &'static [&'static Class] {
    static KNOWN: OnceLock<Vec<Vec<&'static Class>>> = OnceLock::new();
    let known = KNOWN.get_or_init(|| {
        let mut known = vec![Vec::new(); COUNT];
        for class in crate::CLASSES.iter().copied().flatten() {
            for name in class.0.split(' ') {
                if let Some(interface) = Interface::find(name.as_bytes()) {
                    known[usize::from(interface.0)].push(class);
                }
            }
        }
        known
    });
    &known[usize::from(interface.0)]
}

/// Reports whether anything describes an interface.
pub fn is_known(interface: Interface) -> bool {
    if interface.is_element_class() || interface == Interface::named("SVGSVGElement") {
        return true;
    }
    !classes_of(interface).is_empty()
}

/// Marks a prototype whose members are made when they are needed.
pub struct ProtoData {
    /// The interface.
    pub interface: Interface,
    /// The realm.
    realm: gc::Gc<js::vm::Realm>,
    /// The prototype of iterators over its pairs.
    pub pairs: Cell<Option<Obj>>,
}

impl ProtoData {
    /// Makes the data for an interface.
    fn new(interface: Interface, realm: gc::Gc<js::vm::Realm>) -> ProtoData {
        ProtoData {
            interface,
            realm,
            pairs: Cell::new(None),
        }
    }
}

unsafe impl Trace for ProtoData {
    fn trace(&self, marker: &mut Marker) {
        self.realm.trace(marker);
        self.pairs.trace(marker);
    }
}

/// The prototypes and constructors of a realm.
pub struct Classes {
    /// The prototypes by number.
    protos: Vec<Cell<Option<Obj>>>,
    /// The constructors by number.
    classes: Vec<Cell<Option<Obj>>>,
    /// Whether what belongs to observables was defined.
    pub has_observables: Cell<bool>,
}

impl Default for Classes {
    fn default() -> Self {
        Classes {
            protos: vec![Cell::new(None); COUNT],
            classes: vec![Cell::new(None); COUNT],
            has_observables: Cell::new(false),
        }
    }
}

unsafe impl Trace for Classes {
    fn trace(&self, marker: &mut Marker) {
        for class in self.protos.iter().chain(&self.classes) {
            class.trace(marker);
        }
    }
}

/// Packs a member and the interface it is used for.
fn pack(interface: Interface, member: Member) -> usize {
    usize::from(interface.0) << 16 | usize::from(member.0)
}

/// Undoes [`pack`].
fn unpack(packed: usize) -> (Interface, Member) {
    (Interface((packed >> 16) as u16), Member(packed as u16))
}

/// Calls a function by its address.
///
/// # Safety
///
/// The number must come from a [`Func`].
unsafe fn run(address: usize, web: &Web, object: Obj, list: &[Value]) -> Result {
    let function = unsafe { std::mem::transmute::<usize, Func>(address) };
    function(web, object, list)
}

/// The functions the engine calls for objects of the platform.
pub static HOOKS: Hooks = Hooks {
    resolve,
    resolve_all,
    own,
    read_blind,
    set,
    define,
    delete,
    is_fixed: |vm, object| {
        let web = Web::of(vm);
        let is_window = web.scope_of(object).is_some_and(|own| own.window.is_some());
        is_window || is_location(object)
    },
    keys,
    enter,
    compile: |vm| Web::of(vm).check_evaluation(),
};

/// Reports whether an object is a location.
fn is_location(object: Obj) -> bool {
    crate::object::data::<crate::origin::LocationData>(&object).is_some()
}

/// Returns the realm of a global object.
fn realm_of_global(web: &Web, global: Obj) -> Option<gc::Gc<js::vm::Realm>> {
    match crate::object::data::<crate::watch::Twin>(&global) {
        Some(twin) => twin.realm.get(),
        None => web.scope_of(global).map(Scope::realm),
    }
}

/// Stores a member of a prototype or global object that has it.
fn resolve(vm: &Vm, object: Obj, key: Key) {
    let web = Web::of(vm);
    let realm = match object.data::<ProtoData>() {
        Some(data) => Some(data.realm),
        None => realm_of_global(web, object),
    };
    if let Some(realm) = realm {
        let is_global = object.data::<ProtoData>().is_none();
        if is_global && (web.is_withheld(object, key) || web.install_named(realm, key)) {
            return;
        }
        web.in_realm(realm, || resolve_here(web, object, key));
    }
}

/// Does what [`resolve`] does in the current realm.
fn resolve_here(web: &Web, object: Obj, key: Key) {
    let vm: &Vm = web;
    if let Some(atom) = key.as_atom() {
        let chars = atom.chars();
        let Chars::Latin1(name) = chars else { return };
        if let Some(data) = object.data::<ProtoData>() {
            if data.interface == Interface::named("EventTarget") && name == b"when" {
                if let Some(scope) = web.scope_of(web.realm().global) {
                    web.install_observables(scope);
                }
                return;
            }
            if data.interface == Interface::named("HTMLVideoElement")
                && let Some((_, length, run)) = crate::media::view::extra(name)
            {
                let made = web.new_native(key, length, run, Vec::new());
                web.put(object, key, made.into(), Attributes::ALL);
                return;
            }
            web.resolve_member(object, data.interface, name, key, false);
        } else if let Some(scope) = web.scope_of(object) {
            if crate::observable::GLOBALS
                .iter()
                .any(|global| global.as_bytes() == name)
            {
                web.install_observables(scope);
                return;
            }
            web.resolve_global(object, scope, name, key);
        }
        return;
    }
    let Some(data) = object.data::<ProtoData>() else {
        return;
    };
    let interface = data.interface;
    let keys = &vm.state.keys;
    if key == keys.iterator || key == keys.async_iterator {
        iterate::add(web, object, interface, key);
    } else if key == keys.unscopables {
        let hidden = interface
            .members()
            .filter(|member| member.flags().unscopable());
        let mut names = hidden.map(Member::name).peekable();
        if names.peek().is_some() {
            let list = Object::plain(vm, vm.bare_shape, 0);
            for name in names {
                vm.put(list, vm.key(name), Value::TRUE, Attributes::ALL);
            }
            vm.put(object, key, list.into(), Attributes::CONFIGURABLE);
        }
    }
}

/// Stores all members of a prototype or global object.
fn resolve_all(vm: &Vm, object: Obj) {
    let web = Web::of(vm);
    let store = |name: &str| {
        if !name.is_empty() && object.find(vm.key(name)).is_none() {
            resolve(vm, object, vm.key(name));
        }
    };
    if let Some(data) = object.data::<ProtoData>() {
        data.interface
            .members()
            .for_each(|member| store(member.name()));
        for name in iterate::NAMES.iter().chain(&[NEW]) {
            store(name);
        }
        if data.interface == Interface::named("EventTarget") {
            store("when");
        }
        for name in crate::cssom::names(data.interface) {
            store(name);
        }
        if data.interface == Interface::named("HTMLVideoElement") {
            crate::media::view::EXTRAS
                .iter()
                .for_each(|own| store(own.0));
        }
        let keys = &vm.state.keys;
        for key in [keys.iterator, keys.async_iterator, keys.unscopables] {
            if object.find(key).is_none() {
                resolve(vm, object, key);
            }
        }
        return;
    }
    if let Some(realm) = realm_of_global(web, object) {
        web.install_all(realm);
        let shared = vm.key("SharedArrayBuffer");
        if web.is_withheld(object, shared) {
            object.remove(vm, shared);
        }
    }
    if let Some(scope) = web.scope_of(object) {
        let mut next = Some(scope.interface);
        while let Some(interface) = next.filter(|interface| interface.is_global()) {
            interface.members().for_each(|member| store(member.name()));
            next = interface.parent();
        }
        for number in 0..COUNT {
            let interface = Interface(number as u16);
            store(interface.name());
            interface.aliases().for_each(store);
            if let Some((name, _)) = interface.factory() {
                store(name);
            }
        }
        ALIASES.iter().for_each(|alias| store(alias.0));
        crate::observable::GLOBALS.into_iter().for_each(store);
    }
}

/// Returns a property of an object with properties of its own.
fn own(vm: &Vm, object: Obj, key: Key) -> Result<Option<Property>> {
    crate::exotic::own(Web::of(vm), object, key)
}

/// Fails for an object of another origin, whose properties without a getter must
/// not be read.
fn read_blind(vm: &Vm, object: Obj) -> Result<()> {
    match crate::origin::behind(&object) {
        Some(_) => Err(crate::origin::fail_access(Web::of(vm))),
        None => Ok(()),
    }
}

/// Assigns to a property of such an object.
fn set(vm: &Vm, object: Obj, key: Key, value: Value) -> Result<bool> {
    crate::exotic::set(Web::of(vm), object, key, value)
}

/// Defines a property of such an object.
fn define(vm: &Vm, object: Obj, key: Key, wanted: Descriptor) -> Result<bool> {
    crate::exotic::define(Web::of(vm), object, key, wanted)
}

/// Deletes a property of such an object.
fn delete(vm: &Vm, object: Obj, key: Key) -> Result<bool> {
    crate::exotic::delete(Web::of(vm), object, key)
}

/// Adds the keys of such an object.
fn keys(vm: &Vm, object: Obj, keys: &mut List<'_, Key>) -> Result<()> {
    crate::exotic::keys(Web::of(vm), object, keys)
}

/// Returns what the running program may see of another window.
fn enter(vm: &Vm, outer: Obj, global: Obj) -> Result<Obj> {
    crate::window::enter(Web::of(vm), outer, global)
}

/// The attributes of getters and setters.
pub const ACCESSOR: Attributes = Attributes::ACCESSOR
    .with(Attributes::ENUMERABLE)
    .with(Attributes::CONFIGURABLE);

/// Other names of interfaces, and factory functions that idl does not list.
const ALIASES: [(&str, Interface); 9] = [
    ("HTMLDocument", Interface::named("Document")),
    ("SVGPoint", Interface::named("DOMPoint")),
    ("SVGRect", Interface::named("DOMRect")),
    ("SVGMatrix", Interface::named("DOMMatrix")),
    ("webkitURL", Interface::named("URL")),
    ("WebKitCSSMatrix", Interface::named("DOMMatrix")),
    ("Image", Interface::named("HTMLImageElement")),
    ("Audio", Interface::named("HTMLAudioElement")),
    ("Option", Interface::named("HTMLOptionElement")),
];

impl Web {
    /// Returns the prototype of an interface in the current realm.
    pub fn proto_of_interface(&self, interface: Interface) -> Obj {
        self.proto_in(self.scope(), interface)
    }

    /// Returns the prototype of an interface in a realm.
    pub fn proto_in(&self, scope: &Scope, interface: Interface) -> Obj {
        let place = &scope.classes.protos[usize::from(interface.0)];
        if let Some(proto) = place.get() {
            return proto;
        }
        let realm = scope.realm();
        let parent = match (interface.parent(), interface.name()) {
            (Some(parent), "Window") => {
                let parent = self.proto_in(scope, parent);
                self.new_window_properties(parent, realm.global)
            }
            (Some(parent), _) => self.proto_in(scope, parent),
            (None, "DOMException") => realm.proto(Proto::Error),
            (None, _) => realm.proto(Proto::Object),
        };
        let shape = self.root_shape(Some(parent));
        let proto = Object::with(self, Kind::Object, shape, ProtoData::new(interface, realm));
        place.set(Some(proto));
        if interface.is_nested() {
            self.add_tag(
                proto,
                &format!("{}.{}", wasm::NAMESPACE.name(), interface.name()),
            );
        } else {
            self.add_tag(proto, interface.name());
        }
        for member in interface.members() {
            if member.kind() == MemberKind::Constant && self.sees(scope, member) {
                self.add_constant(proto, member);
            }
        }
        proto.set_lazy(true);
        proto
    }

    /// Adds a constant to a prototype or constructor.
    fn add_constant(&self, target: Obj, member: Member) {
        let value = match member.name() {
            "TIMEOUT_IGNORED" => Value::from(-1),
            _ => member.constant().into(),
        };
        self.put(
            target,
            self.key(member.name()),
            value,
            Attributes::ENUMERABLE,
        );
    }

    /// Reports whether a realm sees a member.
    fn sees(&self, scope: &Scope, member: Member) -> bool {
        scope.is_exposed(member.exposure())
            && (scope.is_secure.get() || !member.is_secure())
            && (member.name() != "modelContext" || crate::model_context::is_enabled())
            && (member.name() != "bluetooth"
                || crate::devices::BLUETOOTH.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Reports whether a realm sees an interface.
    pub fn sees_interface(&self, scope: &Scope, interface: Interface) -> bool {
        scope.is_exposed(interface.exposure())
            && (scope.window.is_some() || scope.allows(interface))
            && (!interface.is_secure() || scope.is_secure.get())
            && !interface.is_nested()
            && (interface != Interface::named("ModelContext") || crate::model_context::is_enabled())
            && (!["Bluetooth", "BluetoothDevice"]
                .map(Interface::named)
                .contains(&interface)
                || crate::devices::BLUETOOTH.load(std::sync::atomic::Ordering::Relaxed))
            && is_known(interface)
    }

    /// Returns the constructor of an interface, or the object of a namespace,
    /// in a realm.
    pub fn class_in(&self, scope: &Scope, interface: Interface) -> Obj {
        let place = &scope.classes.classes[usize::from(interface.0)];
        if let Some(class) = place.get() {
            return class;
        }
        if interface.is_namespace() {
            let object = self.new_namespace(scope.realm(), interface);
            place.set(Some(object));
            if interface == wasm::NAMESPACE {
                wasm::install(self, scope, object);
            }
            return object;
        }
        let proto = self.proto_in(scope, interface);
        let part = find_part(interface, NEW).and_then(|part| part.main);
        let length = interface
            .constructor()
            .map_or(0, |signature| signature.required());
        let native = if interface.is_element_class() {
            crate::custom::construct
        } else {
            construct
        };
        let class = self.in_realm(scope.realm(), || {
            self.new_host_native(
                self.key(interface.name()),
                length.into(),
                native,
                Vec::new(),
                (part.map_or(0, |part| part as usize), interface.0.into()),
            )
        });
        place.set(Some(class));
        class.set_callable(true);
        if let Some(parent) = interface.parent() {
            class.set_proto(self, Some(self.class_in(scope, parent)));
        }
        let prototype = self.state.keys.prototype;
        self.put(class, prototype, proto.into(), Attributes::NONE);
        for member in interface
            .members()
            .filter(|member| self.sees(scope, *member))
        {
            match member.kind() {
                MemberKind::Constant => self.add_constant(class, member),
                MemberKind::StaticMethod | MemberKind::StaticGetter => {
                    let key = self.key(member.name());
                    let name = member.name().as_bytes();
                    self.resolve_member(class, interface, name, key, true);
                }
                _ => {}
            }
        }
        class
    }

    /// Makes the object of a namespace for a realm.
    fn new_namespace(&self, realm: gc::Gc<js::vm::Realm>, interface: Interface) -> Obj {
        let shape = self.root_shape(Some(realm.proto(Proto::Object)));
        let object = Object::with(self, Kind::Object, shape, ProtoData::new(interface, realm));
        self.add_tag(object, interface.name());
        object.set_lazy(true);
        object
    }

    /// Returns the constructor of an interface in the current realm.
    pub fn class_of_interface(&self, interface: Interface) -> Obj {
        self.class_in(self.scope(), interface)
    }

    /// Runs a function while another realm is the current one.
    pub fn in_realm<R>(&self, realm: gc::Gc<js::vm::Realm>, body: impl FnOnce() -> R) -> R {
        let before = self.state.realm.replace(Some(realm));
        let result = body();
        self.state.realm.set(before);
        result
    }

    /// Stores a global interface, namespace or member of the window.
    fn resolve_global(&self, global: Obj, scope: &Scope, name: &[u8], key: Key) {
        if let Some(interface) = Interface::find(name) {
            if self.sees_interface(scope, interface) && !interface.is_nameless() {
                let twin = crate::object::data::<crate::watch::Twin>(&global);
                let world = twin.and_then(|twin| twin.realm.get());
                let class = match world.filter(|_| interface.is_namespace()) {
                    Some(world) => self.new_namespace(world, interface),
                    None => self.class_in(scope, interface),
                };
                self.put(global, key, class.into(), Attributes::HIDDEN);
            }
            if name != b"Window" {
                return;
            }
        }
        let mut next = Some(scope.interface);
        while let Some(interface) = next.filter(|interface| interface.is_global()) {
            self.resolve_member(global, interface, name, key, false);
            if global.find(key).is_some() {
                return;
            }
            next = interface.parent();
        }
        self.resolve_alias(global, scope, name, key);
    }

    /// Stores another name of an interface, or a factory function.
    fn resolve_alias(&self, global: Obj, scope: &Scope, name: &[u8], key: Key) {
        let Some((name, interface)) = ALIASES.iter().find(|(known, _)| known.as_bytes() == name)
        else {
            return;
        };
        if scope.exposure & 1 == 0 && *name != "webkitURL" {
            return;
        }
        let value = match interface.factory() {
            None => self.class_in(scope, *interface),
            Some((name, signature)) => {
                let part = find_part(*interface, name).and_then(|part| part.main);
                let function = self.in_realm(scope.realm(), || {
                    self.new_host_native(
                        key,
                        signature.required().into(),
                        construct_with_factory,
                        Vec::new(),
                        (part.map_or(0, |part| part as usize), interface.0.into()),
                    )
                });
                function.set_callable(true);
                let proto = self.proto_in(scope, *interface);
                let prototype = self.state.keys.prototype;
                self.put(function, prototype, proto.into(), Attributes::NONE);
                function
            }
        };
        self.put(global, key, value.into(), Attributes::HIDDEN);
    }

    /// Stores a member of an interface under its name, if there is one.
    fn resolve_member(
        &self,
        target: Obj,
        interface: Interface,
        name: &[u8],
        key: Key,
        is_static: bool,
    ) {
        let scope = self.scope();
        if name == NEW.as_bytes() && !is_static {
            if !interface.is_namespace() {
                let class = self.class_in(scope, interface);
                self.put(target, key, class.into(), Attributes::HIDDEN);
            }
            return;
        }
        if !is_static && crate::cssom::resolve(self, target, interface, name, key) {
            return;
        }
        for member in interface.members_named(name) {
            if !self.sees(scope, member) {
                continue;
            }
            let is_for_class = matches!(
                member.kind(),
                MemberKind::StaticMethod | MemberKind::StaticGetter
            );
            if is_for_class != is_static {
                continue;
            }
            let is_own = member.flags().unforgeable();
            let is_elsewhere =
                interface == Interface::named("Window") || (is_own && !interface.is_global());
            if is_elsewhere && target.data::<ProtoData>().is_some() {
                continue;
            }
            self.add_member(target, interface, member, key);
            return;
        }
        iterate::resolve(self, target, interface, name, key);
    }

    /// Adds a member to a prototype, constructor or object if it is
    /// implemented.
    pub fn add_member(&self, target: Obj, interface: Interface, member: Member, key: Key) {
        if member.name().starts_with("ontouch") && self.device.get().touches == 0 {
            return;
        }
        let part = match member.kind() {
            MemberKind::StaticMethod => find_part(interface, &format!("static {}", member.name())),
            _ => None,
        };
        let part = part.or_else(|| find_part(interface, member.name()));
        let main = part.and_then(|part| part.main);
        let flags = member.flags();
        match member.kind() {
            MemberKind::Method | MemberKind::StaticMethod => {
                let Some(main) = main else { return };
                let native = if member.kind() == MemberKind::Method {
                    call_method
                } else {
                    call_static
                };
                let length = member.signature().required().into();
                let host = (main as usize, pack(interface, member));
                let method = self.new_host_native(key, length, native, Vec::new(), host);
                let attributes = if flags.unforgeable() {
                    Attributes::ENUMERABLE
                } else {
                    Attributes::ALL
                };
                self.put(target, key, method.into(), attributes);
            }
            MemberKind::Stringifier => {
                let target_name = member.target();
                let main = main.or_else(|| find_part(interface, target_name)?.main);
                let main = main.map(|main| main as usize).or_else(|| {
                    let mut attributes = interface.members_named(target_name.as_bytes());
                    let attribute = attributes.next()?;
                    attribute.flags().reflects().then_some(reflect::STRINGIFY)
                });
                let is_moved = interface == crate::origin::LOCATION && !is_location(target);
                let Some(main) = main.filter(|_| !is_moved) else {
                    return;
                };
                let host = (main, pack(interface, member));
                let method = self.new_host_native(key, 0, call_stringifier, Vec::new(), host);
                self.put(target, key, method.into(), Attributes::ALL);
            }
            MemberKind::Getter | MemberKind::StaticGetter => {
                let (get, set) = self.accessors(interface, member, part);
                let Some(get) = get else { return };
                let make = |prefix: &str, length: u32, function, native| -> Value {
                    let name = self.key(&format!("{prefix} {}", member.name()));
                    let host = (function, pack(interface, member));
                    self.new_host_native(name, length, native, Vec::new(), host)
                        .into()
                };
                let is_static =
                    member.kind() == MemberKind::StaticGetter || interface.is_namespace();
                let native = if is_static { call_static } else { call_getter };
                let getter = make("get", 0, get, native);
                let setter = match set {
                    Some(set) => make("set", 1, set, call_setter),
                    None => Value::UNDEFINED,
                };
                let pair = Accessor::new(self, getter, setter);
                let attributes = if flags.unforgeable() {
                    ACCESSOR.without(Attributes::CONFIGURABLE)
                } else {
                    ACCESSOR
                };
                target.add(self, key, Value::cell(pair), attributes);
            }
            _ => {}
        }
    }

    /// Returns the addresses of the functions of an attribute; 0 stands for one
    /// that needs no function of its own.
    fn accessors(
        &self,
        interface: Interface,
        member: Member,
        part: Option<Part>,
    ) -> (Option<usize>, Option<usize>) {
        let flags = member.flags();
        let is_handler =
            member.name().starts_with("on") && member.attribute_type().peek() == tag::NULLABLE && {
                let mut reader = member.attribute_type();
                reader.byte();
                reader.byte() == tag::CALLBACK && reader.byte() == 1
            };
        let mut get = part.and_then(|part| part.main).map(|main| main as usize);
        let mut set = part.and_then(|part| part.set).map(|set| set as usize);
        if is_handler && part.is_none() {
            get = Some(event::GET_HANDLER);
            set = Some(event::SET_HANDLER);
        } else if flags.reflects() {
            get = get.or(Some(reflect::GET));
        }
        if get.is_none() && interface.is(event::EVENT) {
            get = Some(event::GET_FIELD);
        }
        if !flags.readonly() && (flags.reflects() || flags.reflects_setter()) {
            set = set.or(Some(reflect::SET));
        }
        if flags.readonly() {
            set = None;
        }
        if flags.forwards() {
            set = Some(0);
        } else if flags.replaceable() || flags.lenient_setter() {
            set = set.or(Some(0));
        }
        (get, set)
    }

    /// Returns the object a member is used on, which must have the interface.
    fn receiver(&self, value: Value, interface: Interface, member: Member) -> Result<Obj> {
        let object = match value.as_object() {
            Some(object) if matches!(object.kind(), Kind::Outer | Kind::Host) => {
                main_of(self.reach_behind(object, member.name())?)
            }
            Some(object) => object,
            None if value.is_nullish() => main_of(self.realm().global),
            None => return Err(self.fail_receiver()),
        };
        if is_a(object, interface) {
            return Ok(object);
        }
        Err(self.fail_receiver())
    }

    /// Reports whether what was thrown says that an object is of another
    /// origin.
    fn is_kept_out(&self) -> bool {
        crate::error::is_named(self.state.exception.get(), "SecurityError")
    }

    /// Fails because a member was used on the wrong object.
    #[cold]
    fn fail_receiver(&self) -> js::value::Thrown {
        self.fail(ErrorKind::Type, "Illegal invocation")
    }

    /// Makes an object of the platform in the current realm.
    pub fn new_platform<T: Trace>(&self, interface: Interface, data: T) -> Obj {
        self.new_platform_with(self.proto_of_interface(interface), interface, data)
    }

    /// Makes an object of the platform with a prototype.
    pub fn new_platform_with<T: Trace>(&self, proto: Obj, interface: Interface, data: T) -> Obj {
        self.new_platform_of(Kind::Platform, proto, interface, data)
    }

    /// Makes an object of the platform with properties of its own.
    pub fn new_exotic<T: Trace>(
        &self,
        interface: Interface,
        rules: &'static Rules,
        data: T,
    ) -> Obj {
        let proto = self.proto_of_interface(interface);
        let object = self.new_platform_of(Kind::Host, proto, interface, data);
        if let Some(head) = head(&object) {
            head.rules.set(Some(rules));
        }
        object
    }

    /// Makes an object of the platform of a kind.
    pub fn new_platform_of<T: Trace>(
        &self,
        kind: Kind,
        proto: Obj,
        interface: Interface,
        data: T,
    ) -> Obj {
        let platform = Platform {
            head: Head::new(interface),
            data,
        };
        Object::with(self, kind, self.root_shape(Some(proto)), platform)
    }

    /// Adds members that belong to the object itself and cannot be changed.
    pub fn add_unforgeable(&self, object: Obj, interface: Interface) {
        let mut next = Some(interface);
        while let Some(interface) = next {
            for member in interface.members() {
                if member.flags().unforgeable() {
                    self.add_member(object, interface, member, self.key(member.name()));
                }
            }
            next = interface.parent();
        }
    }

    /// Returns a value kept by an object of the platform, which is made first
    /// if it is not there.
    pub fn kept(
        &self,
        object: Obj,
        name: &'static str,
        make: impl FnOnce() -> Result<Obj>,
    ) -> Result {
        let head = head(&object).ok_or_else(|| self.fail_receiver())?;
        if let Some(value) = head.kept(name) {
            return Ok(value);
        }
        let value = make()?.into();
        head.keep(name, value);
        Ok(value)
    }

    /// Turns the result of a method that returns a promise into one.
    fn promised(&self, result: Result) -> Result {
        match result {
            Ok(value)
                if value
                    .as_object()
                    .is_some_and(|object| object.data::<js::PromiseData>().is_some()) =>
            {
                Ok(value)
            }
            Ok(value) => {
                let promise = self.new_promise();
                self.resolve_promise(promise, value);
                Ok(promise.into())
            }
            Err(_) => {
                let promise = self.new_promise();
                let error = self.take_exception();
                self.reject_promise(promise, error);
                Ok(promise.into())
            }
        }
    }
}

/// The interfaces whose own mistakes are told with the name of the member, as
/// those of conversions are for all.
const EXPLAINED: &[&str] = &[
    "AudioData",
    "AudioEncoder",
    "AudioDecoder",
    "CanvasCaptureMediaStreamTrack",
    "EncodedAudioChunk",
    "EncodedVideoChunk",
    "HTMLCanvasElement",
    "HTMLMediaElement",
    "HTMLVideoElement",
    "ImageDecoder",
    "MediaCapabilities",
    "MediaRecorder",
    "MediaSource",
    "MediaStream",
    "MediaStreamTrack",
    "RemotePlayback",
    "SourceBuffer",
    "SourceBufferList",
    "TextTrack",
    "TextTrackCue",
    "TextTrackCueList",
    "TextTrackList",
    "TimeRanges",
    "VTTCue",
    "VideoColorSpace",
    "VideoDecoder",
    "VideoFrame",
];

/// What a program did with a member.
#[derive(Clone, Copy)]
enum Act {
    /// It called it.
    Call,
    /// It read it.
    Get,
    /// It changed it.
    Set,
    /// It made an object.
    New,
}

/// Says in the message of a mistake what the program tried to do.
#[cold]
fn blame(web: &Web, thrown: Thrown, act: Act, interface: Interface, member: &str) -> Thrown {
    let owner = interface.name();
    web.explain(thrown, || match act {
        Act::Call => format!("Failed to execute '{member}' on '{owner}': "),
        Act::Get => format!("Failed to read the '{member}' property from '{owner}': "),
        Act::Set => format!("Failed to set the '{member}' property on '{owner}': "),
        Act::New => format!("Failed to construct '{owner}': "),
    })
}

/// Does what [`blame`] does for a mistake a member found itself, if it is one of
/// an interface that tells it that way and does not do so itself.
#[cold]
fn blame_own(web: &Web, thrown: Thrown, act: Act, interface: Interface, member: &str) -> Thrown {
    if !EXPLAINED.contains(&interface.name()) || is_explained(web) {
        return thrown;
    }
    blame(web, thrown, act, interface, member)
}

/// Reports whether what was thrown says already what the program tried to do.
fn is_explained(web: &Web) -> bool {
    const STARTS: [&str; 5] = [
        "Failed to execute '",
        "Failed to construct '",
        "Failed to set the '",
        "Failed to read the '",
        "Illegal invocation",
    ];
    let Some(failure) = web.own_failure() else {
        return true;
    };
    let message = match crate::error::plain_parts(&failure.error) {
        Some((_, message)) => message,
        None => {
            let place = failure.error.find(web.state.keys.message);
            place.map_or_else(String::new, |place| {
                web.string(failure.error.load(place.slot))
            })
        }
    };
    STARTS.iter().any(|start| message.starts_with(start))
}

/// Calls a method.
fn call_method(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (address, packed) = args.host();
    let (interface, member) = unpack(packed);
    let flags = member.flags();
    let run = || {
        let this = if interface.is_namespace() {
            args.callee
        } else {
            let this = web.receiver(args.this, interface, member);
            this.map_err(|thrown| match flags.promise() && !web.is_kept_out() {
                true => blame(web, thrown, Act::Call, interface, member.name()),
                false => thrown,
            })?
        };
        let list = web.convert_arguments(member.signature(), args.list);
        let list =
            list.map_err(|thrown| blame(web, thrown, Act::Call, interface, member.name()))?;
        let result = unsafe { run(address, web, this, &list) };
        result.map_err(|thrown| blame_own(web, thrown, Act::Call, interface, member.name()))
    };
    let result = if flags.reactions() {
        web.with_reactions(run)
    } else {
        run()
    };
    if flags.promise() {
        return web.promised(result);
    }
    result
}

/// Calls a method or getter of an interface object.
fn call_static(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (address, packed) = args.host();
    let (interface, member) = unpack(packed);
    let class = web.class_of_interface(interface);
    if matches!(member.kind(), MemberKind::StaticGetter | MemberKind::Getter) {
        return unsafe { run(address, web, class, &[]) };
    }
    let list = web.convert_arguments(member.signature(), args.list);
    let list = list.map_err(|thrown| blame(web, thrown, Act::Call, interface, member.name()));
    let result = list.and_then(|list| {
        let result = unsafe { run(address, web, class, &list) };
        result.map_err(|thrown| blame_own(web, thrown, Act::Call, interface, member.name()))
    });
    if member.flags().promise() {
        return web.promised(result);
    }
    result
}

/// Calls what turns an object into text.
fn call_stringifier(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (address, packed) = args.host();
    let (interface, member) = unpack(packed);
    let this = web.receiver(args.this, interface, member)?;
    if address == reflect::STRINGIFY {
        let mut attributes = interface.members_named(member.target().as_bytes());
        let attribute = attributes.next().ok_or_else(|| web.fail_receiver())?;
        return reflect::get(web, this, attribute);
    }
    unsafe { run(address, web, this, &[]) }
}

/// Calls a getter.
fn call_getter(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (address, packed) = args.host();
    let (interface, member) = unpack(packed);
    let flags = member.flags();
    let this = match web.receiver(args.this, interface, member) {
        Ok(this) => this,
        Err(_) if flags.lenient_this() && !web.is_kept_out() => {
            web.take_exception();
            return Ok(Value::UNDEFINED);
        }
        Err(thrown) if flags.promise() => return web.promised(Err(thrown)),
        Err(thrown) => return Err(thrown),
    };
    if address == reflect::GET {
        return reflect::get(web, this, member);
    }
    if address == event::GET_HANDLER {
        return event::get_handler(web, this, member.name());
    }
    if address == event::GET_FIELD {
        return event::get_field(web, this, member.name(), member.attribute_type().peek());
    }
    let result = unsafe { run(address, web, this, &[]) };
    result.map_err(|thrown| blame_own(web, thrown, Act::Get, interface, member.name()))
}

/// Calls a setter.
fn call_setter(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (address, packed) = args.host();
    let (interface, member) = unpack(packed);
    let flags = member.flags();
    if args.list.is_empty() && !interface.is_nested() {
        let message = format!("Failed to set '{}': 1 argument required", member.name());
        return Err(web.fail(ErrorKind::Type, &message));
    }
    let this = match web.receiver(args.this, interface, member) {
        Ok(this) => this,
        Err(thrown) => {
            if flags.lenient_this() && !web.is_kept_out() {
                web.take_exception();
                return Ok(Value::UNDEFINED);
            }
            return Err(thrown);
        }
    };
    let value = args.get(0);
    let key = web.key(member.name());
    if address == 0 {
        if flags.lenient_setter() {
            return Ok(Value::UNDEFINED);
        }
        if flags.forwards() {
            let target = web.get(this, key)?;
            let Some(target) = target.as_object() else {
                return Err(web.fail(ErrorKind::Type, "The value is not an object"));
            };
            let key = web.key(if flags.reflects() {
                "value"
            } else {
                member.target()
            });
            web.set(target, key, value, target.into())?;
            return Ok(Value::UNDEFINED);
        }
        web.define(this, key, Descriptor::data(value, Attributes::ALL))?;
        return Ok(Value::UNDEFINED);
    }
    let mut kind = member.attribute_type();
    let value = web.convert_attribute(&mut kind, value);
    let value = value.map_err(|thrown| blame(web, thrown, Act::Set, interface, member.name()))?;
    let Some(value) = value else {
        return Ok(Value::UNDEFINED);
    };
    let run = || {
        if address == reflect::SET {
            return reflect::set(web, this, member, value);
        }
        if address == event::SET_HANDLER {
            return event::set_handler(web, this, member.name(), value);
        }
        let result = unsafe { run(address, web, this, &[value]) };
        result.map_err(|thrown| blame_own(web, thrown, Act::Set, interface, member.name()))
    };
    if flags.reactions() {
        web.with_reactions(run)?;
    } else {
        run()?;
    }
    Ok(Value::UNDEFINED)
}

/// Returns the prototype for the object a constructor makes.
///
/// # Errors
///
/// Fails when reading the prototype does.
pub fn proto_for_new(web: &Web, args: &Args, interface: Interface) -> Result<Obj> {
    let Some(target) = args.new_target.as_object() else {
        let message = format!(
            "Failed to construct '{}': Please use the 'new' operator, this DOM object constructor \
             cannot be called as a function.",
            interface.name()
        );
        return Err(web.fail(ErrorKind::Type, &message));
    };
    if target == args.callee {
        return Ok(web.proto_of_interface(interface));
    }
    let proto = web.get(target, web.state.keys.prototype)?;
    if let Some(proto) = proto.as_object() {
        return Ok(proto);
    }
    let global = web.realm_of(target)?.global;
    let scope = web.scope_of(global).unwrap_or_else(|| web.scope());
    Ok(web.proto_in(scope, interface))
}

/// Calls a constructor.
fn construct(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (address, number) = args.host();
    let interface = Interface(number as u16);
    let (Some(signature), true) = (interface.constructor(), address != 0) else {
        let thrown = web.fail(ErrorKind::Type, "Illegal constructor");
        return Err(match args.new_target.is_undefined() {
            true => thrown,
            false => blame(web, thrown, Act::New, interface, NEW),
        });
    };
    if args.new_target.is_undefined() {
        proto_for_new(web, args, interface)?;
    }
    let list = web.convert_arguments(signature, args.list);
    let list = list.map_err(|thrown| blame(web, thrown, Act::New, interface, NEW))?;
    let proto = proto_for_new(web, args, interface)?;
    let result = unsafe { run(address, web, proto, &list) };
    result.map_err(|thrown| blame_own(web, thrown, Act::New, interface, NEW))
}

/// Calls a factory function such as `Image`.
fn construct_with_factory(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (address, number) = args.host();
    let interface = Interface(number as u16);
    let (Some((_, signature)), true) = (interface.factory(), address != 0) else {
        return Err(web.fail(ErrorKind::Type, "Illegal constructor"));
    };
    let list = web.convert_arguments(signature, args.list)?;
    let target = args.new_target.as_object();
    let proto = match target.filter(|target| *target != args.callee) {
        Some(_) => proto_for_new(web, args, interface)?,
        None if target.is_none() => return proto_for_new(web, args, interface).map(Value::from),
        None => web.proto_of_interface(interface),
    };
    unsafe { run(address, web, proto, &list) }
}
