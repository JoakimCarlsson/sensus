//! Proxies and what the language demands of their handlers.

use super::{Descriptor, ErrorKind, Property, Vm};
use crate::object::{Accessor, Obj, Object};
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Kind, Result, Thrown, Value};
use gc::{Marker, Trace};
use std::cell::Cell;

/// The data of a proxy.
pub struct ProxyData {
    /// The object behind it and the handler, or nothing once it was revoked.
    pub parts: Cell<Option<(Obj, Obj)>>,
}

unsafe impl Trace for ProxyData {
    fn trace(&self, marker: &mut Marker) {
        self.parts.trace(marker);
    }
}

/// A trap that is there: the target, the handler and the function.
struct Trap {
    /// The object behind the proxy.
    target: Obj,
    /// The handler.
    handler: Value,
    /// The function, or nothing if the target acts itself.
    function: Option<Value>,
}

impl Vm {
    /// Makes a proxy.
    pub fn new_proxy(&self, target: Obj, handler: Obj) -> Obj {
        let data = ProxyData {
            parts: Cell::new(Some((target, handler))),
        };
        let proxy = Object::with(self, Kind::Proxy, self.bare_shape, data);
        if target.is_callable() {
            proxy.set_callable(target.is_constructor());
        }
        proxy
    }

    /// Fails because a handler broke a rule.
    #[cold]
    fn fail_trap(&self, name: &str, why: &str) -> Thrown {
        self.fail(ErrorKind::Type, &format!("'{name}' on proxy: {why}"))
    }

    /// Looks up a trap of a proxy.
    fn trap(&self, proxy: Obj, name: &str) -> Result<Trap> {
        self.check_stack()?;
        let data = unsafe { proxy.data_unchecked::<ProxyData>() };
        let Some((target, handler)) = data.parts.get() else {
            let message = format!("Cannot perform '{name}' on a proxy that has been revoked");
            return Err(self.fail(ErrorKind::Type, &message));
        };
        let function = self.get_method(handler.into(), self.key(name))?;
        Ok(Trap {
            target,
            handler: handler.into(),
            function,
        })
    }

