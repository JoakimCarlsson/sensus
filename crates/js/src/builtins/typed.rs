//! `ArrayBuffer`, `SharedArrayBuffer`, typed arrays, `DataView` and `Atomics`.

use super::array::{merge_sort, order_function};
use super::iterator::{Part, new_array_iterator};
use crate::bigint::BigInt;
use crate::buffer::{Block, BufferData, Element, LARGEST, ViewData};
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::Builder;
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, NativeFn, Proto, Vm};
use gc::{List, Marker, Trace};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::sync::Arc;

/// Marks the data of a data view, which is otherwise like that of a typed
/// array.
pub struct DataViewData(pub ViewData);

unsafe impl Trace for DataViewData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

impl Vm {
    /// Makes a buffer filled with zeros.
    ///
    /// # Errors
    ///
    /// Fails when there is not enough memory.
    pub fn new_buffer(&self, length: usize) -> Result<Obj> {
        self.new_buffer_with(self.proto(Proto::ArrayBuffer), length, None, false)
    }

    /// Makes a buffer with some content.
    ///
    /// # Errors
    ///
    /// Fails when there is not enough memory.
    pub fn new_buffer_of(&self, bytes: &[u8]) -> Result<Obj> {
        let buffer = self.new_buffer(bytes.len())?;
        let start = buffer_data(&buffer).start();
        unsafe { start.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
        Ok(buffer)
    }

    /// Makes a buffer.
    fn new_buffer_with(
        &self,
        proto: Obj,
        length: usize,
        max: Option<usize>,
        is_shared: bool,
    ) -> Result<Obj> {
        let block = if length > LARGEST {
            None
        } else {
            Block::new(length, max.unwrap_or(length))
        };
        let Some(block) = block else {
            return Err(self.fail(ErrorKind::Range, "Array buffer allocation failed"));
        };
        Ok(self.buffer_from(proto, Arc::new(block), max, is_shared))
    }

    /// Turns a buffer into one that never changes. The old one is given away.
    pub fn freeze_buffer(&self, buffer: Obj) -> Obj {
        let block = buffer_data(&buffer).block.borrow_mut().take();
        let data = BufferData {
            block: RefCell::new(block),
            max: None,
            is_shared: false,
            is_immutable: true,
        };
        let shape = self.root_shape(Some(self.proto(Proto::ArrayBuffer)));
        Object::with(self, Kind::Object, shape, data)
    }

    /// Makes a buffer around memory.
    pub fn buffer_from(
        &self,
        proto: Obj,
        block: Arc<Block>,
        max: Option<usize>,
        is_shared: bool,
    ) -> Obj {
        self.heap.add_external(block.len());
        let data = BufferData {
            block: RefCell::new(Some(block)),
            max,
            is_shared,
            is_immutable: false,
        };
        Object::with(self, Kind::Object, self.root_shape(Some(proto)), data)
    }

    /// Makes a typed array.
    pub fn new_typed(&self, element: Element, view: ViewData, proto: Option<Obj>) -> Obj {
        let proto = proto.unwrap_or_else(|| self.proto(proto_of(element)));
        let shape = self.root_shape(Some(proto));
        Object::with(self, Kind::TypedArray, shape, view)
    }

    /// Makes a data view.
    pub fn new_data_view(&self, view: ViewData) -> Obj {
        let shape = self.root_shape(Some(self.proto(Proto::DataView)));
        Object::with(self, Kind::Object, shape, DataViewData(view))
    }

    /// Makes a typed array with a buffer of its own.
    ///
    /// # Errors
    ///
    /// Fails when there is not enough memory.
    pub fn new_typed_of(&self, element: Element, count: usize, proto: Option<Obj>) -> Result<Obj> {
        let Some(length) = count.checked_mul(element.size()) else {
            return Err(self.fail(ErrorKind::Range, "Invalid typed array length"));
        };
        let view = ViewData {
            buffer: self.new_buffer(length)?,
            element,
            offset: 0,
            fixed: Some(count),
        };
        Ok(self.new_typed(element, view, proto))
    }

    /// Fails because a buffer has no memory anymore or is too small.
    fn fail_detached(&self, method: &str) -> crate::value::Thrown {
        let message = format!("Cannot perform {method} on a detached or too small ArrayBuffer");
        self.fail(ErrorKind::Type, &message)
    }

    /// Returns the bytes a value shows, if it is a buffer, typed array or data
    /// view: the buffer, the first byte and the number of bytes.
    pub fn bytes_of(&self, value: Value) -> Option<(Obj, usize, usize)> {
        let object = value.as_object()?;
        if let Some(buffer) = object.data::<BufferData>() {
            return Some((object, 0, buffer.len()));
        }
        let view = match object.kind() {
            Kind::TypedArray => view(&object),
            _ => &object.data::<DataViewData>()?.0,
        };
        let count = view.count().unwrap_or(0);
        Some((view.buffer, view.offset, count * view.element.size()))
    }
}

/// The memory of WebAssembly grows by this many bytes.
const PAGE: usize = 1 << 16;

/// What programs are told that try to change a buffer that never changes.
const IMMUTABLE: &str = "Cannot change an immutable ArrayBuffer";

/// Returns the prototype of a kind of typed array.
fn proto_of(element: Element) -> Proto {
    match element {
        Element::Int8 => Proto::Int8Array,
        Element::Uint8 => Proto::Uint8Array,
        Element::Uint8Clamped => Proto::Uint8ClampedArray,
        Element::Int16 => Proto::Int16Array,
        Element::Uint16 => Proto::Uint16Array,
        Element::Int32 => Proto::Int32Array,
        Element::Uint32 => Proto::Uint32Array,
        Element::Float16 => Proto::Float16Array,
        Element::Float32 => Proto::Float32Array,
        Element::Float64 => Proto::Float64Array,
        Element::BigInt64 => Proto::BigInt64Array,
        Element::BigUint64 => Proto::BigUint64Array,
    }
}

/// Returns the data of an object known to be a buffer.
fn buffer_data(buffer: &Obj) -> &BufferData {
    unsafe { buffer.data_unchecked::<BufferData>() }
}

/// Returns the data of an object known to be a typed array.
fn view(array: &Obj) -> &ViewData {
    unsafe { array.data_unchecked::<ViewData>() }
}

/// Returns the buffer a method was called on.
fn this_buffer(vm: &Vm, this: Value, is_shared: bool) -> Result<Obj> {
    let object = this.as_object().filter(|object| {
        object
            .data::<BufferData>()
            .is_some_and(|data| data.is_shared == is_shared)
    });
    let class = if is_shared {
        "SharedArrayBuffer"
    } else {
        "ArrayBuffer"
    };
    object.ok_or_else(|| vm.fail_receiver(class, "method"))
}

/// Returns the buffer a method was called on if it may be changed or given
/// away.
fn mutable_buffer(vm: &Vm, this: Value) -> Result<Obj> {
    let buffer = this_buffer(vm, this, false)?;
    if buffer_data(&buffer).is_immutable {
        return Err(vm.fail(ErrorKind::Type, IMMUTABLE));
    }
    Ok(buffer)
}

/// Returns the buffer a method was called on if it may be given away.
fn movable_buffer(vm: &Vm, this: Value) -> Result<Obj> {
    let buffer = mutable_buffer(vm, this)?;
    if buffer_data(&buffer).is_reserved() {
        let message = "Cannot give away the memory of WebAssembly";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    Ok(buffer)
}

/// Makes a buffer that never changes out of some bytes and zeros after them.
fn immutable_buffer(vm: &Vm, bytes: &[u8], length: usize) -> Result {
    let made = vm.new_buffer(length)?;
    let start = buffer_data(&made).start();
    let count = bytes.len().min(length);
    if count > 0 {
        unsafe { start.copy_from(bytes.as_ptr(), count) };
    }
    Ok(vm.freeze_buffer(made).into())
}

/// `ArrayBuffer.prototype.immutable`
fn immutable(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    Ok(buffer_data(&buffer).is_immutable.into())
}

/// `ArrayBuffer.prototype.transferToImmutable`
fn transfer_immutable(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    let data = buffer_data(&buffer);
    let length = if args.get(0).is_undefined() {
        data.len()
    } else {
        vm.to_index(args.get(0))?
    };
    if data.is_detached() {
        return Err(vm.fail_detached("ArrayBuffer.prototype.transferToImmutable"));
    }
    let buffer = movable_buffer(vm, args.this)?;
    let made = immutable_buffer(vm, unsafe { buffer_data(&buffer).bytes() }, length)?;
    data.block.borrow_mut().take();
    Ok(made)
}

/// `ArrayBuffer.prototype.sliceToImmutable`
fn slice_immutable(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    let data = buffer_data(&buffer);
    let method = "ArrayBuffer.prototype.sliceToImmutable";
    if data.is_detached() {
        return Err(vm.fail_detached(method));
    }
    let length = data.len() as f64;
    let start = vm.relative(args.get(0), length, 0.0)? as usize;
    let end = vm.relative(args.get(1), length, length)? as usize;
    if data.is_detached() {
        return Err(vm.fail_detached(method));
    }
    if data.len() < end {
        return Err(vm.fail(ErrorKind::Range, "The buffer became too small"));
    }
    let bytes = unsafe { data.bytes() };
    let bytes = bytes.get(start..end).unwrap_or_default();
    immutable_buffer(vm, bytes, bytes.len())
}

/// Makes a buffer for a constructor.
fn construct_buffer(vm: &Vm, args: &Args, is_shared: bool) -> Result {
    let (class, proto) = if is_shared {
        ("SharedArrayBuffer", Proto::SharedArrayBuffer)
    } else {
        ("ArrayBuffer", Proto::ArrayBuffer)
    };
    if args.new_target.is_undefined() {
        return Err(vm.fail_new(class));
    }
    let length = vm.to_index(args.get(0))?;
    let mut max = None;
    if let Some(options) = args.get(1).as_object() {
        let wish = vm.get(options, vm.key("maxByteLength"))?;
        if !wish.is_undefined() {
            max = Some(vm.to_index(wish)?);
        }
    }
    if max.is_some_and(|max| length > max) {
        return Err(vm.fail(ErrorKind::Range, "Invalid array buffer max length"));
    }
    let proto = vm.proto_for(args.new_target, proto)?;
    vm.new_buffer_with(proto, length, max, is_shared)
        .map(Value::from)
}

/// `new ArrayBuffer()`
fn array_buffer(vm: &Vm, args: &Args) -> Result {
    construct_buffer(vm, args, false)
}

/// `new SharedArrayBuffer()`
fn shared_buffer(vm: &Vm, args: &Args) -> Result {
    construct_buffer(vm, args, true)
}

/// `ArrayBuffer.isView`
fn is_view(_: &Vm, args: &Args) -> Result {
    let object = args.get(0).as_object();
    Ok(object
        .is_some_and(|object| {
            object.kind() == Kind::TypedArray || object.data::<DataViewData>().is_some()
        })
        .into())
}

/// `ArrayBuffer.prototype.byteLength`
fn byte_length(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    Ok(buffer_data(&buffer).len().into())
}

/// `ArrayBuffer.prototype.detached`
fn detached(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    Ok(buffer_data(&buffer).is_detached().into())
}

/// `ArrayBuffer.prototype.maxByteLength`
fn max_byte_length(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    let data = buffer_data(&buffer);
    if data.is_detached() {
        return Ok(Value::ZERO);
    }
    Ok(data.max.unwrap_or_else(|| data.len()).into())
}

/// `ArrayBuffer.prototype.resizable`
fn resizable(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    Ok(buffer_data(&buffer).max.is_some().into())
}

/// `ArrayBuffer.prototype.resize`
fn resize(vm: &Vm, args: &Args) -> Result {
    let buffer = mutable_buffer(vm, args.this)?;
    let data = buffer_data(&buffer);
    let Some(max) = data.max else {
        return Err(vm.fail_receiver("ArrayBuffer", "resize"));
    };
    let length = vm.to_index(args.get(0))?;
    let block = data.block.borrow();
    let Some(block) = block.as_ref() else {
        return Err(vm.fail_detached("ArrayBuffer.prototype.resize"));
    };
    let is_memory = block.is_reserved();
    let is_wrong = is_memory && (length < block.len() || !length.is_multiple_of(PAGE));
    if length > max || is_wrong {
        let message = "ArrayBuffer.prototype.resize: Invalid length parameter";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    block.resize(length);
    Ok(Value::UNDEFINED)
}

/// Copies a part of a buffer.
fn slice_buffer(vm: &Vm, args: &Args, is_shared: bool) -> Result {
    let buffer = this_buffer(vm, args.this, is_shared)?;
    let data = buffer_data(&buffer);
    let method = "ArrayBuffer.prototype.slice";
    if data.is_detached() {
        return Err(vm.fail_detached(method));
    }
    let length = data.len() as f64;
    let start = vm.relative(args.get(0), length, 0.0)?;
    let end = vm.relative(args.get(1), length, length)?;
    let count = (end - start).max(0.0) as usize;
    let proto = if is_shared {
        Proto::SharedArrayBuffer
    } else {
        Proto::ArrayBuffer
    };
    let class = vm.species(buffer, vm.class_of(proto))?;
    let made = vm.construct(class, &[count.into()], class)?;
    let made = this_buffer(vm, made, is_shared)?;
    let target = buffer_data(&made);
    if target.is_detached() {
        return Err(vm.fail_detached(method));
    }
    if target.is_immutable {
        return Err(vm.fail(ErrorKind::Type, IMMUTABLE));
    }
    let same_memory = target.start() == data.start() && !data.start().is_null();
    if made == buffer || (is_shared && same_memory) {
        let message = "The species constructor returned the same buffer";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    if target.len() < count {
        let message = "The species constructor returned a buffer that is too small";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    if data.is_detached() {
        return Err(vm.fail_detached(method));
    }
    let start = start as usize;
    let count = count.min(data.len().saturating_sub(start));
    if count > 0 {
        unsafe { target.start().copy_from(data.start().add(start), count) };
    }
    Ok(made.into())
}

/// `ArrayBuffer.prototype.slice`
fn array_buffer_slice(vm: &Vm, args: &Args) -> Result {
    slice_buffer(vm, args, false)
}

/// `SharedArrayBuffer.prototype.slice`
fn shared_buffer_slice(vm: &Vm, args: &Args) -> Result {
    slice_buffer(vm, args, true)
}

/// Moves the memory of a buffer to a new one.
fn move_buffer(vm: &Vm, args: &Args, keeps_max: bool) -> Result {
    let buffer = this_buffer(vm, args.this, false)?;
    let data = buffer_data(&buffer);
    let length = if args.get(0).is_undefined() {
        data.len()
    } else {
        vm.to_index(args.get(0))?
    };
    if data.is_detached() {
        return Err(vm.fail_detached("ArrayBuffer.prototype.transfer"));
    }
    movable_buffer(vm, args.this)?;
    let max = data.max.filter(|_| keeps_max);
    if max.is_some_and(|max| length > max) {
        return Err(vm.fail(ErrorKind::Range, "Invalid array buffer length"));
    }
    let proto = vm.proto(Proto::ArrayBuffer);
    if max == data.max && length == data.len() {
        let block = data.block.borrow_mut().take();
        if let Some(block) = block {
            return Ok(vm.buffer_from(proto, block, max, false).into());
        }
    }
    let made = vm.new_buffer_with(proto, length, max, false)?;
    let count = length.min(data.len());
    unsafe { buffer_data(&made).start().copy_from(data.start(), count) };
    data.block.borrow_mut().take();
    Ok(made.into())
}

/// `ArrayBuffer.prototype.transfer`
fn transfer(vm: &Vm, args: &Args) -> Result {
    move_buffer(vm, args, true)
}

/// `ArrayBuffer.prototype.transferToFixedLength`
fn transfer_fixed(vm: &Vm, args: &Args) -> Result {
    move_buffer(vm, args, false)
}

/// `SharedArrayBuffer.prototype.byteLength`
fn shared_byte_length(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, true)?;
    Ok(buffer_data(&buffer).len().into())
}

/// `SharedArrayBuffer.prototype.growable`
fn growable(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, true)?;
    Ok(buffer_data(&buffer).max.is_some().into())
}

/// `SharedArrayBuffer.prototype.maxByteLength`
fn shared_max(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, true)?;
    let data = buffer_data(&buffer);
    Ok(data.max.unwrap_or_else(|| data.len()).into())
}

/// `SharedArrayBuffer.prototype.grow`
fn grow(vm: &Vm, args: &Args) -> Result {
    let buffer = this_buffer(vm, args.this, true)?;
    let data = buffer_data(&buffer);
    if data.max.is_none() {
        return Err(vm.fail_receiver("SharedArrayBuffer", "grow"));
    }
    let length = vm.to_index(args.get(0))?;
    let block = data.block.borrow();
    let fits = |block: &Arc<Block>| {
        (!block.is_reserved() || length.is_multiple_of(PAGE)) && block.grow(length)
    };
    if !block.as_ref().is_some_and(fits) {
        let message = "SharedArrayBuffer.prototype.grow: Invalid length parameter";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    Ok(Value::UNDEFINED)
}

/// Adds the buffers.
fn install_buffers(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::ArrayBuffer);
    let class = vm.add_constructor("ArrayBuffer", 1, array_buffer, proto);
    vm.add_methods(class, &[("isView", 1, is_view)]);
    vm.add_getter(class, keys.species, "[Symbol.species]", super::itself);
    let getters: [(&str, NativeFn); 5] = [
        ("byteLength", byte_length),
        ("detached", detached),
        ("immutable", immutable),
        ("maxByteLength", max_byte_length),
        ("resizable", resizable),
    ];
    for (name, getter) in getters {
        vm.add_getter(proto, vm.key(name), name, getter);
    }
    vm.add_methods(
        proto,
        &[
            ("resize", 1, resize),
            ("slice", 2, array_buffer_slice),
            ("sliceToImmutable", 2, slice_immutable),
            ("transfer", 0, transfer),
            ("transferToFixedLength", 0, transfer_fixed),
            ("transferToImmutable", 0, transfer_immutable),
        ],
    );
    vm.add_tag(proto, "ArrayBuffer");
    let proto = vm.proto(Proto::SharedArrayBuffer);
    let class = vm.add_constructor("SharedArrayBuffer", 1, shared_buffer, proto);
    vm.add_getter(class, keys.species, "[Symbol.species]", super::itself);
    let getters: [(&str, NativeFn); 3] = [
        ("byteLength", shared_byte_length),
        ("growable", growable),
        ("maxByteLength", shared_max),
    ];
    for (name, getter) in getters {
        vm.add_getter(proto, vm.key(name), name, getter);
    }
    vm.add_methods(
        proto,
        &[("grow", 1, grow), ("slice", 2, shared_buffer_slice)],
    );
    vm.add_tag(proto, "SharedArrayBuffer");
}

/// Returns the typed array a method was called on with its length.
fn this_array(vm: &Vm, args: &Args, method: &str) -> Result<(Obj, usize)> {
    check_array(vm, args.this, method)
}

/// Fails if the elements of a typed array can never change.
fn check_mutable(vm: &Vm, array: &Obj) -> Result<()> {
    if view(array).buffer().is_immutable {
        return Err(vm.fail(ErrorKind::Type, IMMUTABLE));
    }
    Ok(())
}

/// Returns the typed array a method was called on to change it, with its
/// length.
fn writable_array(vm: &Vm, args: &Args, method: &str) -> Result<(Obj, usize)> {
    let found = args.this.as_object();
    if let Some(array) = found.filter(|object| object.kind() == Kind::TypedArray) {
        check_mutable(vm, &array)?;
    }
    check_array(vm, args.this, method)
}

/// Returns a value that must be a typed array whose buffer is there.
fn check_array(vm: &Vm, value: Value, method: &str) -> Result<(Obj, usize)> {
    let object = value
        .as_object()
        .filter(|object| object.kind() == Kind::TypedArray);
    let Some(object) = object else {
        return Err(vm.fail(ErrorKind::Type, "this is not a typed array."));
    };
    match view(&object).count() {
        Some(length) => Ok((object, length)),
        None => Err(vm.fail_detached(&format!("%TypedArray%.prototype.{method}"))),
    }
}

/// The constructor all typed arrays inherit from, which cannot be called.
fn abstract_class(vm: &Vm, _: &Args) -> Result {
    Err(vm.fail(
        ErrorKind::Type,
        "Abstract class TypedArray not directly constructable",
    ))
}

/// Makes a typed array for a constructor.
fn construct_typed(vm: &Vm, args: &Args, element: Element) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new(element.name()));
    }
    let first = args.get(0);
    let Some(source) = first.as_object() else {
        let count = vm.to_index(first)?;
        let proto = vm.proto_for(args.new_target, proto_of(element))?;
        return vm
            .new_typed_of(element, count, Some(proto))
            .map(Value::from);
    };
    let proto = vm.proto_for(args.new_target, proto_of(element))?;
    if source.data::<BufferData>().is_some() {
        let view = view_on(vm, source, element, args.get(1), args.get(2))?;
        return Ok(vm.new_typed(element, view, Some(proto)).into());
    }
    if source.kind() == Kind::TypedArray {
        let (_, count) = check_array(vm, first, "constructor")?;
        let from = view(&source);
        if from.element.is_big() != element.is_big() {
            let message = "Cannot mix BigInt and other types, use explicit conversions";
            return Err(vm.fail(ErrorKind::Type, message));
        }
        let made = vm.new_typed_of(element, count, Some(proto))?;
        copy_elements(vm, from, 0, view(&made), 0, count)?;
        return Ok(made.into());
    }
    let values = match vm.get_method(first, vm.state.keys.iterator)? {
        Some(method) => {
            let iterator = vm.call(method, first, &[])?;
            let Some(object) = iterator.as_object() else {
                return Err(vm.fail(ErrorKind::Type, "The iterator is not an object"));
            };
            let next = vm.get(object, vm.state.keys.next)?;
            let mut values = List::new(&vm.heap);
            while let Some(value) = vm.next_value(iterator, next)? {
                values.push(value);
            }
            values
        }
        None => {
            let count = vm.length_of(source)?;
            if count > LARGEST as f64 {
                return Err(vm.fail(ErrorKind::Range, "Invalid typed array length"));
            }
            let made = vm.new_typed_of(element, count as usize, Some(proto))?;
            for at in 0..count as usize {
                let value = vm.get(source, vm.index_key(at as f64))?;
                let bytes = vm.encode_element(element, value)?;
                view(&made).put(at, bytes);
            }
            return Ok(made.into());
        }
    };
    let made = vm.new_typed_of(element, values.len(), Some(proto))?;
    for (at, value) in values.iter().enumerate() {
        let bytes = vm.encode_element(element, *value)?;
        view(&made).put(at, bytes);
    }
    Ok(made.into())
}

