//! Methods all lists, maps and sets of the platform have.

use crate::bind::{Func, find_part};
use crate::idl::{Interface, MemberKind};
use crate::object::is_a;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::shape::Attributes;
use js::symbol::Key;
use js::value::{Result, Value};
use js::vm::{Args, ErrorKind, Proto, Vm};
use std::cell::Cell;

/// Names of methods that may exist without being members.
pub const NAMES: [&str; 11] = [
    "entries", "keys", "values", "forEach", "has", "get", "size", "add", "delete", "clear", "set",
];
/// The name under which a function is described that returns the pair at an
/// index as an array, or `undefined` behind the last.
pub const PAIR: &str = "@pair";
/// The name under which a function is described that returns the `Map` or
/// `Set` behind an object.
pub const STORE: &str = "@store";

/// What an iterator over pairs returns.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The first of each pair.
    Keys,
    /// The second of each pair.
    Values,
    /// Both as an array.
    Both,
}

/// The data of an iterator over pairs.
struct PairsData {
    /// What it goes over.
    object: Obj,
    /// The function that returns a pair.
    pair: Func,
    /// What it returns.
    part: Part,
    /// The index of the next pair.
    next: Cell<u32>,
}

unsafe impl Trace for PairsData {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
    }
}

/// Returns the pair at an index.
fn pair_at(web: &Web, object: Obj, pair: Func, index: u32) -> Result<Option<(Value, Value)>> {
    let found = pair(web, object, &[index.into()])?;
    let Some(found) = found.as_object() else {
        return Ok(None);
    };
    let parts = found.dense();
    Ok(Some((parts[0], parts[1])))
}

/// Returns the next value of an iterator over pairs.
fn next(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let object = args.this.as_object();
    let Some(pairs) = object
        .as_ref()
        .and_then(|object| object.data::<PairsData>())
    else {
        return Err(web.fail(ErrorKind::Type, "Illegal invocation"));
    };
    let index = pairs.next.get();
    let Some((key, value)) = pair_at(web, pairs.object, pairs.pair, index)? else {
        return Ok(web.new_iterator_result(Value::UNDEFINED, true).into());
    };
    pairs.next.set(index + 1);
    let value = match pairs.part {
        Part::Keys => key,
        Part::Values => value,
        Part::Both => web.new_array(&[key, value]).into(),
    };
    Ok(web.new_iterator_result(value, false).into())
}

/// Returns the object a method was called on, if it has the right interface.
fn receiver(web: &Web, args: &Args) -> Result<(Obj, Interface, usize)> {
    let (address, number) = args.host();
    let interface = Interface(number as u16);
    match args.this.as_object() {
        Some(this) if is_a(this, interface) => Ok((this, interface, address)),
        _ => Err(web.fail(ErrorKind::Type, "Illegal invocation")),
    }
}

/// Returns the function that returns pairs of an interface.
fn pair_function(web: &Web, interface: Interface) -> Result<Func> {
    find_part(interface, PAIR)
        .and_then(|part| part.main)
        .ok_or_else(|| web.fail(ErrorKind::Type, "The object has no pairs"))
}

/// Makes an iterator over pairs.
fn iterate(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (this, interface, part) = receiver(web, args)?;
    let pair = pair_function(web, interface)?;
    let proto = pairs_proto(web, interface)?;
    let made = PairsData {
        object: this,
        pair,
        part: [Part::Keys, Part::Values, Part::Both][part],
        next: Cell::new(0),
    };
    let shape = web.root_shape(Some(proto));
    let object = js::object::Object::with(web, js::value::Kind::Object, shape, made);
    Ok(object.into())
}

/// Returns the prototype of iterators over pairs of an interface.
fn pairs_proto(web: &Web, interface: Interface) -> Result<Obj> {
    let holder = web.proto_of_interface(interface);
    let data = holder.data::<crate::bind::ProtoData>();
    let place = data.map(|data| &data.pairs);
    if let Some(proto) = place.and_then(Cell::get) {
        return Ok(proto);
    }
    let parent = web.proto(Proto::Iterator);
    let proto = js::object::Object::plain(web, web.root_shape(Some(parent)), 0);
    let method = web.new_native(web.key("next"), 0, next, Vec::new());
    web.put(proto, web.key("next"), method.into(), Attributes::ALL);
    web.add_tag(proto, &format!("{} Iterator", interface.name()));
    if let Some(place) = place {
        place.set(Some(proto));
    }
    Ok(proto)
}

/// Calls a function with each pair.
fn for_each(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (this, interface, _) = receiver(web, args)?;
    let pair = pair_function(web, interface)?;
    let function = web.to_function(args.get(0))?;
    let mut index = 0;
    while let Some((key, value)) = pair_at(web, this, pair, index)? {
        web.call(function, args.get(1), &[value, key, this.into()])?;
        index += 1;
    }
    Ok(Value::UNDEFINED)
}

/// Returns the map or set behind an object.
pub fn store_of(web: &Web, this: Obj, interface: Interface) -> Result<Obj> {
    let store = find_part(interface, STORE).and_then(|part| part.main);
    let Some(store) = store else {
        return Err(web.fail(ErrorKind::Type, "The object has no entries"));
    };
    web.to_object(store(web, this, &[])?)
}

