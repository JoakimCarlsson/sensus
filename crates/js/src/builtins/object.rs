//! `Object` and `Reflect`.

use crate::object::{Accessor, Obj, Object};
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, Descriptor, ErrorKind, Proto, Vm};
use dom::FastMap;

impl Vm {
    /// Fails because an argument is no object.
    fn fail_object(&self, function: &str) -> crate::value::Thrown {
        self.fail(ErrorKind::Type, &format!("{function} called on non-object"))
    }

    /// Makes an array of the strings and symbols keys stand for.
    fn keys_array(&self, keys: &[Key]) -> Obj {
        let array = self.new_array(&[]);
        for key in keys {
            self.push(array, key.to_value(&self.heap));
        }
        array
    }

    /// Adds an element to the end of an array of the engine.
    pub fn push(&self, array: Obj, value: Value) {
        array.push_dense(self, value);
        let data = unsafe { array.data_unchecked::<crate::object::ArrayData>() };
        data.length.set(array.dense().len() as u32);
    }

    /// Makes an object with properties programs can change. Nothing else has to
    /// keep the values alive.
    pub fn object_with(&self, entries: &[(&str, Value)]) -> Obj {
        self.heap.pause(|| {
            let object = self.new_object();
            for (name, value) in entries {
                self.put(object, self.key(name), *value, Attributes::ALL);
            }
            object
        })
    }

    /// Makes an object impossible to extend and its properties impossible to
    /// delete or, with `freeze`, to change. Returns whether that was possible.
    fn seal(&self, object: Obj, freeze: bool) -> Result<bool> {
        if !self.close_object(object)? {
            return Ok(false);
        }
        if freeze && object.kind() < Kind::Arguments {
            self.freeze(object);
            return Ok(true);
        }
        for key in self.own_keys(object)?.iter() {
            let mut wanted = Descriptor {
                configurable: Some(false),
                ..Descriptor::default()
            };
            if freeze {
                let Some(own) = self.own_property(object, *key)? else {
                    continue;
                };
                if !own.attributes.is_accessor() {
                    wanted.writable = Some(false);
                }
            }
            self.define_or_fail(object, *key, wanted)?;
        }
        Ok(true)
    }

