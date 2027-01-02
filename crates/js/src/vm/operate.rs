//! What instructions do that is too long for the loop that runs them.

use super::{ArgumentsData, Descriptor, ErrorKind, FunctionData, Hint, Lexical, Proto, Vm};
use crate::code::{Cache, Compiled, Env, Template, method};
use crate::object::{Accessor, Obj, Object};
use crate::shape::{Attributes, Shape};
use crate::symbol::Key;
use crate::syntax::ast::FunctionKind;
use crate::value::{Kind, Result, Value};
use gc::{Gc, Marker, Trace};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

/// Marks `arguments` objects that share no variables.
pub struct IsArguments;

unsafe impl Trace for IsArguments {
    fn trace(&self, _: &mut Marker) {}
}

/// The names a `for (in)` loop goes over.
pub(super) struct Names {
    /// The object.
    object: Option<Obj>,
    /// The names.
    keys: Rc<[Key]>,
    /// The shape of the object and the state of all prototypes for which all
    /// names exist.
    known: Option<(Gc<Shape>, u32)>,
    /// How many were taken.
    at: Cell<usize>,
}

unsafe impl Trace for Names {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
        self.keys.iter().for_each(|key| key.trace(marker));
        self.known.map(|(shape, _)| shape).trace(marker);
    }
}

/// A private method that instances of a class get.
#[derive(Clone, Copy)]
pub struct PrivateMethod {
    /// The private name.
    pub key: Key,
    /// The method, or the getter or setter.
    pub function: Value,
    /// Which of them it is, as flags of [`method`].
    pub flags: u8,
}

unsafe impl Trace for PrivateMethod {
    fn trace(&self, marker: &mut Marker) {
        self.key.trace(marker);
        self.function.trace(marker);
    }
}

/// Private methods of a class.
pub type PrivateMethods = RefCell<Vec<PrivateMethod>>;

/// Returns the function data of an object known to be a compiled function.
#[inline(always)]
pub(super) fn function_data(function: &Obj) -> &FunctionData {
    debug_assert!(function.kind() == Kind::Function);
    unsafe { function.data_unchecked::<FunctionData>() }
}

impl Vm {
    /// Returns a value as an object.
    ///
    /// # Errors
    ///
    /// Fails for `undefined` and `null`.
    pub fn to_object(&self, value: Value) -> Result<Obj> {
        if let Some(object) = value.as_object() {
            return Ok(object);
        }
        if value.is_nullish() {
            let message = "Cannot convert undefined or null to object";
            return Err(self.fail(ErrorKind::Type, message));
        }
        let proto = self.lookup_start(value, self.state.keys.value_of)?;
        let kind = if value.is_string() {
            Kind::StringObject
        } else {
            Kind::Object
        };
        let shape = self.root_shape(Some(proto));
        Ok(Object::with(self, kind, shape, value))
    }

    /// Assigns to a property and notes where it is.
    pub(super) fn set_cached(
        &self,
        target: Value,
        cache: &Cache,
        value: Value,
        strict: bool,
    ) -> Result<()> {
        let key = cache.key;
        let Some(object) = target.as_object() else {
            return self.set_value(target, key, value, strict);
        };
        if object.kind() >= Kind::Proxy {
            return self.set_value(target, key, value, strict);
        }
        let before = object.shape();
        let is_new = object.find(key).is_none();
        let was_lazy = object.is_lazy();
        self.set_value(target, key, value, strict)?;
        let after = object.shape();
        if before.is_dictionary() || after.is_dictionary() || was_lazy {
            return Ok(());
        }
        let Some(place) = object.find(key) else {
            return Ok(());
        };
        if place.attributes != Attributes::ALL && (is_new || !place.attributes.is_writable())
            || place.attributes.is_accessor()
            || (is_new && (after.slot_count() != before.slot_count() + 1 || object.is_prototype()))
            || (!is_new && before != after)
        {
            return Ok(());
        }
        cache.shape.set(Some(before));
        cache.next.set(is_new.then_some(after));
        cache.holder.set(None);
        cache.slot.set(place.slot);
        cache.epoch.set(self.epoch.get());
        Ok(())
    }

