//! Memory that programs read and write: buffers and the arrays that show it.

use crate::bigint::{BigInt, Number};
use crate::object::Obj;
use crate::value::{Result, Value};
use crate::vm::Vm;
use gc::{Heap, Marker, Trace};
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The largest buffer in bytes.
pub const LARGEST: usize = 1 << 33;

/// Where the memory of a [`Block`] comes from.
enum Source {
    /// It is its own.
    Own,
    /// It is that of WebAssembly, which reserved room for it to grow.
    Reserved,
    /// It is the first part of another block, which it keeps.
    Part(#[allow(dead_code)] Arc<Block>),
}

/// Memory of a buffer. Several threads may share it.
pub struct Block {
    /// The first byte.
    start: *mut u8,
    /// Number of bytes there is room for.
    capacity: usize,
    /// Number of bytes programs see.
    length: AtomicUsize,
    /// Where the memory comes from.
    source: Source,
}

unsafe impl Send for Block {}
unsafe impl Sync for Block {}

impl Block {
    /// Reserves memory filled with zeros. The system provides it as it is
    /// touched. Returns nothing if there is not enough.
    pub fn new(length: usize, capacity: usize) -> Option<Block> {
        if capacity > LARGEST {
            return None;
        }
        let layout = Layout::from_size_align(capacity.max(1), 16).ok()?;
        let start = unsafe { alloc_zeroed(layout) };
        (!start.is_null()).then(|| Block {
            start,
            capacity,
            length: AtomicUsize::new(length),
            source: Source::Own,
        })
    }

    /// Reserves address space filled with zeros for the memory of WebAssembly.
    /// Programs cannot give away or shrink such a block. Returns nothing if the
    /// system refuses.
    pub fn reserve(length: usize, capacity: usize) -> Option<Block> {
        let block = Block {
            start: gc::map(capacity.max(1))?,
            capacity,
            length: AtomicUsize::new(length),
            source: Source::Reserved,
        };
        block.provide(0, length).then_some(block)
    }

    /// Asks the system for the bytes between two lengths if they are reserved
    /// only. Returns whether there is enough memory.
    fn provide(&self, before: usize, after: usize) -> bool {
        let is_reserved = matches!(self.source, Source::Reserved);
        !is_reserved
            || after <= before
            || unsafe { gc::commit(self.start.add(before), after - before) }
    }

    /// Returns a block with the same memory whose length stays as it is.
    pub fn fixed(this: &Arc<Block>) -> Block {
        let length = this.len();
        Block {
            start: this.start,
            capacity: length,
            length: AtomicUsize::new(length),
            source: Source::Part(this.clone()),
        }
    }

    /// Reports whether the memory belongs to WebAssembly.
    pub fn is_reserved(&self) -> bool {
        !matches!(self.source, Source::Own)
    }

    /// Returns the number of bytes.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.length.load(Ordering::SeqCst)
    }

    /// Reports whether there are no bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the address of the first byte.
    #[inline(always)]
    pub fn start(&self) -> *mut u8 {
        self.start
    }

    /// Changes the number of bytes, which must fit into the capacity. Bytes
    /// that vanish become zero.
    pub fn resize(&self, length: usize) {
        debug_assert!(length <= self.capacity);
        let before = self.length.swap(length, Ordering::SeqCst);
        if length < before {
            unsafe { self.start.add(length).write_bytes(0, before - length) };
        }
    }

    /// Makes a block larger if it still has the length the caller saw. Returns
    /// whether it had, or nothing if there is not enough room.
    pub fn grow_from(&self, before: usize, after: usize) -> Option<bool> {
        if after > self.capacity || !self.provide(before, after) {
            return None;
        }
        let swap = self
            .length
            .compare_exchange(before, after, Ordering::SeqCst, Ordering::SeqCst);
        Some(swap.is_ok())
    }

    /// Makes a shared block larger. Returns whether that was possible.
    pub fn grow(&self, length: usize) -> bool {
        if length > self.capacity || !self.provide(self.len(), length) {
            return false;
        }
        let update = |before| (length >= before).then_some(length);
        self.length
            .try_update(Ordering::SeqCst, Ordering::SeqCst, update)
            .is_ok()
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        match self.source {
            Source::Own => unsafe {
                let layout = Layout::from_size_align_unchecked(self.capacity.max(1), 16);
                dealloc(self.start, layout);
            },
            Source::Reserved => unsafe { gc::release(self.start, self.capacity.max(1)) },
            Source::Part(_) => {}
        }
    }
}

/// The data of a buffer.
pub struct BufferData {
    /// The memory, or nothing once it was given away.
    pub block: RefCell<Option<Arc<Block>>>,
    /// The largest number of bytes it can be resized to, if it can.
    pub max: Option<usize>,
    /// Whether several threads may use it.
    pub is_shared: bool,
    /// Whether its bytes can never change.
    pub is_immutable: bool,
}

