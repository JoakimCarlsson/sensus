//! Making instances of modules.

use crate::heap::{Segment, compute, fill};
use crate::module::{Constant, External, Items, Limits, Mode, Module};
use crate::run::{Failure, Trap, call_func, evaluate, locate_block};
use crate::store::{Func, Global, Instance, Item, Memory, Store, Table, Tag, func};
use crate::strings::Builtin;
use crate::types::{TypeRef, Val};
use gc::Gc;
use js::value::Value;
use js::vm::Vm;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// Why there is no instance.
#[derive(Clone, Copy, Debug)]
pub enum Refusal {
    /// There is not enough memory.
    Memory,
    /// Something failed while it was made.
    Failure(Failure),
}

impl From<Failure> for Refusal {
    fn from(failure: Failure) -> Refusal {
        Refusal::Failure(failure)
    }
}

/// Reports whether a memory or table of some size and limits can stand for
/// another one.
fn fits_limits(size: u64, own: Limits, wanted: Limits) -> bool {
    own.is_wide == wanted.is_wide
        && size >= wanted.min
        && wanted
            .max
            .is_none_or(|wanted| own.max.is_some_and(|own| own <= wanted))
}

/// Reports whether something can be given to a module for an import.
pub fn fits(item: &Item, wanted: &External) -> bool {
    match (item, wanted) {
        (Item::Func(own), External::Func(wanted)) => own.ty.is(*wanted),
        (Item::Table(own), External::Table(wanted)) => {
            own.ty.element == wanted.element
                && fits_limits(own.size(), own.ty.limits, wanted.limits)
        }
        (Item::Memory(own), External::Memory(wanted)) => {
            own.ty.is_shared == wanted.is_shared
                && fits_limits(own.pages(), own.ty.limits, wanted.limits)
        }
        (Item::Global(own), External::Global(wanted)) => {
            own.ty.mutable == wanted.mutable
                && if wanted.mutable {
                    own.ty.val == wanted.val
                } else {
                    own.ty.val.is(wanted.val)
                }
        }
        (Item::Tag(own), External::Tag(wanted)) => own.ty == *wanted,
        _ => false,
    }
}

/// Makes a function that calls one of the host.
pub fn host_func(vm: &Vm, ty: TypeRef, host: Value) -> Gc<Func> {
    vm.heap.alloc(Func {
        ty,
        instance: None,
        index: 0,
        code: std::ptr::null(),
        host,
        own: None,
        object: Cell::new(None),
    })
}

/// Makes what the engine provides for an import.
pub fn own_item(vm: &Vm, own: Builtin, name: &str, wanted: &External) -> Item {
    match wanted {
        External::Global(ty) => {
            let text = vm.text(name).bits();
            Item::Global(vm.heap.alloc(Global::new(*ty, [text, 0])))
        }
        _ => Item::Func(vm.heap.alloc(Func {
            ty: own.ty(),
            instance: None,
            index: 0,
            code: std::ptr::null(),
            host: Value::UNDEFINED,
            own: Some(own),
            object: Cell::new(None),
        })),
    }
}

/// Returns the value of a constant expression.
///
/// # Errors
///
/// Fails when it traps.
pub(crate) fn value(
    vm: &Vm,
    store: &Store,
    instance: Gc<Instance>,
    constant: &Constant,
) -> Result<[u64; 2], Failure> {
    Ok(match constant {
        Constant::Bits(bits) => *bits,
        Constant::Func(index) => [func(vm, instance, *index).as_ptr() as u64, 0],
        Constant::Global(index) => instance.globals[*index as usize].get(),
        Constant::Code(code) => return evaluate(store, instance, &code.words),
    })
}