    /// Reports whether an object is sealed or, with `frozen`, frozen.
    fn is_sealed(&self, object: Obj, frozen: bool) -> Result<bool> {
        if self.can_extend(object)? {
            return Ok(false);
        }
        for key in self.own_keys(object)?.iter() {
            if let Some(own) = self.own_property(object, *key)?
                && (own.attributes.is_configurable() || (frozen && own.attributes.is_writable()))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Calls a function with each enumerable property with a name.
    fn each_named(
        &self,
        object: Obj,
        mut visit: impl FnMut(Key, Option<Value>) -> Result<()>,
        wants_value: bool,
    ) -> Result<()> {
        if self.is_plain_data(object) {
            let mut result = Ok(());
            object.shape().each(|key, place| {
                let is_wanted = place.attributes.is_enumerable() && key.as_symbol().is_none();
                if result.is_ok() && is_wanted {
                    result = visit(key, Some(object.load(place.slot)));
                }
            });
            return result;
        }
        for key in self.own_keys(object)?.iter() {
            if key.as_symbol().is_some() {
                continue;
            }
            let own = self.own_property(object, *key)?;
            if !own.is_some_and(|own| own.attributes.is_enumerable()) {
                continue;
            }
            let value = if wants_value {
                Some(self.get(object, *key)?)
            } else {
                None
            };
            visit(*key, value)?;
        }
        Ok(())
    }

    /// Returns a value as the prototype of something.
    fn to_proto(&self, value: Value) -> Result<Option<Obj>> {
        if value.is_null() || value.is_object() {
            return Ok(value.as_object());
        }
        let text = self.show(value);
        let message = format!("Object prototype may only be an Object or null: {text}");
        Err(self.fail(ErrorKind::Type, &message))
    }

    /// Returns a value as text for a message.
    pub fn show(&self, value: Value) -> String {
        if let Some(object) = value.as_object() {
            return if object.is_callable() {
                "function".to_owned()
            } else if object.data::<super::error::ErrorData>().is_some() {
                let text = self.to_str(value);
                text.map_or_else(|_| "Error".to_owned(), |text| text.to_string())
            } else {
                "#<Object>".to_owned()
            };
        }
        if let Some(symbol) = value.as_symbol() {
            return Key::symbol(symbol).display();
        }
        let text = self.to_str(value);
        text.map_or_else(|_| String::new(), |text| text.to_string())
    }

    /// Groups what an iterator returns by the result of a function. Keys are
    /// made by `to_key`.
    pub(super) fn group(
        &self,
        args: &Args,
        to_key: impl Fn(Value) -> Result,
    ) -> Result<Vec<(Value, Obj)>> {
        let items = args.get(0);
        if items.is_nullish() {
            return Err(self.fail(ErrorKind::Type, "The items are undefined or null"));
        }
        let function = self.to_function(args.get(1))?;
        let (iterator, next) = self.get_iterator(items)?;
        let holder = self.new_array(&[]);
        let mut groups: Vec<(Value, Obj)> = Vec::new();
        let mut known: FastMap<Value, usize> = FastMap::default();
        let mut index = 0.0;
        while let Some(value) = self.next_value(iterator, next)? {
            let key = self.call(function, Value::UNDEFINED, &[value, Value::number(index)]);
            let key = match key.and_then(&to_key) {
                Ok(key) => key,
                Err(thrown) => {
                    self.close_iterator(iterator, true)?;
                    return Err(thrown);
                }
            };
            let hashed = super::collection::hash_key(self, key);
            let at = *known.entry(hashed).or_insert_with(|| {
                let group = self.new_array(&[]);
                self.push(holder, key);
                self.push(holder, hashed);
                self.push(holder, group.into());
                groups.push((key, group));
                groups.len() - 1
            });
            self.push(groups[at].1, value);
            index += 1.0;
        }
        std::hint::black_box(holder);
        Ok(groups)
    }

    /// Returns a value that must be callable.
    ///
    /// # Errors
    ///
    /// Fails when it is not.
    pub fn to_function(&self, value: Value) -> Result {
        let is_callable = value.as_object().is_some_and(|object| object.is_callable());
        if is_callable {
            return Ok(value);
        }
        let message = format!("{} is not a function", self.show(value));
        Err(self.fail(ErrorKind::Type, &message))
    }
}

/// `new Object()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if !args.new_target.is_undefined() && args.new_target != args.callee.into() {
        return Ok(vm.new_instance(args.new_target, Proto::Object)?.into());
    }
    if args.get(0).is_nullish() {
        return Ok(vm.new_object().into());
    }
    vm.to_object(args.get(0)).map(Value::from)
}

/// `Object.assign`
fn assign(vm: &Vm, args: &Args) -> Result {
    let target = vm.to_object(args.get(0))?;
    for source in args.list.iter().skip(1).filter(|value| !value.is_nullish()) {
        let source = vm.to_object(*source)?;
        if vm.copy_plainly(target, source, true, |_| false) {
            continue;
        }
        for key in vm.own_keys(source)?.iter() {
            let own = vm.own_property(source, *key)?;
            if own.is_some_and(|own| own.attributes.is_enumerable()) {
                let value = vm.get(source, *key)?;
                vm.set_value(target.into(), *key, value, true)?;
            }
        }
    }
    Ok(target.into())
}