    /// Reads a global variable. `is_typeof` lets a missing one be `undefined`.
    pub(super) fn get_global(&self, cache: &Cache, is_typeof: bool) -> Result {
        let realm = self.realm();
        let key = cache.key;
        let lexical = realm.lexicals.borrow().get(&key).copied();
        if let Some(lexical) = lexical {
            if lexical.value.is_empty() {
                return Err(self.fail_undeclared(key));
            }
            return Ok(lexical.value);
        }
        let global = realm.global;
        if global.is_lazy() {
            self.resolve(global, key);
        }
        if let Some(place) = global.find(key)
            && !place.attributes.is_accessor()
        {
            cache.shape.set(Some(global.shape()));
            cache.slot.set(place.slot);
            cache.epoch.set(self.epoch.get());
            return Ok(global.load(place.slot));
        }
        if self.has_property(global, key)? {
            return self.get(global, key);
        }
        if is_typeof {
            return Ok(Value::UNDEFINED);
        }
        let message = format!("{} is not defined", key.display());
        Err(self.fail(ErrorKind::Reference, &message))
    }

    /// Reports whether there is a global variable.
    pub(super) fn has_global(&self, key: Key) -> Result<bool> {
        let realm = self.realm();
        let is_lexical = realm.lexicals.borrow().contains_key(&key);
        Ok(is_lexical || self.has_property(realm.global, key)?)
    }

    /// Assigns to a global variable.
    pub(super) fn set_global(&self, key: Key, value: Value, strict: bool) -> Result<()> {
        let realm = self.realm();
        let lexical = realm.lexicals.borrow().get(&key).copied();
        if let Some(lexical) = lexical {
            if lexical.value.is_empty() {
                return Err(self.fail_undeclared(key));
            }
            if lexical.is_constant {
                return Err(self.fail_constant());
            }
            let changed = Lexical { value, ..lexical };
            realm.lexicals.borrow_mut().insert(key, changed);
            return Ok(());
        }
        let global = realm.global;
        if strict && !self.has_property(global, key)? {
            let message = format!("{} is not defined", key.display());
            return Err(self.fail(ErrorKind::Reference, &message));
        }
        self.set_value(global.into(), key, value, strict)
    }

    /// Gives a global variable its first value. `how` is explained at
    /// [`crate::code::Code::InitGlobal`].
    pub(super) fn init_global(&self, key: Key, value: Value, how: u8) -> Result<()> {
        let realm = self.realm();
        if how == 0 {
            if let Some(lexical) = realm.lexicals.borrow_mut().get_mut(&key) {
                lexical.value = value;
            }
            return Ok(());
        }
        let global = realm.global;
        if how == 3 {
            return self.set_value(global.into(), key, value, false);
        }
        let old = self.own_property(global, key)?;
        let descriptor = if old.is_none_or(|old| old.attributes.is_configurable()) {
            let attributes = Attributes::ALL.set(Attributes::CONFIGURABLE, how == 2);
            Descriptor::data(value, attributes)
        } else {
            Descriptor {
                value: Some(value),
                ..Descriptor::default()
            }
        };
        if !self.define(global, key, descriptor)? {
            let message = format!("Cannot redefine property: {}", key.display());
            return Err(self.fail(ErrorKind::Type, &message));
        }
        Ok(())
    }

    /// Fails because a variable was used before its declaration.
    pub(super) fn fail_undeclared(&self, key: Key) -> crate::value::Thrown {
        let message = format!("Cannot access '{}' before initialization", key.display());
        self.fail(ErrorKind::Reference, &message)
    }

    /// Fails because a constant was assigned to.
    pub(super) fn fail_constant(&self) -> crate::value::Thrown {
        self.fail(ErrorKind::Type, "Assignment to constant variable.")
    }

