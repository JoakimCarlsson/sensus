//! Reading, writing, defining and deleting properties.

use super::{ErrorKind, Proto, Vm};
use crate::buffer::ViewData;
use crate::code::Env;
use crate::object::{Accessor, ArrayData, Obj, Object};
use crate::shape::Attributes;
use crate::string::Str;
use crate::symbol::{Key, parse_index};
use crate::value::{Kind, Result, Thrown, Value};
use gc::{Gc, Marker, Trace};
use std::cell::Cell;

/// A property an object has.
#[derive(Clone, Copy, Debug)]
pub struct Property {
    /// The value, or an [`Accessor`] as the attributes say.
    pub value: Value,
    /// The attributes.
    pub attributes: Attributes,
}

impl Property {
    /// Returns the value unless the property has a getter or setter.
    pub fn data_value(&self) -> Option<Value> {
        (!self.attributes.is_accessor()).then_some(self.value)
    }

    /// Returns the setter if there is one.
    pub fn setter(&self) -> Option<Value> {
        if !self.attributes.is_accessor() {
            return None;
        }
        let setter = unsafe { self.value.cast::<Accessor>() }.setter;
        Some(setter).filter(|setter| !setter.is_undefined())
    }

    /// Reports whether it can be written and not read.
    fn is_blind(&self) -> bool {
        self.attributes.is_accessor()
            && unsafe { self.value.cast::<Accessor>() }
                .getter
                .is_undefined()
    }
}

/// What a property should become. What is missing stays as it is.
#[derive(Clone, Copy, Debug, Default)]
pub struct Descriptor {
    /// The value.
    pub value: Option<Value>,
    /// The getter or `undefined`.
    pub getter: Option<Value>,
    /// The setter or `undefined`.
    pub setter: Option<Value>,
    /// Whether the value can be changed.
    pub writable: Option<bool>,
    /// Whether loops see it.
    pub enumerable: Option<bool>,
    /// Whether it can be deleted.
    pub configurable: Option<bool>,
}

impl Descriptor {
    /// Describes a property with a value and all its attributes.
    pub fn data(value: Value, attributes: Attributes) -> Descriptor {
        Descriptor {
            value: Some(value),
            writable: Some(attributes.is_writable()),
            enumerable: Some(attributes.is_enumerable()),
            configurable: Some(attributes.is_configurable()),
            ..Descriptor::default()
        }
    }

    /// Describes a property as it is.
    pub fn from_property(property: Property) -> Descriptor {
        if !property.attributes.is_accessor() {
            return Descriptor::data(property.value, property.attributes);
        }
        let pair = unsafe { property.value.cast::<Accessor>() };
        Descriptor {
            getter: Some(pair.getter),
            setter: Some(pair.setter),
            enumerable: Some(property.attributes.is_enumerable()),
            configurable: Some(property.attributes.is_configurable()),
            ..Descriptor::default()
        }
    }

    /// Reports whether it is about a getter or setter.
    pub fn is_accessor(&self) -> bool {
        self.getter.is_some() || self.setter.is_some()
    }

    /// Reports whether it is about a value.
    pub fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }

    /// Returns the attributes the property gets, given those it has.
    pub(super) fn attributes(&self, old: Attributes) -> Attributes {
        let pick = |wanted: Option<bool>, which| wanted.unwrap_or(old.has(which));
        let accessor = self.is_accessor() || (old.is_accessor() && !self.is_data());
        let writable = !accessor && pick(self.writable, Attributes::WRITABLE);
        Attributes::NONE
            .set(Attributes::WRITABLE, writable)
            .set(Attributes::ACCESSOR, accessor)
            .set(
                Attributes::ENUMERABLE,
                pick(self.enumerable, Attributes::ENUMERABLE),
            )
            .set(
                Attributes::CONFIGURABLE,
                pick(self.configurable, Attributes::CONFIGURABLE),
            )
    }
}

/// The data of an `arguments` object that shares variables with its function.
pub struct ArgumentsData {
    /// The variables.
    pub env: Gc<Env>,
    /// The slot of each argument that is still shared.
    pub slots: Vec<Cell<Option<u32>>>,
}

unsafe impl Trace for ArgumentsData {
    fn trace(&self, marker: &mut Marker) {
        self.env.trace(marker);
    }
}

/// An element of a typed array a key stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TypedKey {
    /// This index, which may be too large.
    Index(usize),
    /// A number that can never be an index.
    Never,
}