/// Returns a view on a buffer from an offset on.
fn view_on(vm: &Vm, buffer: Obj, element: Element, from: Value, count: Value) -> Result<ViewData> {
    let size = element.size();
    let offset = vm.to_index(from)?;
    if !offset.is_multiple_of(size) {
        let message = format!(
            "start offset of {} should be a multiple of {size}",
            element.name()
        );
        return Err(vm.fail(ErrorKind::Range, &message));
    }
    let fixed = if count.is_undefined() {
        None
    } else {
        Some(vm.to_index(count)?)
    };
    let data = buffer_data(&buffer);
    if data.is_detached() {
        return Err(vm.fail_detached("Construct"));
    }
    let length = data.len();
    let fixed = match fixed {
        Some(count) => {
            if count
                .checked_mul(size)
                .and_then(|bytes| bytes.checked_add(offset))
                .is_none_or(|end| end > length)
            {
                let message = format!("Invalid typed array length: {count}");
                return Err(vm.fail(ErrorKind::Range, &message));
            }
            Some(count)
        }
        None => {
            if offset > length {
                let message = format!("Start offset {offset} is outside the bounds of the buffer");
                return Err(vm.fail(ErrorKind::Range, &message));
            }
            if data.max.is_some() {
                None
            } else if length.is_multiple_of(size) {
                Some((length - offset) / size)
            } else {
                let message = format!(
                    "byte length of {} should be a multiple of {size}",
                    element.name()
                );
                return Err(vm.fail(ErrorKind::Range, &message));
            }
        }
    };
    Ok(ViewData {
        buffer,
        element,
        offset,
        fixed,
    })
}

