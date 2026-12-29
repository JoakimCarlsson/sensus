//! Instructions for tables, references, structures and arrays.

use crate::module::Items;
use crate::run::{
    Context, Failure, Fp, Handler, Ip, Slot, Trap, a, b, c, data, fail, go, handler, handlers,
    pause, reference, trap, unary, wide,
};
use crate::store::{Composite, Func, Instance, func, value_of};
use crate::types::{Heap, Ref, Shape, Storage, TypeRef};
use gc::{AnyGc, Gc};
use js::value::Value;
use js::vm::Vm;

/// Set in the word for a type if the reference can be null.
const NULLABLE: u64 = 1 << 63;

/// Returns the word that stands for the type of a reference.
pub(crate) fn encode(own: Ref) -> u64 {
    let heap = match own.heap {
        Heap::Type(own) => own.bits(),
        Heap::Any | Heap::Func | Heap::Extern | Heap::Exn => 1,
        Heap::Eq => 3,
        Heap::I31 => 5,
        Heap::Struct => 7,
        Heap::Array => 9,
        _ => 11,
    };
    heap | if own.nullable { NULLABLE } else { 0 }
}

/// Returns the structure or array a reference points to.
#[inline]
pub(crate) fn composite(value: Value) -> Option<Gc<Composite>> {
    value.as_cell().and_then(AnyGc::downcast::<Composite>)
}

/// Reports whether a value is a number of 31 bits.
#[inline]
pub(crate) fn is_small(value: Value) -> bool {
    value
        .as_int()
        .is_some_and(|int| (-1 << 30..1 << 30).contains(&int))
}

/// Reports whether a reference has the type a word stands for. The reference
/// must belong to the same family.
#[inline]
pub(crate) fn matches(bits: u64, wanted: u64) -> bool {
    if bits == 0 {
        return wanted & NULLABLE != 0;
    }
    let wanted = wanted & !NULLABLE;
    if wanted & 1 == 0 {
        let wanted = unsafe { TypeRef::from_bits(wanted) };
        if wanted.as_func().is_some() {
            return unsafe { &*(bits as *const Func) }.ty.is(wanted);
        }
        return composite(value_of(bits)).is_some_and(|own| own.ty.is(wanted));
    }
    let value = value_of(bits);
    match wanted {
        1 => true,
        3 => is_small(value) || composite(value).is_some(),
        5 => is_small(value),
        7 => composite(value).is_some_and(|own| matches!(own.ty.shape, Shape::Struct(_))),
        9 => composite(value).is_some_and(|own| matches!(own.ty.shape, Shape::Array(_))),
        _ => false,
    }
}