impl Vm {
    /// Returns the key a value stands for.
    ///
    /// # Errors
    ///
    /// Fails when an object cannot be turned into a primitive value.
    #[inline]
    pub fn to_key(&self, value: Value) -> Result<Key> {
        if let Some(int) = value.as_int()
            && int >= 0
        {
            return Ok(Key::index(int as u32));
        }
        if let Some(symbol) = value.as_symbol() {
            return Ok(Key::symbol(symbol));
        }
        if let Some(string) = value.as_string() {
            return Ok(self.atoms.key(&self.heap, string));
        }
        let primitive = self.to_primitive(value, super::Hint::String)?;
        if let Some(symbol) = primitive.as_symbol() {
            return Ok(Key::symbol(symbol));
        }
        let string = self.to_str(primitive)?;
        Ok(self.atoms.key(&self.heap, string))
    }

    /// Returns the data of an array.
    #[inline]
    fn array_data(object: &Obj) -> Option<&ArrayData> {
        (object.kind() == Kind::Array).then(|| unsafe { object.data_unchecked::<ArrayData>() })
    }

    /// Returns the variable an argument shares its value with.
    fn shared_argument(object: &Obj, key: Key) -> Option<(&ArgumentsData, &Cell<Option<u32>>)> {
        let data = unsafe { object.data_unchecked::<ArgumentsData>() };
        let slot = data.slots.get(key.as_index()? as usize)?;
        slot.get().is_some().then_some((data, slot))
    }