/// Copies elements between typed arrays, converting them if needed.
fn copy_elements(
    vm: &Vm,
    from: &ViewData,
    start: usize,
    to: &ViewData,
    at: usize,
    count: usize,
) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    let (Some(source), Some(target)) = (from.place(start), to.place(at)) else {
        return Ok(());
    };
    let is_same = from.element == to.element
        || (from.element.is_big() && to.element.is_big())
        || (from.element.size() == 1 && to.element.size() == 1 && {
            to.element != Element::Uint8Clamped || from.element == Element::Uint8
        });
    if is_same {
        unsafe { target.copy_from(source, count * to.element.size()) };
        return Ok(());
    }
    let mut numbers = Vec::with_capacity(count);
    for number in start..start + count {
        let value = from.get(&vm.heap, number).unwrap_or(Value::UNDEFINED);
        numbers.push(value.as_number().unwrap_or(f64::NAN));
    }
    for (number, value) in numbers.into_iter().enumerate() {
        to.put(at + number, to.element.encode(value));
    }
    Ok(())
}

/// Makes a typed array with a constructor and checks its length.
fn create(vm: &Vm, class: Value, list: &[Value], method: &str) -> Result<Obj> {
    let made = vm.construct(class, list, class)?;
    let (object, length) = check_array(vm, made, method)?;
    if let [wanted] = list
        && let Some(wanted) = wanted.as_number()
        && (length as f64) < wanted
    {
        return Err(vm.fail(ErrorKind::Type, "The new typed array is too small"));
    }
    Ok(object)
}