/// Defines all properties another object describes.
fn define_all(vm: &Vm, object: Obj, wanted: Value) -> Result<()> {
    let wanted = vm.to_object(wanted)?;
    let holder = vm.new_array(&[]);
    let mut list = Vec::new();
    for key in vm.own_keys(wanted)?.iter() {
        let own = vm.own_property(wanted, *key)?;
        if !own.is_some_and(|own| own.attributes.is_enumerable()) {
            continue;
        }
        let description = vm.get(wanted, *key)?;
        let Some(description) = description.as_object() else {
            return Err(vm.fail(ErrorKind::Type, "Property description must be an object"));
        };
        let descriptor = vm.to_descriptor(description)?;
        let kept = [descriptor.value, descriptor.getter, descriptor.setter];
        for value in kept.into_iter().flatten() {
            vm.push(holder, value);
        }
        vm.push(holder, key.to_value(&vm.heap));
        list.push((*key, descriptor));
    }
    for (key, descriptor) in list {
        vm.define_or_fail(object, key, descriptor)?;
    }
    std::hint::black_box(holder);
    Ok(())
}

/// `Object.create`
fn create(vm: &Vm, args: &Args) -> Result {
    let proto = vm.to_proto(args.get(0))?;
    let object = Object::plain(vm, vm.root_shape(proto), 4);
    if !args.get(1).is_undefined() {
        define_all(vm, object, args.get(1))?;
    }
    Ok(object.into())
}

/// `Object.defineProperties`
fn define_properties(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.get(0).as_object() else {
        return Err(vm.fail_object("Object.defineProperties"));
    };
    define_all(vm, object, args.get(1))?;
    Ok(object.into())
}

/// Reads the description of a property among the arguments.
fn description(vm: &Vm, value: Value) -> Result<Descriptor> {
    let Some(object) = value.as_object() else {
        let text = vm.show(value);
        let message = format!("Property description must be an object: {text}");
        return Err(vm.fail(ErrorKind::Type, &message));
    };
    vm.to_descriptor(object)
}

/// `Object.defineProperty`
fn define_property(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.get(0).as_object() else {
        return Err(vm.fail_object("Object.defineProperty"));
    };
    let key = vm.to_key(args.get(1))?;
    let descriptor = description(vm, args.get(2))?;
    vm.define_or_fail(object, key, descriptor)?;
    Ok(object.into())
}

/// `Object.entries`
fn entries(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let array = vm.new_array(&[]);
    let add = |key: Key, value: Option<Value>| {
        let pair = [key.to_value(&vm.heap), value.unwrap_or(Value::UNDEFINED)];
        vm.push(array, vm.new_array(&pair).into());
        Ok(())
    };
    vm.each_named(object, add, true)?;
    Ok(array.into())
}

/// `Object.keys`
fn keys(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let array = vm.new_array(&[]);
    let add = |key: Key, _| {
        vm.push(array, key.to_value(&vm.heap));
        Ok(())
    };
    vm.each_named(object, add, false)?;
    Ok(array.into())
}

/// `Object.values`
fn values(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let array = vm.new_array(&[]);
    let add = |_, value: Option<Value>| {
        vm.push(array, value.unwrap_or(Value::UNDEFINED));
        Ok(())
    };
    vm.each_named(object, add, true)?;
    Ok(array.into())
}

/// `Object.freeze`
fn freeze(vm: &Vm, args: &Args) -> Result {
    if let Some(object) = args.get(0).as_object()
        && !vm.seal(object, true)?
    {
        return Err(vm.fail(ErrorKind::Type, "Cannot freeze"));
    }
    Ok(args.get(0))
}

/// `Object.seal`
fn seal(vm: &Vm, args: &Args) -> Result {
    if let Some(object) = args.get(0).as_object()
        && !vm.seal(object, false)?
    {
        return Err(vm.fail(ErrorKind::Type, "Cannot seal"));
    }
    Ok(args.get(0))
}

/// `Object.preventExtensions`
fn prevent_extensions(vm: &Vm, args: &Args) -> Result {
    if let Some(object) = args.get(0).as_object()
        && !vm.close_object(object)?
    {
        return Err(vm.fail(ErrorKind::Type, "Cannot prevent extensions"));
    }
    Ok(args.get(0))
}

