//! Objects: where their properties and elements are stored.

use crate::shape::{Attributes, Place, Shape};
use crate::symbol::Key;
use crate::value::{Kind, Value};
use crate::vm::Vm;
use gc::{AnyGc, Gc, Marker, Trace};
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error, realloc};
use std::cell::Cell;
use std::collections::BTreeMap;

/// No properties can be added.
const SEALED_SHAPE: u8 = 1;
/// The object is the prototype of another one, so that caches may depend on
/// its shape.
const PROTOTYPE: u8 = 2;
/// The elements are in a [`Sparse`].
const SPARSE: u8 = 4;
/// Elements cannot be deleted.
const SEALED_ELEMENTS: u8 = 8;
/// Elements cannot be changed.
const FROZEN_ELEMENTS: u8 = 16;
/// The object can be called.
const CALLABLE: u8 = 32;
/// The object can be called with `new`.
const CONSTRUCTOR: u8 = 64;
/// Properties of a function that every one has are not stored yet.
const LAZY: u8 = 128;

/// Elements that are far apart or have attributes of their own.
pub type Sparse = BTreeMap<u32, (Value, Attributes)>;

/// The start of every object on the heap.
#[repr(C)]
pub struct Object {
    /// What kind of object it is.
    kind: Kind,
    /// Several switches.
    flags: Cell<u8>,
    /// Number of slots behind this structure.
    inline: u8,
    /// Binary logarithm of the number of slots elsewhere, or 0 for none.
    room: Cell<u8>,
    /// Number of dense elements.
    dense: Cell<u32>,
    /// The layout of its properties.
    shape: Cell<Gc<Shape>>,
    /// Slots that do not fit behind this structure.
    slots: Cell<*mut Value>,
    /// The first dense element, or the [`Sparse`].
    elements: Cell<*mut Value>,
}

/// A pointer to an object.
pub type Obj = Gc<Object>;

/// An object with data only the engine sees.
#[repr(C)]
pub struct With<T> {
    /// The object.
    pub object: Object,
    /// The data.
    pub data: T,
}

/// The data of arrays.
pub struct ArrayData {
    /// The value of `length`.
    pub length: Cell<u32>,
    /// Whether `length` can be changed.
    pub is_writable: Cell<bool>,
}

unsafe impl Trace for ArrayData {
    fn trace(&self, _: &mut Marker) {}
}

/// Tells objects from other cells of the heap.
pub const OBJECT: u8 = 1;

/// A getter and setter.
#[repr(C)]
pub struct Accessor {
    /// Always [`Kind::Accessor`].
    kind: Kind,
    /// The getter or `undefined`.
    pub getter: Value,
    /// The setter or `undefined`.
    pub setter: Value,
}

impl Accessor {
    /// Makes a pair of functions; either may be `undefined`.
    pub fn new(vm: &Vm, getter: Value, setter: Value) -> Gc<Accessor> {
        vm.heap.alloc(Accessor {
            kind: Kind::Accessor,
            getter,
            setter,
        })
    }
}

unsafe impl Trace for Accessor {
    fn trace(&self, marker: &mut Marker) {
        self.getter.trace(marker);
        self.setter.trace(marker);
    }
}

/// Bytes in front of dense elements, which hold their capacity.
const HEAD: usize = 8;

/// Returns the memory layout of values with a head.
fn layout(capacity: usize, head: usize) -> Layout {
    unsafe { Layout::from_size_align_unchecked(head + capacity * size_of::<Value>(), 8) }
}

/// Moves values to memory with another capacity.
///
/// # Safety
///
/// `old` must be null or come from this function with the same `head` and the
/// given old capacity.
unsafe fn resize(old: *mut Value, before: usize, after: usize, head: usize) -> *mut Value {
    let wanted = layout(after, head);
    let start = unsafe {
        if old.is_null() {
            alloc(wanted)
        } else {
            realloc(
                old.cast::<u8>().sub(head),
                layout(before, head),
                wanted.size(),
            )
        }
    };
    if start.is_null() {
        handle_alloc_error(wanted);
    }
    unsafe { start.add(head).cast() }
}

