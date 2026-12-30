//! What the host of the engine does for objects of its own.

use super::{Descriptor, Property, Realm, Vm};
use crate::builtins::Waiting;
use crate::object::{Obj, Object};
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use gc::{Gc, List, Marker, Trace};
use std::cell::Cell;

/// Functions of the host.
pub struct Hooks {
    /// Adds a property to a lazy object that has it but does not store it yet.
    pub resolve: fn(&Vm, Obj, Key),
    /// Adds all such properties.
    pub resolve_all: fn(&Vm, Obj),
    /// Returns a property of a [`Kind::Host`] object.
    pub own: fn(&Vm, Obj, Key) -> Result<Option<Property>>,
    /// Fails if a property of a [`Kind::Host`] object that has no getter must
    /// not be read as `undefined`.
    pub read_blind: fn(&Vm, Obj) -> Result<()>,
    /// Assigns to a property of a [`Kind::Host`] object. Returns whether the
    /// property is one of the host's.
    pub set: fn(&Vm, Obj, Key, Value) -> Result<bool>,
    /// Defines a property of a [`Kind::Host`] object.
    pub define: fn(&Vm, Obj, Key, Descriptor) -> Result<bool>,
    /// Deletes a property of a [`Kind::Host`] object.
    pub delete: fn(&Vm, Obj, Key) -> Result<bool>,
    /// Reports whether the prototype of an object of the host never changes.
    pub is_fixed: fn(&Vm, Obj) -> bool,
    /// Adds the keys of the host to those of a [`Kind::Host`] object.
    pub keys: fn(&Vm, Obj, &mut List<'_, Key>) -> Result<()>,
    /// Returns what the current realm may see of the global object of another.
    pub enter: fn(&Vm, Obj, Obj) -> Result<Obj>,
    /// Fails if the current realm may not run a text as a program.
    pub compile: fn(&Vm) -> Result<()>,
}

/// The data of an object that stands for a global object, which may change.
pub struct OuterData {
    /// The global object.
    pub global: Cell<Obj>,
}

unsafe impl Trace for OuterData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

impl Vm {
    /// Makes an object that stands for a global object.
    pub fn new_outer(&self, global: Obj) -> Obj {
        let data = OuterData {
            global: Cell::new(global),
        };
        Object::with(self, Kind::Outer, self.bare_shape, data)
    }

    /// Returns the global object another object stands for, or that object.
    ///
    /// # Errors
    ///
    /// Fails when the realm must not touch it.
    #[inline]
    pub(super) fn reach(&self, object: Obj) -> Result<Obj> {
        if object.kind() != Kind::Outer {
            return Ok(object);
        }
        let global = unsafe { object.data_unchecked::<OuterData>() }.global.get();
        match self.hooks.get() {
            Some(hooks) if global != self.realm().global => (hooks.enter)(self, object, global),
            _ => Ok(global),
        }
    }

    /// Returns the realm of a prototype or plain global object of the library
    /// whose properties may still have to be made.
    fn home(&self, object: Obj) -> Option<Gc<Realm>> {
        if let Some(waiting) = object.data::<Waiting>() {
            return waiting.realm.get();
        }
        object.data::<Value>()?;
        let homes = self.homes.0.borrow();
        homes
            .iter()
            .find_map(|(proto, realm)| (*proto == object).then_some(*realm))
    }

    /// Asks the host whether the current realm may run a text as a program.
    ///
    /// # Errors
    ///
    /// Fails when it may not.
    pub(crate) fn check_evaluation(&self) -> Result<()> {
        match self.hooks.get() {
            Some(hooks) => (hooks.compile)(self),
            None => Ok(()),
        }
    }

    /// Stores a property a lazy object has, if it does.
    #[cold]
    pub(super) fn resolve(&self, object: Obj, key: Key) {
        if object.kind() == Kind::Function {
            let keys = &self.state.keys;
            if [keys.length, keys.name, keys.prototype].contains(&key) {
                self.complete_function(object);
            }
        } else if let Some(realm) = self.home(object) {
            if object.find(key).is_none() {
                self.install_for(object, realm, Some(key));
            }
        } else if object.find(key).is_none()
            && let Some(hooks) = self.hooks.get()
        {
            let wanted = Some((object, key));
            let before = self.resolving.replace(wanted);
            if before != wanted {
                (hooks.resolve)(self, object, key);
            }
            self.resolving.set(before);
        }
    }

    /// Stores all properties a lazy object has.
    pub(super) fn complete(&self, object: Obj) {
        if !object.is_lazy() {
            return;
        }
        if object.kind() == Kind::Function {
            return self.complete_function(object);
        }
        object.set_lazy(false);
        if let Some(realm) = self.home(object) {
            return self.install_for(object, realm, None);
        }
        if let Some(hooks) = self.hooks.get() {
            (hooks.resolve_all)(self, object);
        }
    }
}