    /// Fails because something is no function, naming the source of the call.
    #[cold]
    pub(super) fn fail_call(
        &self,
        code: Gc<Compiled>,
        next: usize,
        is_new: bool,
    ) -> crate::value::Thrown {
        let script = &code.template.script;
        let from = code.offset(next.saturating_sub(1) as u32) as usize;
        let rest = script.source.get(from..).unwrap_or_default();
        let is_part = |byte: &u8| byte.is_ascii_alphanumeric() || b"_$.#".contains(byte);
        let rest = match rest.strip_prefix(b"new ") {
            Some(after) if is_new => after,
            _ => rest,
        };
        let length = rest.iter().take_while(|byte| is_part(byte)).count();
        let own = String::from_utf8_lossy(&rest[..length]);
        let before = script.source.get(..from).unwrap_or_default();
        let name = format!("{}{own}", owner_text(before));
        let name = if name.is_empty() { "The value" } else { &name };
        let what = if is_new { "constructor" } else { "function" };
        self.fail(ErrorKind::Type, &format!("{name} is not a {what}"))
    }

    /// Returns the key a private name or other key in a register stands for.
    #[inline]
    pub(super) fn private_key(name: Value) -> Key {
        unsafe { Key::symbol(name.cast()) }
    }

    /// Reads a private field, method or getter.
    pub(super) fn get_private(&self, value: Value, name: Value) -> Result {
        let key = Self::private_key(name);
        let place = value
            .as_object()
            .and_then(|object| Some((object, object.find(key)?)));
        let Some((object, place)) = place else {
            let message = format!(
                "Cannot read private member {} from an object whose class did not declare it",
                key.display()
            );
            return Err(self.fail(ErrorKind::Type, &message));
        };
        let found = object.load(place.slot);
        if !place.attributes.is_accessor() {
            return Ok(found);
        }
        let getter = unsafe { found.cast::<Accessor>() }.getter;
        if getter.is_undefined() {
            let message = format!("'{}' was defined without a getter", key.display());
            return Err(self.fail(ErrorKind::Type, &message));
        }
        self.call(getter, value, &[])
    }

    /// Assigns to a private field or setter.
    pub(super) fn set_private(&self, target: Value, name: Value, value: Value) -> Result<()> {
        let key = Self::private_key(name);
        let place = target
            .as_object()
            .and_then(|object| Some((object, object.find(key)?)));
        let Some((object, place)) = place else {
            let message = format!(
                "Cannot write private member {} to an object whose class did not declare it",
                key.display()
            );
            return Err(self.fail(ErrorKind::Type, &message));
        };
        if place.attributes.is_accessor() {
            let setter = unsafe { object.load(place.slot).cast::<Accessor>() }.setter;
            if setter.is_undefined() {
                let message = format!("'{}' was defined without a setter", key.display());
                return Err(self.fail(ErrorKind::Type, &message));
            }
            return self.call(setter, target, &[value]).map(drop);
        }
        if !place.attributes.is_writable() {
            let message = format!("Private method '{}' is not writable", key.display());
            return Err(self.fail(ErrorKind::Type, &message));
        }
        object.store(place.slot, value);
        Ok(())
    }

    /// Adds a private field or method to an object.
    pub(super) fn add_private(
        &self,
        object: Obj,
        key: Key,
        value: Value,
        attributes: Attributes,
    ) -> Result<()> {
        if object.find(key).is_some() {
            let message = "Cannot initialize private members twice on the same object";
            return Err(self.fail(ErrorKind::Type, message));
        }
        if !object.is_extensible() {
            let message = "Cannot define a private member on an object that is not extensible";
            return Err(self.fail(ErrorKind::Type, message));
        }
        self.complete(object);
        object.add(self, key, value, attributes);
        Ok(())
    }