unsafe impl Trace for BufferData {
    fn trace(&self, _: &mut Marker) {}
}

impl BufferData {
    /// Returns the number of bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.block.borrow().as_ref().map_or(0, |block| block.len())
    }

    /// Reports whether there are no bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Reports whether the memory was given away.
    #[inline]
    pub fn is_detached(&self) -> bool {
        self.block.borrow().is_none()
    }

    /// Reports whether the memory is that of WebAssembly, which programs cannot
    /// give away.
    pub fn is_reserved(&self) -> bool {
        let block = self.block.borrow();
        block.as_ref().is_some_and(|block| block.is_reserved())
    }

    /// Returns the address of the first byte.
    #[inline]
    pub fn start(&self) -> *mut u8 {
        let block = self.block.borrow();
        block
            .as_ref()
            .map_or(std::ptr::null_mut(), |block| block.start())
    }

    /// Returns the bytes.
    ///
    /// # Safety
    ///
    /// Nothing may change, resize or give away the memory meanwhile.
    pub unsafe fn bytes(&self) -> &[u8] {
        match self.len() {
            0 => &[],
            length => unsafe { std::slice::from_raw_parts(self.start(), length) },
        }
    }
}

/// The type of the elements of a typed array.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Element {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float16,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl Element {
    /// All types.
    pub const ALL: [Element; 12] = [
        Element::Int8,
        Element::Uint8,
        Element::Uint8Clamped,
        Element::Int16,
        Element::Uint16,
        Element::Int32,
        Element::Uint32,
        Element::Float16,
        Element::Float32,
        Element::Float64,
        Element::BigInt64,
        Element::BigUint64,
    ];

    /// Returns the name of its typed array.
    pub fn name(self) -> &'static str {
        match self {
            Element::Int8 => "Int8Array",
            Element::Uint8 => "Uint8Array",
            Element::Uint8Clamped => "Uint8ClampedArray",
            Element::Int16 => "Int16Array",
            Element::Uint16 => "Uint16Array",
            Element::Int32 => "Int32Array",
            Element::Uint32 => "Uint32Array",
            Element::Float16 => "Float16Array",
            Element::Float32 => "Float32Array",
            Element::Float64 => "Float64Array",
            Element::BigInt64 => "BigInt64Array",
            Element::BigUint64 => "BigUint64Array",
        }
    }

    /// Returns the number of bytes.
    #[inline(always)]
    pub fn size(self) -> usize {
        match self {
            Element::Int8 | Element::Uint8 | Element::Uint8Clamped => 1,
            Element::Int16 | Element::Uint16 | Element::Float16 => 2,
            Element::Int32 | Element::Uint32 | Element::Float32 => 4,
            Element::Float64 | Element::BigInt64 | Element::BigUint64 => 8,
        }
    }

    /// Reports whether values are big integers.
    pub fn is_big(self) -> bool {
        matches!(self, Element::BigInt64 | Element::BigUint64)
    }

    /// Reads an element.
    ///
    /// # Safety
    ///
    /// There must be as many bytes at `from` as an element has.
    #[inline]
    pub unsafe fn read(self, heap: &Heap, from: *const u8) -> Value {
        unsafe {
            match self {
                Element::Int8 => Value::int(from.cast::<i8>().read().into()),
                Element::Uint8 | Element::Uint8Clamped => Value::int(from.read().into()),
                Element::Int16 => Value::int(from.cast::<i16>().read_unaligned().into()),
                Element::Uint16 => Value::int(from.cast::<u16>().read_unaligned().into()),
                Element::Int32 => Value::int(from.cast::<i32>().read_unaligned()),
                Element::Uint32 => from.cast::<u32>().read_unaligned().into(),
                Element::Float16 => {
                    Value::number(half_to_double(from.cast::<u16>().read_unaligned()))
                }
                Element::Float32 => Value::number(from.cast::<f32>().read_unaligned().into()),
                Element::Float64 => Value::number(from.cast::<f64>().read_unaligned()),
                Element::BigInt64 => {
                    BigInt::alloc(heap, Number::from_i64(from.cast::<i64>().read_unaligned()))
                }
                Element::BigUint64 => {
                    BigInt::alloc(heap, Number::from_u64(from.cast::<u64>().read_unaligned()))
                }
            }
        }
    }

    /// Returns the bytes a number is stored as; only the first ones count.
    pub fn encode(self, number: f64) -> [u8; 8] {
        let mut bytes = [0; 8];
        match self {
            Element::Int8 | Element::Uint8 => {
                bytes[0] = crate::number::to_int32(number) as u8;
            }
            Element::Uint8Clamped => bytes[0] = number.clamp(0.0, 255.0).round_ties_even() as u8,
            Element::Int16 | Element::Uint16 => {
                let value = crate::number::to_int32(number) as u16;
                bytes[..2].copy_from_slice(&value.to_ne_bytes());
            }
            Element::Int32 | Element::Uint32 => {
                bytes[..4].copy_from_slice(&crate::number::to_int32(number).to_ne_bytes());
            }
            Element::Float16 => {
                bytes[..2].copy_from_slice(&double_to_half(number).to_ne_bytes());
            }
            Element::Float32 => bytes[..4].copy_from_slice(&(number as f32).to_ne_bytes()),
            Element::Float64 => bytes = number.to_ne_bytes(),
            Element::BigInt64 | Element::BigUint64 => {}
        }
        bytes
    }
}

