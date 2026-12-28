//! Objects of the platform as programs see them.

use crate::exotic::Rules;
use crate::idl::Interface;
use gc::{Marker, Trace};
use js::object::{Obj, Object};
use js::value::{Kind, Value};
use std::cell::{Cell, Ref, RefCell, RefMut};

use crate::event::Listener;

/// What is rarely there: listeners and values that are always the same.
#[derive(Default)]
pub struct Extras {
    /// What listens to events of the object.
    pub listeners: Vec<Listener>,
    /// Values made once, by name.
    kept: Vec<(&'static str, Value)>,
}

/// The start of the data of all objects of the platform.
pub struct Head {
    /// The interface.
    pub interface: Cell<Interface>,
    /// Where properties come from that the object does not store.
    pub rules: Cell<Option<&'static Rules>>,
    /// What is rarely there.
    extras: RefCell<Option<Box<Extras>>>,
}

impl Head {
    /// Makes the head of an object with an interface.
    pub fn new(interface: Interface) -> Head {
        Head {
            interface: Cell::new(interface),
            rules: Cell::new(None),
            extras: RefCell::new(None),
        }
    }

    /// Returns a value that was kept under a name.
    pub fn kept(&self, name: &str) -> Option<Value> {
        let extras = self.extras.borrow();
        let kept = &extras.as_ref()?.kept;
        kept.iter()
            .find(|(known, _)| *known == name)
            .map(|(_, value)| *value)
    }

    /// Keeps a value under a name.
    pub fn keep(&self, name: &'static str, value: Value) {
        let mut extras = self.extras_mut();
        match extras.kept.iter_mut().find(|(known, _)| *known == name) {
            Some((_, old)) => *old = value,
            None => extras.kept.push((name, value)),
        }
    }

    /// Forgets the value kept under a name.
    pub fn forget(&self, name: &str) {
        self.extras_mut().kept.retain(|(known, _)| *known != name);
    }

    /// Returns the listeners, if there are any.
    pub fn listeners(&self) -> Option<Ref<'_, Vec<Listener>>> {
        let extras = Ref::filter_map(self.extras.borrow(), |extras| {
            extras.as_ref().map(|extras| &extras.listeners)
        });
        extras.ok()
    }

    /// Returns what is rarely there, to be changed.
    pub fn extras_mut(&self) -> RefMut<'_, Extras> {
        RefMut::map(self.extras.borrow_mut(), |extras| {
            &mut **extras.get_or_insert_default()
        })
    }
}

unsafe impl Trace for Head {
    fn trace(&self, marker: &mut Marker) {
        if let Some(extras) = &*self.extras.borrow() {
            extras
                .listeners
                .iter()
                .for_each(|listener| listener.trace(marker));
            extras
                .kept
                .iter()
                .for_each(|(_, value)| value.trace(marker));
        }
    }
}

/// The data of an object of the platform.
#[repr(C)]
pub struct Platform<T> {
    /// What all have.
    pub head: Head,
    /// What only some have.
    pub data: T,
}

unsafe impl<T: Trace> Trace for Platform<T> {
    fn trace(&self, marker: &mut Marker) {
        self.head.trace(marker);
        self.data.trace(marker);
    }
}

/// Returns the head of an object of the platform.
#[inline]
pub fn head(object: &Obj) -> Option<&Head> {
    matches!(object.kind(), Kind::Platform | Kind::Host)
        .then(|| unsafe { object.data_unchecked::<Head>() })
}

/// Returns the data of an object of the platform if it is a `T`.
#[inline]
pub fn data<T: Trace>(object: &Obj) -> Option<&T> {
    let object: &Object = object;
    object.data::<Platform<T>>().map(|platform| &platform.data)
}

/// Reports whether an object has an interface or one that inherits from it.
#[inline]
pub fn is_a(object: Obj, interface: Interface) -> bool {
    head(&object).is_some_and(|head| head.interface.get().is(interface))
}