    /// Defines a method, getter or setter of an object or class.
    pub(super) fn define_method(
        &self,
        object: Obj,
        name: Value,
        function: Value,
        flags: u8,
    ) -> Result<()> {
        let is_instance = flags & method::INSTANCE != 0;
        let home = if is_instance {
            self.get(object, self.state.keys.prototype)?.as_object()
        } else {
            Some(object)
        };
        if let Some(function) = function.as_object() {
            function_data(&function).home.set(home);
        }
        let key = self.to_key(name)?;
        let entry = PrivateMethod {
            key,
            function,
            flags,
        };
        if is_instance {
            function_data(&object).methods.borrow_mut().push(entry);
            return Ok(());
        }
        if key.is_private() {
            return self.add_private_method(object, entry);
        }
        let enumerable = Some(flags & method::ENUMERABLE != 0);
        let mut descriptor = Descriptor {
            enumerable,
            configurable: Some(true),
            ..Descriptor::default()
        };
        match flags & (method::GETTER | method::SETTER) {
            method::GETTER => descriptor.getter = Some(function),
            method::SETTER => descriptor.setter = Some(function),
            _ => {
                descriptor.value = Some(function);
                descriptor.writable = Some(true);
            }
        }
        self.define_or_fail(object, key, descriptor)
    }

    /// Defines a property and fails if that is not possible.
    ///
    /// # Errors
    ///
    /// Fails when the object does not allow it.
    pub fn define_or_fail(&self, object: Obj, key: Key, wanted: Descriptor) -> Result<()> {
        if self.define(object, key, wanted)? {
            return Ok(());
        }
        let message = format!("Cannot redefine property: {}", key.display());
        Err(self.fail(ErrorKind::Type, &message))
    }

    /// Gives an object a private method. A getter and setter with the same name
    /// become one property.
    fn add_private_method(&self, object: Obj, entry: PrivateMethod) -> Result<()> {
        let (getter, setter) = match entry.flags & (method::GETTER | method::SETTER) {
            method::GETTER => (entry.function, Value::UNDEFINED),
            method::SETTER => (Value::UNDEFINED, entry.function),
            _ => return self.add_private(object, entry.key, entry.function, Attributes::NONE),
        };
        let old = object
            .find(entry.key)
            .filter(|place| place.attributes.is_accessor());
        if let Some(place) = old {
            let pair = unsafe { object.load(place.slot).cast::<Accessor>() };
            let is_missing = if getter.is_undefined() {
                pair.setter.is_undefined()
            } else {
                pair.getter.is_undefined()
            };
            if is_missing {
                let pick = |new: Value, old| if new.is_undefined() { old } else { new };
                let pair =
                    Accessor::new(self, pick(getter, pair.getter), pick(setter, pair.setter));
                object.store(place.slot, Value::cell(pair));
                return Ok(());
            }
        }
        let pair = Value::cell(Accessor::new(self, getter, setter));
        self.add_private(object, entry.key, pair, Attributes::ACCESSOR)
    }

    /// Runs the initializers of a class for a new instance.
    pub(super) fn run_fields(&self, class: Obj, instance: Value) -> Result<()> {
        if class.kind() != Kind::Function {
            return Ok(());
        }
        let data = function_data(&class);
        if let Some(object) = instance.as_object() {
            let count = data.methods.borrow().len();
            for at in 0..count {
                let entry = data.methods.borrow()[at];
                self.add_private_method(object, entry)?;
            }
        }
        if let Some(fields) = data.fields.get() {
            self.call(fields.into(), instance, &[])?;
        }
        Ok(())
    }

