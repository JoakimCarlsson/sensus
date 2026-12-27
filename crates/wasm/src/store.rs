//! What modules work on once they run: instances, functions, memories, tables,
//! variables, exceptions and the structures and arrays programs make.

use crate::heap::Segment;
use crate::module::{GlobalType, Kind, MemoryType, Module, TableType};
use crate::run::Context;
use crate::strings::Builtin;
use crate::types::{Field, Shape, TypeRef, Val};
use gc::{Gc, Marker, Trace};
use js::buffer::{Block, BufferData};
use js::object::{Obj, Object};
use js::value::Value;
use js::vm::{Proto, Vm};
use std::cell::{Cell, RefCell, UnsafeCell};
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicPtr;

/// The number of bytes of a page.
pub const PAGE: u64 = 1 << 16;
/// The most pages of a memory whose addresses have 32 bits.
pub const PAGES: u64 = 1 << 16;
/// The most pages of a memory whose addresses have 64 bits.
pub const WIDE_PAGES: u64 = 1 << 18;
/// The most elements of a table.
pub const MOST_ELEMENTS: u64 = 10_000_000;
/// The most bytes of an array.
const LARGEST_ARRAY: usize = 1 << 30;

/// Returns the value of the language a reference that is not null stands for.
#[inline]
pub fn value_of(bits: u64) -> Value {
    debug_assert!(bits != 0);
    unsafe { std::mem::transmute::<u64, Value>(bits) }
}

/// Marks what a reference points to.
#[inline]
fn mark(bits: u64, marker: &mut Marker) {
    if bits != 0 {
        value_of(bits).trace(marker);
    }
}

/// A function that can be called or referred to.
pub struct Func {
    /// Its type.
    pub ty: TypeRef,
    /// The instance it belongs to, unless it is one of the host.
    pub instance: Option<Gc<Instance>>,
    /// Its number in the module.
    pub index: u32,
    /// Where the address of its compiled form is.
    pub(crate) code: *const AtomicPtr<u64>,
    /// The function of the host it calls.
    pub host: Value,
    /// The function of the engine it calls.
    pub own: Option<Builtin>,
    /// What programs see.
    pub object: Cell<Option<Obj>>,
}

unsafe impl Trace for Func {
    fn trace(&self, marker: &mut Marker) {
        self.instance.trace(marker);
        self.host.trace(marker);
        self.object.trace(marker);
    }
}

/// A variable.
pub struct Global {
    /// Its type.
    pub ty: GlobalType,
    /// Its value.
    pub slots: UnsafeCell<[u64; 2]>,
    /// What programs see.
    pub object: Cell<Option<Obj>>,
}

unsafe impl Trace for Global {
    fn trace(&self, marker: &mut Marker) {
        if matches!(self.ty.val, Val::Ref(_)) {
            mark(self.get()[0], marker);
        }
        self.object.trace(marker);
    }
}

impl Global {
    /// Makes a variable.
    pub fn new(ty: GlobalType, slots: [u64; 2]) -> Global {
        Global {
            ty,
            slots: UnsafeCell::new(slots),
            object: Cell::new(None),
        }
    }

    /// Returns the value.
    pub fn get(&self) -> [u64; 2] {
        unsafe { *self.slots.get() }
    }

    /// Changes the value.
    pub fn set(&self, slots: [u64; 2]) {
        unsafe { *self.slots.get() = slots };
    }
}

/// A table.
pub struct Table {
    /// Its type.
    pub ty: TableType,
    /// The elements.
    pub(crate) slots: UnsafeCell<Vec<u64>>,
    /// What programs see.
    pub object: Cell<Option<Obj>>,
}

unsafe impl Trace for Table {
    fn trace(&self, marker: &mut Marker) {
        unsafe { &*self.slots.get() }
            .iter()
            .for_each(|bits| mark(*bits, marker));
        self.object.trace(marker);
    }
}

impl Table {
    /// Makes a table whose elements are all the same.
    pub fn new(ty: TableType, bits: u64) -> Table {
        Table {
            ty,
            slots: UnsafeCell::new(vec![bits; ty.limits.min as usize]),
            object: Cell::new(None),
        }
    }

    /// Returns the elements.
    #[allow(clippy::mut_from_ref)]
    pub(crate) fn slots(&self) -> &mut Vec<u64> {
        unsafe { &mut *self.slots.get() }
    }

    /// Returns the number of elements.
    pub fn size(&self) -> u64 {
        self.slots().len() as u64
    }