impl Object {
    /// Fills in an object without properties.
    pub fn new(kind: Kind, shape: Gc<Shape>, inline: u8) -> Object {
        Object {
            kind,
            flags: Cell::new(0),
            inline,
            room: Cell::new(0),
            dense: Cell::new(0),
            shape: Cell::new(shape),
            slots: Cell::new(std::ptr::null_mut()),
            elements: Cell::new(std::ptr::null_mut()),
        }
    }

    /// Fills in an object that never has properties. The shape must be a
    /// dictionary that only such objects have.
    pub fn sealed(shape: Gc<Shape>) -> Object {
        let object = Object::new(Kind::Object, shape, 0);
        object.set_flag(SEALED_SHAPE);
        object
    }

    /// Makes a plain object with room for some properties.
    #[inline]
    pub fn plain(vm: &Vm, shape: Gc<Shape>, inline: u8) -> Obj {
        let object = Object::new(Kind::Object, shape, inline);
        vm.heap
            .alloc_extra(object, usize::from(inline) * size_of::<Value>())
    }

    /// Makes a plain object whose properties have the given values. The shape
    /// must have as many slots.
    #[inline]
    pub fn filled(vm: &Vm, shape: Gc<Shape>, values: &[Value]) -> Obj {
        let object = Object::plain(vm, vm.bare_shape, values.len() as u8);
        unsafe {
            let slots = object.as_ptr().add(1).cast::<Value>();
            slots.copy_from_nonoverlapping(values.as_ptr(), values.len());
        }
        object.shape.set(shape);
        object
    }

    /// Makes an object with data.
    pub fn with<T: Trace>(vm: &Vm, kind: Kind, shape: Gc<Shape>, data: T) -> Obj {
        let object = Object::new(kind, shape, 0);
        let cell = vm.heap.alloc(With { object, data });
        unsafe { Gc::from_ptr(cell.as_ptr().cast()) }
    }

    /// Reports whether it has no data.
    pub fn is_plain(&self) -> bool {
        let this: *const Object = self;
        let cell = unsafe { AnyGc::from_ptr(this.cast_mut().cast()) };
        cell.downcast::<Object>().is_some()
    }

    /// Returns the data if it is a `T`.
    #[inline]
    pub fn data<T: Trace>(&self) -> Option<&T> {
        let this: *const Object = self;
        let cell = unsafe { AnyGc::from_ptr(this.cast_mut().cast()) };
        let cell = cell.downcast::<With<T>>()?;
        Some(unsafe { &(*cell.as_ptr()).data })
    }

    /// Returns the data.
    ///
    /// # Safety
    ///
    /// The object must have been made with a `T`.
    #[inline(always)]
    pub unsafe fn data_unchecked<T>(&self) -> &T {
        let this: *const Object = self;
        unsafe { &(*this.cast::<With<T>>()).data }
    }

    /// Returns the kind.
    #[inline(always)]
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Returns the shape.
    #[inline(always)]
    pub fn shape(&self) -> Gc<Shape> {
        self.shape.get()
    }

    /// Returns the prototype as it is stored.
    #[inline(always)]
    pub fn proto(&self) -> Option<Obj> {
        self.shape.get().proto
    }