/// Makes a typed array for the result of a method called on another one.
fn species_typed(vm: &Vm, original: Obj, list: &[Value], method: &str) -> Result<Obj> {
    let element = view(&original).element;
    let class = vm.species(original, vm.class_of(proto_of(element)))?;
    let made = create(vm, class, list, method)?;
    check_mutable(vm, &made)?;
    if view(&made).element.is_big() != element.is_big() {
        return Err(vm.fail(ErrorKind::Type, "Content type mismatch"));
    }
    Ok(made)
}

/// Returns an element or `undefined`.
fn element_at(vm: &Vm, array: Obj, at: usize) -> Value {
    view(&array).get(&vm.heap, at).unwrap_or(Value::UNDEFINED)
}

/// Stores an element after converting it.
fn store(vm: &Vm, array: Obj, at: usize, value: Value) -> Result<()> {
    let view = view(&array);
    view.put(at, vm.encode_element(view.element, value)?);
    Ok(())
}

/// Returns the constructor a static method was called on.
fn this_class(vm: &Vm, args: &Args) -> Result {
    let is_constructor = args
        .this
        .as_object()
        .is_some_and(|this| this.is_constructor());
    if is_constructor {
        return Ok(args.this);
    }
    let message = format!("{} is not a constructor", vm.show(args.this));
    Err(vm.fail(ErrorKind::Type, &message))
}

/// `%TypedArray%.from`
fn from(vm: &Vm, args: &Args) -> Result {
    let class = this_class(vm, args)?;
    let map = args.get(1);
    if !map.is_undefined() {
        vm.to_function(map)?;
    }
    let convert = |value: Value, at: usize| {
        if map.is_undefined() {
            return Ok(value);
        }
        vm.call(map, args.get(2), &[value, at.into()])
    };
    if let Some(method) = vm.get_method(args.get(0), vm.state.keys.iterator)? {
        let iterator = vm.call(method, args.get(0), &[])?;
        let Some(object) = iterator.as_object() else {
            return Err(vm.fail(ErrorKind::Type, "The iterator is not an object"));
        };
        let next = vm.get(object, vm.state.keys.next)?;
        let mut values = List::new(&vm.heap);
        while let Some(value) = vm.next_value(iterator, next)? {
            values.push(value);
        }
        let made = create(vm, class, &[values.len().into()], "from")?;
        check_mutable(vm, &made)?;
        for (at, value) in values.iter().enumerate() {
            let value = convert(*value, at)?;
            vm.set_value(made.into(), Key::index(at as u32), value, true)?;
        }
        return Ok(made.into());
    }
    let source = vm.to_object(args.get(0))?;
    let count = vm.length_of(source)? as usize;
    let made = create(vm, class, &[count.into()], "from")?;
    check_mutable(vm, &made)?;
    for at in 0..count {
        let key = vm.index_key(at as f64);
        let value = convert(vm.get(source, key)?, at)?;
        vm.set_value(made.into(), key, value, true)?;
    }
    Ok(made.into())
}

/// `%TypedArray%.of`
fn of(vm: &Vm, args: &Args) -> Result {
    let class = this_class(vm, args)?;
    let made = create(vm, class, &[args.list.len().into()], "of")?;
    check_mutable(vm, &made)?;
    for (at, value) in args.list.iter().enumerate() {
        vm.set_value(made.into(), Key::index(at as u32), *value, true)?;
    }
    Ok(made.into())
}

/// Returns the view a getter was called on.
fn getter_view(vm: &Vm, args: &Args, name: &str) -> Result<Obj> {
    args.this
        .as_object()
        .filter(|object| object.kind() == Kind::TypedArray)
        .ok_or_else(|| vm.fail_receiver("TypedArray", name))
}

/// `%TypedArray%.prototype.buffer`
fn buffer(vm: &Vm, args: &Args) -> Result {
    let object = getter_view(vm, args, "buffer")?;
    Ok(view(&object).buffer.into())
}

/// `%TypedArray%.prototype.byteLength`
fn typed_byte_length(vm: &Vm, args: &Args) -> Result {
    let object = getter_view(vm, args, "byteLength")?;
    let view = view(&object);
    Ok((view.count().unwrap_or(0) * view.element.size()).into())
}

/// `%TypedArray%.prototype.byteOffset`
fn typed_byte_offset(vm: &Vm, args: &Args) -> Result {
    let object = getter_view(vm, args, "byteOffset")?;
    let view = view(&object);
    Ok(view.count().map_or(0, |_| view.offset).into())
}

/// `%TypedArray%.prototype.length`
fn length(vm: &Vm, args: &Args) -> Result {
    let object = getter_view(vm, args, "length")?;
    Ok(view(&object).count().unwrap_or(0).into())
}

/// `%TypedArray%.prototype[Symbol.toStringTag]`
fn tag(vm: &Vm, args: &Args) -> Result {
    let object = args.this.as_object();
    let object = object.filter(|object| object.kind() == Kind::TypedArray);
    Ok(object.map_or(Value::UNDEFINED, |object| {
        vm.text(view(&object).element.name())
    }))
}

/// `%TypedArray%.prototype.at`
fn at(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "at")?;
    let mut at = vm.to_integer(args.get(0))?;
    if at < 0.0 {
        at += length as f64;
    }
    if at < 0.0 || at >= length as f64 {
        return Ok(Value::UNDEFINED);
    }
    Ok(element_at(vm, array, at as usize))
}

/// `%TypedArray%.prototype.copyWithin`
fn copy_within(vm: &Vm, args: &Args) -> Result {
    let (array, length) = writable_array(vm, args, "copyWithin")?;
    let size = length as f64;
    let to = vm.relative(args.get(0), size, 0.0)?;
    let from = vm.relative(args.get(1), size, 0.0)?;
    let end = vm.relative(args.get(2), size, size)?;
    let count = (end - from).min(size - to);
    if count <= 0.0 {
        return Ok(args.this);
    }
    let Some(now) = view(&array).count() else {
        return Err(vm.fail_detached("%TypedArray%.prototype.copyWithin"));
    };
    let (to, from) = (to as usize, from as usize);
    let count = (count as usize)
        .min(now.saturating_sub(from))
        .min(now.saturating_sub(to));
    let view = view(&array);
    copy_elements(vm, view, from, view, to, count)?;
    Ok(args.this)
}

/// Calls a function with each element until it returns `true`.
fn each(
    vm: &Vm,
    args: &Args,
    method: &str,
    mut visit: impl FnMut(Value, Value) -> bool,
) -> Result<()> {
    let (array, length) = this_array(vm, args, method)?;
    let function = vm.to_function(args.get(0))?;
    for at in 0..length {
        let value = element_at(vm, array, at);
        let list = [value, at.into(), array.into()];
        if visit(value, vm.call(function, args.get(1), &list)?) {
            break;
        }
    }
    Ok(())
}

/// `%TypedArray%.prototype.every`
fn every(vm: &Vm, args: &Args) -> Result {
    let mut all = true;
    each(vm, args, "every", |_, result| {
        all = Vm::to_bool(result);
        !all
    })?;
    Ok(all.into())
}

/// `%TypedArray%.prototype.some`
fn some(vm: &Vm, args: &Args) -> Result {
    let mut any = false;
    each(vm, args, "some", |_, result| {
        any = Vm::to_bool(result);
        any
    })?;
    Ok(any.into())
}

/// `%TypedArray%.prototype.forEach`
fn for_each(vm: &Vm, args: &Args) -> Result {
    each(vm, args, "forEach", |_, _| false)?;
    Ok(Value::UNDEFINED)
}

