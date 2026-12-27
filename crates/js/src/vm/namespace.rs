//! The object `import * as` gives: the exports of a module.

use super::{Descriptor, Module, Property, Vm};
use crate::code::Env;
use crate::object::Obj;
use crate::shape::Attributes;
use crate::symbol::Key;
use crate::value::{Result, Value};
use dom::FastMap;
use gc::{Gc, Marker, Trace};
use std::cell::OnceCell;

/// The exports of a namespace.
#[derive(Default)]
struct Exports {
    /// Their names in order.
    names: Vec<Key>,
    /// What they stand for.
    places: FastMap<Key, Export>,
}

/// The data of a namespace.
pub struct NamespaceData {
    /// The exports, once all are known.
    exports: OnceCell<Exports>,
    /// The module to evaluate when the namespace is used.
    deferred: Option<Gc<Module>>,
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
        self.deferred.trace(marker);
        let Some(exports) = self.exports.get() else {
            return;
        };
        exports.names.trace(marker);
        for export in exports.places.values() {
            match export {
                Export::Variable(env, _) => env.trace(marker),
                Export::Namespace(object) => object.trace(marker),
            }
        }
    }
}

impl NamespaceData {
    /// Makes a namespace whose exports are added later.
    pub(super) fn new(deferred: Option<Gc<Module>>) -> NamespaceData {
        NamespaceData {
            exports: OnceCell::new(),
            deferred,
        }
    }

    /// Adds the exports, sorted by name.
    pub(super) fn fill(&self, exports: Vec<(Key, Export)>) {
        let _ = self.exports.set(Exports {
            names: exports.iter().map(|(key, _)| *key).collect(),
            places: exports.into_iter().collect(),
        });
    }

    /// Finds an export.
    fn find(&self, key: Key) -> Option<Export> {
        self.exports.get()?.places.get(&key).copied()
    }
}

/// Returns the data of an object known to be a namespace.
fn data(object: &Obj) -> &NamespaceData {
    unsafe { object.data_unchecked::<NamespaceData>() }
}

impl Vm {
    /// Evaluates the module of a deferred namespace unless the key is one that
    /// cannot be an export.
    fn touch_namespace(&self, object: Obj, key: Option<Key>) -> Result<()> {
        let Some(module) = data(&object).deferred else {
            return Ok(());
        };
        let is_export =
            key.is_none_or(|key| key.as_symbol().is_none() && key != self.state.keys.then);
        if is_export {
            self.evaluate_now(module)?;
        }
        Ok(())
    }

    /// Reports whether a namespace has a property.
    ///
    /// # Errors
    ///
    /// Fails when evaluating the module does.
    pub(super) fn namespace_has(&self, object: Obj, key: Key) -> Result<bool> {
        self.touch_namespace(object, Some(key))?;
        Ok(data(&object).find(key).is_some() || self.own_ordinary(object, key).is_some())
    }

    /// Returns a property of a namespace.
    ///
    /// # Errors
    ///
    /// Fails when the variable is not declared yet.
    pub(super) fn namespace_own(&self, object: Obj, key: Key) -> Result<Option<Property>> {
        self.touch_namespace(object, Some(key))?;
        let value = match data(&object).find(key) {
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
        if data(&object).find(key).is_none() {
            return Ok(Self::may_change(own, &wanted));
        }
        Ok(wanted.configurable != Some(true)
            && wanted.enumerable != Some(false)
            && !wanted.is_accessor()
            && wanted.writable != Some(false)
            && wanted.value.is_none_or(same_value))
    }

    /// Adds the names of all exports to keys.
    ///
    /// # Errors
    ///
    /// Fails when evaluating the module does.
    pub(super) fn namespace_keys(&self, object: Obj, keys: &mut gc::List<'_, Key>) -> Result<()> {
        self.touch_namespace(object, None)?;
        if let Some(exports) = data(&object).exports.get() {
            keys.extend_from_slice(&exports.names);
        }
        Ok(())
    }
}