    /// Reports whether a switch is on.
    #[inline(always)]
    fn has_flag(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    /// Turns a switch on.
    #[inline(always)]
    fn set_flag(&self, flag: u8) {
        self.flags.set(self.flags.get() | flag);
    }

    /// Reports whether the object can be called.
    #[inline(always)]
    pub fn is_callable(&self) -> bool {
        self.has_flag(CALLABLE)
    }

    /// Reports whether the object can be called with `new`.
    #[inline(always)]
    pub fn is_constructor(&self) -> bool {
        self.has_flag(CONSTRUCTOR)
    }

    /// Makes the object one that can be called, perhaps also with `new`.
    pub fn set_callable(&self, is_constructor: bool) {
        self.set_flag(CALLABLE);
        if is_constructor {
            self.set_flag(CONSTRUCTOR);
        }
    }

    /// Reports whether the properties every function has are not stored yet.
    #[inline(always)]
    pub fn is_lazy(&self) -> bool {
        self.has_flag(LAZY)
    }

    /// Notes whether the properties every function has are not stored yet.
    pub fn set_lazy(&self, lazy: bool) {
        if lazy {
            self.set_flag(LAZY);
        } else {
            self.flags.set(self.flags.get() & !LAZY);
        }
    }

    /// Reports whether properties can be added.
    #[inline(always)]
    pub fn is_extensible(&self) -> bool {
        !self.has_flag(SEALED_SHAPE)
    }

    /// Forbids adding properties. The object gets a shape of its own, so that
    /// caches for adding properties to others do not apply to it.
    pub fn prevent_extensions(&self, vm: &Vm) {
        if self.is_extensible() {
            self.make_dictionary(vm);
            self.set_flag(SEALED_SHAPE);
            self.note_change(vm);
        }
    }

    /// Notes that the object is a prototype.
    pub fn set_prototype(&self) {
        self.set_flag(PROTOTYPE);
    }

    /// Reports whether the object is a prototype.
    #[inline(always)]
    pub fn is_prototype(&self) -> bool {
        self.has_flag(PROTOTYPE)
    }

    /// Tells caches that they may be wrong if they depend on this object.
    #[inline(always)]
    pub(crate) fn note_change(&self, vm: &Vm) {
        if self.has_flag(PROTOTYPE) {
            vm.epoch.set(vm.epoch.get().wrapping_add(1));
        }
    }

    /// Returns the address of a slot.
    #[inline(always)]
    fn slot(&self, slot: u32) -> *mut Value {
        let inline = u32::from(self.inline);
        unsafe {
            if slot < inline {
                let this: *const Object = self;
                this.add(1).cast::<Value>().cast_mut().add(slot as usize)
            } else {
                self.slots.get().add((slot - inline) as usize)
            }
        }
    }

    /// Returns the value in a slot, which must exist.
    #[inline(always)]
    pub fn load(&self, slot: u32) -> Value {
        debug_assert!(slot < self.shape().slot_count());
        unsafe { self.slot(slot).read() }
    }

    /// Puts a value into a slot, which must exist.
    #[inline(always)]
    pub fn store(&self, slot: u32, value: Value) {
        debug_assert!(slot < self.shape().slot_count());
        unsafe { self.slot(slot).write(value) };
    }

    /// Puts a value into a slot of a shape that has it or this new one, and
    /// gives the object the shape.
    #[inline(always)]
    pub fn extend(&self, shape: Gc<Shape>, slot: u32, value: Value) {
        let inline = u32::from(self.inline);
        if slot >= inline {
            let room = self.room.get();
            let capacity = if room == 0 { 0 } else { 1 << room };
            if (slot - inline) as usize >= capacity {
                self.grow_slots(capacity);
            }
        }
        unsafe { self.slot(slot).write(value) };
        self.shape.set(shape);
    }

    /// Makes room for more slots than the given number.
    #[cold]
    #[inline(never)]
    fn grow_slots(&self, capacity: usize) {
        let after = (capacity * 2).max(4);
        let slots = unsafe { resize(self.slots.get(), capacity, after, 0) };
        self.slots.set(slots);
        self.room.set(after.trailing_zeros() as u8);
    }

    /// Finds a property that is no element.
    #[inline]
    pub fn find(&self, key: Key) -> Option<Place> {
        self.shape().find(key)
    }

    /// Adds a property that is no element and does not exist.
    pub fn add(&self, vm: &Vm, key: Key, value: Value, attributes: Attributes) {
        debug_assert!(key.as_index().is_none());
        self.note_change(vm);
        let old = self.shape();
        let count = old.slot_count();
        let (shape, slot) = Shape::add(old, &vm.heap, key, attributes);
        if slot < count {
            self.shape.set(shape);
            self.store(slot, value);
        } else {
            self.extend(shape, slot, value);
        }
    }

    /// Gives the object a shape that belongs to it alone.
    fn make_dictionary(&self, vm: &Vm) {
        let shape = self.shape();
        if !shape.is_dictionary() {
            self.shape
                .set(Shape::dictionary(&vm.heap, shape, shape.proto));
        }
    }

    /// Changes the attributes of a property that is no element.
    pub fn change(&self, vm: &Vm, key: Key, attributes: Attributes) {
        self.note_change(vm);
        self.make_dictionary(vm);
        self.shape().change(key, attributes);
    }

    /// Deletes a property that is no element.
    pub fn remove(&self, vm: &Vm, key: Key) {
        self.note_change(vm);
        self.make_dictionary(vm);
        if let Some(place) = self.find(key) {
            self.store(place.slot, Value::UNDEFINED);
            self.shape().remove(key);
        }
    }

    /// Changes the prototype.
    pub fn set_proto(&self, vm: &Vm, proto: Option<Obj>) {
        let old = self.shape();
        if old.proto == proto {
            return;
        }
        self.note_change(vm);
        if let Some(proto) = proto {
            proto.set_prototype();
        }
        if old.is_dictionary() || old.count() > 32 {
            self.shape.set(Shape::dictionary(&vm.heap, old, proto));
            return;
        }
        let mut shape = vm.root_shape(proto);
        old.each(|key, place| shape = Shape::add(shape, &vm.heap, key, place.attributes).0);
        self.shape.set(shape);
    }

    /// Returns the dense elements; holes are empty.
    #[inline(always)]
    pub fn dense(&self) -> &[Value] {
        let count = self.dense.get() as usize;
        if count == 0 {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.elements.get(), count) }
    }