/// `%TypedArray%.prototype.filter`
fn filter(vm: &Vm, args: &Args) -> Result {
    let mut kept = List::new(&vm.heap);
    each(vm, args, "filter", |value, result| {
        if Vm::to_bool(result) {
            kept.push(value);
        }
        false
    })?;
    let (array, _) = match args.this.as_object() {
        Some(array) => (array, 0),
        None => return Ok(Value::UNDEFINED),
    };
    let made = species_typed(vm, array, &[kept.len().into()], "filter")?;
    for (at, value) in kept.iter().enumerate() {
        store(vm, made, at, *value)?;
    }
    Ok(made.into())
}

/// `%TypedArray%.prototype.map`
fn map(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "map")?;
    let function = vm.to_function(args.get(0))?;
    let made = species_typed(vm, array, &[length.into()], "map")?;
    for at in 0..length {
        let list = [element_at(vm, array, at), at.into(), array.into()];
        let value = vm.call(function, args.get(1), &list)?;
        vm.set_value(made.into(), Key::index(at as u32), value, true)?;
    }
    Ok(made.into())
}

/// `%TypedArray%.prototype.fill`
fn fill(vm: &Vm, args: &Args) -> Result {
    let (array, length) = writable_array(vm, args, "fill")?;
    let bytes = vm.encode_element(view(&array).element, args.get(0))?;
    let size = length as f64;
    let start = vm.relative(args.get(1), size, 0.0)? as usize;
    let end = vm.relative(args.get(2), size, size)? as usize;
    let Some(now) = view(&array).count() else {
        return Err(vm.fail_detached("%TypedArray%.prototype.fill"));
    };
    for at in start..end.min(now) {
        view(&array).put(at, bytes);
    }
    Ok(args.this)
}

/// Finds an element from the start or the end.
fn search(vm: &Vm, args: &Args, method: &str, backwards: bool) -> Result<(Value, Value)> {
    let (array, length) = this_array(vm, args, method)?;
    let function = vm.to_function(args.get(0))?;
    for done in 0..length {
        let at = if backwards { length - 1 - done } else { done };
        let value = element_at(vm, array, at);
        let list = [value, at.into(), array.into()];
        if Vm::to_bool(vm.call(function, args.get(1), &list)?) {
            return Ok((at.into(), value));
        }
    }
    Ok((Value::int(-1), Value::UNDEFINED))
}

/// `%TypedArray%.prototype.find`
fn find(vm: &Vm, args: &Args) -> Result {
    search(vm, args, "find", false).map(|(_, value)| value)
}

/// `%TypedArray%.prototype.findIndex`
fn find_index(vm: &Vm, args: &Args) -> Result {
    search(vm, args, "findIndex", false).map(|(at, _)| at)
}

/// `%TypedArray%.prototype.findLast`
fn find_last(vm: &Vm, args: &Args) -> Result {
    search(vm, args, "findLast", true).map(|(_, value)| value)
}

/// `%TypedArray%.prototype.findLastIndex`
fn find_last_index(vm: &Vm, args: &Args) -> Result {
    search(vm, args, "findLastIndex", true).map(|(at, _)| at)
}

/// `%TypedArray%.prototype.includes`
fn includes(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "includes")?;
    if length == 0 {
        return Ok(Value::FALSE);
    }
    let start = vm.relative(args.get(1), length as f64, 0.0)? as usize;
    let wanted = args.get(0);
    let is_nan = |value: Value| value.as_number().is_some_and(f64::is_nan);
    for at in start..length {
        let value = element_at(vm, array, at);
        if Vm::strict_equals(value, wanted) || (is_nan(value) && is_nan(wanted)) {
            return Ok(Value::TRUE);
        }
    }
    Ok(Value::FALSE)
}

/// `%TypedArray%.prototype.indexOf`
fn index_of(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "indexOf")?;
    if length == 0 {
        return Ok(Value::int(-1));
    }
    let start = vm.relative(args.get(1), length as f64, 0.0)? as usize;
    let now = view(&array).count().unwrap_or(0).min(length);
    for at in start..now {
        if Vm::strict_equals(element_at(vm, array, at), args.get(0)) {
            return Ok(at.into());
        }
    }
    Ok(Value::int(-1))
}

/// `%TypedArray%.prototype.lastIndexOf`
fn last_index_of(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "lastIndexOf")?;
    if length == 0 {
        return Ok(Value::int(-1));
    }
    let mut end = length;
    if args.list.len() > 1 {
        let from = vm.to_integer(args.get(1))?;
        let last = if from < 0.0 {
            length as f64 + from
        } else {
            from.min(length as f64 - 1.0)
        };
        end = (last + 1.0).max(0.0) as usize;
    }
    let now = view(&array).count().unwrap_or(0);
    for at in (0..end.min(now)).rev() {
        if Vm::strict_equals(element_at(vm, array, at), args.get(0)) {
            return Ok(at.into());
        }
    }
    Ok(Value::int(-1))
}

/// `%TypedArray%.prototype.join`
fn join(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "join")?;
    let separator = if args.get(0).is_undefined() {
        vm.to_str(vm.text(","))?
    } else {
        vm.to_str(args.get(0))?
    };
    let mut text = Builder::with_capacity(length * 2);
    for at in 0..length {
        if at > 0 {
            text.push_chars(separator.chars());
        }
        let value = element_at(vm, array, at);
        if !value.is_undefined() {
            text.push_chars(vm.to_str(value)?.chars());
        }
    }
    Ok(text.build(&vm.heap).into())
}

/// `%TypedArray%.prototype.toLocaleString`
fn to_locale_string(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "toLocaleString")?;
    let key = vm.key("toLocaleString");
    let mut text = Builder::with_capacity(length * 2);
    for at in 0..length {
        if at > 0 {
            text.push_text(",");
        }
        let value = element_at(vm, array, at);
        if !value.is_undefined() {
            let method = vm.get_value(value, key)?;
            let shown = vm.call(method, value, &[args.get(0), args.get(1)])?;
            text.push_chars(vm.to_str(shown)?.chars());
        }
    }
    Ok(text.build(&vm.heap).into())
}

/// Combines all elements from the start or the end.
fn fold(vm: &Vm, args: &Args, method: &str, backwards: bool) -> Result {
    let (array, length) = this_array(vm, args, method)?;
    let function = vm.to_function(args.get(0))?;
    let mut total = args.list.get(1).copied();
    for done in 0..length {
        let at = if backwards { length - 1 - done } else { done };
        let value = element_at(vm, array, at);
        total = Some(match total {
            None => value,
            Some(total) => {
                let list = [total, value, at.into(), array.into()];
                vm.call(function, Value::UNDEFINED, &list)?
            }
        });
    }
    total.ok_or_else(|| {
        let message = "Reduce of empty array with no initial value";
        vm.fail(ErrorKind::Type, message)
    })
}

/// `%TypedArray%.prototype.reduce`
fn reduce(vm: &Vm, args: &Args) -> Result {
    fold(vm, args, "reduce", false)
}

/// `%TypedArray%.prototype.reduceRight`
fn reduce_right(vm: &Vm, args: &Args) -> Result {
    fold(vm, args, "reduceRight", true)
}

/// Swaps elements so that their order is reversed.
fn reverse_elements(vm: &Vm, array: Obj, length: usize) -> Result<()> {
    for low in 0..length / 2 {
        let high = length - 1 - low;
        let (first, last) = (element_at(vm, array, low), element_at(vm, array, high));
        store(vm, array, low, last)?;
        store(vm, array, high, first)?;
    }
    Ok(())
}

/// `%TypedArray%.prototype.reverse`
fn reverse(vm: &Vm, args: &Args) -> Result {
    let (array, length) = writable_array(vm, args, "reverse")?;
    reverse_elements(vm, array, length)?;
    Ok(args.this)
}

/// Makes a typed array of the same type without asking for its species.
fn same_type(vm: &Vm, array: Obj, length: usize) -> Result<Obj> {
    let made = vm.new_typed_of(view(&array).element, length, None)?;
    copy_elements(vm, view(&array), 0, view(&made), 0, length)?;
    Ok(made)
}

/// `%TypedArray%.prototype.toReversed`
fn to_reversed(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "toReversed")?;
    let made = same_type(vm, array, length)?;
    reverse_elements(vm, made, length)?;
    Ok(made.into())
}