/// `Object.isExtensible`
fn is_extensible(vm: &Vm, args: &Args) -> Result {
    let object = args.get(0).as_object();
    let can = object.map_or(Ok(false), |object| vm.can_extend(object))?;
    Ok(can.into())
}

/// `Object.isFrozen`
fn is_frozen(vm: &Vm, args: &Args) -> Result {
    let object = args.get(0).as_object();
    let is = object.map_or(Ok(true), |object| vm.is_sealed(object, true))?;
    Ok(is.into())
}

/// `Object.isSealed`
fn is_sealed(vm: &Vm, args: &Args) -> Result {
    let object = args.get(0).as_object();
    let is = object.map_or(Ok(true), |object| vm.is_sealed(object, false))?;
    Ok(is.into())
}

/// `Object.fromEntries`
fn from_entries(vm: &Vm, args: &Args) -> Result {
    if args.get(0).is_nullish() {
        return Err(vm.fail(ErrorKind::Type, "The entries are undefined or null"));
    }
    let object = vm.new_object();
    let add = |key: Value, value: Value| {
        let key = vm.to_key(key)?;
        vm.define_or_fail(object, key, Descriptor::data(value, Attributes::ALL))
    };
    vm.each_entry(args.get(0), add)?;
    Ok(object.into())
}

/// `Object.getOwnPropertyDescriptor`
fn own_descriptor(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let key = vm.to_key(args.get(1))?;
    let own = vm.own_property(object, key)?;
    Ok(own.map_or(Value::UNDEFINED, |own| {
        vm.from_descriptor(&Descriptor::from_property(own)).into()
    }))
}

/// `Object.getOwnPropertyDescriptors`
fn own_descriptors(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let result = vm.new_object();
    for key in vm.own_keys(object)?.iter() {
        if let Some(own) = vm.own_property(object, *key)? {
            let description = vm.from_descriptor(&Descriptor::from_property(own));
            vm.put(result, *key, description.into(), Attributes::ALL);
        }
    }
    Ok(result.into())
}

/// `Object.getOwnPropertyNames`
fn own_names(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let mut keys = vm.own_keys(object)?;
    keys.retain(|key| key.as_symbol().is_none());
    Ok(vm.keys_array(&keys).into())
}

/// `Object.getOwnPropertySymbols`
fn own_symbols(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let mut keys = vm.own_keys(object)?;
    keys.retain(|key| key.as_symbol().is_some());
    Ok(vm.keys_array(&keys).into())
}

/// Returns a prototype as a value.
fn proto_value(proto: Option<Obj>) -> Value {
    proto.map_or(Value::NULL, Value::from)
}

/// `Object.getPrototypeOf`
fn get_proto(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    vm.proto_of(object).map(proto_value)
}

/// `Object.setPrototypeOf`
fn set_proto(vm: &Vm, args: &Args) -> Result {
    if args.get(0).is_nullish() {
        let message = "Object.setPrototypeOf called on null or undefined";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let proto = vm.to_proto(args.get(1))?;
    if let Some(object) = args.get(0).as_object() {
        change_proto(vm, object, proto)?;
    }
    Ok(args.get(0))
}

/// Changes a prototype or fails.
fn change_proto(vm: &Vm, object: Obj, proto: Option<Obj>) -> Result<()> {
    if vm.change_proto(object, proto)? {
        return Ok(());
    }
    let is_cycle = object.kind() != Kind::Proxy && object.is_extensible();
    let message = if is_cycle {
        "Cyclic __proto__ value or immutable prototype"
    } else {
        "#<Object> is not extensible"
    };
    Err(vm.fail(ErrorKind::Type, message))
}

/// `Object.groupBy`
fn group_by(vm: &Vm, args: &Args) -> Result {
    let groups = vm.group(args, |key| Ok(vm.to_key(key)?.to_value(&vm.heap)))?;
    let object = Object::plain(vm, vm.bare_shape, 4);
    for (key, group) in groups {
        vm.put(object, vm.to_key(key)?, group.into(), Attributes::ALL);
    }
    Ok(object.into())
}

/// `Object.hasOwn`
fn has_own(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.get(0))?;
    let key = vm.to_key(args.get(1))?;
    Ok(vm.own_property(object, key)?.is_some().into())
}

