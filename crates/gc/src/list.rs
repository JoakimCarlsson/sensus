//! A growable list whose contents stay alive while the list does.

use crate::{Heap, Trace};
use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};

/// The type-erased form in which the heap keeps track of a list.
pub(crate) type Tracer = unsafe fn(*const (), &mut crate::Marker);

/// A vector of heap references for use in native code.
///
/// Unlike a plain `Vec`, whose contents the conservative stack scan cannot see,
/// a list is registered with its heap until it is dropped.
pub struct List<'h, T: Trace> {
    /// The heap the list is registered with.
    heap: &'h Heap,
    /// The contents, boxed so that their address survives moving the list.
    items: Box<UnsafeCell<Vec<T>>>,
}

impl<'h, T: Trace> List<'h, T> {
    /// Creates an empty list registered with `heap`.
    pub fn new(heap: &'h Heap) -> Self {
        Self::from_vec(heap, Vec::new())
    }

    /// Registers the contents of `items` with `heap`.
    pub fn from_vec(heap: &'h Heap, items: Vec<T>) -> Self {
        let items = Box::new(UnsafeCell::new(items));
        heap.add_list(items.get() as *const (), trace_items::<T>);
        List { heap, items }
    }

    /// Unregisters the list and returns its contents.
    pub fn into_vec(self) -> Vec<T> {
        std::mem::take(unsafe { &mut *self.items.get() })
    }
}

/// Traces the vector behind a list.
///
/// # Safety
///
/// `items` must point to a live `Vec<T>`.
unsafe fn trace_items<T: Trace>(items: *const (), marker: &mut crate::Marker) {
    unsafe { &*items.cast::<Vec<T>>() }.trace(marker);
}

impl<T: Trace> Drop for List<'_, T> {
    fn drop(&mut self) {
        self.heap.remove_list(self.items.get() as *const ());
    }
}

impl<T: Trace> Deref for List<'_, T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Vec<T> {
        unsafe { &*self.items.get() }
    }
}

impl<T: Trace> DerefMut for List<'_, T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        unsafe { &mut *self.items.get() }
    }
}