/// `%TypedArray%.prototype.set`
fn set(vm: &Vm, args: &Args) -> Result {
    let array = getter_view(vm, args, "set")?;
    check_mutable(vm, &array)?;
    let offset = vm.to_integer(args.get(1))?;
    if offset < 0.0 {
        return Err(vm.fail(ErrorKind::Range, "offset is out of bounds"));
    }
    let Some(length) = view(&array).count() else {
        return Err(vm.fail_detached("%TypedArray%.prototype.set"));
    };
    let source = vm.to_object(args.get(0))?;
    let fits = |count: f64| {
        if count + offset > length as f64 {
            return Err(vm.fail(ErrorKind::Range, "offset is out of bounds"));
        }
        Ok(())
    };
    if source.kind() == Kind::TypedArray {
        let (_, count) = check_array(vm, args.get(0), "set")?;
        if view(&source).element.is_big() != view(&array).element.is_big() {
            let message = "Cannot mix BigInt and other types, use explicit conversions";
            return Err(vm.fail(ErrorKind::Type, message));
        }
        fits(count as f64)?;
        copy_elements(vm, view(&source), 0, view(&array), offset as usize, count)?;
        return Ok(Value::UNDEFINED);
    }
    let count = vm.length_of(source)?;
    fits(count)?;
    for at in 0..count as usize {
        let value = vm.get(source, vm.index_key(at as f64))?;
        store(vm, array, offset as usize + at, value)?;
    }
    Ok(Value::UNDEFINED)
}

/// `%TypedArray%.prototype.slice`
fn slice(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "slice")?;
    let size = length as f64;
    let start = vm.relative(args.get(0), size, 0.0)?;
    let end = vm.relative(args.get(1), size, size)?;
    let count = (end - start).max(0.0) as usize;
    let made = species_typed(vm, array, &[count.into()], "slice")?;
    if count == 0 {
        return Ok(made.into());
    }
    let Some(now) = view(&array).count() else {
        return Err(vm.fail_detached("%TypedArray%.prototype.slice"));
    };
    let start = start as usize;
    let count = count.min(now.saturating_sub(start));
    let (from, to) = (view(&array), view(&made));
    if from.element == to.element
        && let (Some(source), Some(target)) = (from.place(start), to.place(0))
    {
        let count = count.min(to.count().unwrap_or(0));
        for byte in 0..count * from.element.size() {
            unsafe { target.add(byte).write(source.add(byte).read()) };
        }
        return Ok(made.into());
    }
    for at in 0..count {
        store(vm, made, at, element_at(vm, array, start + at))?;
    }
    Ok(made.into())
}

/// Sorts the elements of an array.
fn sort_elements(vm: &Vm, array: Obj, length: usize, function: Value) -> Result<()> {
    let mut list = List::new(&vm.heap);
    list.extend((0..length).map(|at| element_at(vm, array, at)));
    if function.is_undefined() {
        list.sort_by(|a, b| {
            if let (Some(a), Some(b)) = (a.as_number(), b.as_number()) {
                return match (a.is_nan(), b.is_nan()) {
                    (false, false) => a.total_cmp(&b),
                    (a, b) => a.cmp(&b),
                };
            }
            match (BigInt::of(*a), BigInt::of(*b)) {
                (Some(a), Some(b)) => a.number.cmp(&b.number),
                _ => Ordering::Equal,
            }
        });
    } else {
        let mut spare = List::new(&vm.heap);
        merge_sort(&mut list, &mut spare, &mut |a, b| {
            let order = vm.call(function, Value::UNDEFINED, &[a, b])?;
            let order = vm.to_number(order)?;
            Ok(order.partial_cmp(&0.0).unwrap_or(Ordering::Equal))
        })?;
    }
    for (at, value) in list.iter().enumerate() {
        store(vm, array, at, *value)?;
    }
    Ok(())
}

/// `%TypedArray%.prototype.sort`
fn sort(vm: &Vm, args: &Args) -> Result {
    let function = order_function(vm, args.get(0))?;
    let (array, length) = writable_array(vm, args, "sort")?;
    sort_elements(vm, array, length, function)?;
    Ok(args.this)
}

/// `%TypedArray%.prototype.toSorted`
fn to_sorted(vm: &Vm, args: &Args) -> Result {
    let function = order_function(vm, args.get(0))?;
    let (array, length) = this_array(vm, args, "toSorted")?;
    let made = same_type(vm, array, length)?;
    sort_elements(vm, made, length, function)?;
    Ok(made.into())
}

/// `%TypedArray%.prototype.subarray`
fn subarray(vm: &Vm, args: &Args) -> Result {
    let array = getter_view(vm, args, "subarray")?;
    let data = view(&array);
    let size = data.count().unwrap_or(0) as f64;
    let start = vm.relative(args.get(0), size, 0.0)?;
    let follows = data.fixed.is_none() && args.get(1).is_undefined();
    let end = vm.relative(args.get(1), size, size)?;
    let offset = data.offset + start as usize * data.element.size();
    let mut list = vec![data.buffer.into(), offset.into()];
    if !follows {
        list.push((end - start).max(0.0).into());
    }
    let class = vm.species(array, vm.class_of(proto_of(data.element)))?;
    let made = create(vm, class, &list, "subarray")?;
    if view(&made).element.is_big() != data.element.is_big() {
        return Err(vm.fail(ErrorKind::Type, "Content type mismatch"));
    }
    Ok(made.into())
}

/// `%TypedArray%.prototype.with`
fn with(vm: &Vm, args: &Args) -> Result {
    let (array, length) = this_array(vm, args, "with")?;
    let mut at = vm.to_integer(args.get(0))?;
    if at < 0.0 {
        at += length as f64;
    }
    let value = args.get(1);
    let value = if view(&array).element.is_big() {
        BigInt::alloc(&vm.heap, vm.to_bigint(value)?)
    } else {
        vm.to_number(value)?.into()
    };
    let now = view(&array).count().unwrap_or(0);
    if at < 0.0 || at >= now as f64 {
        return Err(vm.fail(ErrorKind::Range, "Invalid typed array index"));
    }
    let made = vm.new_typed_of(view(&array).element, length, None)?;
    copy_elements(vm, view(&array), 0, view(&made), 0, length.min(now))?;
    for missing in now..length {
        store(vm, made, missing, Value::UNDEFINED)?;
    }
    store(vm, made, at as usize, value)?;
    Ok(made.into())
}

/// `%TypedArray%.prototype.keys`
fn keys(vm: &Vm, args: &Args) -> Result {
    this_array(vm, args, "keys")?;
    new_array_iterator(vm, args.this, Part::Keys)
}

/// `%TypedArray%.prototype.values`
fn values(vm: &Vm, args: &Args) -> Result {
    this_array(vm, args, "values")?;
    new_array_iterator(vm, args.this, Part::Values)
}

/// `%TypedArray%.prototype.entries`
fn entries(vm: &Vm, args: &Args) -> Result {
    this_array(vm, args, "entries")?;
    new_array_iterator(vm, args.this, Part::Entries)
}

/// The constructors of typed arrays.
const CLASSES: [NativeFn; 12] = [
    |vm, args| construct_typed(vm, args, Element::Int8),
    |vm, args| construct_typed(vm, args, Element::Uint8),
    |vm, args| construct_typed(vm, args, Element::Uint8Clamped),
    |vm, args| construct_typed(vm, args, Element::Int16),
    |vm, args| construct_typed(vm, args, Element::Uint16),
    |vm, args| construct_typed(vm, args, Element::Int32),
    |vm, args| construct_typed(vm, args, Element::Uint32),
    |vm, args| construct_typed(vm, args, Element::Float16),
    |vm, args| construct_typed(vm, args, Element::Float32),
    |vm, args| construct_typed(vm, args, Element::Float64),
    |vm, args| construct_typed(vm, args, Element::BigInt64),
    |vm, args| construct_typed(vm, args, Element::BigUint64),
];