    /// Returns an element.
    pub fn get(&self, index: u64) -> Option<u64> {
        self.slots().get(usize::try_from(index).ok()?).copied()
    }

    /// Changes an element. Returns whether it exists.
    pub fn set(&self, index: u64, bits: u64) -> bool {
        let place = usize::try_from(index).ok();
        let place = place.and_then(|index| self.slots().get_mut(index));
        place.map(|place| *place = bits).is_some()
    }

    /// Adds elements. Returns how many there were, or nothing if that is not
    /// possible.
    pub fn grow(&self, delta: u64, bits: u64) -> Option<u64> {
        let before = self.size();
        let after = before.checked_add(delta)?;
        if after > self.ty.limits.max.unwrap_or(u64::MAX).min(MOST_ELEMENTS) {
            return None;
        }
        self.slots().resize(after as usize, bits);
        Some(before)
    }
}

/// A memory.
pub struct Memory {
    /// Its type.
    pub ty: MemoryType,
    /// The bytes, which never move.
    pub block: Arc<Block>,
    /// The buffer programs see.
    pub buffer: Cell<Option<Obj>>,
    /// What programs see.
    pub object: Cell<Option<Obj>>,
}

unsafe impl Trace for Memory {
    fn trace(&self, marker: &mut Marker) {
        self.buffer.trace(marker);
        self.object.trace(marker);
    }
}

impl Memory {
    /// Makes a memory. Returns nothing if there is not enough.
    pub fn new(vm: &Vm, ty: MemoryType) -> Option<Gc<Memory>> {
        let most = if ty.limits.is_wide { WIDE_PAGES } else { PAGES };
        if ty.limits.min > most {
            return None;
        }
        let length = (ty.limits.min * PAGE) as usize;
        let capacity = (ty.limits.max.unwrap_or(most).min(most) * PAGE) as usize;
        let block = Block::reserve(length, capacity).or_else(|| Block::reserve(length, length))?;
        vm.heap.add_external(length);
        Some(Memory::around(vm, ty, Arc::new(block)))
    }

    /// Makes a memory of bytes another thread shares.
    pub fn around(vm: &Vm, ty: MemoryType, block: Arc<Block>) -> Gc<Memory> {
        vm.heap.alloc(Memory {
            ty,
            block,
            buffer: Cell::new(None),
            object: Cell::new(None),
        })
    }

    /// Returns the number of pages.
    pub fn pages(&self) -> u64 {
        self.block.len() as u64 / PAGE
    }

    /// Adds pages. Returns how many there were, or nothing if that is not
    /// possible.
    pub fn grow(&self, delta: u64) -> Option<u64> {
        loop {
            let before = self.block.len();
            let pages = (before as u64 / PAGE).checked_add(delta)?;
            let most = self.ty.limits.max.unwrap_or(WIDE_PAGES);
            if pages > most.min(WIDE_PAGES) {
                return None;
            }
            let after = (pages * PAGE) as usize;
            if !self.block.grow_from(before, after)? {
                continue;
            }
            self.refresh_buffer();
            return Some(before as u64 / PAGE);
        }
    }

    /// Lets go of the buffer after the memory grew, unless it grows with it.
    fn refresh_buffer(&self) {
        let Some(object) = self.buffer.get() else {
            return;
        };
        if let Some(data) = object.data::<BufferData>()
            && data.max.is_none()
        {
            if !data.is_shared {
                data.block.borrow_mut().take();
            }
            self.buffer.set(None);
        }
    }

    /// Returns the buffer programs see. That of a shared memory another thread
    /// made larger is replaced.
    pub fn buffer(&self, vm: &Vm) -> Obj {
        let is_current = |object: &Obj| {
            object
                .data::<BufferData>()
                .is_some_and(|data| data.max.is_some() || data.len() == self.block.len())
        };
        let buffer = self.buffer.get().filter(is_current);
        buffer.unwrap_or_else(|| self.new_buffer(vm, false))
    }

    /// Returns a buffer that grows with the memory, or one that does not.
    pub fn buffer_like(&self, vm: &Vm, grows: bool) -> Obj {
        if let Some(object) = self.buffer.get()
            && let Some(data) = object.data::<BufferData>()
        {
            if data.max.is_some() == grows {
                return object;
            }
            if !data.is_shared {
                data.block.borrow_mut().take();
            }
        }
        self.new_buffer(vm, grows)
    }