    /// Returns the element of a typed array a key stands for, if it looks like
    /// a number.
    pub(super) fn typed_key(&self, key: Key) -> Option<TypedKey> {
        if let Some(index) = key.as_index() {
            return Some(TypedKey::Index(index as usize));
        }
        let atom = key.as_atom()?;
        let text = atom.chars();
        let first = text.get(0)?;
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&first)
            && ![u16::from(b'-'), u16::from(b'I'), u16::from(b'N')].contains(&first)
        {
            return None;
        }
        let number = crate::number::parse(text);
        let is_canonical = crate::number::to_string(number) == text.to_text();
        if !is_canonical && text.to_text() != "-0" {
            return None;
        }
        let is_index = number >= 0.0 && number.fract() == 0.0 && number < 2f64.powi(53);
        if is_index && is_canonical {
            return Some(TypedKey::Index(number as usize));
        }
        Some(TypedKey::Never)
    }

    /// Returns the view of a typed array.
    fn view(object: &Obj) -> &ViewData {
        unsafe { object.data_unchecked::<ViewData>() }
    }

    /// Returns an element of a typed array.
    fn typed_element(&self, object: Obj, key: TypedKey) -> Option<Value> {
        match key {
            TypedKey::Index(index) => Self::view(&object).get(&self.heap, index),
            TypedKey::Never => None,
        }
    }

    /// Stores an element of a typed array. Others are ignored, but the value is
    /// converted anyway.
    fn set_typed(&self, object: Obj, key: TypedKey, value: Value) -> Result<()> {
        let view = Self::view(&object);
        let bytes = self.encode_element(view.element, value)?;
        if let TypedKey::Index(index) = key {
            view.put(index, bytes);
        }
        Ok(())
    }

    /// Returns a property of the object itself.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    #[inline]
    pub fn own_property(&self, object: Obj, key: Key) -> Result<Option<Property>> {
        if object.kind() < Kind::Arguments {
            return Ok(self.own_ordinary(object, key));
        }
        match object.kind() {
            Kind::Proxy if !key.is_private() => self.proxy_own(object, key),
            Kind::Namespace => self.namespace_own(object, key),
            Kind::Outer => {
                let global = self.reach(object)?;
                self.own_property(global, key)
            }
            Kind::Host => match self.hooks.get() {
                Some(hooks) => (hooks.own)(self, object, key),
                None => Ok(self.own_ordinary(object, key)),
            },
            Kind::TypedArray => {
                let Some(typed) = self.typed_key(key) else {
                    return Ok(self.own_ordinary(object, key));
                };
                Ok(self.typed_element(object, typed).map(|value| Property {
                    value,
                    attributes: if Self::view(&object).buffer().is_immutable {
                        Attributes::ENUMERABLE
                    } else {
                        Attributes::ALL
                    },
                }))
            }
            Kind::Arguments => {
                let mut own = self.own_ordinary(object, key);
                if let Some(own) = &mut own
                    && let Some((data, slot)) = Self::shared_argument(&object, key)
                {
                    own.value = data.env.load(slot.get().unwrap_or(0));
                }
                Ok(own)
            }
            _ => Ok(self.own_ordinary(object, key)),
        }
    }

    /// Returns a property that is stored in the object or that of an array or
    /// string.
    pub fn own_ordinary(&self, object: Obj, key: Key) -> Option<Property> {
        if object.is_lazy() {
            self.resolve(object, key);
        }
        if let Some(index) = key.as_index() {
            if object.kind() == Kind::StringObject
                && let Some(string) = object.data::<Value>().and_then(|value| value.as_string())
                && (index as usize) < string.len()
            {
                let at = index as usize;
                return Some(Property {
                    value: self.part_of(string, at, at + 1).into(),
                    attributes: Attributes::ENUMERABLE,
                });
            }
            let (value, attributes) = object.element(index)?;
            return Some(Property { value, attributes });
        }
        if key == self.state.keys.length {
            if let Some(data) = Self::array_data(&object) {
                return Some(Property {
                    value: data.length.get().into(),
                    attributes: Attributes::NONE.set(Attributes::WRITABLE, data.is_writable.get()),
                });
            }
            if object.kind() == Kind::StringObject
                && let Some(string) = object.data::<Value>().and_then(|value| value.as_string())
            {
                return Some(Property {
                    value: string.len().into(),
                    attributes: Attributes::NONE,
                });
            }
        }
        let place = object.find(key)?;
        Some(Property {
            value: object.load(place.slot),
            attributes: place.attributes,
        })
    }

    /// Reports whether the object or its prototypes have a property.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    pub fn has_property(&self, object: Obj, key: Key) -> Result<bool> {
        let mut object = self.reach(object)?;
        loop {
            match object.kind() {
                Kind::Proxy => return self.proxy_has(object, key),
                Kind::TypedArray => {
                    if let Some(typed) = self.typed_key(key) {
                        return Ok(self.typed_element(object, typed).is_some());
                    }
                }
                Kind::Namespace => return self.namespace_has(object, key),
                _ => {}
            }
            if self.own_property(object, key)?.is_some() {
                return Ok(true);
            }
            match object.proto() {
                Some(proto) => object = proto,
                None => return Ok(false),
            }
        }
    }

    /// Returns the value of a property as `receiver` sees it.
    ///
    /// # Errors
    ///
    /// Fails when a getter does.
    pub fn read_property(&self, property: Property, receiver: Value) -> Result {
        if !property.attributes.is_accessor() {
            return Ok(property.value);
        }
        let getter = unsafe { property.value.cast::<Accessor>() }.getter;
        if getter.is_undefined() {
            return Ok(Value::UNDEFINED);
        }
        self.call(getter, receiver, &[])
    }

    /// Returns the value of a property of an object, or `undefined`.
    ///
    /// # Errors
    ///
    /// Fails when a getter does.
    pub fn get(&self, object: Obj, key: Key) -> Result {
        self.get_known(object.into(), object, key)
    }

    /// Returns the value of a property of a value that is looked up from an
    /// object on, remembering where it was if that can help.
    #[inline]
    fn get_known(&self, value: Value, start: Obj, key: Key) -> Result {
        if key.as_index().is_some() || key == self.state.keys.length {
            return self.get_from(start, key, value);
        }
        self.get_named(value, key, None)
    }

    /// Returns the value of a property of an object as `receiver` sees it, or
    /// `undefined`.
    ///
    /// # Errors
    ///
    /// Fails when a getter does.
    pub fn get_from(&self, object: Obj, key: Key, receiver: Value) -> Result {
        let mut object = self.reach(object)?;
        loop {
            let own = if object.kind() < Kind::Arguments {
                self.own_ordinary(object, key)
            } else {
                if object.kind() == Kind::Proxy {
                    return self.proxy_get(object, key, receiver);
                }
                if object.kind() == Kind::TypedArray
                    && let Some(typed) = self.typed_key(key)
                {
                    let value = self.typed_element(object, typed);
                    return Ok(value.unwrap_or(Value::UNDEFINED));
                }
                let own = self.own_property(object, key)?;
                if object.kind() == Kind::Host
                    && own.as_ref().is_some_and(Property::is_blind)
                    && let Some(hooks) = self.hooks.get()
                {
                    (hooks.read_blind)(self, object)?;
                }
                own
            };
            if let Some(own) = own {
                return self.read_property(own, receiver);
            }
            match object.proto() {
                Some(proto) => object = proto,
                None => return Ok(Value::UNDEFINED),
            }
        }
    }

    /// Returns the object in which properties of a value are looked up.
    ///
    /// # Errors
    ///
    /// Fails for `undefined` and `null`, naming the key.
    pub fn lookup_start(&self, value: Value, key: Key) -> Result<Obj> {
        if let Some(object) = value.as_object() {
            return Ok(object);
        }
        let proto = match value.kind() {
            Some(Kind::String) => Proto::String,
            Some(Kind::Symbol) => Proto::Symbol,
            Some(Kind::BigInt) => Proto::BigInt,
            _ if value.is_number() => Proto::Number,
            _ if value.is_bool() => Proto::Boolean,
            _ => {
                let what = if value.is_null() { "null" } else { "undefined" };
                let message = format!(
                    "Cannot read properties of {what} (reading '{}')",
                    key.display()
                );
                return Err(self.fail(ErrorKind::Type, &message));
            }
        };
        Ok(self.proto(proto))
    }

    /// Returns the value of a property of any value.
    ///
    /// # Errors
    ///
    /// Fails for `undefined` and `null` and when a getter does.
    pub fn get_value(&self, value: Value, key: Key) -> Result {
        if let Some(string) = value.as_string() {
            if key == self.state.keys.length {
                return Ok(string.len().into());
            }
            if let Some(index) = key.as_index()
                && (index as usize) < string.len()
            {
                let at = index as usize;
                return Ok(self.part_of(string, at, at + 1).into());
            }
        }
        let start = self.lookup_start(value, key)?;
        self.get_known(value, start, key)
    }

    /// Returns a method, or nothing if it is `undefined` or `null`.
    ///
    /// # Errors
    ///
    /// Fails when it is something that cannot be called.
    pub fn get_method(&self, value: Value, key: Key) -> Result<Option<Value>> {
        let method = self.get_value(value, key)?;
        if method.is_nullish() {
            return Ok(None);
        }
        if !method
            .as_object()
            .is_some_and(|object| object.is_callable())
        {
            let message = format!("{} is not a function", key.display());
            return Err(self.fail(ErrorKind::Type, &message));
        }
        Ok(Some(method))
    }

    /// Assigns to a property. Returns whether that was possible.
    ///
    /// # Errors
    ///
    /// Fails when a setter does.
    pub fn set(&self, object: Obj, key: Key, value: Value, receiver: Value) -> Result<bool> {
        let entered = self.reach(object)?;
        let receiver = if receiver == object.into() {
            entered.into()
        } else {
            receiver
        };
        let mut next = Some(entered);
        while let Some(object) = next {
            match object.kind() {
                Kind::Proxy => return self.proxy_set(object, key, value, receiver),
                Kind::Namespace => return Ok(false),
                Kind::Host if receiver == object.into() => {
                    if let Some(hooks) = self.hooks.get()
                        && (hooks.set)(self, object, key, value)?
                    {
                        return Ok(true);
                    }
                }
                Kind::TypedArray => {
                    if let Some(typed) = self.typed_key(key) {
                        if Self::view(&object).buffer().is_immutable {
                            return Ok(false);
                        }
                        if receiver == object.into() {
                            self.set_typed(object, typed, value)?;
                            return Ok(true);
                        }
                        if self.typed_element(object, typed).is_none() {
                            return Ok(true);
                        }
                    }
                }
                _ => {}
            }
            if let Some(own) = self.own_property(object, key)? {
                if own.attributes.is_accessor() {
                    let setter = unsafe { own.value.cast::<Accessor>() }.setter;
                    if setter.is_undefined() {
                        return Ok(false);
                    }
                    self.call(setter, receiver, &[value])?;
                    return Ok(true);
                }
                if !own.attributes.is_writable() {
                    return Ok(false);
                }
                if receiver == object.into()
                    && object.kind() < Kind::Arguments
                    && key.as_index().is_none()
                    && let Some(place) = object.find(key)
                {
                    object.store(place.slot, value);
                    return Ok(true);
                }
                break;
            }
            next = object.proto();
        }
        let Some(target) = receiver.as_object() else {
            return Ok(false);
        };
        let descriptor = match self.own_property(target, key)? {
            Some(own) if own.attributes.is_accessor() || !own.attributes.is_writable() => {
                return Ok(false);
            }
            Some(_) => Descriptor {
                value: Some(value),
                ..Descriptor::default()
            },
            None => Descriptor::data(value, Attributes::ALL),
        };
        self.define(target, key, descriptor)
    }

    /// Assigns to a property of any value.
    ///
    /// # Errors
    ///
    /// Fails for `undefined` and `null`, when a setter does, and in strict mode
    /// if the property cannot be changed.
    pub fn set_value(&self, target: Value, key: Key, value: Value, strict: bool) -> Result<()> {
        if target.is_nullish() {
            let what = if target.is_null() {
                "null"
            } else {
                "undefined"
            };
            let message = format!(
                "Cannot set properties of {what} (setting '{}')",
                key.display()
            );
            return Err(self.fail(ErrorKind::Type, &message));
        }
        let start = self.lookup_start(target, key)?;
        if !self.set(start, key, value, target)? && strict {
            let message = format!("Cannot assign to read only property '{}'", key.display());
            return Err(self.fail(ErrorKind::Type, &message));
        }
        Ok(())
    }

    /// Defines or changes a property of the object itself. Returns whether that
    /// was possible.
    ///
    /// # Errors
    ///
    /// Fails when the length of an array is not valid.
    pub fn define(&self, object: Obj, key: Key, wanted: Descriptor) -> Result<bool> {
        if object.kind() < Kind::Arguments {
            return self.define_ordinary(object, key, wanted);
        }
        match object.kind() {
            Kind::Proxy => self.proxy_define(object, key, wanted),
            Kind::Namespace => self.namespace_define(object, key, wanted),
            Kind::Outer => {
                let global = self.reach(object)?;
                self.define(global, key, wanted)
            }
            Kind::Host => match self.hooks.get() {
                Some(hooks) => (hooks.define)(self, object, key, wanted),
                None => self.define_ordinary(object, key, wanted),
            },
            Kind::Arguments => self.define_argument(object, key, wanted),
            Kind::TypedArray => {
                let Some(typed) = self.typed_key(key) else {
                    return self.define_ordinary(object, key, wanted);
                };
                if Self::view(&object).buffer().is_immutable {
                    let own = self.own_property(object, key)?;
                    return Ok(own.is_some_and(|own| Self::may_change(own, &wanted)));
                }
                let is_wrong = [wanted.configurable, wanted.enumerable, wanted.writable]
                    .contains(&Some(false));
                if self.typed_element(object, typed).is_none() || is_wrong || wanted.is_accessor() {
                    return Ok(false);
                }
                if let Some(value) = wanted.value {
                    self.set_typed(object, typed, value)?;
                }
                Ok(true)
            }
            _ => self.define_ordinary(object, key, wanted),
        }
    }

    /// Defines a property of an `arguments` object and changes the variable it
    /// is shared with.
    fn define_argument(&self, object: Obj, key: Key, wanted: Descriptor) -> Result<bool> {
        let Some((data, slot)) = Self::shared_argument(&object, key) else {
            return self.define_ordinary(object, key, wanted);
        };
        let number = slot.get().unwrap_or(0);
        let mut stored = wanted;
        if wanted.value.is_none() && !wanted.is_accessor() {
            stored.value = Some(data.env.load(number));
        }
        if !self.define_ordinary(object, key, stored)? {
            return Ok(false);
        }
        if wanted.is_accessor() {
            slot.set(None);
            return Ok(true);
        }
        if let Some(value) = wanted.value {
            data.env.store(number, value);
        }
        if wanted.writable == Some(false) {
            slot.set(None);
        }
        Ok(true)
    }

    /// Defines or changes a property that is stored in the object. Returns
    /// whether that was possible.
    ///
    /// # Errors
    ///
    /// Fails when the length of an array is not valid.
    pub fn define_ordinary(&self, object: Obj, key: Key, wanted: Descriptor) -> Result<bool> {
        if key == self.state.keys.length && object.kind() == Kind::Array {
            return self.define_length(object, wanted);
        }
        let old = self.own_ordinary(object, key);
        let Some(old) = old else {
            return Ok(self.add_property(object, key, wanted));
        };
        if !Self::may_change(old, &wanted) {
            return Ok(false);
        }
        let attributes = wanted.attributes(old.attributes);
        let value = if attributes.is_accessor() {
            let before = old
                .attributes
                .is_accessor()
                .then(|| unsafe { old.value.cast::<Accessor>() });
            let pick =
                |new: Option<Value>, old: Option<Value>| new.or(old).unwrap_or(Value::UNDEFINED);
            let getter = pick(wanted.getter, before.map(|pair| pair.getter));
            let setter = pick(wanted.setter, before.map(|pair| pair.setter));
            Value::cell(Accessor::new(self, getter, setter))
        } else {
            let kept = if old.attributes.is_accessor() {
                Value::UNDEFINED
            } else {
                old.value
            };
            wanted.value.unwrap_or(kept)
        };
        if let Some(index) = key.as_index() {
            if object.kind() != Kind::StringObject || object.element(index).is_some() {
                let length = Self::array_data(&object).map_or(0, |data| data.length.get());
                object.put_element(self, index, value, attributes, length);
            }
            return Ok(true);
        }
        if attributes != old.attributes {
            object.change(self, key, attributes);
        }
        if let Some(place) = object.find(key) {
            object.store(place.slot, value);
            if attributes.is_accessor() {
                object.note_change(self);
            }
        }
        Ok(true)
    }

    /// Reports whether an existing property may be changed as wanted.
    pub(super) fn may_change(old: Property, wanted: &Descriptor) -> bool {
        let attributes = old.attributes;
        if attributes.is_configurable() {
            return true;
        }
        let same =
            |new: Option<Value>, old: Value| new.is_none_or(|new| Self::same_value(new, old));
        if wanted.configurable == Some(true)
            || wanted
                .enumerable
                .is_some_and(|enumerable| enumerable != attributes.is_enumerable())
        {
            return false;
        }
        if attributes.is_accessor() {
            let pair = unsafe { old.value.cast::<Accessor>() };
            return !wanted.is_data()
                && same(wanted.getter, pair.getter)
                && same(wanted.setter, pair.setter);
        }
        !wanted.is_accessor()
            && (attributes.is_writable()
                || (wanted.writable != Some(true) && same(wanted.value, old.value)))
    }

    /// Adds a property the object does not have. Returns whether that was
    /// possible.
    fn add_property(&self, object: Obj, key: Key, wanted: Descriptor) -> bool {
        if !object.is_extensible() {
            return false;
        }
        if object.kind() == Kind::Function {
            self.complete(object);
        }
        let attributes = wanted.attributes(Attributes::NONE);
        let value = if attributes.is_accessor() {
            let getter = wanted.getter.unwrap_or(Value::UNDEFINED);
            let setter = wanted.setter.unwrap_or(Value::UNDEFINED);
            Value::cell(Accessor::new(self, getter, setter))
        } else {
            wanted.value.unwrap_or(Value::UNDEFINED)
        };
        let Some(index) = key.as_index() else {
            object.add(self, key, value, attributes);
            return true;
        };
        let mut length = 0;
        if let Some(data) = Self::array_data(&object) {
            length = data.length.get();
            if index >= length {
                if !data.is_writable.get() {
                    return false;
                }
                data.length.set(index + 1);
            }
        }
        object.put_element(self, index, value, attributes, length);
        true
    }

    /// Changes the length of an array. Returns whether that was possible.
    fn define_length(&self, array: Obj, wanted: Descriptor) -> Result<bool> {
        let mut length = None;
        if let Some(value) = wanted.value {
            let number = self.to_number(value)?;
            let whole = crate::number::to_int32(number) as u32;
            if f64::from(whole) != self.to_number(value)? {
                return Err(self.fail(ErrorKind::Range, "Invalid array length"));
            }
            length = Some(whole);
        }
        let Some(data) = Self::array_data(&array) else {
            return Ok(false);
        };
        if wanted.configurable == Some(true)
            || wanted.enumerable == Some(true)
            || wanted.is_accessor()
            || (!data.is_writable.get() && wanted.writable == Some(true))
        {
            return Ok(false);
        }
        let mut fits = true;
        if let Some(length) = length
            && length != data.length.get()
        {
            if !data.is_writable.get() {
                return Ok(false);
            }
            let left = if length < data.length.get() {
                array.truncate_elements(self, length)
            } else {
                length
            };
            data.length.set(left);
            fits = left == length;
        }
        if wanted.writable == Some(false) {
            data.is_writable.set(false);
        }
        Ok(fits)
    }

    /// Defines a property with a value on an object of the engine's own.
    pub fn put(&self, object: Obj, key: Key, value: Value, attributes: Attributes) {
        let done = self.define(object, key, Descriptor::data(value, attributes));
        debug_assert_eq!(done, Ok(true));
    }

    /// Deletes a property. Returns whether it is gone.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    pub fn delete(&self, object: Obj, key: Key) -> Result<bool> {
        match object.kind() {
            Kind::Proxy => return self.proxy_delete(object, key),
            Kind::Namespace => return Ok(!self.namespace_has(object, key)?),
            Kind::Outer => {
                let global = self.reach(object)?;
                return self.delete(global, key);
            }
            Kind::Host => {
                if let Some(hooks) = self.hooks.get() {
                    return (hooks.delete)(self, object, key);
                }
            }
            Kind::TypedArray => {
                if let Some(typed) = self.typed_key(key) {
                    return Ok(self.typed_element(object, typed).is_none());
                }
            }
            _ => {}
        }
        Ok(self.delete_ordinary(object, key))
    }

    /// Deletes a property that is stored in the object. Returns whether it is
    /// gone.
    pub fn delete_ordinary(&self, object: Obj, key: Key) -> bool {
        if object.is_lazy() {
            self.complete(object);
        }
        let Some(property) = self.own_ordinary(object, key) else {
            if key == self.state.keys.stack {
                Vm::drop_stack(object);
            }
            return true;
        };
        if !property.attributes.is_configurable() {
            return false;
        }
        if object.kind() == Kind::Arguments
            && let Some((_, slot)) = Self::shared_argument(&object, key)
        {
            slot.set(None);
        }
        match key.as_index() {
            Some(index) => object.remove_element(self, index),
            None => object.remove(self, key),
        }
        true
    }

    /// Returns the keys of an object's own properties in the order the language
    /// wants: indexes, strings, symbols. Private names are left out.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    pub fn own_keys(&self, object: Obj) -> Result<gc::List<'_, Key>> {
        self.complete(object);
        let mut keys = gc::List::new(&self.heap);
        let mut has_length = object.kind() == Kind::Array;
        match object.kind() {
            Kind::Proxy => return self.proxy_keys(object),
            Kind::Namespace => self.namespace_keys(object, &mut keys)?,
            Kind::Outer => return self.own_keys(self.reach(object)?),
            Kind::Host => {
                if let Some(hooks) = self.hooks.get() {
                    (hooks.keys)(self, object, &mut keys)?;
                }
            }
            Kind::TypedArray => {
                let count = Self::view(&object).count().unwrap_or(0);
                keys.extend((0..count as u32).map(Key::index));
            }
            Kind::StringObject => {
                let string = object.data::<Value>().and_then(|value| value.as_string());
                let count = string.map_or(0, |string| string.len());
                keys.extend((0..count as u32).map(Key::index));
                has_length = true;
            }
            _ => {}
        }
        object.each_element(|index, _| keys.push(Key::index(index)));
        if has_length {
            keys.push(self.state.keys.length);
        }
        let mut symbols = Vec::new();
        object.shape().each(|key, _| match key.as_symbol() {
            None => keys.push(key),
            Some(_) if key.is_private() => {}
            Some(_) => symbols.push(key),
        });
        keys.extend(symbols);
        Ok(keys)
    }

    /// Returns the prototype of an object.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    pub fn proto_of(&self, object: Obj) -> Result<Option<Obj>> {
        if object.kind() == Kind::Proxy {
            return self.proxy_proto(object);
        }
        Ok(self.reach(object)?.proto())
    }

    /// Changes the prototype of an object. Returns whether that was possible.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    pub fn change_proto(&self, object: Obj, proto: Option<Obj>) -> Result<bool> {
        if object.kind() == Kind::Proxy {
            return self.proxy_set_proto(object, proto);
        }
        if object.kind() == Kind::Outer {
            return Ok(self.reach(object)?.proto() == proto);
        }
        if object.proto() == proto {
            return Ok(true);
        }
        let is_theirs = matches!(object.kind(), Kind::Host | Kind::Platform);
        let hooks = self.hooks.get().filter(|_| is_theirs);
        let is_fixed = !object.is_extensible()
            || object.kind() == Kind::Namespace
            || hooks.is_some_and(|hooks| (hooks.is_fixed)(self, object));
        if is_fixed || object == self.proto(Proto::Object) {
            return Ok(false);
        }
        let mut next = proto;
        while let Some(parent) = next {
            if parent == object {
                return Ok(false);
            }
            if parent.kind() == Kind::Proxy {
                break;
            }
            next = parent.proto();
        }
        object.set_proto(self, proto);
        Ok(true)
    }

    /// Reports whether properties can be added to an object.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    pub fn can_extend(&self, object: Obj) -> Result<bool> {
        match object.kind() {
            Kind::Proxy => self.proxy_can_extend(object),
            Kind::Namespace => Ok(false),
            Kind::Outer => Ok(true),
            _ => Ok(object.is_extensible()),
        }
    }

    /// Forbids adding properties to an object. Returns whether that was
    /// possible.
    ///
    /// # Errors
    ///
    /// Fails when a proxy does.
    pub fn close_object(&self, object: Obj) -> Result<bool> {
        match object.kind() {
            Kind::Proxy => return self.proxy_close(object),
            Kind::Outer => return Ok(false),
            Kind::TypedArray => {
                let view = Self::view(&object);
                let buffer = view.buffer();
                if view.fixed.is_none() || (buffer.max.is_some() && !buffer.is_shared) {
                    return Ok(false);
                }
            }
            _ => {}
        }
        self.complete(object);
        object.prevent_extensions(self);
        Ok(true)
    }

    /// Returns what a program describes a property with.
    ///
    /// # Errors
    ///
    /// Fails when the description contradicts itself.
    pub fn to_descriptor(&self, object: Obj) -> Result<Descriptor> {
        let keys = &self.state.keys;
        let read = |key: Key| -> Result<Option<Value>> {
            if !self.has_property(object, key)? {
                return Ok(None);
            }
            self.get(object, key).map(Some)
        };
        let is_function =
            |value: Value| value.as_object().is_some_and(|object| object.is_callable());
        let enumerable = read(keys.enumerable)?.map(Self::to_bool);
        let configurable = read(keys.configurable)?.map(Self::to_bool);
        let value = read(keys.value)?;
        let writable = read(keys.writable)?.map(Self::to_bool);
        let getter = read(keys.get)?;
        if getter.is_some_and(|getter| !getter.is_undefined() && !is_function(getter)) {
            return Err(self.fail(ErrorKind::Type, "Getter must be a function"));
        }
        let setter = read(keys.set)?;
        if setter.is_some_and(|setter| !setter.is_undefined() && !is_function(setter)) {
            return Err(self.fail(ErrorKind::Type, "Setter must be a function"));
        }
        let wanted = Descriptor {
            value,
            getter,
            setter,
            writable,
            enumerable,
            configurable,
        };
        if wanted.is_accessor() && wanted.is_data() {
            let message = "Invalid property descriptor. Cannot both specify accessors and a \
                           value or writable attribute";
            return Err(self.fail(ErrorKind::Type, message));
        }
        Ok(wanted)
    }

    /// Makes the object that shows programs a description of a property.
    #[allow(clippy::wrong_self_convention)]
    pub fn from_descriptor(&self, wanted: &Descriptor) -> Obj {
        let keys = &self.state.keys;
        let object = self.new_object();
        let entries = [
            (keys.value, wanted.value),
            (keys.writable, wanted.writable.map(Value::from)),
            (keys.get, wanted.getter),
            (keys.set, wanted.setter),
            (keys.enumerable, wanted.enumerable.map(Value::from)),
            (keys.configurable, wanted.configurable.map(Value::from)),
        ];
        for (key, value) in entries {
            if let Some(value) = value {
                object.add(self, key, value, Attributes::ALL);
            }
        }
        object
    }

    /// Returns the elements of an array-like object.
    ///
    /// # Errors
    ///
    /// Fails when reading them does.
    pub fn list_of(&self, object: Obj) -> Result<gc::List<'_, Value>> {
        let length = self.length_of(object)?;
        let mut list = gc::List::new(&self.heap);
        if object.kind() == Kind::Array
            && object.dense().len() as f64 == length
            && object.dense().iter().all(|value| !value.is_empty())
        {
            list.extend_from_slice(object.dense());
            return Ok(list);
        }
        if length > f64::from(1 << 25) {
            return Err(self.fail(ErrorKind::Range, "Invalid array length"));
        }
        for index in 0..length as u32 {
            list.push(self.get(object, Key::index(index))?);
        }
        Ok(list)
    }

    /// Returns the length of an array-like object.
    ///
    /// # Errors
    ///
    /// Fails when reading it does.
    pub fn length_of(&self, object: Obj) -> Result<f64> {
        if let Some(data) = Self::array_data(&object) {
            return Ok(data.length.get().into());
        }
        let length = self.get(object, self.state.keys.length)?;
        self.to_length(length)
    }

    /// Returns a value as a length: a whole number from 0 to 2^53 - 1.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be turned into a number.
    pub fn to_length(&self, value: Value) -> Result<f64> {
        Ok(self.to_integer(value)?.clamp(0.0, 9_007_199_254_740_991.0))
    }

    /// Makes an array of values, which nothing else has to keep alive.
    pub fn new_array(&self, values: &[Value]) -> Obj {
        self.heap.pause(|| {
            let data = ArrayData {
                length: std::cell::Cell::new(values.len() as u32),
                is_writable: std::cell::Cell::new(true),
            };
            let shape = self.root_shape(Some(self.proto(Proto::Array)));
            let array = Object::with(self, Kind::Array, shape, data);
            array.reserve_dense(self, values.len());
            for value in values {
                array.push_dense(self, *value);
            }
            array
        })
    }

    /// Makes an array of values that are made one after the other.
    pub fn array_of(&self, values: impl Iterator<Item = Value>) -> Obj {
        let mut all = gc::List::new(&self.heap);
        for value in values {
            all.push(value);
        }
        self.new_array(&all)
    }
    /// Returns the index a key made of text stands for.
    pub fn index_of(text: Gc<Str>) -> Option<u32> {
        parse_index(text.chars())
    }

    /// Reports whether two values are the same, telling `0` from `-0` but not
    /// `NaN` from itself.
    pub fn same_value(a: Value, b: Value) -> bool {
        if let (Some(a), Some(b)) = (a.as_number(), b.as_number()) {
            return a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan());
        }
        Self::strict_equals(a, b)
    }

    /// Stores a value to be thrown.
    pub fn throw(&self, value: Value) -> Thrown {
        self.state.exception.set(value);
        Thrown
    }
}
