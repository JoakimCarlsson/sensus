//! Values that cross between modules and programs, and calls between them.

use crate::heap::from_value;
use crate::instance::is_visible;
use crate::module::func;
use crate::run::{Failure, call_func};
use crate::store::{Exn, Func, Store, value_of};
use crate::types::{Func as FuncType, Heap, Val};
use gc::{AnyGc, Gc, List};
use js::bigint::{BigInt, Number};
use js::object::Obj;
use js::value::{Result, Thrown, Value};
use js::vm::{Args, ErrorKind, NativeData, Vm};
use std::cell::Cell;

/// The number of slots for the parameters or results of most functions.
const FEW: usize = 16;
/// The largest number of slots for parameters or results.
const MANY: usize = 2000;

/// Returns the function behind what programs see of it.
pub fn func_of(value: Value) -> Option<Gc<Func>> {
    let object = value.as_object()?;
    let data = object.data::<NativeData>()?;
    data.captures
        .first()?
        .as_cell()
        .and_then(AnyGc::downcast::<Func>)
}

/// Returns what programs see of a function.
pub fn func_object(vm: &Vm, store: &Store, own: Gc<Func>) -> Obj {
    if let Some(object) = own.object.get() {
        return object;
    }
    let count = func(&own.ty).params.len() as u32;
    let host = (std::ptr::from_ref(store) as usize, 0);
    let name = vm.key(&own.index.to_string());
    let object = vm.new_host_native(name, count, call_export, vec![Value::cell(own)], host);
    own.object.set(Some(object));
    object
}

/// Turns the value in some slots into one of the language.
pub fn to_value(vm: &Vm, store: &Store, val: Val, slots: &[u64]) -> Value {
    let bits = slots[0];
    match val {
        Val::I32 => Value::int(bits as i32),
        Val::I64 => BigInt::alloc(&vm.heap, Number::from_i64(bits as i64)),
        Val::F32 => Value::number(f32::from_bits(bits as u32).into()),
        Val::F64 => Value::number(f64::from_bits(bits)),
        Val::V128 | Val::Bottom => Value::UNDEFINED,
        Val::Ref(_) if bits == 0 => Value::NULL,
        Val::Ref(own) if own.heap.top() == Heap::Func => {
            func_object(vm, store, unsafe { Gc::from_ptr(bits as *mut Func) }).into()
        }
        Val::Ref(_) => value_of(bits),
    }
}

/// Stores a value of the language in some slots.
///
/// # Errors
///
/// Fails when it does not fit the type.
pub fn to_slots(vm: &Vm, value: Value, val: Val, slots: &mut [u64]) -> Result<()> {
    slots[0] = match val {
        Val::I32 => match value.as_int() {
            Some(int) => int as u32,
            None => js::number::to_int32(vm.to_number(value)?) as u32,
        }
        .into(),
        Val::I64 => vm.to_bigint(value)?.low_bits(),
        Val::F32 => (vm.to_number(value)? as f32).to_bits().into(),
        Val::F64 => vm.to_number(value)?.to_bits(),
        Val::V128 | Val::Bottom => return Err(fail_type(vm)),
        Val::Ref(own) => from_value(value, own).ok_or_else(|| fail_type(vm))?,
    };
    Ok(())
}

/// Fails because a value does not fit a type.
#[cold]
fn fail_type(vm: &Vm) -> Thrown {
    vm.fail(
        ErrorKind::Type,
        "type incompatibility when transforming from/to JS",
    )
}

/// Throws what a failure stands for.
#[cold]
pub fn throw(vm: &Vm, store: &Store, failure: Failure) -> Thrown {
    match failure {
        Failure::Thrown => Thrown,
        Failure::Trap(trap) => {
            let error = vm.new_error(trap.kind(), trap.message());
            store.last_trap.set(error.into());
            vm.throw(error.into())
        }
        Failure::Exn(exn) if exn.tag.ptr_eq(store.tag) => match exn.slots[0] {
            0 => vm.throw(Value::NULL),
            bits => vm.throw(value_of(bits)),
        },
        Failure::Exn(exn) => {
            let object = exn.object.get();
            let object = object.unwrap_or_else(|| (store.hooks.wrap)(vm, exn));
            vm.throw(object.into())
        }
    }
}