    /// Reports whether elements are kept in a [`Sparse`].
    #[inline(always)]
    pub fn is_sparse(&self) -> bool {
        self.has_flag(SPARSE)
    }

    /// Returns the elements that are not dense.
    #[inline]
    pub fn sparse(&self) -> Option<&Sparse> {
        self.is_sparse()
            .then(|| unsafe { &*self.elements.get().cast::<Sparse>() })
    }

    /// Lets a function change the elements that are not dense.
    fn change_sparse<R>(&self, change: impl FnOnce(&mut Sparse) -> R) -> R {
        debug_assert!(self.is_sparse());
        change(unsafe { &mut *self.elements.get().cast::<Sparse>() })
    }

    /// Returns the attributes of all dense elements.
    #[inline]
    pub fn dense_attributes(&self) -> Attributes {
        if self.has_flag(FROZEN_ELEMENTS) {
            Attributes::ENUMERABLE
        } else if self.has_flag(SEALED_ELEMENTS) {
            Attributes::ENUMERABLE.with(Attributes::WRITABLE)
        } else {
            Attributes::ALL
        }
    }

    /// Returns an element if it exists.
    #[inline]
    pub fn element(&self, index: u32) -> Option<(Value, Attributes)> {
        if let Some(value) = self.dense().get(index as usize) {
            return (!value.is_empty()).then(|| (*value, self.dense_attributes()));
        }
        self.sparse()?.get(&index).copied()
    }

    /// Changes an existing dense element in place. Returns whether that was
    /// possible.
    #[inline(always)]
    pub fn replace_dense(&self, index: u32, value: Value) -> bool {
        if index >= self.dense.get() || self.has_flag(FROZEN_ELEMENTS) {
            return false;
        }
        unsafe {
            let place = self.elements.get().add(index as usize);
            if (*place).is_empty() {
                return false;
            }
            place.write(value);
        }
        true
    }

    /// Returns how many dense elements there is room for.
    #[inline(always)]
    fn dense_capacity(&self) -> usize {
        if self.elements.get().is_null() || self.is_sparse() {
            return 0;
        }
        unsafe { self.elements.get().cast::<usize>().sub(1).read() }
    }

