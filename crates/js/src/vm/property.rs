//! Reading, writing, defining and deleting properties.

use super::{ErrorKind, Proto, Vm};
use crate::object::{Accessor, ArrayData, Obj};
use crate::shape::Attributes;
use crate::string::Str;
use crate::symbol::{Key, parse_index};
use crate::value::{Kind, Result, Thrown, Value};
use gc::Gc;

/// A property an object has.
#[derive(Clone, Copy, Debug)]
pub struct Property {
    /// The value, or an [`Accessor`] as the attributes say.
    pub value: Value,
    /// The attributes.
    pub attributes: Attributes,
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

    /// Reports whether it is about a getter or setter.
    pub fn is_accessor(&self) -> bool {
        self.getter.is_some() || self.setter.is_some()
    }

    /// Reports whether it is about a value.
    pub fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }

    /// Returns the attributes the property gets, given those it has.
    fn attributes(&self, old: Attributes) -> Attributes {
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

    /// Returns a property of the object itself.
    pub fn own_property(&self, object: Obj, key: Key) -> Option<Property> {
        let keys = &self.state.keys;
        if object.is_lazy() && [keys.length, keys.name, keys.prototype].contains(&key) {
            self.complete_function(object);
        }
        if let Some(index) = key.as_index() {
            if object.kind() == Kind::StringObject
                && let Some(string) = object.data::<Value>().and_then(|value| value.as_string())
                && (index as usize) < string.len()
            {
                let at = index as usize;
                return Some(Property {
                    value: Str::substring(&self.heap, string, at, at + 1).into(),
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

    /// Returns a property of the object or its prototypes.
    pub fn find_property(&self, object: Obj, key: Key) -> Option<Property> {
        let mut next = Some(object);
        while let Some(object) = next {
            if let Some(property) = self.own_property(object, key) {
                return Some(property);
            }
            next = object.proto();
        }
        None
    }

    /// Reports whether the object or its prototypes have a property.
    pub fn has_property(&self, object: Obj, key: Key) -> bool {
        self.find_property(object, key).is_some()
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
        match self.find_property(object, key) {
            Some(property) => self.read_property(property, object.into()),
            None => Ok(Value::UNDEFINED),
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
                return Ok(Str::substring(&self.heap, string, at, at + 1).into());
            }
        }
        let start = self.lookup_start(value, key)?;
        match self.find_property(start, key) {
            Some(property) => self.read_property(property, value),
            None => Ok(Value::UNDEFINED),
        }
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
        if let Some(property) = self.find_property(object, key) {
            if property.attributes.is_accessor() {
                let setter = unsafe { property.value.cast::<Accessor>() }.setter;
                if setter.is_undefined() {
                    return Ok(false);
                }
                self.call(setter, receiver, &[value])?;
                return Ok(true);
            }
            if !property.attributes.is_writable() {
                return Ok(false);
            }
        }
        let Some(target) = receiver.as_object() else {
            return Ok(false);
        };
        let descriptor = match self.own_property(target, key) {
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
        if key == self.state.keys.length && object.kind() == Kind::Array {
            return self.define_length(object, wanted);
        }
        let old = self.own_property(object, key);
        let Some(old) = old else {
            return Ok(self.add_property(object, key, wanted));
        };
        if !self.may_change(old, &wanted) {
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
        }
        Ok(true)
    }

    /// Reports whether an existing property may be changed as wanted.
    fn may_change(&self, old: Property, wanted: &Descriptor) -> bool {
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
        self.complete_function(object);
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
    pub fn delete(&self, object: Obj, key: Key) -> bool {
        let Some(property) = self.own_property(object, key) else {
            return true;
        };
        if !property.attributes.is_configurable() {
            return false;
        }
        match key.as_index() {
            Some(index) => object.remove_element(self, index),
            None => object.remove(self, key),
        }
        true
    }

    /// Returns the keys of an object's own properties in the order the language
    /// wants: indexes, strings, symbols. Private names are left out.
    pub fn own_keys(&self, object: Obj) -> gc::List<'_, Key> {
        self.complete_function(object);
        let mut keys = gc::List::new(&self.heap);
        let string = object
            .data::<Value>()
            .filter(|_| object.kind() == Kind::StringObject)
            .and_then(|value| value.as_string());
        if let Some(string) = string {
            keys.extend((0..string.len() as u32).map(Key::index));
        }
        object.each_element(|index, _| keys.push(Key::index(index)));
        if string.is_some() || object.kind() == Kind::Array {
            keys.push(self.state.keys.length);
        }
        let mut symbols = Vec::new();
        object.shape().each(|key, _| match key.as_symbol() {
            None => keys.push(key),
            Some(_) if key.is_private() => {}
            Some(_) => symbols.push(key),
        });
        keys.extend(symbols);
        keys
    }

    /// Makes an array of values.
    pub fn new_array(&self, values: &[Value]) -> Obj {
        let data = ArrayData {
            length: std::cell::Cell::new(values.len() as u32),
            is_writable: std::cell::Cell::new(true),
        };
        let shape = self.root_shape(Some(self.proto(Proto::Array)));
        let array = crate::object::Object::with(self, Kind::Array, shape, data);
        array.reserve_dense(self, values.len());
        for value in values {
            array.push_dense(self, *value);
        }
        array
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