    /// Makes a class and its prototype.
    pub(super) fn new_class(
        &self,
        template: Gc<Template>,
        env: Option<Gc<Env>>,
        heritage: Option<Value>,
    ) -> Result<(Obj, Obj)> {
        let mut proto_parent = Some(self.proto(Proto::Object));
        let mut class_parent = self.proto(Proto::Function);
        if let Some(heritage) = heritage {
            if heritage.is_null() {
                proto_parent = None;
            } else {
                let parent = heritage
                    .as_object()
                    .filter(|parent| parent.is_constructor());
                let Some(parent) = parent else {
                    let message = "Class extends value is not a constructor or null";
                    return Err(self.fail(ErrorKind::Type, message));
                };
                let proto = self.get(parent, self.state.keys.prototype)?;
                if !proto.is_object() && !proto.is_null() {
                    let message = "Class extends value does not have a valid prototype property";
                    return Err(self.fail(ErrorKind::Type, message));
                }
                proto_parent = proto.as_object();
                class_parent = parent;
            }
        }
        let keys = &self.state.keys;
        let proto = Object::plain(self, self.root_shape(proto_parent), 4);
        let class = self.new_function(template, env);
        self.complete_function(class);
        class.set_proto(self, Some(class_parent));
        class.add(self, keys.prototype, proto.into(), Attributes::NONE);
        proto.add(self, keys.constructor, class.into(), Attributes::HIDDEN);
        function_data(&class).home.set(Some(proto));
        Ok((class, proto))
    }

    /// Gives a function the name of a key, after `get` or `set` as flags of
    /// [`method`] say.
    pub(super) fn set_name(&self, function: Obj, name: Value, prefix: u8) -> Result<()> {
        let key = self.to_key(name)?;
        let mut text = match key.as_symbol() {
            Some(symbol) if !key.is_private() => match symbol.description {
                Some(text) => {
                    let open = self.concat(self.text("[").as_string().unwrap_or(text), text)?;
                    self.concat(open, self.to_str(self.text("]"))?)?
                }
                None => self.to_str(self.text(""))?,
            },
            Some(symbol) => symbol.description.unwrap_or(self.to_str(self.text(""))?),
            None => self.to_str(key.to_value(&self.heap))?,
        };
        let prefix = match prefix {
            method::GETTER => "get ",
            method::SETTER => "set ",
            _ => "",
        };
        if !prefix.is_empty() {
            text = self.concat(self.to_str(self.text(prefix))?, text)?;
        }
        let is_class = function_data(&function).template.kind != FunctionKind::Normal;
        let own = self.own_ordinary(function, self.state.keys.name);
        if is_class
            && own.is_some_and(|own| own.value.as_string().is_none_or(|own| !own.is_empty()))
        {
            return Ok(());
        }
        let descriptor = Descriptor::data(text.into(), Attributes::CONFIGURABLE);
        self.define_or_fail(function, self.state.keys.name, descriptor)
    }

    /// Copies the enumerable properties of a value except those with some keys.
    pub(super) fn copy_properties(
        &self,
        target: Obj,
        source: Value,
        except: Option<Obj>,
    ) -> Result<()> {
        if source.is_nullish() {
            return Ok(());
        }
        let source = self.to_object(source)?;
        let mut hidden = gc::List::new(&self.heap);
        if let Some(except) = except {
            for key in except.dense() {
                hidden.push(self.to_key(*key)?);
            }
        }
        if self.copy_plainly(target, source, false, |key| hidden.contains(&key)) {
            return Ok(());
        }
        let keys = self.own_keys(source)?;
        for key in keys.iter().filter(|key| !hidden.contains(key)) {
            let Some(property) = self.own_property(source, *key)? else {
                continue;
            };
            if property.attributes.is_enumerable() {
                let value = if source.kind() == Kind::Proxy {
                    self.get(source, *key)?
                } else {
                    self.read_property(property, source.into())?
                };
                self.define(target, *key, Descriptor::data(value, Attributes::ALL))?;
            }
        }
        Ok(())
    }

    /// Applies `instanceof`.
    ///
    /// # Errors
    ///
    /// Fails when the right side cannot be asked.
    pub fn instance_of(&self, value: Value, class: Value) -> Result<bool> {
        let Some(target) = class.as_object() else {
            let message = "Right-hand side of 'instanceof' is not an object";
            return Err(self.fail(ErrorKind::Type, message));
        };
        if let Some(method) = self.get_method(class, self.state.keys.has_instance)? {
            return Ok(Self::to_bool(self.call(method, class, &[value])?));
        }
        if !target.is_callable() {
            let message = "Right-hand side of 'instanceof' is not callable";
            return Err(self.fail(ErrorKind::Type, message));
        }
        self.has_instance(target, value)
    }