    /// Makes room for more dense elements.
    pub fn reserve_dense(&self, vm: &Vm, count: usize) {
        let capacity = self.dense_capacity();
        if count <= capacity || self.is_sparse() {
            return;
        }
        unsafe {
            let elements = resize(self.elements.get(), capacity, count, HEAD);
            elements.cast::<usize>().sub(1).write(count);
            self.elements.set(elements);
        }
        vm.heap
            .add_external((count - capacity) * size_of::<Value>());
    }

    /// Adds a dense element after the last one. There must not be others that
    /// are not dense.
    #[inline]
    pub fn push_dense(&self, vm: &Vm, value: Value) {
        let count = self.dense.get() as usize;
        if count == self.dense_capacity() {
            self.reserve_dense(vm, (count + count / 2).max(4));
        }
        unsafe { self.elements.get().add(count).write(value) };
        self.dense.set(count as u32 + 1);
    }

    /// Drops dense elements after the first `count`.
    pub fn truncate_dense(&self, count: usize) {
        if count < self.dense.get() as usize {
            self.dense.set(count as u32);
        }
    }

    /// Replaces `removed` dense elements from `at` on with others.
    pub fn splice_dense(&self, vm: &Vm, at: usize, removed: usize, added: &[Value]) {
        let count = self.dense.get() as usize;
        debug_assert!(at + removed <= count && !self.is_sparse());
        let after = count - removed + added.len();
        if after > self.dense_capacity() {
            self.reserve_dense(vm, after + after / 2 + 4);
        }
        unsafe {
            let place = self.elements.get().add(at);
            std::ptr::copy(
                place.add(removed),
                place.add(added.len()),
                count - at - removed,
            );
            place.copy_from(added.as_ptr(), added.len());
        }
        self.dense.set(after as u32);
    }