/// Makes an instance of a module. There must be something that fits for each
/// import.
///
/// # Errors
///
/// Fails when there is not enough memory, a segment does not fit or the first
/// function does not return.
pub fn instantiate(
    vm: &Vm,
    store: &Store,
    module: &Arc<Module>,
    items: &[Item],
) -> Result<Gc<Instance>, Refusal> {
    let mut funcs = Vec::with_capacity(module.funcs.len());
    let mut tables = gc::List::new(&vm.heap);
    let mut memories = gc::List::new(&vm.heap);
    let mut globals = gc::List::new(&vm.heap);
    let mut tags = gc::List::new(&vm.heap);
    for item in items {
        match item {
            Item::Func(own) => funcs.push(Cell::new(Some(*own))),
            Item::Table(own) => tables.push(*own),
            Item::Memory(own) => memories.push(*own),
            Item::Global(own) => globals.push(*own),
            Item::Tag(own) => tags.push(*own),
        }
    }
    funcs.resize_with(module.funcs.len(), || Cell::new(None));
    for ty in &module.tables[tables.len()..] {
        tables.push(vm.heap.alloc(Table::new(*ty, 0)));
    }
    for ty in &module.memories[memories.len()..] {
        memories.push(Memory::new(vm, *ty).ok_or(Refusal::Memory)?);
    }
    for ty in &module.globals[globals.len()..] {
        globals.push(vm.heap.alloc(Global::new(*ty, [0; 2])));
    }
    for ty in &module.tags[tags.len()..] {
        tags.push(vm.heap.alloc(Tag {
            ty: *ty,
            object: Cell::new(None),
        }));
    }
    let places = globals.iter().map(|own| own.slots.get().cast()).collect();
    let segments = module.elements.iter().map(|_| Segment::default()).collect();
    let instance = vm.heap.pause(|| {
        vm.heap.alloc(Instance {
            module: module.clone(),
            funcs: funcs.into(),
            tables: tables.as_slice().into(),
            memories: memories.as_slice().into(),
            globals: globals.as_slice().into(),
            places,
            tags: tags.as_slice().into(),
            elements: RefCell::new(segments),
            datas: RefCell::new(vec![true; module.datas.len()]),
        })
    });
    initialize(vm, store, instance)?;
    Ok(instance)
}

/// Gives the variables, tables and memories of an instance their first values
/// and runs the first function.
fn initialize(vm: &Vm, store: &Store, instance: Gc<Instance>) -> Result<(), Failure> {
    let module = &instance.module;
    let first = module.globals.len() - module.global_values.len();
    for (at, constant) in module.global_values.iter().enumerate() {
        let slots = value(vm, store, instance, constant)?;
        instance.globals[first + at].set(slots);
    }
    let first = module.tables.len() - module.table_values.len();
    for (at, constant) in module.table_values.iter().enumerate() {
        if let Some(constant) = constant {
            let [bits, _] = value(vm, store, instance, constant)?;
            instance.tables[first + at].slots().fill(bits);
        }
    }
    for segment in 0..module.elements.len() {
        compute(vm, store, instance, segment)?;
    }
    for (segment, own) in module.elements.iter().enumerate() {
        if let Mode::Active(table, place) = &own.mode {
            let [to, _] = value(vm, store, instance, place)?;
            let list: Vec<u64> = match &own.items {
                Items::Funcs(list) => {
                    let own = |index: &u32| func(vm, instance, *index).as_ptr() as u64;
                    list.iter().map(own).collect()
                }
                Items::Constants(_) => instance.elements.borrow()[segment].slots.clone(),
            };
            if !fill(&instance.tables[*table as usize], to, &list) {
                return Err(Failure::Trap(Trap::TableBounds));
            }
        }
        if !matches!(own.mode, Mode::Passive) {
            let dropped = Segment {
                is_dropped: true,
                slots: Vec::new(),
            };
            instance.elements.borrow_mut()[segment] = dropped;
        }
    }
    for (segment, own) in module.datas.iter().enumerate() {
        let Some((memory, place)) = &own.target else {
            continue;
        };
        let [to, _] = value(vm, store, instance, place)?;
        let bytes = &module.bytes[own.range.clone()];
        let block = &instance.memories[*memory as usize].block;
        let Some(place) = locate_block(block, to, 0, bytes.len()) else {
            return Err(Failure::Trap(Trap::DataBounds));
        };
        unsafe { place.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
        instance.datas.borrow_mut()[segment] = false;
    }
    if let Some(index) = module.start {
        call_func(vm, store, func(vm, instance, index), &mut [])?;
    }
    Ok(())
}

/// Reports whether values of a type can be exchanged with programs.
pub fn is_visible(val: Val) -> bool {
    match val {
        Val::V128 => false,
        Val::Ref(own) => own.heap.top() != crate::types::Heap::Exn,
        _ => true,
    }
}