    /// Reports whether the prototype of a function is among those of a value.
    ///
    /// # Errors
    ///
    /// Fails when the function has no prototype.
    pub fn has_instance(&self, class: Obj, value: Value) -> Result<bool> {
        if let Some(bound) = class.data::<super::BoundData>() {
            return self.instance_of(value, bound.target.into());
        }
        let Some(object) = value.as_object() else {
            return Ok(false);
        };
        let proto = self.get(class, self.state.keys.prototype)?;
        let Some(proto) = proto.as_object() else {
            let message = "Function has non-object prototype in instanceof check";
            return Err(self.fail(ErrorKind::Type, message));
        };
        let mut next = self.proto_of(object)?;
        while let Some(object) = next {
            if object == proto {
                return Ok(true);
            }
            next = self.proto_of(object)?;
        }
        Ok(false)
    }

    /// Returns the iterator of a value and its method `next`.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be iterated over.
    pub fn get_iterator(&self, value: Value) -> Result<(Value, Value)> {
        let method = self.get_method(value, self.state.keys.iterator)?;
        let Some(method) = method else {
            let message = format!("{} is not iterable", Self::type_name(value));
            return Err(self.fail(ErrorKind::Type, &message));
        };
        let iterator = self.call(method, value, &[])?;
        let Some(object) = iterator.as_object() else {
            let message = "Result of the Symbol.iterator method is not an object";
            return Err(self.fail(ErrorKind::Type, message));
        };
        Ok((iterator, self.get(object, self.state.keys.next)?))
    }

    /// Returns the next value of an iterator, or nothing at the end.
    ///
    /// # Errors
    ///
    /// Fails when the iterator does.
    pub fn next_value(&self, iterator: Value, next: Value) -> Result<Option<Value>> {
        if let Some(stepped) = self.step(iterator, next) {
            return stepped;
        }
        let result = self.call(next, iterator, &[])?;
        let result = self.iterator_result(result)?;
        if Self::to_bool(self.get(result, self.state.keys.done)?) {
            return Ok(None);
        }
        self.get(result, self.state.keys.value).map(Some)
    }

    /// Returns what `next` returned, which must be an object.
    pub(crate) fn iterator_result(&self, result: Value) -> Result<Obj> {
        result.as_object().ok_or_else(|| {
            let message = "Iterator result is not an object";
            self.fail(ErrorKind::Type, message)
        })
    }

    /// Makes `{ value, done }`.
    pub fn new_iterator_result(&self, value: Value, done: bool) -> Obj {
        let shape = self.root_shape(Some(self.proto(Proto::Object)));
        let result = Object::plain(self, shape, 2);
        result.add(self, self.state.keys.value, value, Attributes::ALL);
        result.add(self, self.state.keys.done, done.into(), Attributes::ALL);
        result
    }

    /// Closes an iterator that is not finished. With `quiet` errors are
    /// ignored.
    ///
    /// # Errors
    ///
    /// Fails when the method `return` does or returns no object.
    pub fn close_iterator(&self, iterator: Value, quiet: bool) -> Result<()> {
        let pending = self.state.exception.get();
        let close = || -> Result<()> {
            let method = self.get_method(iterator, self.state.keys.return_)?;
            let Some(method) = method else { return Ok(()) };
            let result = self.call(method, iterator, &[])?;
            self.iterator_result(result).map(drop)
        };
        let result = close();
        if quiet {
            self.state.exception.set(pending);
            return Ok(());
        }
        result
    }