    /// Makes the buffer programs see from now on.
    fn new_buffer(&self, vm: &Vm, grows: bool) -> Obj {
        let is_shared = self.ty.is_shared;
        let block = if is_shared && !grows {
            Arc::new(Block::fixed(&self.block))
        } else {
            self.block.clone()
        };
        let most = if self.ty.limits.is_wide {
            WIDE_PAGES
        } else {
            PAGES
        };
        let max = self.ty.limits.max.unwrap_or(most).min(most) * PAGE;
        let proto = vm.proto(if is_shared {
            Proto::SharedArrayBuffer
        } else {
            Proto::ArrayBuffer
        });
        let max = grows.then_some(max as usize);
        let buffer = vm.buffer_from(proto, block, max, is_shared);
        self.buffer.set(Some(buffer));
        buffer
    }
}

/// A tag of exceptions.
pub struct Tag {
    /// The type of what they carry.
    pub ty: TypeRef,
    /// What programs see.
    pub object: Cell<Option<Obj>>,
}

unsafe impl Trace for Tag {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
    }
}

/// An exception.
pub struct Exn {
    /// Its tag.
    pub tag: Gc<Tag>,
    /// What it carries.
    pub slots: Box<[u64]>,
    /// What programs see. That of an exception with the tag of the language is
    /// what was thrown.
    pub object: Cell<Option<Obj>>,
}

unsafe impl Trace for Exn {
    fn trace(&self, marker: &mut Marker) {
        self.tag.trace(marker);
        let params = &crate::module::func(&self.tag.ty).params;
        let mut at = 0;
        for param in params {
            if matches!(param, Val::Ref(_)) {
                mark(self.slots[at], marker);
            }
            at += param.width() as usize;
        }
        self.object.trace(marker);
    }
}

/// Something that is imported or exported.
#[derive(Clone, Copy)]
pub enum Item {
    /// A function.
    Func(Gc<Func>),
    /// A table.
    Table(Gc<Table>),
    /// A memory.
    Memory(Gc<Memory>),
    /// A variable.
    Global(Gc<Global>),
    /// A tag.
    Tag(Gc<Tag>),
}

unsafe impl Trace for Item {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Item::Func(own) => own.trace(marker),
            Item::Table(own) => own.trace(marker),
            Item::Memory(own) => own.trace(marker),
            Item::Global(own) => own.trace(marker),
            Item::Tag(own) => own.trace(marker),
        }
    }
}

/// A module with what it was given.
pub struct Instance {
    /// The module.
    pub module: Arc<Module>,
    /// The functions, as far as something referred to them. Those imported are
    /// always there.
    pub(crate) funcs: Box<[Cell<Option<Gc<Func>>>]>,
    /// The tables.
    pub(crate) tables: Box<[Gc<Table>]>,
    /// The memories.
    pub(crate) memories: Box<[Gc<Memory>]>,
    /// The variables.
    pub(crate) globals: Box<[Gc<Global>]>,
    /// Where the values of the variables are.
    pub(crate) places: Box<[*mut u64]>,
    /// The tags.
    pub(crate) tags: Box<[Gc<Tag>]>,
    /// The element segments.
    pub(crate) elements: RefCell<Vec<Segment>>,
    /// Whether instructions can still use data segments.
    pub(crate) datas: RefCell<Vec<bool>>,
}

unsafe impl Trace for Instance {
    fn trace(&self, marker: &mut Marker) {
        self.funcs.iter().for_each(|own| own.trace(marker));
        self.tables.iter().for_each(|own| own.trace(marker));
        self.memories.iter().for_each(|own| own.trace(marker));
        self.globals.iter().for_each(|own| own.trace(marker));
        self.tags.iter().for_each(|own| own.trace(marker));
        for list in &*self.elements.borrow() {
            list.slots.iter().for_each(|bits| mark(*bits, marker));
        }
    }
}

/// Returns a function of an instance, which is made if nothing referred to it
/// so far.
pub fn func(vm: &Vm, instance: Gc<Instance>, index: u32) -> Gc<Func> {
    let place = &instance.funcs[index as usize];
    if let Some(own) = place.get() {
        return own;
    }
    let module = &instance.module;
    let own = vm.heap.alloc(Func {
        ty: module.funcs[index as usize],
        instance: Some(instance),
        index,
        code: &raw const module.codes[index as usize - module.imported_funcs],
        host: Value::UNDEFINED,
        own: None,
        object: Cell::new(None),
    });
    place.set(Some(own));
    own
}