/// Returns the exception for what the language just threw, unless nothing may
/// catch it.
#[cold]
fn catch(vm: &Vm, store: &Store) -> Failure {
    let value = vm.state.exception.get();
    if vm.is_interrupted() || value == store.last_trap.get() {
        return Failure::Thrown;
    }
    vm.take_exception();
    if let Some(exn) = value.as_object().and_then(store.hooks.unwrap) {
        return Failure::Exn(exn);
    }
    let bits = if value.is_null() { 0 } else { value.bits() };
    Failure::Exn(vm.heap.alloc(Exn {
        tag: store.tag,
        slots: Box::new([bits]),
        object: Cell::new(None),
    }))
}

/// Calls a function that a module exports.
fn call_export(vm: &Vm, args: &Args) -> Result {
    let own = args.capture(0).as_cell().and_then(AnyGc::downcast::<Func>);
    let Some(own) = own else {
        return Ok(Value::UNDEFINED);
    };
    let store = unsafe { &*(args.host().0 as *const Store) };
    let ty = func(&own.ty);
    if ty.params.len() <= FEW / 2 && ty.results.len() <= FEW / 2 {
        return call_with(vm, store, own, args.list, &mut [0; FEW]);
    }
    call_with(vm, store, own, args.list, &mut [0; MANY])
}

/// Calls a function with values of the language. The slots are on the native
/// stack, where the collector finds references.
fn call_with(vm: &Vm, store: &Store, own: Gc<Func>, list: &[Value], slots: &mut [u64]) -> Result {
    let ty = func(&own.ty);
    if !ty
        .params
        .iter()
        .chain(&ty.results)
        .all(|val| is_visible(*val))
    {
        return Err(fail_type(vm));
    }
    for (at, param) in ty.params.iter().enumerate() {
        let value = list.get(at).copied().unwrap_or(Value::UNDEFINED);
        to_slots(vm, value, *param, &mut slots[at..])?;
    }
    let count = ty.params.len().max(ty.results.len());
    call_func(vm, store, own, &mut slots[..count]).map_err(|failure| throw(vm, store, failure))?;
    match &*ty.results {
        [] => Ok(Value::UNDEFINED),
        [only] => Ok(to_value(vm, store, *only, slots)),
        many => {
            let list = vm.new_array(&[]);
            for (at, val) in many.iter().enumerate() {
                vm.push(list, to_value(vm, store, *val, &slots[at..]));
            }
            Ok(list.into())
        }
    }
}

/// Calls a function of the host or the engine.
///
/// # Errors
///
/// Fails when it throws or returns something that does not fit.
///
/// # Safety
///
/// The arguments must be in the slots, where the results go too.
pub(crate) unsafe fn call(
    vm: &Vm,
    store: &Store,
    own: &Func,
    slots: *mut u64,
) -> std::result::Result<(), Failure> {
    if let Some(own) = own.own {
        return unsafe { own.call(vm, slots) };
    }
    unsafe { call_host(vm, store, own, slots) }.map_err(|_| catch(vm, store))
}

/// Calls a function of the host.
unsafe fn call_host(vm: &Vm, store: &Store, own: &Func, slots: *mut u64) -> Result<()> {
    let ty = func(&own.ty);
    if !ty
        .params
        .iter()
        .chain(&ty.results)
        .all(|val| is_visible(*val))
    {
        return Err(fail_type(vm));
    }
    let read = |at: usize| {
        let bits = unsafe { slots.add(at).read() };
        to_value(vm, store, ty.params[at], &[bits])
    };
    let count = ty.params.len();
    let result = if count <= FEW {
        let mut list = [Value::UNDEFINED; FEW];
        for (at, place) in list[..count].iter_mut().enumerate() {
            *place = read(at);
        }
        vm.call(own.host, Value::UNDEFINED, &list[..count])?
    } else {
        let mut list = List::new(&vm.heap);
        for at in 0..count {
            let value = read(at);
            list.push(value);
        }
        vm.call(own.host, Value::UNDEFINED, &list)?
    };
    let count = FuncType::slots(&ty.results) as usize;
    let slots = unsafe { std::slice::from_raw_parts_mut(slots, count) };
    match &*ty.results {
        [] => Ok(()),
        [only] => to_slots(vm, result, *only, slots),
        many => {
            let (iterator, next) = vm.get_iterator(result)?;
            let mut list = List::new(&vm.heap);
            while let Some(value) = vm.next_value(iterator, next)? {
                list.push(value);
            }
            if list.len() != many.len() {
                let message = "multi-return length mismatch";
                return Err(vm.fail(ErrorKind::Type, message));
            }
            for (at, val) in many.iter().enumerate() {
                to_slots(vm, list[at], *val, &mut slots[at..])?;
            }
            Ok(())
        }
    }
}