    /// Finds the names a `for (in)` loop goes over.
    pub(super) fn new_names(&self, value: Value) -> Result {
        let mut names = Names {
            object: None,
            keys: Rc::default(),
            known: None,
            at: Cell::new(0),
        };
        if !value.is_nullish() {
            let start = self.to_object(value)?;
            names.object = Some(start);
            let listed = self.known_names(start);
            let mut is_known = listed.is_some();
            let mut keys: gc::List<Key> = gc::List::new(&self.heap);
            names.keys = match listed {
                Some(listed) => listed,
                None => {
                    self.visible_names(start, &mut keys)?;
                    let listed = Rc::from(keys.as_slice());
                    is_known = self.keep_names(start, &listed);
                    listed
                }
            };
            names.known = is_known.then(|| (start.shape(), self.epoch.get()));
            let result = Object::with(self, Kind::Object, self.bare_shape, names);
            std::hint::black_box(start);
            return Ok(result.into());
        }
        Ok(Object::with(self, Kind::Object, self.bare_shape, names).into())
    }

    /// Adds the names of the properties of an object and its prototypes that
    /// loops see to `keys`. Names are only compared with those of objects before
    /// where that matters, as prototypes seldom have any that loops see.
    fn visible_names(&self, start: Obj, keys: &mut gc::List<'_, Key>) -> Result<()> {
        let mut passed: gc::List<Key> = gc::List::new(&self.heap);
        let mut seen: HashSet<Key> = HashSet::new();
        let mut counted = 0;
        let mut next = Some(start);
        while let Some(object) = next {
            let is_plain = object.kind() < Kind::Proxy;
            let is_first = passed.is_empty();
            let mut is_new = |key: Key| {
                seen.extend(passed[counted..].iter().copied());
                counted = passed.len();
                seen.insert(key)
            };
            let own = self.own_keys(object)?;
            for key in own.iter().filter(|key| key.as_symbol().is_none()) {
                if !is_plain && !is_new(*key) {
                    continue;
                }
                let property = self.own_property(object, *key)?;
                if property.is_some_and(|own| own.attributes.is_enumerable())
                    && (!is_plain || is_first || is_new(*key))
                {
                    keys.push(*key);
                }
            }
            next = self.proto_of(object)?;
            if next.is_some() {
                passed.extend(own.iter().copied());
            }
        }
        Ok(())
    }

    /// Returns the next name of a `for (in)` loop that still exists.
    pub(super) fn next_name(&self, names: Value) -> Result<Option<Value>> {
        let holder = names.as_object();
        let names = holder.as_ref().and_then(|holder| holder.data::<Names>());
        let Some((names, object)) = names.and_then(|names| Some((names, names.object?))) else {
            return Ok(None);
        };
        while let Some(key) = names.keys.get(names.at.get()) {
            names.at.set(names.at.get() + 1);
            if names.known == Some((object.shape(), self.epoch.get()))
                || self.has_property(object, *key)?
            {
                return Ok(Some(key.to_value(&self.heap)));
            }
        }
        Ok(None)
    }

    /// Makes the `arguments` object, which may share variables with the
    /// function.
    pub(super) fn new_arguments(
        &self,
        args: &[Value],
        callee: Option<Obj>,
        shared: Option<ArgumentsData>,
    ) -> Obj {
        let shape = self.root_shape(Some(self.proto(Proto::Object)));
        let object = match shared {
            Some(shared) => Object::with(self, Kind::Arguments, shape, shared),
            None => Object::with(self, Kind::Object, shape, IsArguments),
        };
        let keys = &self.state.keys;
        object.add(self, keys.length, args.len().into(), Attributes::HIDDEN);
        if let Some(callee) = callee {
            object.add(self, keys.callee, callee.into(), Attributes::HIDDEN);
        } else {
            let thrower = self.realm().thrower.get();
            let pair = Value::cell(Accessor::new(self, thrower, thrower));
            object.add(self, keys.callee, pair, Attributes::ACCESSOR);
        }
        let array = self.proto(Proto::Array);
        if let Some(values) = array.find(keys.iterator) {
            let values = array.load(values.slot);
            object.add(self, keys.iterator, values, Attributes::HIDDEN);
        }
        object.reserve_dense(self, args.len());
        for value in args {
            object.push_dense(self, *value);
        }
        object
    }