/// Returns the number half precision bits stand for.
pub fn half_to_double(bits: u16) -> f64 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from(bits >> 10 & 0x1f);
    let fraction = f64::from(bits & 0x3ff);
    sign * match exponent {
        0 => fraction * 2f64.powi(-24),
        0x1f if fraction == 0.0 => f64::INFINITY,
        0x1f => f64::NAN,
        _ => (1024.0 + fraction) * 2f64.powi(exponent - 25),
    }
}

/// Returns the half precision bits closest to a number.
pub fn double_to_half(number: f64) -> u16 {
    let sign = ((number.to_bits() >> 48) & 0x8000) as u16;
    let size = number.abs();
    if size.is_nan() {
        return 0x7e00;
    }
    if size >= 65520.0 {
        return sign | 0x7c00;
    }
    if size < 2f64.powi(-14) {
        return sign | (size * 2f64.powi(24)).round_ties_even() as u16;
    }
    let exponent = ((size.to_bits() >> 52) as i32) - 1023;
    let fraction = (size * 2f64.powi(10 - exponent)).round_ties_even() as i32;
    sign | (((exponent + 14) << 10) + fraction) as u16
}

/// The data of a typed array or a data view.
pub struct ViewData {
    /// The buffer.
    pub buffer: Obj,
    /// The type of the elements. That of a data view does not matter.
    pub element: Element,
    /// The first byte.
    pub offset: usize,
    /// The number of elements, or nothing if it follows that of the buffer.
    pub fixed: Option<usize>,
}

unsafe impl Trace for ViewData {
    fn trace(&self, marker: &mut Marker) {
        self.buffer.trace(marker);
    }
}

impl ViewData {
    /// Returns the data of the buffer.
    #[inline(always)]
    pub fn buffer(&self) -> &BufferData {
        unsafe { self.buffer.data_unchecked::<BufferData>() }
    }

    /// Returns the number of elements, or nothing if the buffer is too small
    /// or gone.
    #[inline]
    pub fn count(&self) -> Option<usize> {
        let buffer = self.buffer();
        let block = buffer.block.borrow();
        let bytes = block.as_ref()?.len();
        match self.fixed {
            Some(count) => (self.offset + count * self.element.size() <= bytes).then_some(count),
            None => Some(bytes.checked_sub(self.offset)? / self.element.size()),
        }
    }

    /// Returns the address of an element that exists.
    #[inline]
    pub fn place(&self, index: usize) -> Option<*mut u8> {
        if index >= self.count()? {
            return None;
        }
        let at = self.offset + index * self.element.size();
        Some(unsafe { self.buffer().start().add(at) })
    }

    /// Returns the value of an element.
    #[inline]
    pub fn get(&self, heap: &Heap, index: usize) -> Option<Value> {
        let place = self.place(index)?;
        Some(unsafe { self.element.read(heap, place) })
    }

    /// Stores the bytes of an element if it exists.
    #[inline]
    pub fn put(&self, index: usize, bytes: [u8; 8]) {
        if let Some(place) = self.place(index) {
            unsafe { place.copy_from_nonoverlapping(bytes.as_ptr(), self.element.size()) };
        }
    }
}

impl Vm {
    /// Returns the bytes a value is stored as in a typed array.
    ///
    /// # Errors
    ///
    /// Fails when the value is no number or big integer, as the type wants.
    pub fn encode_element(&self, element: Element, value: Value) -> Result<[u8; 8]> {
        if element.is_big() {
            let number = self.to_bigint(value)?;
            return Ok(number.low_bits().to_ne_bytes());
        }
        if let Some(int) = value.as_int()
            && matches!(element, Element::Int32 | Element::Uint32)
        {
            return Ok(i64::from(int).to_ne_bytes());
        }
        Ok(element.encode(self.to_number(value)?))
    }
}