/// Adds the typed arrays.
fn install_typed(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::TypedArray);
    let class = vm.new_native(vm.key("TypedArray"), 0, abstract_class, Vec::new());
    class.set_callable(true);
    vm.put(class, keys.prototype, proto.into(), Attributes::NONE);
    vm.put(proto, keys.constructor, class.into(), Attributes::HIDDEN);
    vm.add_methods(class, &[("from", 1, from), ("of", 0, of)]);
    vm.add_getter(class, keys.species, "[Symbol.species]", super::itself);
    let getters: [(&str, NativeFn); 4] = [
        ("buffer", buffer),
        ("byteLength", typed_byte_length),
        ("byteOffset", typed_byte_offset),
        ("length", length),
    ];
    for (name, getter) in getters {
        vm.add_getter(proto, vm.key(name), name, getter);
    }
    vm.add_getter(proto, keys.to_string_tag, "[Symbol.toStringTag]", tag);
    vm.add_methods(
        proto,
        &[
            ("at", 1, at),
            ("copyWithin", 2, copy_within),
            ("entries", 0, entries),
            ("every", 1, every),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, find),
            ("findIndex", 1, find_index),
            ("findLast", 1, find_last),
            ("findLastIndex", 1, find_last_index),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("join", 1, join),
            ("keys", 0, self::keys),
            ("lastIndexOf", 1, last_index_of),
            ("map", 1, map),
            ("reduce", 1, reduce),
            ("reduceRight", 1, reduce_right),
            ("reverse", 0, reverse),
            ("set", 1, set),
            ("slice", 2, slice),
            ("some", 1, some),
            ("sort", 1, sort),
            ("subarray", 2, subarray),
            ("toLocaleString", 0, to_locale_string),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("with", 2, with),
        ],
    );
    let method = vm.add_method(proto, vm.key("values"), "values", 0, values);
    vm.put(proto, keys.iterator, method.into(), Attributes::HIDDEN);
    let shared = vm.realm().array_text.get();
    vm.put(proto, keys.to_string, shared, Attributes::HIDDEN);
    for (element, function) in Element::ALL.into_iter().zip(CLASSES) {
        let proto = vm.proto(proto_of(element));
        let own = vm.add_constructor(element.name(), 3, function, proto);
        own.set_proto(vm, Some(class));
        let size = Value::from(element.size());
        for object in [own, proto] {
            vm.put(object, vm.key("BYTES_PER_ELEMENT"), size, Attributes::NONE);
        }
    }
}

/// `new DataView()`
fn data_view(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("DataView"));
    }
    let buffer = args
        .get(0)
        .as_object()
        .filter(|object| object.data::<BufferData>().is_some());
    let Some(buffer) = buffer else {
        let message = "First argument to DataView constructor must be an ArrayBuffer";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let offset = vm.to_index(args.get(1))?;
    let data = buffer_data(&buffer);
    let check = |fixed: Option<usize>| -> Result<()> {
        if data.is_detached() {
            return Err(vm.fail_detached("DataView"));
        }
        let end = offset.saturating_add(fixed.unwrap_or(0));
        if end > data.len() {
            let message = format!("Offset {offset} is outside the bounds of the DataView");
            return Err(vm.fail(ErrorKind::Range, &message));
        }
        Ok(())
    };
    check(None)?;
    let fixed = if !args.get(2).is_undefined() {
        Some(vm.to_index(args.get(2))?)
    } else if data.max.is_some() {
        None
    } else {
        Some(data.len() - offset)
    };
    check(fixed)?;
    let proto = vm.proto_for(args.new_target, Proto::DataView)?;
    check(fixed)?;
    let view = DataViewData(ViewData {
        buffer,
        element: Element::Uint8,
        offset,
        fixed,
    });
    let shape = vm.root_shape(Some(proto));
    Ok(Object::with(vm, Kind::Object, shape, view).into())
}

/// Returns the data view a method was called on.
fn this_view(vm: &Vm, args: &Args, method: &str) -> Result<Obj> {
    args.this
        .as_object()
        .filter(|object| object.data::<DataViewData>().is_some())
        .ok_or_else(|| vm.fail_receiver("DataView", method))
}

/// Returns the data of an object known to be a data view.
fn view_data(object: &Obj) -> &ViewData {
    &unsafe { object.data_unchecked::<DataViewData>() }.0
}

/// `DataView.prototype.buffer`
fn view_buffer(vm: &Vm, args: &Args) -> Result {
    let object = this_view(vm, args, "buffer")?;
    Ok(view_data(&object).buffer.into())
}

/// `DataView.prototype.byteLength`
fn view_byte_length(vm: &Vm, args: &Args) -> Result {
    let object = this_view(vm, args, "byteLength")?;
    match view_data(&object).count() {
        Some(length) => Ok(length.into()),
        None => Ok(Value::ZERO),
    }
}

/// `DataView.prototype.byteOffset`
fn view_byte_offset(vm: &Vm, args: &Args) -> Result {
    let object = this_view(vm, args, "byteOffset")?;
    let view = view_data(&object);
    match view.count() {
        Some(_) => Ok(view.offset.into()),
        None => Ok(Value::ZERO),
    }
}

/// Returns the address of a value in a data view.
fn view_place(vm: &Vm, view: &ViewData, at: usize, size: usize) -> Result<*mut u8> {
    let Some(length) = view.count() else {
        return Err(vm.fail_detached("DataView method"));
    };
    if at.checked_add(size).is_none_or(|end| end > length) {
        let message = "Offset is outside the bounds of the DataView";
        return Err(vm.fail(ErrorKind::Range, message));
    }
    Ok(unsafe { view.buffer().start().add(view.offset + at) })
}

/// Reads a value from a data view.
fn read_view(vm: &Vm, args: &Args, element: Element) -> Result {
    let object = this_view(vm, args, "get")?;
    let at = vm.to_index(args.get(0))?;
    let is_little = Vm::to_bool(args.get(1));
    let size = element.size();
    let place = view_place(vm, view_data(&object), at, size)?;
    let mut bytes = [0; 8];
    unsafe { place.copy_to_nonoverlapping(bytes.as_mut_ptr(), size) };
    if !is_little {
        bytes[..size].reverse();
    }
    Ok(unsafe { element.read(&vm.heap, bytes.as_ptr()) })
}

/// Writes a value to a data view.
fn write_view(vm: &Vm, args: &Args, element: Element) -> Result {
    let object = this_view(vm, args, "set")?;
    if view_data(&object).buffer().is_immutable {
        return Err(vm.fail(ErrorKind::Type, IMMUTABLE));
    }
    let at = vm.to_index(args.get(0))?;
    let mut bytes = vm.encode_element(element, args.get(1))?;
    let is_little = Vm::to_bool(args.get(2));
    let size = element.size();
    let place = view_place(vm, view_data(&object), at, size)?;
    if !is_little {
        bytes[..size].reverse();
    }
    unsafe { place.copy_from_nonoverlapping(bytes.as_ptr(), size) };
    Ok(Value::UNDEFINED)
}

/// Declares the methods of data views for each type.
macro_rules! view_methods {
    ($($element:ident),*) => {
        [$((
            Element::$element,
            |vm, args| read_view(vm, args, Element::$element),
            |vm, args| write_view(vm, args, Element::$element),
        )),*]
    };
}

/// The methods of data views.
const VIEW_METHODS: [(Element, NativeFn, NativeFn); 11] = view_methods!(
    Int8, Uint8, Int16, Uint16, Int32, Uint32, Float16, Float32, Float64, BigInt64, BigUint64
);

/// Adds `DataView`.
fn install_view(vm: &Vm) {
    let proto = vm.proto(Proto::DataView);
    vm.add_constructor("DataView", 1, data_view, proto);
    let getters: [(&str, NativeFn); 3] = [
        ("buffer", view_buffer),
        ("byteLength", view_byte_length),
        ("byteOffset", view_byte_offset),
    ];
    for (name, getter) in getters {
        vm.add_getter(proto, vm.key(name), name, getter);
    }
    for (element, read, write) in VIEW_METHODS {
        let name = element.name().trim_end_matches("Array");
        vm.add_methods(
            proto,
            &[
                (&format!("get{name}"), 1, read),
                (&format!("set{name}"), 2, write),
            ],
        );
    }
    vm.add_tag(proto, "DataView");
}

/// Returns the array and index a function of `Atomics` was called with to
/// change an element.
fn atomic_target(vm: &Vm, args: &Args) -> Result<(Obj, usize)> {
    let array = args.get(0).as_object();
    if let Some(array) = array.filter(|array| array.kind() == Kind::TypedArray) {
        check_mutable(vm, &array)?;
    }
    atomic_place(vm, args, false)
}

/// Checks again that an element is there after programs could run.
fn atomic_check(vm: &Vm, array: Obj, at: usize) -> Result<()> {
    match view(&array).count() {
        None => Err(vm.fail_detached("Atomics operation")),
        Some(length) if at >= length => {
            Err(vm.fail(ErrorKind::Range, "Invalid atomic access index"))
        }
        Some(_) => Ok(()),
    }
}