impl Instance {
    /// Returns something the instance exports.
    pub fn item(this: Gc<Instance>, vm: &Vm, kind: Kind, index: u32) -> Item {
        let at = index as usize;
        match kind {
            Kind::Func => Item::Func(func(vm, this, index)),
            Kind::Table => Item::Table(this.tables[at]),
            Kind::Memory => Item::Memory(this.memories[at]),
            Kind::Global => Item::Global(this.globals[at]),
            Kind::Tag => Item::Tag(this.tags[at]),
        }
    }
}

/// A structure or array. Its fields are behind it.
#[repr(C)]
pub struct Composite {
    /// What programs see: an object without properties.
    object: ManuallyDrop<Object>,
    /// Its type.
    pub ty: TypeRef,
    /// The number of elements of an array.
    pub length: u32,
    /// Whether the fields have values.
    is_ready: Cell<bool>,
}

impl Composite {
    /// Returns the address of the fields.
    #[inline(always)]
    pub fn fields(&self) -> *mut u8 {
        let this: *const Composite = self;
        unsafe { this.add(1).cast_mut().cast() }
    }

    /// Returns how the elements of an array are stored.
    #[inline]
    pub fn element(&self) -> Field {
        match &self.ty.shape {
            Shape::Array(field) => *field,
            _ => unreachable!("only arrays have elements"),
        }
    }

    /// Notes that all fields have values.
    #[inline(always)]
    pub fn finish(&self) {
        self.is_ready.set(true);
    }
}

unsafe impl Trace for Composite {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
        if !self.is_ready.get() {
            return;
        }
        let read =
            |place: usize| unsafe { self.fields().add(place).cast::<u64>().read_unaligned() };
        match &self.ty.shape {
            Shape::Array(field) if field.storage.is_ref() => {
                (0..self.length as usize).for_each(|at| mark(read(at * 8), marker));
            }
            _ => {
                for place in &self.ty.refs {
                    mark(read(*place as usize * 4), marker);
                }
            }
        }
    }
}

/// What the host does for exceptions.
#[derive(Clone, Copy)]
pub struct Hooks {
    /// Returns the object programs see for an exception.
    pub wrap: fn(&Vm, Gc<Exn>) -> Obj,
    /// Returns the exception behind such an object.
    pub unwrap: fn(Obj) -> Option<Gc<Exn>>,
}

/// What all instances of a thread share.
pub struct Store {
    /// Where the running function is.
    pub(crate) context: UnsafeCell<Context>,
    /// What the host does.
    pub hooks: Hooks,
    /// The tag of what the language throws.
    pub tag: Gc<Tag>,
    /// The layout of structures and arrays for programs.
    shape: Gc<js::shape::Shape>,
    /// The error made for the last trap, which nothing inside can catch.
    pub(crate) last_trap: Cell<Value>,
}

impl Store {
    /// Makes the store of an engine, which must stay where it is.
    pub fn new(vm: &Vm, hooks: Hooks) -> Rc<Store> {
        let tag = vm.heap.alloc(Tag {
            ty: crate::types::define_func(&[Val::Ref(crate::types::Ref::EXTERN)], &[]),
            object: Cell::new(None),
        });
        let shape = js::shape::Shape::dictionary(&vm.heap, vm.bare_shape, None);
        let store = Rc::new(Store {
            context: UnsafeCell::new(Context::new(vm)),
            hooks,
            tag,
            shape,
            last_trap: Cell::new(Value::UNDEFINED),
        });
        let own = store.clone();
        vm.heap.add_root(move |marker| {
            own.tag.trace(marker);
            own.shape.trace(marker);
            own.last_trap.trace(marker);
        });
        let own = store.clone();
        vm.heap
            .add_words(move || unsafe { (*own.context.get()).words() });
        store
    }

    /// Makes a structure or array with room for some bytes. The caller fills it
    /// and calls [`Composite::finish`] before anything else is made.
    #[inline(never)]
    pub(crate) fn allocate(&self, vm: &Vm, ty: TypeRef, length: u32, size: usize) -> Gc<Composite> {
        let own = Composite {
            object: ManuallyDrop::new(Object::sealed(self.shape)),
            ty,
            length,
            is_ready: Cell::new(false),
        };
        vm.heap.alloc_extra(own, size)
    }

    /// Makes an array like [`Store::allocate`]. Returns nothing if it is too
    /// large.
    pub(crate) fn allocate_array(
        &self,
        vm: &Vm,
        ty: TypeRef,
        length: u32,
    ) -> Option<Gc<Composite>> {
        let Shape::Array(field) = &ty.shape else {
            return None;
        };
        let size = length as usize * field.storage.size();
        (size <= LARGEST_ARRAY).then(|| self.allocate(vm, ty, length, size))
    }
}