    /// Returns the object handed to the function of a tagged template.
    pub(super) fn template_object(&self, code: Gc<Compiled>, number: usize) -> Value {
        let parts = &code.parts[number];
        if parts.object.get().is_object() {
            return parts.object.get();
        }
        let raw = self.new_array(&parts.raw);
        let cooked = self.new_array(&parts.cooked);
        self.freeze(raw);
        let raw_key = self.state.keys.raw;
        cooked.add(self, raw_key, raw.into(), Attributes::NONE);
        self.freeze(cooked);
        parts.object.set(cooked.into());
        cooked.into()
    }

    /// Makes an object of the engine impossible to change.
    pub fn freeze(&self, object: Obj) {
        self.complete(object);
        let mut places = Vec::new();
        object.shape().each(|key, place| places.push((key, place)));
        for (key, place) in places.into_iter().filter(|(key, _)| !key.is_private()) {
            let mut attributes = place.attributes.without(Attributes::CONFIGURABLE);
            if !attributes.is_accessor() {
                attributes = attributes.without(Attributes::WRITABLE);
            }
            object.change(self, key, attributes);
        }
        if object.kind() == Kind::Array
            && let Some(data) = object.data::<crate::object::ArrayData>()
        {
            data.is_writable.set(false);
        }
        object.seal_elements(self, true);
        object.prevent_extensions(self);
    }

    /// Reports whether the object of a `with` has a variable.
    pub(super) fn has_binding(&self, object: Value, key: Key) -> Result<bool> {
        let Some(object) = object.as_object() else {
            return Ok(false);
        };
        if !self.has_property(object, key)? {
            return Ok(false);
        }
        let hidden = self.get(object, self.state.keys.unscopables)?;
        let Some(hidden) = hidden.as_object() else {
            return Ok(true);
        };
        Ok(!Self::to_bool(self.get(hidden, key)?))
    }

    /// Returns a value as the key of a property as programs see it.
    pub(super) fn key_value(&self, value: Value) -> Result {
        if value.is_int() || value.is_string() || value.is_symbol() {
            return Ok(value);
        }
        let primitive = self.to_primitive(value, Hint::String)?;
        if primitive.is_symbol() {
            return Ok(primitive);
        }
        self.to_str(primitive).map(Value::from)
    }
}

/// Returns the source of what a method is called on, with the dot, given the
/// source before the name of the method. Arguments are left out.
fn owner_text(before: &[u8]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut rest = before;
    while let Some(owner) = rest.strip_suffix(b".") {
        parts.push(".".to_owned());
        rest = owner.trim_ascii_end();
        if let Some(chained) = rest.strip_suffix(b"?") {
            parts.push("?".to_owned());
            rest = chained;
        }
        while let Some(last @ (b')' | b']')) = rest.last() {
            let mut depth = 0;
            let start = rest.iter().rposition(|byte| {
                match byte {
                    b')' | b']' => depth += 1,
                    b'(' | b'[' => depth -= 1,
                    _ => {}
                }
                depth == 0
            });
            let Some(start) = start else {
                return "(intermediate value).".to_owned();
            };
            parts.push(if *last == b')' { "(...)" } else { "[...]" }.to_owned());
            rest = &rest[..start];
        }
        let is_part = |byte: &u8| byte.is_ascii_alphanumeric() || b"_$#".contains(byte);
        let length = rest.iter().rev().take_while(|byte| is_part(byte)).count();
        let (left, name) = rest.split_at(rest.len() - length);
        if name.is_empty() {
            parts.push("(intermediate value)".to_owned());
            break;
        }
        parts.push(String::from_utf8_lossy(name).into_owned());
        rest = left;
    }
    parts.reverse();
    parts.concat()
}