    /// Returns the dense elements to be changed in place.
    ///
    /// # Safety
    ///
    /// Nothing else may read or change them meanwhile, so no program may run.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn dense_mut(&self) -> &mut [Value] {
        let count = self.dense.get() as usize;
        if count == 0 {
            return &mut [];
        }
        unsafe { std::slice::from_raw_parts_mut(self.elements.get(), count) }
    }

    /// Moves all elements to a [`Sparse`].
    fn make_sparse(&self) {
        if self.is_sparse() {
            return;
        }
        let attributes = self.dense_attributes();
        let elements = (0..).zip(self.dense());
        let sparse: Sparse = elements
            .filter(|(_, value)| !value.is_empty())
            .map(|(index, value)| (index, (*value, attributes)))
            .collect();
        self.free_elements();
        self.dense.set(0);
        self.elements.set(Box::into_raw(Box::new(sparse)).cast());
        self.set_flag(SPARSE);
    }

    /// Adds an element or replaces one with its attributes. `length` is that of
    /// an array.
    pub fn put_element(
        &self,
        vm: &Vm,
        index: u32,
        value: Value,
        attributes: Attributes,
        length: u32,
    ) {
        self.note_change(vm);
        if !self.is_sparse() {
            let count = self.dense.get();
            let own = self.dense_attributes();
            if attributes == own || (count == 0 && attributes == Attributes::ALL) {
                if index < count {
                    unsafe { self.elements.get().add(index as usize).write(value) };
                    return;
                }
                let is_near = index - count < 1024 || (index < 1 << 24 && index / 8 <= count);
                if is_near || (index < length && index < 1 << 25) {
                    if index > count {
                        let wanted = (index as usize + 1).max(length.min(1 << 25) as usize);
                        self.reserve_dense(vm, wanted);
                    }
                    while self.dense.get() < index {
                        self.push_dense(vm, Value::EMPTY);
                    }
                    self.push_dense(vm, value);
                    return;
                }
            }
            self.make_sparse();
        }
        self.change_sparse(|sparse| sparse.insert(index, (value, attributes)));
        vm.heap.add_external(24);
    }

    /// Deletes an element.
    pub fn remove_element(&self, vm: &Vm, index: u32) {
        self.note_change(vm);
        if self.is_sparse() {
            self.change_sparse(|sparse| sparse.remove(&index));
            return;
        }
        let count = self.dense.get();
        if index + 1 == count {
            self.dense.set(index);
        } else if index < count {
            unsafe { self.elements.get().add(index as usize).write(Value::EMPTY) };
        }
    }

    /// Deletes elements from `length` on as far as that is allowed. Returns the
    /// length that remains.
    pub fn truncate_elements(&self, vm: &Vm, length: u32) -> u32 {
        self.note_change(vm);
        if !self.is_sparse() {
            if self.has_flag(SEALED_ELEMENTS) || self.has_flag(FROZEN_ELEMENTS) {
                let last = self.dense().iter().rposition(|value| !value.is_empty());
                return length.max(last.map_or(0, |last| last as u32 + 1));
            }
            self.truncate_dense(length as usize);
            return length;
        }
        self.change_sparse(|sparse| {
            while let Some(last) = sparse.last_entry() {
                if *last.key() < length {
                    break;
                }
                if !last.get().1.is_configurable() {
                    return last.key() + 1;
                }
                last.remove();
            }
            length
        })
    }

    /// Makes all elements impossible to delete and perhaps to change.
    pub fn seal_elements(&self, vm: &Vm, freeze: bool) {
        self.note_change(vm);
        if !self.is_sparse() {
            self.set_flag(if freeze {
                FROZEN_ELEMENTS | SEALED_ELEMENTS
            } else {
                SEALED_ELEMENTS
            });
            return;
        }
        self.change_sparse(|sparse| {
            for (_, attributes) in sparse.values_mut() {
                *attributes = attributes.without(Attributes::CONFIGURABLE);
                if freeze && !attributes.is_accessor() {
                    *attributes = attributes.without(Attributes::WRITABLE);
                }
            }
        });
    }

    /// Calls a function with the index of each element in order.
    pub fn each_element(&self, mut visit: impl FnMut(u32, Attributes)) {
        if let Some(sparse) = self.sparse() {
            for (index, (_, attributes)) in sparse {
                visit(*index, *attributes);
            }
            return;
        }
        let attributes = self.dense_attributes();
        for (index, value) in (0..).zip(self.dense()) {
            if !value.is_empty() {
                visit(index, attributes);
            }
        }
    }

    /// Reports whether there are elements.
    pub fn has_elements(&self) -> bool {
        match self.sparse() {
            Some(sparse) => !sparse.is_empty(),
            None => self.dense().iter().any(|value| !value.is_empty()),
        }
    }

    /// Releases the memory of the elements.
    fn free_elements(&self) {
        let elements = self.elements.get();
        if elements.is_null() {
            return;
        }
        unsafe {
            if self.is_sparse() {
                drop(Box::from_raw(elements.cast::<Sparse>()));
            } else {
                let capacity = self.dense_capacity();
                dealloc(elements.cast::<u8>().sub(HEAD), layout(capacity, HEAD));
            }
        }
        self.elements.set(std::ptr::null_mut());
    }
}

unsafe impl Trace for Object {
    fn tag() -> u8 {
        OBJECT
    }

    fn trace(&self, marker: &mut Marker) {
        let shape = self.shape();
        marker.mark(shape);
        for slot in 0..shape.slot_count() {
            unsafe { self.slot(slot).read() }.trace(marker);
        }
        for value in self.dense() {
            value.trace(marker);
        }
        if let Some(sparse) = self.sparse() {
            for (value, _) in sparse.values() {
                value.trace(marker);
            }
        }
    }
}

unsafe impl<T: Trace> Trace for With<T> {
    fn tag() -> u8 {
        OBJECT
    }

    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
        self.data.trace(marker);
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        self.free_elements();
        let slots = self.slots.get();
        if !slots.is_null() {
            unsafe { dealloc(slots.cast(), layout(1 << self.room.get(), 0)) };
        }
    }
}
