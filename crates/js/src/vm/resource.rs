//! Resources declared by `using` and disposing of them.

use super::{ErrorKind, Proto, Vm};
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::value::{Kind, Result, Value};
use gc::{Marker, Trace};
use std::cell::{Cell, RefCell};

/// A resource.
#[derive(Clone, Copy)]
struct Resource {
    /// What is disposed of.
    value: Value,
    /// The method that does it, or `undefined` for a missing resource that is
    /// only waited for.
    method: Value,
    /// Whether the result is waited for.
    is_async: bool,
    /// Whether the result of the method is ignored, because it is not meant for
    /// `await using`.
    ignores_result: bool,
}

/// The resources of a block.
#[derive(Default)]
struct Resources {
    /// Those not disposed of yet, the last one first to go.
    list: RefCell<Vec<Resource>>,
    /// Whether a missing resource still has to be waited for.
    must_wait: Cell<bool>,
    /// Whether anything was waited for.
    has_waited: Cell<bool>,
}

unsafe impl Trace for Resources {
    fn trace(&self, marker: &mut Marker) {
        for resource in &*self.list.borrow() {
            resource.value.trace(marker);
            resource.method.trace(marker);
        }
    }
}

impl Vm {
    /// Makes an empty list of resources.
    pub(crate) fn new_resources(&self) -> Value {
        let data = Resources::default();
        Object::with(self, Kind::Object, self.bare_shape, data).into()
    }

    /// Adds a function to a list that is called without a value.
    pub(crate) fn add_disposer(&self, list: Value, method: Value, is_async: bool) {
        if let Some(list) = list.as_object() {
            let resources = unsafe { list.data_unchecked::<Resources>() };
            resources.list.borrow_mut().push(Resource {
                value: Value::UNDEFINED,
                method,
                is_async,
                ignores_result: false,
            });
        }
    }

    /// Adds a resource to a list, which is made for the first one. Returns the
    /// list.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be disposed of.
    pub(crate) fn add_resource(&self, list: Value, value: Value, is_async: bool) -> Result {
        let list: Obj = match list.as_object() {
            Some(list) => list,
            None => {
                let data = Resources::default();
                Object::with(self, Kind::Object, self.bare_shape, data)
            }
        };
        let mut resource = Resource {
            value,
            method: Value::UNDEFINED,
            is_async,
            ignores_result: false,
        };
        if value.is_nullish() {
            if !is_async {
                return Ok(list.into());
            }
        } else {
            if !value.is_object() {
                let message = "The value of a 'using' declaration must be an object or null";
                return Err(self.fail(ErrorKind::Type, message));
            }
            let keys = &self.state.keys;
            let mut method = None;
            if is_async {
                method = self.get_method(value, keys.async_dispose)?;
            }
            if method.is_none() {
                method = self.get_method(value, keys.dispose)?;
                resource.ignores_result = is_async;
            }
            let Some(method) = method else {
                let message = "The value of a 'using' declaration has no dispose method";
                return Err(self.fail(ErrorKind::Type, message));
            };
            resource.method = method;
        }
        let resources = unsafe { list.data_unchecked::<Resources>() };
        resources.list.borrow_mut().push(resource);
        Ok(list.into())
    }

    /// Disposes of the last resources of a list until there is something to
    /// wait for, which is returned. `error` is the error to throw at the end,
    /// or empty.
    pub(crate) fn dispose_next(&self, list: Value, error: &mut Value) -> Option<Value> {
        let list = list.as_object()?;
        let resources = unsafe { list.data_unchecked::<Resources>() };
        let must_wait = || {
            let must = resources.must_wait.replace(false) && !resources.has_waited.get();
            must.then_some(Value::UNDEFINED)
        };
        loop {
            let last = resources.list.borrow_mut().pop();
            let Some(resource) = last else {
                return must_wait();
            };
            if !resource.is_async && resources.must_wait.get() {
                let wait = must_wait();
                if wait.is_some() {
                    resources.list.borrow_mut().push(resource);
                    return wait;
                }
            }
            if resource.method.is_undefined() {
                resources.must_wait.set(true);
                continue;
            }
            let result = self.call(resource.method, resource.value, &[]);
            if resource.is_async && (result.is_ok() || resource.ignores_result) {
                resources.has_waited.set(true);
                return Some(match result {
                    Ok(_) if resource.ignores_result => Value::UNDEFINED,
                    Ok(value) => value,
                    Err(_) => {
                        let promise = self.new_promise();
                        let thrown = self.take_exception();
                        self.reject_promise(promise, thrown);
                        promise.into()
                    }
                });
            }
            if result.is_err() {
                let thrown = self.take_exception();
                self.suppress(error, thrown);
            }
        }
    }

    /// Replaces the error of a block by a later one that remembers it.
    pub(crate) fn suppress(&self, error: &mut Value, later: Value) {
        if error.is_empty() {
            *error = later;
            return;
        }
        let combined = self.new_plain(Proto::SuppressedError);
        let message = self.text("An error was suppressed during disposal");
        let hidden = Attributes::HIDDEN;
        self.put(combined, self.state.keys.message, message, hidden);
        self.put(combined, self.key("error"), later, hidden);
        self.put(combined, self.key("suppressed"), *error, hidden);
        *error = combined.into();
    }
}