/// Calls the method with the same name of the map or set behind an object, with
/// keys and values of the types the interface asks for.
fn forward(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let (this, interface, at) = receiver(web, args)?;
    let store = store_of(web, this, interface)?;
    let name = NAMES[at];
    let mut list = args.list.to_vec();
    if let "has" | "get" | "delete" | "add" | "set" = name {
        let member = interface
            .member_of(MemberKind::Maplike)
            .or_else(|| interface.member_of(MemberKind::Setlike));
        let mut reader = member.expect("it has entries").attribute_type();
        reader.byte();
        let count = if name == "set" { 2 } else { 1 };
        if list.len() < count {
            let message = format!(
                "{count} arguments required, but only {} present.",
                list.len()
            );
            return Err(web.fail(ErrorKind::Type, &message));
        }
        for value in &mut list[..count] {
            *value = web.convert(&mut reader, *value)?;
        }
    }
    let result = web.call_collection(store, name, args.this, args.callee, &list)?;
    if at > 6 && crate::highlight::is_part(interface) {
        crate::highlight::touch(web);
    }
    if at > 6
        && interface.name() == "CustomStateSet"
        && let Some(own) = args.this.as_object()
        && let Some(states) = crate::object::data::<crate::control::StatesData>(&own)
    {
        states.node.touch();
    }
    Ok(match name {
        "add" | "set" => args.this,
        _ => result,
    })
}

/// Returns what loops over an object of an interface go over, if they can.
fn kind_of(interface: Interface) -> Option<(MemberKind, u8)> {
    let mut found = None;
    for member in interface.members() {
        match member.kind() {
            kind @ (MemberKind::Iterable
            | MemberKind::Maplike
            | MemberKind::Setlike
            | MemberKind::AsyncIterable) => {
                return Some((kind, member.attribute_type().peek()));
            }
            MemberKind::Indexed if found.is_none() => found = Some((MemberKind::Indexed, 0)),
            _ => {}
        }
    }
    found
}

/// Stores a method of a prototype under a name, if there is one.
pub fn resolve(web: &Web, target: Obj, interface: Interface, name: &[u8], key: Key) {
    let Some(at) = NAMES.iter().position(|known| known.as_bytes() == name) else {
        return;
    };
    let Some((kind, count)) = kind_of(interface) else {
        return;
    };
    let host = (at, usize::from(interface.0));
    match kind {
        MemberKind::Iterable if count == 1 && at < 4 => {
            if let Ok(method) = web.get(web.proto(Proto::Array), key) {
                web.put(target, key, method, Attributes::ALL);
            }
        }
        MemberKind::Iterable if at < 4 => {
            if find_part(interface, PAIR).is_none() {
                return;
            }
            let method = if at == 3 {
                web.new_host_native(key, 1, for_each, Vec::new(), host)
            } else {
                let part = [2, 0, 1][at];
                let host = (part, usize::from(interface.0));
                web.new_host_native(key, 0, iterate, Vec::new(), host)
            };
            web.put(target, key, method.into(), Attributes::ALL);
        }
        MemberKind::Maplike | MemberKind::Setlike => {
            let is_readonly = interface
                .member_of(kind)
                .is_some_and(|member| member.flags().readonly());
            let is_other = (kind == MemberKind::Setlike && matches!(NAMES[at], "get" | "set"))
                || (kind == MemberKind::Maplike && NAMES[at] == "add")
                || (is_readonly && at > 6);
            if is_other || find_part(interface, STORE).is_none() {
                return;
            }
            let length = match NAMES[at] {
                "forEach" | "has" | "get" | "add" | "delete" => 1,
                "set" => 2,
                _ => 0,
            };
            if NAMES[at] == "size" {
                let getter = web.new_host_native(web.key("get size"), 0, forward, Vec::new(), host);
                let pair = js::object::Accessor::new(web, getter.into(), Value::UNDEFINED);
                let attributes = Attributes::ACCESSOR
                    .with(Attributes::ENUMERABLE)
                    .with(Attributes::CONFIGURABLE);
                target.add(web, key, Value::cell(pair), attributes);
                return;
            }
            let method = web.new_host_native(key, length, forward, Vec::new(), host);
            web.put(target, key, method.into(), Attributes::ALL);
        }
        MemberKind::AsyncIterable if name == b"values" => {
            let values = crate::streams::readable::values;
            let method = web.new_host_native(key, 0, values, Vec::new(), host);
            web.put(target, key, method.into(), Attributes::ALL);
        }
        _ => {}
    }
}

/// Stores what loops
pub fn add(web: &Web, target: Obj, interface: Interface, key: Key) {
    let Some((kind, count)) = kind_of(interface) else {
        return;
    };
    let is_async = key == web.state.keys.async_iterator;
    if is_async != (kind == MemberKind::AsyncIterable) {
        return;
    }
    let source = match kind {
        MemberKind::AsyncIterable => "values",
        MemberKind::Indexed => {
            if let Ok(method) = web.get(web.proto(Proto::Array), web.key("values")) {
                web.put(target, key, method, Attributes::HIDDEN);
            }
            return;
        }
        MemberKind::Iterable if count == 1 => "values",
        MemberKind::Setlike => "values",
        _ => "entries",
    };
    if let Ok(method) = web.get(target, web.key(source))
        && !method.is_undefined()
    {
        web.put(target, key, method, Attributes::HIDDEN);
    }
}