/// `Object.is`
fn is(_: &Vm, args: &Args) -> Result {
    Ok(Vm::same_value(args.get(0), args.get(1)).into())
}

/// `Object.prototype.hasOwnProperty`
fn has_own_property(vm: &Vm, args: &Args) -> Result {
    let key = vm.to_key(args.get(0))?;
    let object = vm.to_object(args.this)?;
    Ok(vm.own_property(object, key)?.is_some().into())
}

/// `Object.prototype.isPrototypeOf`
fn is_prototype_of(vm: &Vm, args: &Args) -> Result {
    let Some(value) = args.get(0).as_object() else {
        return Ok(Value::FALSE);
    };
    let object = vm.to_object(args.this)?;
    let mut next = vm.proto_of(value)?;
    while let Some(proto) = next {
        if proto == object {
            return Ok(Value::TRUE);
        }
        next = vm.proto_of(proto)?;
    }
    Ok(Value::FALSE)
}

/// `Object.prototype.propertyIsEnumerable`
fn property_is_enumerable(vm: &Vm, args: &Args) -> Result {
    let key = vm.to_key(args.get(0))?;
    let object = vm.to_object(args.this)?;
    let own = vm.own_property(object, key)?;
    Ok(own.is_some_and(|own| own.attributes.is_enumerable()).into())
}

/// `Object.prototype.toLocaleString`
fn to_locale_string(vm: &Vm, args: &Args) -> Result {
    let method = vm.get_value(args.this, vm.state.keys.to_string)?;
    vm.call(method, args.this, &[])
}

/// `Object.prototype.toString`
pub(super) fn to_string(vm: &Vm, args: &Args) -> Result {
    if args.this.is_undefined() {
        return Ok(vm.text("[object Undefined]"));
    }
    if args.this.is_null() {
        return Ok(vm.text("[object Null]"));
    }
    let object = vm.to_object(args.this)?;
    let is_array = vm.is_array(args.this)?;
    let tag = vm.get(object, vm.state.keys.to_string_tag)?;
    if let Some(tag) = tag.as_string() {
        return Ok(vm.text(&format!("[object {}]", *tag)));
    }
    let name = if is_array {
        "Array"
    } else if object.is_callable() {
        "Function"
    } else {
        super::class_name(object)
    };
    Ok(vm.text(&format!("[object {name}]")))
}

/// `Object.prototype.valueOf`
fn value_of(vm: &Vm, args: &Args) -> Result {
    vm.to_object(args.this).map(Value::from)
}

/// The getter of `Object.prototype.__proto__`.
fn read_proto(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.this)?;
    vm.proto_of(object).map(proto_value)
}