/// Returns the array and index a function of `Atomics` was called with.
fn atomic_place(vm: &Vm, args: &Args, waits: bool) -> Result<(Obj, usize)> {
    let object = args
        .get(0)
        .as_object()
        .filter(|object| object.kind() == Kind::TypedArray);
    let Some(array) = object else {
        return Err(vm.fail(ErrorKind::Type, "The argument is not a typed array"));
    };
    let element = view(&array).element;
    let fits = if waits {
        matches!(element, Element::Int32 | Element::BigInt64)
    } else {
        !matches!(
            element,
            Element::Uint8Clamped | Element::Float16 | Element::Float32 | Element::Float64
        )
    };
    if !fits {
        let message = "The typed array has the wrong type for an atomic operation";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let (_, length) = check_array(vm, args.get(0), "Atomics")?;
    let at = vm.to_index(args.get(1))?;
    if at >= length {
        return Err(vm.fail(ErrorKind::Range, "Invalid atomic access index"));
    }
    Ok((array, at))
}

/// Runs an operation on the bits of an element while no other thread touches
/// it. Returns the old value.
fn atomic_update(vm: &Vm, array: Obj, at: usize, change: impl Fn(u64) -> u64) -> Result {
    use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::SeqCst};
    atomic_check(vm, array, at)?;
    let view = view(&array);
    let Some(place) = view.place(at) else {
        return Err(vm.fail_detached("Atomics operation"));
    };
    macro_rules! update {
        ($atomic:ty, $word:ty) => {{
            let cell = unsafe { &*place.cast::<$atomic>() };
            let mut old = cell.load(SeqCst);
            loop {
                let new = change(old.into()) as $word;
                match cell.compare_exchange_weak(old, new, SeqCst, SeqCst) {
                    Ok(_) => break,
                    Err(now) => old = now,
                }
            }
            u64::from(old)
        }};
    }
    let old = match view.element.size() {
        1 => update!(AtomicU8, u8),
        2 => update!(AtomicU16, u16),
        4 => update!(AtomicU32, u32),
        _ => update!(AtomicU64, u64),
    };
    let bytes = old.to_ne_bytes();
    Ok(unsafe { view.element.read(&vm.heap, bytes.as_ptr()) })
}

/// Reads the operand of an atomic operation. Returns its bits and itself.
fn operand(vm: &Vm, element: Element, value: Value) -> Result<(u64, Value)> {
    if element.is_big() {
        let number = vm.to_bigint(value)?;
        let bits = number.low_bits();
        return Ok((bits, BigInt::alloc(&vm.heap, number)));
    }
    let number = vm.to_integer(value)?;
    let bytes = element.encode(number);
    Ok((u64::from_ne_bytes(bytes), number.into()))
}

/// Runs an operation with one operand.
fn atomic(vm: &Vm, args: &Args, change: fn(u64, u64) -> u64) -> Result {
    let (array, at) = atomic_target(vm, args)?;
    let (bits, _) = operand(vm, view(&array).element, args.get(2))?;
    atomic_update(vm, array, at, |old| change(old, bits))
}

/// `Atomics.add`
fn atomic_add(vm: &Vm, args: &Args) -> Result {
    atomic(vm, args, u64::wrapping_add)
}

/// `Atomics.and`
fn atomic_and(vm: &Vm, args: &Args) -> Result {
    atomic(vm, args, |a, b| a & b)
}

/// `Atomics.exchange`
fn atomic_exchange(vm: &Vm, args: &Args) -> Result {
    atomic(vm, args, |_, new| new)
}

/// `Atomics.or`
fn atomic_or(vm: &Vm, args: &Args) -> Result {
    atomic(vm, args, |a, b| a | b)
}

/// `Atomics.sub`
fn atomic_sub(vm: &Vm, args: &Args) -> Result {
    atomic(vm, args, u64::wrapping_sub)
}

/// `Atomics.xor`
fn atomic_xor(vm: &Vm, args: &Args) -> Result {
    atomic(vm, args, |a, b| a ^ b)
}

/// `Atomics.load`
fn atomic_load(vm: &Vm, args: &Args) -> Result {
    let (array, at) = atomic_place(vm, args, false)?;
    atomic_update(vm, array, at, |old| old)
}

/// `Atomics.store`
fn atomic_store(vm: &Vm, args: &Args) -> Result {
    let (array, at) = atomic_target(vm, args)?;
    let (bits, value) = operand(vm, view(&array).element, args.get(2))?;
    atomic_update(vm, array, at, |_| bits)?;
    Ok(value)
}

/// `Atomics.compareExchange`
fn atomic_compare(vm: &Vm, args: &Args) -> Result {
    let (array, at) = atomic_target(vm, args)?;
    let element = view(&array).element;
    let (expected, _) = operand(vm, element, args.get(2))?;
    let (new, _) = operand(vm, element, args.get(3))?;
    let mask = u64::MAX >> (64 - element.size() * 8);
    atomic_update(vm, array, at, |old| {
        if old == expected & mask { new } else { old }
    })
}

/// `Atomics.isLockFree`
fn is_lock_free(vm: &Vm, args: &Args) -> Result {
    let size = vm.to_integer(args.get(0))?;
    Ok([1.0, 2.0, 4.0, 8.0].contains(&size).into())
}

/// `Atomics.pause`
fn pause(vm: &Vm, args: &Args) -> Result {
    let count = args.get(0);
    let is_whole = count.as_number().is_some_and(|count| count.fract() == 0.0);
    if !count.is_undefined() && !is_whole {
        return Err(vm.fail(ErrorKind::Type, "The argument must be an integer"));
    }
    std::hint::spin_loop();
    Ok(Value::UNDEFINED)
}

/// `Atomics.notify`
fn notify(vm: &Vm, args: &Args) -> Result {
    let (array, at) = atomic_place(vm, args, true)?;
    let count = if args.get(2).is_undefined() {
        f64::INFINITY
    } else {
        vm.to_integer(args.get(2))?.max(0.0)
    };
    if !view(&array).buffer().is_shared {
        return Ok(Value::ZERO);
    }
    let place = view(&array).place(at).map_or(0, |place| place as usize);
    Ok(crate::wait::wake(place, count).into())
}

/// Waits on an element until another thread wakes this one.
fn wait_on(vm: &Vm, args: &Args, is_async: bool) -> Result {
    let array = args.get(0).as_object();
    let array = array.filter(|array| array.kind() == Kind::TypedArray);
    if array.is_some_and(|array| !view(&array).buffer().is_shared) {
        let message = "Atomics.wait cannot be used with a buffer that is not shared";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let (array, at) = atomic_place(vm, args, true)?;
    let element = view(&array).element;
    let wanted = if element.is_big() {
        vm.to_bigint(args.get(2))?.low_bits() as i64
    } else {
        crate::number::to_int32(vm.to_number(args.get(2))?).into()
    };
    let limit = vm.to_number(args.get(3))?;
    let limit = if limit.is_nan() {
        f64::INFINITY
    } else {
        limit.max(0.0)
    };
    if !is_async && !vm.can_block.get() {
        let message = "Atomics.wait cannot be called in this context";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let Some(place) = view(&array).place(at) else {
        return Err(vm.fail_detached("Atomics.wait"));
    };
    if !is_async {
        let how = crate::wait::wait(place, element.size(), wanted, limit);
        return Ok(vm.text(how));
    }
    let now = crate::wait::load(place, element.size());
    let mut value = vm.text("not-equal");
    let mut waits = false;
    if now == wanted {
        if limit == 0.0 {
            value = vm.text("timed-out");
        } else {
            let promise = vm.new_promise();
            crate::wait::add_async(vm, place as usize, promise, limit);
            value = promise.into();
            waits = true;
        }
    }
    let entries = [("async", waits.into()), ("value", value)];
    Ok(vm.object_with(&entries).into())
}

/// `Atomics.wait`
fn wait(vm: &Vm, args: &Args) -> Result {
    wait_on(vm, args, false)
}

/// `Atomics.waitAsync`
fn wait_async(vm: &Vm, args: &Args) -> Result {
    wait_on(vm, args, true)
}

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    install_buffers(vm);
    install_typed(vm);
    install_view(vm);
    let atomics = vm.add_namespace("Atomics");
    vm.add_methods(
        atomics,
        &[
            ("add", 3, atomic_add),
            ("and", 3, atomic_and),
            ("compareExchange", 4, atomic_compare),
            ("exchange", 3, atomic_exchange),
            ("isLockFree", 1, is_lock_free),
            ("load", 2, atomic_load),
            ("notify", 3, notify),
            ("or", 3, atomic_or),
            ("pause", 0, pause),
            ("store", 3, atomic_store),
            ("sub", 3, atomic_sub),
            ("wait", 4, wait),
            ("waitAsync", 4, wait_async),
            ("xor", 3, atomic_xor),
        ],
    );
}