/// Declares the instructions of this file.
macro_rules! ops {
    ($($(#[$note:meta])* $name:ident = $handler:expr,)*) => {
        /// The instructions for tables, references, structures and arrays.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u16)]
        pub(crate) enum HeapOp {
            $($(#[$note])* $name,)*
        }

        /// What they do.
        pub(crate) const HEAP: &[Handler] = &[$($handler,)*];
    };
}

ops! {
    /// a = element b of table c
    TableGet = table_get,
    /// element a of table c = b
    TableSet = table_set,
    /// a = the size of table c
    TableSize = table_size,
    /// Makes table c larger. The operands start at a.
    TableGrow = table_grow,
    /// Fills elements of table c.
    TableFill = table_fill,
    /// Copies elements from table c to table b.
    TableCopy = table_copy,
    /// Copies elements of the segment in the next word to table b.
    TableInit = table_init,
    /// Drops an element segment.
    ElementDrop = element_drop,
    /// a = whether b is null
    IsNull = unary(|a: u64| a == 0),
    /// a = the function with the number of 32 bits
    RefFunc = ref_func,
    /// Traps if a is null.
    NotNull = not_null,
    /// a = whether b has the type in the next word
    RefTest = ref_test,
    /// Traps if a does not have the type in the next word.
    RefCast = ref_cast,
    /// a = a reference to the number b
    NewSmall = unary(|a: u32| Value::int((a << 1) as i32 >> 1).bits()),
    /// a = the number b refers to, with its sign
    GetSmallSigned = get_small::<false>,
    /// a = the number b refers to, without a sign
    GetSmall = get_small::<true>,
    /// a = the value b of the host as one from inside
    Internal = unary(|a: u64| internal(a)),
    /// Makes a structure of the slots from a on.
    StructNew = struct_new,
    /// a = a structure with the first values.
    StructDefault = struct_default,
    /// a = field c of b, a byte with its sign
    GetByteSigned = struct_get::<u32, i32, 0>,
    /// a = field c of b, a byte
    GetByte = struct_get::<u32, u32, 1>,
    /// a = field c of b, two bytes with their sign
    GetShortSigned = struct_get::<u32, i32, 2>,
    /// a = field c of b, two bytes
    GetShort = struct_get::<u32, u32, 3>,
    /// a = field c of b, 4 bytes
    GetWord = struct_get::<u32, u32, 4>,
    /// a = field c of b, 8 bytes
    GetSlot = struct_get::<u64, u64, 4>,
    /// a = field c of b, 16 bytes
    GetPair = struct_get::<[u64; 2], [u64; 2], 4>,
    /// field c of a = b, 4 bytes
    SetWord = struct_set::<u32>,
    /// field c of a = b, 8 bytes
    SetSlot = struct_set::<u64>,
    /// field c of a = b, 16 bytes
    SetPair = struct_set::<[u64; 2]>,
    /// Makes an array of one value. The operands start at a.
    ArrayNew = array_new,
    /// Makes an array with the first values.
    ArrayDefault = array_default,
    /// Makes an array of the slots from a on. Their number follows the type.
    ArrayFixed = array_fixed,
    /// Makes an array of bytes of a data segment.
    ArrayData = array_data,
    /// Makes an array of references of an element segment.
    ArrayElement = array_element,
    /// a = element c of b, a byte with its sign
    ArrayGetByteSigned = array_get::<i8, i32>,
    /// a = element c of b, a byte
    ArrayGetByte = array_get::<u8, u32>,
    /// a = element c of b, two bytes with their sign
    ArrayGetShortSigned = array_get::<i16, i32>,
    /// a = element c of b, two bytes
    ArrayGetShort = array_get::<u16, u32>,
    /// a = element c of b, 4 bytes
    ArrayGetWord = array_get::<u32, u32>,
    /// a = element c of b, 8 bytes
    ArrayGetSlot = array_get::<u64, u64>,
    /// a = element c of b, 16 bytes
    ArrayGetPair = array_get::<[u64; 2], [u64; 2]>,
    /// element b of a = c, a byte
    ArraySetByte = array_set::<u8>,
    /// element b of a = c, two bytes
    ArraySetShort = array_set::<u16>,
    /// element b of a = c, 4 bytes
    ArraySetWord = array_set::<u32>,
    /// element b of a = c, 8 bytes
    ArraySetSlot = array_set::<u64>,
    /// element b of a = c, 16 bytes
    ArraySetPair = array_set::<[u64; 2]>,
    /// a = the length of b
    ArrayLength = array_length,
    /// Fills elements of an array. The operands start at a.
    ArrayFill = array_fill,
    /// Copies elements between arrays.
    ArrayCopy = array_copy,
    /// Copies bytes of a data segment to an array.
    ArrayInitData = array_init_data,
    /// Copies references of an element segment to an array.
    ArrayInitElement = array_init_element,
}

/// Returns the reference inside for one of the host: whole numbers that fit
/// become small ones.
#[inline]
pub(crate) fn internal(bits: u64) -> u64 {
    if bits == 0 {
        return 0;
    }
    let value = value_of(bits);
    match value.as_number() {
        Some(number) if value.is_double() => Value::number(number).bits(),
        _ => bits,
    }
}

handler! {
    /// Returns the references of an element segment. One that was dropped has none.
    unsafe fn elements(
        ctx: *mut Context,
        segment: usize,
        from: usize,
        count: usize,
    ) -> Option<Result<Vec<u64>, Failure>> {
        let ctx = unsafe { &*ctx };
        let vm = unsafe { &*ctx.vm };
        let instance = unsafe { Gc::from_ptr(ctx.instance.cast_mut()) };
        let end = from.checked_add(count)?;
        let dropped = instance.elements.borrow()[segment].is_dropped;
        let items = &instance.module.elements[segment].items;
        if dropped {
            return (end == 0).then(|| Ok(Vec::new()));
        }
        Some(match items {
            Items::Funcs(list) => {
                let list = list.get(from..end)?;
                let own = |index: &u32| func(vm, instance, *index).as_ptr() as u64;
                Ok(list.iter().map(own).collect())
            }
            Items::Constants(_) => {
                let known = instance.elements.borrow();
                Ok(known[segment].slots.get(from..end)?.to_vec())
            }
        })
    }
}

/// The references of an element segment.
#[derive(Default)]
pub(crate) struct Segment {
    /// Whether instructions cannot use it anymore.
    pub is_dropped: bool,
    /// The references, unless they are all to functions.
    pub slots: Vec<u64>,
}

/// Computes the references of a segment that are not just functions.
///
/// # Errors
///
/// Fails when one traps.
pub(crate) fn compute(
    vm: &Vm,
    store: &crate::store::Store,
    instance: Gc<Instance>,
    segment: usize,
) -> Result<(), Failure> {
    let Items::Constants(list) = &instance.module.elements[segment].items else {
        return Ok(());
    };
    for constant in list {
        let [bits, _] = crate::instance::value(vm, store, instance, constant)?;
        instance.elements.borrow_mut()[segment].slots.push(bits);
    }
    Ok(())
}

/// Copies references to elements of a table. Returns whether all exist.
pub(crate) fn fill(table: &crate::store::Table, to: u64, list: &[u64]) -> bool {
    let slots = table.slots();
    let place = usize::try_from(to).ok();
    let place = place.and_then(|to| slots.get_mut(to..to.checked_add(list.len())?));
    place.map(|place| place.copy_from_slice(list)).is_some()
}

/// Returns the range of some elements if all of them exist.
fn range(from: u64, count: u64, length: u64) -> Option<std::ops::Range<usize>> {
    let end = from.checked_add(count)?;
    (end <= length).then_some(from as usize..end as usize)
}

handlers! {
    go:
    /// Reads an element of a table.
    fn table_get(ip, fp, word, mem, len, ctx) {
        match (&(*ctx).instance().tables)[c(word)].get(u64::get(fp, b(word))) {
            Some(bits) => bits.put(fp, a(word)),
            None => return trap(ctx, Trap::TableBounds),
        }
    }

    /// Writes an element of a table.
    fn table_set(ip, fp, word, mem, len, ctx) {
        let table = (&(*ctx).instance().tables)[c(word)];
        if !table.set(u64::get(fp, a(word)), u64::get(fp, b(word))) {
            return trap(ctx, Trap::TableBounds);
        }
    }

    /// Tells how large a table is.
    fn table_size(ip, fp, word, mem, len, ctx) {
        (&(*ctx).instance().tables)[c(word)].size().put(fp, a(word));
    }

    /// Refers to a function.
    fn ref_func(ip, fp, word, mem, len, ctx) {
        (*ctx).top = fp.add(a(word));
        reference(ctx, wide(word)).put(fp, a(word));
    }

    /// Checks that a reference is not null.
    fn not_null(ip, fp, word, mem, len, ctx) {
        if u64::get(fp, a(word)) == 0 {
            return trap(ctx, Trap::Null);
        }
    }

    /// Tells whether a reference has a type.
    fn ref_test(ip, fp, word, mem, len, ctx) {
        matches(u64::get(fp, b(word)), ip.read()).put(fp, a(word));
        ip = ip.add(1);
    }

    /// Checks that a reference has a type.
    fn ref_cast(ip, fp, word, mem, len, ctx) {
        if !matches(u64::get(fp, a(word)), ip.read()) {
            return trap(ctx, Trap::Cast);
        }
        ip = ip.add(1);
    }

    /// Tells how long an array is.
    fn array_length(ip, fp, word, mem, len, ctx) {
        let array = u64::get(fp, b(word)) as *const Composite;
        if array.is_null() {
            return trap(ctx, Trap::Null);
        }
        (*array).length.put(fp, a(word));
    }
}

handlers! {
    pause:
    /// Makes a table larger.
    fn table_grow(ip, fp, word, mem, len, ctx) {
        let table = (&(*ctx).instance().tables)[c(word)];
        let [bits, delta] = [0, 1].map(|at| u64::get(fp, a(word) + at));
        match table.grow(delta, bits) {
            Some(before) => before.put(fp, a(word)),
            None if table.ty.limits.is_wide => u64::MAX.put(fp, a(word)),
            None => u32::MAX.put(fp, a(word)),
        }
    }

    /// Fills elements of a table.
    fn table_fill(ip, fp, word, mem, len, ctx) {
        let slots = (&(*ctx).instance().tables)[c(word)].slots();
        let [to, bits, count] = [0, 1, 2].map(|at| u64::get(fp, a(word) + at));
        match range(to, count, slots.len() as u64) {
            Some(range) => slots[range].fill(bits),
            None => return trap(ctx, Trap::TableBounds),
        }
    }

    /// Copies elements between tables.
    fn table_copy(ip, fp, word, mem, len, ctx) {
        let tables = &(*ctx).instance().tables;
        let [to, from, count] = [0, 1, 2].map(|at| u64::get(fp, a(word) + at));
        let (target, source) = (tables[b(word)].slots(), tables[c(word)].slots());
        let to = range(to, count, target.len() as u64);
        let from = range(from, count, source.len() as u64);
        let (Some(to), Some(from)) = (to, from) else {
            return trap(ctx, Trap::TableBounds);
        };
        let source = source.as_ptr().add(from.start);
        target.as_mut_ptr().add(to.start).copy_from(source, from.len());
    }

    /// Copies elements of a segment.
    fn table_init(ip, fp, word, mem, len, ctx) {
        let [to, from, count] = [0, 1, 2].map(|at| u64::get(fp, a(word) + at));
        (*ctx).top = fp.add(a(word) + 3);
        let list = elements(ctx, ip.read() as usize, from as usize, count as usize);
        let list = match list {
            Some(Ok(list)) => list,
            Some(Err(failure)) => return fail(ip, fp, ctx, failure),
            None => return trap(ctx, Trap::TableBounds),
        };
        let is_done = fill(&(&(*ctx).instance().tables)[b(word)], to, &list);
        drop(list);
        if !is_done {
            return trap(ctx, Trap::TableBounds);
        }
        ip = ip.add(1);
    }

    /// Drops an element segment.
    fn element_drop(ip, fp, word, mem, len, ctx) {
        let mut elements = (&(*ctx).instance().elements).borrow_mut();
        elements[wide(word)] = Segment { is_dropped: true, slots: Vec::new() };
    }

    /// Makes a structure of slots.
    fn struct_new(ip, fp, word, mem, len, ctx) {
        let ty = TypeRef::from_bits(ip.read());
        let Shape::Struct(fields) = &ty.shape else {
            return trap(ctx, Trap::Unreachable);
        };
        let mut from = fp.add(a(word));
        let slots: usize = fields.iter().map(|own| own.storage.unpacked().width() as usize).sum();
        (*ctx).top = from.add(slots);
        let own = (*(*ctx).store).allocate(&*(*ctx).vm, ty, 0, ty.size);
        for (field, place) in fields.iter().zip(&ty.places) {
            let place = own.fields().add(*place as usize * 4);
            from = put_field(field.storage, place, from, 4);
        }
        own.finish();
        (own.as_ptr() as u64).put(fp, a(word));
        ip = ip.add(1);
    }

    /// Makes a structure with the first values.
    fn struct_default(ip, fp, word, mem, len, ctx) {
        let ty = TypeRef::from_bits(ip.read());
        (*ctx).top = fp.add(a(word));
        let own = (*(*ctx).store).allocate(&*(*ctx).vm, ty, 0, ty.size);
        own.fields().write_bytes(0, ty.size);
        own.finish();
        (own.as_ptr() as u64).put(fp, a(word));
        ip = ip.add(1);
    }

    /// Makes an array of one value.
    fn array_new(ip, fp, word, mem, len, ctx) {
        let ty = TypeRef::from_bits(ip.read());
        let from = fp.add(a(word));
        let width = element(ty).unpacked().width() as usize;
        let count = from.add(width).read() as u32;
        (*ctx).top = from.add(width + 1);
        let Some(own) = (*(*ctx).store).allocate_array(&*(*ctx).vm, ty, count) else {
            return trap(ctx, Trap::ArraySize);
        };
        fill_array(own.fields(), element(ty), from, count as usize);
        own.finish();
        (own.as_ptr() as u64).put(fp, a(word));
        ip = ip.add(1);
    }

    /// Makes an array with the first values.
    fn array_default(ip, fp, word, mem, len, ctx) {
        let ty = TypeRef::from_bits(ip.read());
        let count = u32::get(fp, a(word));
        (*ctx).top = fp.add(a(word));
        let Some(own) = (*(*ctx).store).allocate_array(&*(*ctx).vm, ty, count) else {
            return trap(ctx, Trap::ArraySize);
        };
        own.fields().write_bytes(0, count as usize * element(ty).size());
        own.finish();
        (own.as_ptr() as u64).put(fp, a(word));
        ip = ip.add(1);
    }

    /// Makes an array of slots.
    fn array_fixed(ip, fp, word, mem, len, ctx) {
        let ty = TypeRef::from_bits(ip.read());
        let count = ip.add(1).read() as u32;
        let storage = element(ty);
        let mut from = fp.add(a(word));
        (*ctx).top = from.add(count as usize * storage.unpacked().width() as usize);
        let Some(own) = (*(*ctx).store).allocate_array(&*(*ctx).vm, ty, count) else {
            return trap(ctx, Trap::ArraySize);
        };
        for at in 0..count as usize {
            from = put_field(storage, own.fields().add(at * storage.size()), from, 1);
        }
        own.finish();
        (own.as_ptr() as u64).put(fp, a(word));
        ip = ip.add(2);
    }

    /// Makes an array of bytes of a data segment.
    fn array_data(ip, fp, word, mem, len, ctx) {
        let ty = TypeRef::from_bits(ip.read());
        let [from, count] = [0, 1].map(|at| u32::get(fp, a(word) + at));
        let size = count as usize * element(ty).size();
        let Some(bytes) = data(ctx, ip.add(1).read() as usize, from as usize, size) else {
            return trap(ctx, Trap::MemoryBounds);
        };
        (*ctx).top = fp.add(a(word));
        let Some(own) = (*(*ctx).store).allocate_array(&*(*ctx).vm, ty, count) else {
            return trap(ctx, Trap::ArraySize);
        };
        own.fields().copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        own.finish();
        (own.as_ptr() as u64).put(fp, a(word));
        ip = ip.add(2);
    }

    /// Makes an array of references of an element segment.
    fn array_element(ip, fp, word, mem, len, ctx) {
        let ty = TypeRef::from_bits(ip.read());
        let [from, count] = [0, 1].map(|at| u32::get(fp, a(word) + at));
        (*ctx).top = fp.add(a(word));
        let made = new_from_elements(ctx, ty, ip.add(1).read() as usize, from, count);
        match made {
            Ok(own) => (own.as_ptr() as u64).put(fp, a(word)),
            Err(failure) => return fail(ip, fp, ctx, failure),
        }
        ip = ip.add(2);
    }

    /// Fills elements of an array.
    fn array_fill(ip, fp, word, mem, len, ctx) {
        let from = fp.add(a(word));
        let array = from.read() as *const Composite;
        if array.is_null() {
            return trap(ctx, Trap::Null);
        }
        let storage = (*array).element().storage;
        let count = from.add(2 + storage.unpacked().width() as usize).read();
        let Some(range) = range(from.add(1).read(), count, (*array).length.into()) else {
            return trap(ctx, Trap::ArrayBounds);
        };
        let place = (*array).fields().add(range.start * storage.size());
        fill_array(place, storage, from.add(2), range.len());
    }

    /// Copies elements between arrays.
    fn array_copy(ip, fp, word, mem, len, ctx) {
        let [to, at, from, start, count] = [0, 1, 2, 3, 4].map(|at| u64::get(fp, a(word) + at));
        if to == 0 || from == 0 {
            return trap(ctx, Trap::Null);
        }
        let (to, from) = (&*(to as *const Composite), &*(from as *const Composite));
        let target = range(at, count, to.length.into());
        let source = range(start, count, from.length.into());
        let (Some(target), Some(source)) = (target, source) else {
            return trap(ctx, Trap::ArrayBounds);
        };
        let size = to.element().storage.size();
        let source = from.fields().add(source.start * size);
        to.fields().add(target.start * size).copy_from(source, target.len() * size);
    }

    /// Copies bytes of a data segment to an array.
    fn array_init_data(ip, fp, word, mem, len, ctx) {
        let [array, to, from, count] = [0, 1, 2, 3].map(|at| u64::get(fp, a(word) + at));
        if array == 0 {
            return trap(ctx, Trap::Null);
        }
        let array = &*(array as *const Composite);
        let size = array.element().storage.size();
        let Some(range) = range(to, count, array.length.into()) else {
            return trap(ctx, Trap::ArrayBounds);
        };
        let bytes = data(ctx, ip.read() as usize, from as usize, range.len() * size);
        let Some(bytes) = bytes else {
            return trap(ctx, Trap::MemoryBounds);
        };
        array.fields().add(range.start * size).copy_from(bytes.as_ptr(), bytes.len());
        ip = ip.add(1);
    }

    /// Copies references of an element segment to an array.
    fn array_init_element(ip, fp, word, mem, len, ctx) {
        let [array, to, from, count] = [0, 1, 2, 3].map(|at| u64::get(fp, a(word) + at));
        if array == 0 {
            return trap(ctx, Trap::Null);
        }
        let array = &*(array as *const Composite);
        let Some(range) = range(to, count, array.length.into()) else {
            return trap(ctx, Trap::ArrayBounds);
        };
        (*ctx).top = fp.add(a(word) + 4);
        let list = elements(ctx, ip.read() as usize, from as usize, count as usize);
        match list {
            Some(Ok(list)) => {
                let place = array.fields().add(range.start * 8).cast::<u64>();
                place.copy_from(list.as_ptr(), list.len());
            }
            Some(Err(failure)) => return fail(ip, fp, ctx, failure),
            None => return trap(ctx, Trap::TableBounds),
        }
        ip = ip.add(1);
    }
}

handler! {
    /// Makes an array of references of an element segment.
    unsafe fn new_from_elements(
        ctx: *mut Context,
        ty: TypeRef,
        segment: usize,
        from: u32,
        count: u32,
    ) -> Result<Gc<Composite>, Failure> {
        unsafe {
            let vm = &*(*ctx).vm;
            let list = elements(ctx, segment, from as usize, count as usize);
            let list = list.ok_or(Failure::Trap(Trap::TableBounds))??;
            let own = vm
                .heap
                .pause(|| (*(*ctx).store).allocate_array(vm, ty, count));
            let own = own.ok_or(Failure::Trap(Trap::ArraySize))?;
            let place = own.fields().cast::<u64>();
            place.copy_from_nonoverlapping(list.as_ptr(), list.len());
            own.finish();
            Ok(own)
        }
    }
}

/// Returns how the elements of a type of arrays are stored.
fn element(ty: TypeRef) -> Storage {
    match &ty.shape {
        Shape::Array(field) => field.storage,
        _ => unreachable!("was checked to be an array"),
    }
}

/// Stores a value from slots and returns the slot behind. Small fields take at
/// least some bytes.
#[inline]
unsafe fn put_field(storage: Storage, place: *mut u8, from: Fp, least: usize) -> Fp {
    unsafe {
        match storage.size().max(least) {
            1 => place.write(from.read() as u8),
            2 => place.cast::<u16>().write(from.read() as u16),
            4 => place.cast::<u32>().write(from.read() as u32),
            8 => place.cast::<u64>().write_unaligned(from.read()),
            _ => {
                place
                    .cast::<[u64; 2]>()
                    .write(from.cast::<[u64; 2]>().read());
                return from.add(2);
            }
        }
        from.add(1)
    }
}

/// Stores a value from slots in some elements.
unsafe fn fill_array(place: *mut u8, storage: Storage, from: Fp, count: usize) {
    unsafe {
        match storage.size() {
            1 => std::slice::from_raw_parts_mut(place, count).fill(from.read() as u8),
            2 => std::slice::from_raw_parts_mut(place.cast(), count).fill(from.read() as u16),
            4 => std::slice::from_raw_parts_mut(place.cast(), count).fill(from.read() as u32),
            8 => std::slice::from_raw_parts_mut(place.cast(), count).fill(from.read()),
            _ => {
                let value = from.cast::<[u64; 2]>().read();
                std::slice::from_raw_parts_mut(place.cast(), count).fill(value);
            }
        }
    }
}

handler! {
    /// Reads the number a reference points to.
    unsafe fn get_small<const UNSIGNED: bool>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let bits = u64::get(fp, b(word));
            if bits == 0 {
                return trap(ctx, Trap::Null);
            }
            let own = bits as u32;
            let own = if UNSIGNED { own & 0x7fff_ffff } else { own };
            own.put(fp, a(word));
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Reads a field of a structure.
    unsafe fn struct_get<M: Slot, R: Slot, const HOW: u8>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let own = u64::get(fp, b(word)) as *const Composite;
            if own.is_null() {
                return trap(ctx, Trap::Null);
            }
            let place = (*own).fields().add(c(word) * 4);
            match HOW {
                0 => i32::from(place.cast::<i8>().read()).put(fp, a(word)),
                1 => u32::from(place.read()).put(fp, a(word)),
                2 => i32::from(place.cast::<i16>().read()).put(fp, a(word)),
                3 => u32::from(place.cast::<u16>().read()).put(fp, a(word)),
                _ => place.cast::<M>().read_unaligned().put(fp, a(word)),
            }
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Writes a field of a structure.
    unsafe fn struct_set<M: Slot>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let own = u64::get(fp, a(word)) as *const Composite;
            if own.is_null() {
                return trap(ctx, Trap::Null);
            }
            let place = (*own).fields().add(c(word) * 4).cast::<M>();
            place.write_unaligned(M::get(fp, b(word)));
            go(ip, fp, mem, len, ctx)
        }
    }
}

/// Turns what an element of an array holds into the value of slots.
pub(crate) trait Widen<R>: Copy {
    /// Returns the value.
    fn widen(self) -> R;
}

/// Implements [`Widen`] by a conversion that keeps the value.
macro_rules! widen {
    ($($from:ty => $to:ty;)*) => {
        $(impl Widen<$to> for $from {
            #[inline(always)]
            fn widen(self) -> $to {
                self.into()
            }
        })*
    };
}

widen! {
    i8 => i32;
    u8 => u32;
    i16 => i32;
    u16 => u32;
    u32 => u32;
    u64 => u64;
    [u64; 2] => [u64; 2];
}

/// Turns the value of slots into what an element of an array holds.
pub(crate) trait Narrow: Copy {
    /// Reads the value at a slot.
    unsafe fn narrow(fp: Fp, at: usize) -> Self;
}

/// Implements [`Narrow`] by dropping bits.
macro_rules! narrow {
    ($($name:ty)*) => {
        $(impl Narrow for $name {
            #[inline(always)]
            unsafe fn narrow(fp: Fp, at: usize) -> Self {
                unsafe { fp.add(at).read() as $name }
            }
        })*
    };
}

narrow!(u8 u16 u32 u64);

impl Narrow for [u64; 2] {
    #[inline(always)]
    unsafe fn narrow(fp: Fp, at: usize) -> Self {
        unsafe { Slot::get(fp, at) }
    }
}

handler! {
    /// Reads an element of an array.
    unsafe fn array_get<M: Widen<R>, R: Slot>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let own = u64::get(fp, b(word)) as *const Composite;
            if own.is_null() {
                return trap(ctx, Trap::Null);
            }
            let at = u32::get(fp, c(word));
            if at >= (*own).length {
                return trap(ctx, Trap::ArrayBounds);
            }
            let place = (*own).fields().cast::<M>().add(at as usize);
            place.read_unaligned().widen().put(fp, a(word));
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Writes an element of an array.
    unsafe fn array_set<M: Narrow>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let own = u64::get(fp, a(word)) as *const Composite;
            if own.is_null() {
                return trap(ctx, Trap::Null);
            }
            let at = u32::get(fp, b(word));
            if at >= (*own).length {
                return trap(ctx, Trap::ArrayBounds);
            }
            let place = (*own).fields().cast::<M>().add(at as usize);
            place.write_unaligned(M::narrow(fp, c(word)));
            go(ip, fp, mem, len, ctx)
        }
    }
}

/// Reports whether a value of the language fits a type of references and
/// returns its bits.
pub(crate) fn from_value(value: Value, wanted: Ref) -> Option<u64> {
    let bits = if value.is_null() { 0 } else { value.bits() };
    let bits = match wanted.heap.top() {
        Heap::Extern => bits,
        Heap::Any => internal(bits),
        Heap::Func if bits == 0 => 0,
        Heap::Func => crate::convert::func_of(value)?.as_ptr() as u64,
        _ => return None,
    };
    matches(bits, encode(wanted)).then_some(bits)
}