/// The setter of `Object.prototype.__proto__`.
fn write_proto(vm: &Vm, args: &Args) -> Result {
    if args.this.is_nullish() {
        let message = "Object.prototype.__proto__ called on null or undefined";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let value = args.get(0);
    if let Some(object) = args.this.as_object()
        && (value.is_null() || value.is_object())
    {
        change_proto(vm, object, value.as_object())?;
    }
    Ok(Value::UNDEFINED)
}

/// Defines a getter or setter the old way.
fn define_half(vm: &Vm, args: &Args, is_getter: bool) -> Result {
    let object = vm.to_object(args.this)?;
    let function = Some(vm.to_function(args.get(1))?);
    let key = vm.to_key(args.get(0))?;
    let descriptor = Descriptor {
        getter: function.filter(|_| is_getter),
        setter: function.filter(|_| !is_getter),
        enumerable: Some(true),
        configurable: Some(true),
        ..Descriptor::default()
    };
    vm.define_or_fail(object, key, descriptor)?;
    Ok(Value::UNDEFINED)
}

/// `__defineGetter__`
fn define_getter(vm: &Vm, args: &Args) -> Result {
    define_half(vm, args, true)
}

/// `__defineSetter__`
fn define_setter(vm: &Vm, args: &Args) -> Result {
    define_half(vm, args, false)
}

/// Finds a getter or setter the old way.
fn lookup_half(vm: &Vm, args: &Args, is_getter: bool) -> Result {
    let object = vm.to_object(args.this)?;
    let key = vm.to_key(args.get(0))?;
    let mut next = Some(object);
    while let Some(object) = next {
        if let Some(own) = vm.own_property(object, key)? {
            if !own.attributes.is_accessor() {
                return Ok(Value::UNDEFINED);
            }
            let pair = unsafe { own.value.cast::<Accessor>() };
            return Ok(if is_getter { pair.getter } else { pair.setter });
        }
        next = vm.proto_of(object)?;
    }
    Ok(Value::UNDEFINED)
}

/// `__lookupGetter__`
fn lookup_getter(vm: &Vm, args: &Args) -> Result {
    lookup_half(vm, args, true)
}

/// `__lookupSetter__`
fn lookup_setter(vm: &Vm, args: &Args) -> Result {
    lookup_half(vm, args, false)
}

/// Returns the first argument of a function of `Reflect`, which must be an
/// object.
fn target(vm: &Vm, args: &Args) -> Result<Obj> {
    let object = args.get(0).as_object();
    object.ok_or_else(|| vm.fail_object("Reflect method"))
}

/// Returns a list of arguments given as an object.
fn arguments<'v>(vm: &'v Vm, value: Value) -> Result<gc::List<'v, Value>> {
    let Some(object) = value.as_object() else {
        let message = "CreateListFromArrayLike called on non-object";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    vm.list_of(object)
}

/// `Reflect.apply`
fn reflect_apply(vm: &Vm, args: &Args) -> Result {
    let function = vm.to_function(args.get(0))?;
    let list = arguments(vm, args.get(2))?;
    vm.call(function, args.get(1), &list)
}

/// `Function.prototype.apply`
pub(super) fn apply(vm: &Vm, args: &Args) -> Result {
    let function = vm.to_function(args.this)?;
    if args.get(1).is_nullish() {
        return vm.call(function, args.get(0), &[]);
    }
    let list = arguments(vm, args.get(1))?;
    vm.call(function, args.get(0), &list)
}

/// `Reflect.construct`
fn reflect_construct(vm: &Vm, args: &Args) -> Result {
    let new_target = if args.list.len() > 2 {
        args.get(2)
    } else {
        args.get(0)
    };
    for value in [args.get(0), new_target] {
        if !value
            .as_object()
            .is_some_and(|object| object.is_constructor())
        {
            let message = format!("{} is not a constructor", vm.show(value));
            return Err(vm.fail(ErrorKind::Type, &message));
        }
    }
    let list = arguments(vm, args.get(1))?;
    vm.construct(args.get(0), &list, new_target)
}

/// `Reflect.defineProperty`
fn reflect_define(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    let key = vm.to_key(args.get(1))?;
    let descriptor = description(vm, args.get(2))?;
    vm.define(object, key, descriptor).map(Value::from)
}

/// `Reflect.deleteProperty`
fn reflect_delete(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    let key = vm.to_key(args.get(1))?;
    vm.delete(object, key).map(Value::from)
}

/// `Reflect.get`
fn reflect_get(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    let key = vm.to_key(args.get(1))?;
    let receiver = args.list.get(2).copied().unwrap_or(object.into());
    vm.get_from(object, key, receiver)
}

/// `Reflect.getOwnPropertyDescriptor`
fn reflect_descriptor(vm: &Vm, args: &Args) -> Result {
    target(vm, args)?;
    own_descriptor(vm, args)
}

/// `Reflect.getPrototypeOf`
fn reflect_get_proto(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    vm.proto_of(object).map(proto_value)
}