    /// `[[GetPrototypeOf]]` of a proxy.
    pub(super) fn proxy_proto(&self, proxy: Obj) -> Result<Option<Obj>> {
        let name = "getPrototypeOf";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.proto_of(trap.target);
        };
        let proto = self.call(function, trap.handler, &[trap.target.into()])?;
        if !proto.is_object() && !proto.is_null() {
            return Err(self.fail_trap(name, "trap returned neither object nor null"));
        }
        let proto = proto.as_object();
        if !self.can_extend(trap.target)? && self.proto_of(trap.target)? != proto {
            let why = "proxy target is non-extensible but the trap did not return its \
                       actual prototype";
            return Err(self.fail_trap(name, why));
        }
        Ok(proto)
    }

    /// `[[SetPrototypeOf]]` of a proxy.
    pub(super) fn proxy_set_proto(&self, proxy: Obj, proto: Option<Obj>) -> Result<bool> {
        let name = "setPrototypeOf";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.change_proto(trap.target, proto);
        };
        let value = proto.map_or(Value::NULL, Value::from);
        let done = self.call(function, trap.handler, &[trap.target.into(), value])?;
        if !Self::to_bool(done) {
            return Ok(false);
        }
        if !self.can_extend(trap.target)? && self.proto_of(trap.target)? != proto {
            let why = "trap returned truish for setting a new prototype on the \
                       non-extensible proxy target";
            return Err(self.fail_trap(name, why));
        }
        Ok(true)
    }

    /// `[[IsExtensible]]` of a proxy.
    pub(super) fn proxy_can_extend(&self, proxy: Obj) -> Result<bool> {
        let name = "isExtensible";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.can_extend(trap.target);
        };
        let result = Self::to_bool(self.call(function, trap.handler, &[trap.target.into()])?);
        if result != self.can_extend(trap.target)? {
            let why = "trap result does not reflect extensibility of proxy target";
            return Err(self.fail_trap(name, why));
        }
        Ok(result)
    }

    /// `[[PreventExtensions]]` of a proxy.
    pub(super) fn proxy_close(&self, proxy: Obj) -> Result<bool> {
        let name = "preventExtensions";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.close_object(trap.target);
        };
        let result = Self::to_bool(self.call(function, trap.handler, &[trap.target.into()])?);
        if result && self.can_extend(trap.target)? {
            let why = "trap returned truish but the proxy target is extensible";
            return Err(self.fail_trap(name, why));
        }
        Ok(result)
    }

    /// `[[GetOwnProperty]]` of a proxy.
    pub(super) fn proxy_own(&self, proxy: Obj, key: Key) -> Result<Option<Property>> {
        let name = "getOwnPropertyDescriptor";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.own_property(trap.target, key);
        };
        let list = [trap.target.into(), key.to_value(&self.heap)];
        let result = self.call(function, trap.handler, &list)?;
        let known = self.own_property(trap.target, key)?;
        let Some(object) = result.as_object() else {
            if !result.is_undefined() {
                let why = "trap returned neither object nor undefined";
                return Err(self.fail_trap(name, why));
            }
            let Some(known) = known else { return Ok(None) };
            if !known.attributes.is_configurable() || !self.can_extend(trap.target)? {
                let why = "trap returned undefined for a property that must exist";
                return Err(self.fail_trap(name, why));
            }
            return Ok(None);
        };
        let can_extend = self.can_extend(trap.target)?;
        let wanted = self.to_descriptor(object)?;
        let property = self.property_from(&wanted);
        let full = Descriptor::from_property(property);
        let fits = match known {
            None => can_extend,
            Some(known) => Self::may_change(known, &full),
        };
        if !fits {
            let why = "trap returned a descriptor that is incompatible with the existing \
                       property in the proxy target";
            return Err(self.fail_trap(name, why));
        }
        if !property.attributes.is_configurable() {
            let is_fixed = known.is_some_and(|known| {
                let was_writable = known.attributes.is_writable();
                !known.attributes.is_configurable()
                    && (!was_writable || wanted.writable != Some(false))
            });
            if !is_fixed {
                let why = "trap reported non-configurability for a property that is either \
                           non-existent or configurable in the proxy target";
                return Err(self.fail_trap(name, why));
            }
        }
        Ok(Some(property))
    }

    /// `[[DefineOwnProperty]]` of a proxy.
    pub(super) fn proxy_define(&self, proxy: Obj, key: Key, wanted: Descriptor) -> Result<bool> {
        let name = "defineProperty";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.define(trap.target, key, wanted);
        };
        let object = self.from_descriptor(&wanted);
        let list = [trap.target.into(), key.to_value(&self.heap), object.into()];
        if !Self::to_bool(self.call(function, trap.handler, &list)?) {
            return Ok(false);
        }
        let known = self.own_property(trap.target, key)?;
        let can_extend = self.can_extend(trap.target)?;
        let is_fixed = wanted.configurable == Some(false);
        let fits = match known {
            None => can_extend && !is_fixed,
            Some(known) => {
                let attributes = known.attributes;
                let hides_change = !attributes.is_accessor()
                    && !attributes.is_configurable()
                    && attributes.is_writable()
                    && wanted.writable == Some(false);
                Self::may_change(known, &wanted)
                    && !(is_fixed && attributes.is_configurable())
                    && !hides_change
            }
        };
        if !fits {
            let why = "trap returned truish for a property that is incompatible with the \
                       proxy target";
            return Err(self.fail_trap(name, why));
        }
        Ok(true)
    }

    /// `[[HasProperty]]` of a proxy.
    pub(super) fn proxy_has(&self, proxy: Obj, key: Key) -> Result<bool> {
        let name = "has";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.has_property(trap.target, key);
        };
        let list = [trap.target.into(), key.to_value(&self.heap)];
        let result = Self::to_bool(self.call(function, trap.handler, &list)?);
        if !result
            && let Some(known) = self.own_property(trap.target, key)?
            && (!known.attributes.is_configurable() || !self.can_extend(trap.target)?)
        {
            let why = "trap returned falsish for a property that must exist";
            return Err(self.fail_trap(name, why));
        }
        Ok(result)
    }

    /// `[[Get]]` of a proxy.
    pub(super) fn proxy_get(&self, proxy: Obj, key: Key, receiver: Value) -> Result {
        let name = "get";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.get_from(trap.target, key, receiver);
        };
        let list = [trap.target.into(), key.to_value(&self.heap), receiver];
        let result = self.call(function, trap.handler, &list)?;
        if let Some(known) = self.own_property(trap.target, key)?
            && !known.attributes.is_configurable()
        {
            let is_wrong = if known.attributes.is_accessor() {
                let getter = unsafe { known.value.cast::<Accessor>() }.getter;
                getter.is_undefined() && !result.is_undefined()
            } else {
                !known.attributes.is_writable() && !Self::same_value(known.value, result)
            };
            if is_wrong {
                let why = "property is read-only and non-configurable on the proxy target but \
                           the proxy did not return its actual value";
                return Err(self.fail_trap(name, why));
            }
        }
        Ok(result)
    }

    /// `[[Set]]` of a proxy.
    pub(super) fn proxy_set(
        &self,
        proxy: Obj,
        key: Key,
        value: Value,
        receiver: Value,
    ) -> Result<bool> {
        let name = "set";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.set(trap.target, key, value, receiver);
        };
        let list = [
            trap.target.into(),
            key.to_value(&self.heap),
            value,
            receiver,
        ];
        if !Self::to_bool(self.call(function, trap.handler, &list)?) {
            return Ok(false);
        }
        if let Some(known) = self.own_property(trap.target, key)?
            && !known.attributes.is_configurable()
        {
            let is_wrong = if known.attributes.is_accessor() {
                unsafe { known.value.cast::<Accessor>() }
                    .setter
                    .is_undefined()
            } else {
                !known.attributes.is_writable() && !Self::same_value(known.value, value)
            };
            if is_wrong {
                let why = "trap returned truish for a property that cannot be changed in the \
                           proxy target";
                return Err(self.fail_trap(name, why));
            }
        }
        Ok(true)
    }

    /// `[[Delete]]` of a proxy.
    pub(super) fn proxy_delete(&self, proxy: Obj, key: Key) -> Result<bool> {
        let name = "deleteProperty";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.delete(trap.target, key);
        };
        let list = [trap.target.into(), key.to_value(&self.heap)];
        if !Self::to_bool(self.call(function, trap.handler, &list)?) {
            return Ok(false);
        }
        if let Some(known) = self.own_property(trap.target, key)?
            && (!known.attributes.is_configurable() || !self.can_extend(trap.target)?)
        {
            let why = "trap returned truish for a property that must exist";
            return Err(self.fail_trap(name, why));
        }
        Ok(true)
    }

    /// `[[OwnPropertyKeys]]` of a proxy.
    pub(super) fn proxy_keys(&self, proxy: Obj) -> Result<gc::List<'_, Key>> {
        let name = "ownKeys";
        let trap = self.trap(proxy, name)?;
        let Some(function) = trap.function else {
            return self.own_keys(trap.target);
        };
        let result = self.call(function, trap.handler, &[trap.target.into()])?;
        let Some(result) = result.as_object() else {
            return Err(self.fail_trap(name, "trap returned something that is no object"));
        };
        let mut keys = gc::List::new(&self.heap);
        let mut seen = std::collections::HashSet::new();
        for value in self.list_of(result)?.iter() {
            if !value.is_string() && !value.is_symbol() {
                let why = "trap result has an entry that is neither string nor symbol";
                return Err(self.fail_trap(name, why));
            }
            let key = self.to_key(*value)?;
            if !seen.insert(key) {
                return Err(self.fail_trap(name, "trap returned duplicate entries"));
            }
            keys.push(key);
        }
        let can_extend = self.can_extend(trap.target)?;
        let known = self.own_keys(trap.target)?;
        for key in known.iter() {
            let own = self.own_property(trap.target, *key)?;
            let is_needed = !can_extend || own.is_some_and(|own| !own.attributes.is_configurable());
            if is_needed && !seen.contains(key) {
                let why = format!("trap result did not include '{}'", key.display());
                return Err(self.fail_trap(name, &why));
            }
        }
        if !can_extend && keys.len() != known.len() {
            let why = "trap returned extra keys but proxy target is non-extensible";
            return Err(self.fail_trap(name, why));
        }
        Ok(keys)
    }

    /// Calls a proxy, with `new` unless `new_target` is `undefined`.
    pub(super) fn proxy_call(
        &self,
        proxy: Obj,
        this: Value,
        list: &[Value],
        new_target: Value,
    ) -> Result {
        let is_new = !new_target.is_undefined();
        let name = if is_new { "construct" } else { "apply" };
        let trap = self.trap(proxy, name)?;
        let target = trap.target.into();
        let Some(function) = trap.function else {
            if is_new {
                return self.construct(target, list, new_target);
            }
            return self.call(target, this, list);
        };
        let array = self.new_array(list).into();
        if !is_new {
            return self.call(function, trap.handler, &[target, this, array]);
        }
        let result = self.call(function, trap.handler, &[target, array, new_target])?;
        if !result.is_object() {
            return Err(self.fail_trap(name, "trap returned something that is no object"));
        }
        Ok(result)
    }

    /// Returns the property a descriptor makes on an object without it.
    fn property_from(&self, wanted: &Descriptor) -> Property {
        let attributes = wanted.attributes(Attributes::NONE);
        let value = if attributes.is_accessor() {
            let getter = wanted.getter.unwrap_or(Value::UNDEFINED);
            let setter = wanted.setter.unwrap_or(Value::UNDEFINED);
            Value::cell(Accessor::new(self, getter, setter))
        } else {
            wanted.value.unwrap_or(Value::UNDEFINED)
        };
        Property { value, attributes }
    }
}
