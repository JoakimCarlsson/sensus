//! The object `import * as` gives: the exports of a module.

use super::{Descriptor, Property, Vm};
use crate::code::Env;
use crate::object::Obj;
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Result, Value};
use gc::{Gc, Marker, Trace};

/// The data of a namespace.
pub struct NamespaceData {
    /// The exports sorted by name, each with the environment and slot of its
    /// variable. Slot numbers of namespaces do not exist; they have the object.
    pub exports: Vec<(Key, Export)>,
}

/// What an exported name stands for.
#[derive(Clone, Copy)]
pub enum Export {
    /// A variable of a module.
    Variable(Gc<Env>, u32),
    /// The namespace of another module.
    Namespace(Obj),
}

unsafe impl Trace for NamespaceData {
    fn trace(&self, marker: &mut Marker) {
        for (key, export) in &self.exports {
            key.trace(marker);
            match export {
                Export::Variable(env, _) => env.trace(marker),
                Export::Namespace(object) => object.trace(marker),
            }
        }
    }
}

impl Vm {
    /// Finds an export.
    fn export(object: Obj, key: Key) -> Option<Export> {
        let data = unsafe { object.data_unchecked::<NamespaceData>() };
        let found = data.exports.iter().find(|(name, _)| *name == key);
        found.map(|(_, export)| *export)
    }

    /// Reports whether a namespace has a property.
    pub(super) fn namespace_has(&self, object: Obj, key: Key) -> bool {
        Self::export(object, key).is_some() || self.own_ordinary(object, key).is_some()
    }

    /// Returns a property of a namespace.
    ///
    /// # Errors
    ///
    /// Fails when the variable is not declared yet.
    pub(super) fn namespace_own(&self, object: Obj, key: Key) -> Result<Option<Property>> {
        let value = match Self::export(object, key) {
            None => return Ok(self.own_ordinary(object, key)),
            Some(Export::Namespace(other)) => other.into(),
            Some(Export::Variable(env, slot)) => env.load(slot),
        };
        if value.is_empty() {
            return Err(self.fail_undeclared(key));
        }
        Ok(Some(Property {
            value,
            attributes: Attributes::ENUMERABLE.with(Attributes::WRITABLE),
        }))
    }

    /// Defines a property of a namespace, which works only if it stays the
    /// same.
    ///
    /// # Errors
    ///
    /// Fails when the variable is not declared yet.
    pub(super) fn namespace_define(
        &self,
        object: Obj,
        key: Key,
        wanted: Descriptor,
    ) -> Result<bool> {
        let Some(own) = self.namespace_own(object, key)? else {
            return Ok(false);
        };
        let same_value = |value: Value| Self::same_value(value, own.value);
        if Self::export(object, key).is_none() {
            return Ok(Self::may_change(own, &wanted));
        }
        Ok(wanted.configurable != Some(true)
            && wanted.enumerable != Some(false)
            && !wanted.is_accessor()
            && wanted.writable != Some(false)
            && wanted.value.is_none_or(same_value))
    }

    /// Adds the names of all exports to keys.
    pub(super) fn namespace_keys(&self, object: Obj, keys: &mut gc::List<'_, Key>) {
        let data = unsafe { object.data_unchecked::<NamespaceData>() };
        keys.extend(data.exports.iter().map(|(key, _)| *key));
    }
}