/// `Reflect.has`
fn reflect_has(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    let key = vm.to_key(args.get(1))?;
    vm.has_property(object, key).map(Value::from)
}

/// `Reflect.isExtensible`
fn reflect_is_extensible(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    vm.can_extend(object).map(Value::from)
}

/// `Reflect.ownKeys`
fn reflect_keys(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    let keys = vm.own_keys(object)?;
    Ok(vm.keys_array(&keys).into())
}

/// `Reflect.preventExtensions`
fn reflect_close(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    vm.close_object(object).map(Value::from)
}

/// `Reflect.set`
fn reflect_set(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    let key = vm.to_key(args.get(1))?;
    let receiver = args.list.get(3).copied().unwrap_or(object.into());
    vm.set(object, key, args.get(2), receiver).map(Value::from)
}

/// `Reflect.setPrototypeOf`
fn reflect_set_proto(vm: &Vm, args: &Args) -> Result {
    let object = target(vm, args)?;
    let proto = vm.to_proto(args.get(1))?;
    vm.change_proto(object, proto).map(Value::from)
}

/// Adds the constructor, its methods and `Reflect`.
pub(super) fn install(vm: &Vm) {
    let proto = vm.proto(Proto::Object);
    let object = vm.add_constructor("Object", 1, construct, proto);
    vm.add_methods(
        object,
        &[
            ("assign", 2, assign),
            ("create", 2, create),
            ("defineProperties", 2, define_properties),
            ("defineProperty", 3, define_property),
            ("entries", 1, entries),
            ("freeze", 1, freeze),
            ("fromEntries", 1, from_entries),
            ("getOwnPropertyDescriptor", 2, own_descriptor),
            ("getOwnPropertyDescriptors", 1, own_descriptors),
            ("getOwnPropertyNames", 1, own_names),
            ("getOwnPropertySymbols", 1, own_symbols),
            ("getPrototypeOf", 1, get_proto),
            ("groupBy", 2, group_by),
            ("hasOwn", 2, has_own),
            ("is", 2, is),
            ("isExtensible", 1, is_extensible),
            ("isFrozen", 1, is_frozen),
            ("isSealed", 1, is_sealed),
            ("keys", 1, keys),
            ("preventExtensions", 1, prevent_extensions),
            ("seal", 1, seal),
            ("setPrototypeOf", 2, set_proto),
            ("values", 1, values),
        ],
    );
    vm.add_methods(
        proto,
        &[
            ("__defineGetter__", 2, define_getter),
            ("__defineSetter__", 2, define_setter),
            ("__lookupGetter__", 1, lookup_getter),
            ("__lookupSetter__", 1, lookup_setter),
            ("hasOwnProperty", 1, has_own_property),
            ("isPrototypeOf", 1, is_prototype_of),
            ("propertyIsEnumerable", 1, property_is_enumerable),
            ("toLocaleString", 0, to_locale_string),
            ("toString", 0, to_string),
            ("valueOf", 0, value_of),
        ],
    );
    vm.add_accessor(proto, "__proto__", read_proto, write_proto);
}

/// Makes `Reflect`.
pub(super) fn install_reflect(vm: &Vm) {
    let reflect = vm.add_namespace("Reflect");
    vm.add_methods(
        reflect,
        &[
            ("apply", 3, reflect_apply),
            ("construct", 2, reflect_construct),
            ("defineProperty", 3, reflect_define),
            ("deleteProperty", 2, reflect_delete),
            ("get", 2, reflect_get),
            ("getOwnPropertyDescriptor", 2, reflect_descriptor),
            ("getPrototypeOf", 1, reflect_get_proto),
            ("has", 2, reflect_has),
            ("isExtensible", 1, reflect_is_extensible),
            ("ownKeys", 1, reflect_keys),
            ("preventExtensions", 1, reflect_close),
            ("set", 3, reflect_set),
            ("setPrototypeOf", 2, reflect_set_proto),
        ],
    );
}
