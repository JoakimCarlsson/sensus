//! Runs compiled functions.
//!
//! Each instruction is a word: its number and three operands of 16 bits, which
//! are mostly slots of the running function. Some have more words behind them.
//! The function for an instruction ends by calling that of the next one. The
//! optimizer turns this into a jump, so that the native stack does not grow;
//! that needs all of them to have the same few parameters.

use crate::convert;
use crate::heap::{self, HEAP};
use crate::module::Module;
use crate::simd::{self, SIMD};
use crate::store::{Exn, Func, Instance, Memory, Store, func};
use crate::threads::{ATOMICS, Atomic};
use crate::types::{Func as FuncType, TypeRef};
use gc::Gc;
use js::buffer::Block;
use js::vm::{ErrorKind, Vm};
use std::ops::Range;
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

/// The address of the next word.
pub(crate) type Ip = *const u64;
/// The address of the first slot of the running function.
pub(crate) type Fp = *mut u64;
/// Runs an instruction. It is given the address behind its word, the slots, the
/// word, the start and length of the first memory, and the context.
#[cfg(not(windows))]
pub(crate) type Handler = unsafe fn(Ip, Fp, u64, *mut u8, usize, *mut Context);
/// Runs an instruction, with the parameters above.
#[cfg(windows)]
pub(crate) type Handler = unsafe extern "sysv64" fn(Ip, Fp, u64, *mut u8, usize, *mut Context);

/// Defines a function that instructions run through. All its parameters are in
/// registers, or calls at its end would be no jumps.
#[cfg(not(windows))]
macro_rules! handler {
    ($($item:tt)*) => { $($item)* };
}

/// Defines a function that instructions run through. All its parameters are in
/// registers, or calls at its end would be no jumps. Windows has only four
/// registers for them, so that its functions are called as elsewhere.
#[cfg(windows)]
macro_rules! handler {
    ($(#[$note:meta])* $reach:vis unsafe fn $($rest:tt)*) => {
        $(#[$note])*
        #[allow(improper_ctypes_definitions)]
        $reach unsafe extern "sysv64" fn $($rest)*
    };
}
pub(crate) use handler;

/// The number of slots all running functions have together.
const SLOTS: usize = 1 << 19;
/// The number of slots between the parameters and the variables of a function:
/// the next word of the caller, its slots and its instance.
pub(crate) const LINK: u32 = 3;

/// Why a program stops.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Trap {
    /// It said so.
    Unreachable,
    /// It used memory that is not there.
    MemoryBounds,
    /// It divided by 0.
    DivideByZero,
    /// The quotient has too many bits.
    DivideOverflow,
    /// It wanted the remainder of a division by 0.
    RemainderByZero,
    /// A float does not fit an integer.
    Float,
    /// It used an element that is not in the table.
    TableBounds,
    /// It called a function through a table that is not there or has another
    /// type.
    Signature,
    /// It used what a null reference points to.
    Null,
    /// A reference has not the wanted type.
    Cast,
    /// It used an element that is not in the array.
    ArrayBounds,
    /// It made an array that is too large.
    ArraySize,
    /// It used an address that is no multiple of the size.
    Unaligned,
    /// It waited where that is not allowed.
    Wait,
    /// It used a data segment beyond its end.
    DataBounds,
    /// It used an element segment beyond its end.
    ElementBounds,
    /// There is no character with this number.
    CodePoint,
    /// It used a character that is not in the string.
    StringBounds,
    /// Too many functions run at once.
    Overflow,
    /// The host wants it to stop.
    Interrupted,
}

impl Trap {
    /// Returns what programs are told.
    pub fn message(self) -> &'static str {
        match self {
            Trap::Unreachable => "unreachable",
            Trap::MemoryBounds => "memory access out of bounds",
            Trap::DivideByZero => "divide by zero",
            Trap::DivideOverflow => "divide result unrepresentable",
            Trap::RemainderByZero => "remainder by zero",
            Trap::Float => "float unrepresentable in integer range",
            Trap::TableBounds => "table index is out of bounds",
            Trap::Signature => "null function or function signature mismatch",
            Trap::Null => "dereferencing a null pointer",
            Trap::Cast => "illegal cast",
            Trap::ArrayBounds => "array element access out of bounds",
            Trap::ArraySize => "requested new array is too large",
            Trap::Unaligned => "operation does not support unaligned accesses",
            Trap::Wait => "Atomics.wait cannot be called in this context",
            Trap::DataBounds => "data segment out of bounds",
            Trap::ElementBounds => "element segment out of bounds",
            Trap::CodePoint => "Invalid code point",
            Trap::StringBounds => "string offset out of bounds",
            Trap::Overflow => "Maximum call stack size exceeded",
            Trap::Interrupted => "The script was stopped",
        }
    }

    /// Returns the kind of error programs see.
    pub(crate) fn kind(self) -> ErrorKind {
        match self {
            Trap::Overflow => ErrorKind::Range,
            Trap::Interrupted => ErrorKind::Plain,
            _ => ErrorKind::Runtime,
        }
    }
}

/// Why a function did not return.
#[derive(Clone, Copy, Debug)]
pub enum Failure {
    /// It cannot go on.
    Trap(Trap),
    /// It threw an exception.
    Exn(Gc<Exn>),
    /// Something was thrown that is kept in the engine and nothing can catch.
    Thrown,
}

/// The state of the running functions.
pub(crate) struct Context {
    /// The instance the running function belongs to.
    pub instance: *const Instance,
    /// Where its variables are.
    places: *const *mut u64,
    /// Where its compiled functions are.
    codes: *const AtomicPtr<u64>,
    /// The end of the slots.
    limit: Fp,
    /// Set when the program should stop.
    interrupt: *const AtomicBool,
    /// The engine.
    pub vm: *const Vm,
    /// The first slot nothing uses, kept up to date before anything that may
    /// run a collection or call the host.
    pub top: Fp,
    /// The first slot.
    slots: Fp,
    /// Why the last function did not return.
    failure: Option<Failure>,
    /// What all instances share.
    pub store: *const Store,
    /// The link of the next function, for those that are not called directly.
    link: [u64; LINK as usize],
    /// Where the run goes on after an exception was caught.
    next: Option<(Ip, Fp)>,
}

impl Context {
    /// Reserves slots.
    pub fn new(vm: &Vm) -> Context {
        let slots = gc::map(SLOTS * 8).expect("there is address space for slots");
        let is_there = unsafe { gc::commit(slots, SLOTS * 8) };
        assert!(is_there, "there is memory for slots");
        Context {
            instance: null(),
            places: null(),
            codes: null(),
            limit: unsafe { slots.cast::<u64>().add(SLOTS) },
            interrupt: &raw const *vm.interrupt,
            vm,
            top: slots.cast(),
            slots: slots.cast(),
            failure: None,
            store: null(),
            link: [0; LINK as usize],
            next: None,
        }
    }

    /// Returns the slots in use.
    pub fn words(&self) -> Range<*const usize> {
        self.slots.cast_const().cast()..self.top.cast_const().cast()
    }

    /// Returns the instance the running function belongs to.
    #[inline(always)]
    pub fn instance(&self) -> &Instance {
        unsafe { &*self.instance }
    }

    /// Returns a memory of the running function.
    #[inline(always)]
    pub fn memory(&self, index: usize) -> &Memory {
        &self.instance().memories[index]
    }

    /// Returns the start and length of the first memory.
    #[inline]
    fn first_memory(&self) -> (*mut u8, usize) {
        let instance = unsafe { self.instance.as_ref() };
        match instance.and_then(|instance| instance.memories.first()) {
            Some(memory) => (memory.block.start(), memory.block.len()),
            None => (null_mut(), 0),
        }
    }

    /// Makes another instance the running one.
    fn enter(&mut self, instance: *const Instance) {
        self.instance = instance;
        if let Some(instance) = unsafe { instance.as_ref() } {
            self.places = instance.places.as_ptr();
            self.codes = instance.module.codes.as_ptr();
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { gc::release(self.slots.cast(), SLOTS * 8) };
    }
}

/// A value that is kept in slots.
pub(crate) trait Slot: Copy {
    /// Reads the value at a slot.
    ///
    /// # Safety
    ///
    /// The slot must exist.
    unsafe fn get(fp: Fp, at: usize) -> Self;

    /// Writes the value to a slot. All bytes of the slot are written.
    ///
    /// # Safety
    ///
    /// The slot must exist.
    unsafe fn put(self, fp: Fp, at: usize);
}

/// Implements [`Slot`] for types of at most 8 bytes by their bits.
macro_rules! slots {
    ($($name:ty: $bits:ty, $from:expr, $to:expr;)*) => {
        $(impl Slot for $name {
            #[inline(always)]
            unsafe fn get(fp: Fp, at: usize) -> Self {
                $from(unsafe { fp.add(at).cast::<$bits>().read() })
            }

            #[inline(always)]
            unsafe fn put(self, fp: Fp, at: usize) {
                unsafe { fp.add(at).write($to(self).into()) };
            }
        })*
    };
}

slots! {
    u32: u32, |bits| bits, |own| own;
    i32: u32, |bits| bits as i32, |own| own as u32;
    f32: u32, f32::from_bits, f32::to_bits;
    u64: u64, |bits| bits, |own| own;
    i64: u64, |bits| bits as i64, |own| own as u64;
    f64: u64, f64::from_bits, f64::to_bits;
    bool: u32, |bits| bits != 0, u32::from;
}

/// A number that can be an operand of 16 bits.
trait Small: Slot {
    /// Turns such an operand into the number.
    fn small(value: i16) -> Self;
}

/// Implements [`Small`] for numbers.
macro_rules! small {
    ($($name:ty)*) => {
        $(impl Small for $name {
            #[inline(always)]
            fn small(value: i16) -> Self {
                value as $name
            }
        })*
    };
}

small!(i32 u32 i64 u64);

/// Returns the first operand.
#[inline(always)]
pub(crate) fn a(word: u64) -> usize {
    (word >> 16) as u16 as usize
}

/// Returns the second operand.
#[inline(always)]
pub(crate) fn b(word: u64) -> usize {
    (word >> 32) as u16 as usize
}

/// Returns the third operand.
#[inline(always)]
pub(crate) fn c(word: u64) -> usize {
    (word >> 48) as usize
}

/// Returns the operand of 32 bits.
#[inline(always)]
pub(crate) fn wide(word: u64) -> usize {
    (word >> 32) as usize
}

/// Runs the next instruction.
#[inline(always)]
pub(crate) unsafe fn go(ip: Ip, fp: Fp, mem: *mut u8, len: usize, ctx: *mut Context) {
    unsafe {
        let word = ip.read();
        let handler = *TABLE.get_unchecked(word as u16 as usize);
        handler(ip.add(1), fp, word, mem, len, ctx)
    }
}

/// Returns to the run, which goes on with an instruction. What keeps anything
/// in memory of its own ends like this: calls at its end are no jumps, so that
/// the native stack would grow with each instruction.
#[inline(always)]
pub(crate) unsafe fn pause(ip: Ip, fp: Fp, _: *mut u8, _: usize, ctx: *mut Context) {
    unsafe { (*ctx).next = Some((ip, fp)) };
}

handler! {
    /// Stops the running functions.
    #[cold]
    #[inline(never)]
    pub(crate) unsafe fn trap(ctx: *mut Context, trap: Trap) {
        unsafe { (*ctx).failure = Some(Failure::Trap(trap)) };
    }
}

/// Reports whether a value takes more than a slot.
const fn is_large<T>() -> bool {
    size_of::<T>() > 8
}

handler! {
    /// Lets a failure of something the running function called take its way.
    #[cold]
    #[inline(never)]
    pub(crate) unsafe fn fail(ip: Ip, fp: Fp, ctx: *mut Context, failure: Failure) {
        match failure {
            Failure::Exn(exn) => unsafe { throw(ip, fp, ctx, exn) },
            _ => unsafe { (*ctx).failure = Some(failure) },
        }
    }
}

/// Defines functions for instructions, which go on with the next one unless
/// they return before.
macro_rules! handlers {
    ($end:ident: $($(#[$note:meta])* fn $name:ident($ip:ident, $fp:ident, $word:ident, $mem:ident, $len:ident, $ctx:ident) $body:block)*) => {
        $(crate::run::handler! {
        $(#[$note])*
        #[allow(unused_mut, unused_variables, unused_assignments)]
        pub(crate) unsafe fn $name(
            mut $ip: Ip,
            mut $fp: Fp,
            $word: u64,
            mut $mem: *mut u8,
            mut $len: usize,
            $ctx: *mut Context,
        ) {
            unsafe {
                $body
                $end($ip, $fp, $mem, $len, $ctx)
            }
        }
        })*
    };
}
pub(crate) use handlers;

/// Returns a function that captures nothing from its type.
#[inline(always)]
fn conjure<F: Copy>() -> F {
    const { assert!(size_of::<F>() == 0) };
    unsafe { NonNull::<F>::dangling().read() }
}

/// Computes with one operand that may take more than a slot.
#[inline(never)]
unsafe fn apply_unary<A: Slot, R: Slot, F: Fn(A) -> R + Copy>(fp: Fp, word: u64) {
    unsafe { conjure::<F>()(A::get(fp, b(word))).put(fp, a(word)) }
}

/// Computes with two operands that may take more than a slot.
#[inline(never)]
unsafe fn apply_binary<A: Slot, B: Slot, R: Slot, F: Fn(A, B) -> R + Copy>(fp: Fp, word: u64) {
    unsafe {
        let result = conjure::<F>()(A::get(fp, b(word)), B::get(fp, c(word)));
        result.put(fp, a(word));
    }
}

/// Reads a value that may take more than a slot.
#[inline(never)]
unsafe fn apply_load<M: Copy, R: Slot, F: Fn(M) -> R + Copy>(place: *mut u8, fp: Fp, word: u64) {
    unsafe {
        let value = place.cast::<M>().read_unaligned();
        conjure::<F>()(value).put(fp, a(word));
    }
}

handler! {
    /// Runs an instruction with one operand.
    unsafe fn run_unary<A: Slot, R: Slot, F: Fn(A) -> R + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            if const { is_large::<A>() || is_large::<R>() } {
                apply_unary::<A, R, F>(fp, word);
            } else {
                conjure::<F>()(A::get(fp, b(word))).put(fp, a(word));
            }
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Runs an instruction with one operand that may trap.
    unsafe fn run_try_unary<A: Slot, R: Slot, F: Fn(A) -> Result<R, Trap> + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            match conjure::<F>()(A::get(fp, b(word))) {
                Ok(result) => result.put(fp, a(word)),
                Err(why) => return trap(ctx, why),
            }
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Runs an instruction with two operands.
    unsafe fn run_binary<A: Slot, B: Slot, R: Slot, F: Fn(A, B) -> R + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            if const { is_large::<A>() || is_large::<R>() } {
                apply_binary::<A, B, R, F>(fp, word);
            } else {
                let result = conjure::<F>()(A::get(fp, b(word)), B::get(fp, c(word)));
                result.put(fp, a(word));
            }
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Runs an instruction with two operands that may trap.
    unsafe fn run_try_binary<A: Slot, R: Slot, F: Fn(A, A) -> Result<R, Trap> + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            match conjure::<F>()(A::get(fp, b(word)), A::get(fp, c(word))) {
                Ok(result) => result.put(fp, a(word)),
                Err(why) => return trap(ctx, why),
            }
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Runs an instruction whose second operand is a small number.
    unsafe fn run_small<A: Small, R: Slot, F: Fn(A, A) -> R + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let result = conjure::<F>()(A::get(fp, b(word)), A::small(c(word) as i16));
            result.put(fp, a(word));
            go(ip, fp, mem, len, ctx)
        }
    }
}

/// Jumps by some words and goes on there, unless the program should stop.
#[inline(always)]
unsafe fn jump(ip: Ip, by: isize, fp: Fp, mem: *mut u8, len: usize, ctx: *mut Context) {
    unsafe {
        if by < 0 && (*(*ctx).interrupt).load(Ordering::Relaxed) {
            return trap(ctx, Trap::Interrupted);
        }
        go(ip.offset(by), fp, mem, len, ctx)
    }
}

handler! {
    /// Jumps if a comparison of two slots says so.
    unsafe fn run_branch<A: Slot, F: Fn(A, A) -> bool + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            if conjure::<F>()(A::get(fp, a(word)), A::get(fp, b(word))) {
                return jump(ip, c(word) as i16 as isize, fp, mem, len, ctx);
            }
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Jumps if a comparison of a slot and a small number says so.
    unsafe fn run_small_branch<A: Small, F: Fn(A, A) -> bool + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            if conjure::<F>()(A::get(fp, a(word)), A::small(b(word) as i16)) {
                return jump(ip, c(word) as i16 as isize, fp, mem, len, ctx);
            }
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Looks at the length of the first memory again after an address was outside
    /// of it, since another thread or function may have made it larger.
    #[cold]
    #[inline(never)]
    unsafe fn outside(ip: Ip, fp: Fp, _: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            let (_, now) = (*ctx).first_memory();
            if now > len {
                return go(ip.sub(1), fp, mem, now, ctx);
            }
            trap(ctx, Trap::MemoryBounds)
        }
    }
}

handler! {
    /// Reads from the first memory.
    unsafe fn run_load<M: Copy, R: Slot, F: Fn(M) -> R + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let at = u32::get(fp, b(word)) as usize + c(word);
            if at + size_of::<M>() > len {
                return outside(ip, fp, word, mem, len, ctx);
            }
            let value = mem.add(at).cast::<M>().read_unaligned();
            conjure::<F>()(value).put(fp, a(word));
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Writes to the first memory.
    unsafe fn run_store<M: Copy, R: Slot, F: Fn(R) -> M + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let at = u32::get(fp, a(word)) as usize + c(word);
            if at + size_of::<M>() > len {
                return outside(ip, fp, word, mem, len, ctx);
            }
            let value = conjure::<F>()(R::get(fp, b(word)));
            mem.add(at).cast::<M>().write_unaligned(value);
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Returns the address in any memory for a slot and an offset if there are
    /// enough bytes.
    #[inline]
    pub(crate) unsafe fn locate(
        ctx: *mut Context,
        memory: usize,
        index: u64,
        offset: u64,
        size: usize,
    ) -> Option<*mut u8> {
        locate_block(unsafe { &(*ctx).memory(memory).block }, index, offset, size)
    }
}

/// Returns an address in a block if there are enough bytes.
#[inline]
pub(crate) fn locate_block(block: &Block, index: u64, offset: u64, size: usize) -> Option<*mut u8> {
    let at = index.checked_add(offset)?;
    let end = at.checked_add(size as u64)?;
    (end <= block.len() as u64).then(|| unsafe { block.start().add(at as usize) })
}

handler! {
    /// Reads from any memory. The offset is in the next word.
    pub(crate) unsafe fn run_wide_load<M: Copy, R: Slot, F: Fn(M) -> R + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let index = u64::get(fp, b(word));
            let Some(place) = locate(ctx, c(word), index, ip.read(), size_of::<M>()) else {
                return trap(ctx, Trap::MemoryBounds);
            };
            if const { is_large::<R>() } {
                apply_load::<M, R, F>(place, fp, word);
            } else {
                let value = place.cast::<M>().read_unaligned();
                conjure::<F>()(value).put(fp, a(word));
            }
            go(ip.add(1), fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Writes to any memory. The offset is in the next word.
    unsafe fn run_wide_store<M: Copy, R: Slot, F: Fn(R) -> M + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let index = u64::get(fp, a(word));
            let Some(place) = locate(ctx, c(word), index, ip.read(), size_of::<M>()) else {
                return trap(ctx, Trap::MemoryBounds);
            };
            let value = conjure::<F>()(R::get(fp, b(word)));
            place.cast::<M>().write_unaligned(value);
            go(ip.add(1), fp, mem, len, ctx)
        }
    }
}

/// Makes the handler for a function with one operand.
pub(crate) const fn unary<A: Slot, R: Slot, F: Fn(A) -> R + Copy>(_: F) -> Handler {
    run_unary::<A, R, F>
}

/// Makes the handler for a function with one operand that may trap.
const fn try_unary<A: Slot, R: Slot, F: Fn(A) -> Result<R, Trap> + Copy>(_: F) -> Handler {
    run_try_unary::<A, R, F>
}

/// Makes the handler for a function with two operands.
pub(crate) const fn binary<A: Slot, B: Slot, R: Slot, F: Fn(A, B) -> R + Copy>(_: F) -> Handler {
    run_binary::<A, B, R, F>
}

/// Makes the handler for a function with two operands that may trap.
const fn try_binary<A: Slot, R: Slot, F: Fn(A, A) -> Result<R, Trap> + Copy>(_: F) -> Handler {
    run_try_binary::<A, R, F>
}

/// Makes the handler for a function whose second operand is a small number.
const fn small<A: Small, R: Slot, F: Fn(A, A) -> R + Copy>(_: F) -> Handler {
    run_small::<A, R, F>
}

/// Makes the handlers that jump after a comparison, with another slot and with
/// a small number.
const fn branch<A: Small, F: Fn(A, A) -> bool + Copy>(_: F) -> [Handler; 2] {
    [run_branch::<A, F>, run_small_branch::<A, F>]
}

/// Makes the handlers that read from the first and from any memory.
const fn load<M: Copy, R: Slot, F: Fn(M) -> R + Copy>(_: F) -> [Handler; 2] {
    [run_load::<M, R, F>, run_wide_load::<M, R, F>]
}

/// Makes the handlers that write to the first and to any memory.
const fn store<M: Copy, R: Slot, F: Fn(R) -> M + Copy>(_: F) -> [Handler; 2] {
    [run_store::<M, R, F>, run_wide_store::<M, R, F>]
}

/// Defines the smaller and the larger of two floats.
macro_rules! extremes {
    ($($min:ident $max:ident $name:ty;)*) => {
        $(/// Returns the smaller number, or none if one is none.
        #[inline(always)]
        pub(crate) fn $min(a: $name, b: $name) -> $name {
            if a < b {
                a
            } else if b < a {
                b
            } else if a == b {
                <$name>::from_bits(a.to_bits() | b.to_bits())
            } else {
                a + b
            }
        }

        /// Returns the larger number, or none if one is none.
        #[inline(always)]
        pub(crate) fn $max(a: $name, b: $name) -> $name {
            if a > b {
                a
            } else if b > a {
                b
            } else if a == b {
                <$name>::from_bits(a.to_bits() & b.to_bits())
            } else {
                a + b
            }
        })*
    };
}

extremes! {
    min32 max32 f32;
    min64 max64 f64;
}

/// Defines a function that rounds a float to an integer or traps.
macro_rules! truncate {
    ($($name:ident $from:ty => $to:ty, $low:expr, $high:expr;)*) => {
        $(/// Rounds towards 0. Traps if the result does not fit.
        #[inline(always)]
        fn $name(value: $from) -> Result<$to, Trap> {
            if value > $low && value < $high {
                Ok(value as $to)
            } else {
                Err(Trap::Float)
            }
        })*
    };
}

truncate! {
    i32_f32 f32 => i32, -2_147_483_904.0, 2_147_483_648.0;
    u32_f32 f32 => u32, -1.0, 4_294_967_296.0;
    i32_f64 f64 => i32, -2_147_483_649.0, 2_147_483_648.0;
    u32_f64 f64 => u32, -1.0, 4_294_967_296.0;
    i64_f32 f32 => i64, -9_223_373_136_366_403_584.0, 9_223_372_036_854_775_808.0;
    u64_f32 f32 => u64, -1.0, 18_446_744_073_709_551_616.0;
    i64_f64 f64 => i64, -9_223_372_036_854_777_856.0, 9_223_372_036_854_775_808.0;
    u64_f64 f64 => u64, -1.0, 18_446_744_073_709_551_616.0;
}

/// Makes a float that is no number a quiet one, as rounding does.
#[inline(always)]
pub(crate) fn quiet32(value: f32) -> f32 {
    if value.is_nan() { value + value } else { value }
}

/// Makes a float that is no number a quiet one, as rounding does.
#[inline(always)]
pub(crate) fn quiet64(value: f64) -> f64 {
    if value.is_nan() { value + value } else { value }
}

/// The instructions 0x45 to 0xc4 of the binary form.
const NUMERIC: [Handler; 128] = [
    unary(|a: u32| a == 0),
    binary(|a: u32, b: u32| a == b),
    binary(|a: u32, b: u32| a != b),
    binary(|a: i32, b: i32| a < b),
    binary(|a: u32, b: u32| a < b),
    binary(|a: i32, b: i32| a > b),
    binary(|a: u32, b: u32| a > b),
    binary(|a: i32, b: i32| a <= b),
    binary(|a: u32, b: u32| a <= b),
    binary(|a: i32, b: i32| a >= b),
    binary(|a: u32, b: u32| a >= b),
    unary(|a: u64| a == 0),
    binary(|a: u64, b: u64| a == b),
    binary(|a: u64, b: u64| a != b),
    binary(|a: i64, b: i64| a < b),
    binary(|a: u64, b: u64| a < b),
    binary(|a: i64, b: i64| a > b),
    binary(|a: u64, b: u64| a > b),
    binary(|a: i64, b: i64| a <= b),
    binary(|a: u64, b: u64| a <= b),
    binary(|a: i64, b: i64| a >= b),
    binary(|a: u64, b: u64| a >= b),
    binary(|a: f32, b: f32| a == b),
    binary(|a: f32, b: f32| a != b),
    binary(|a: f32, b: f32| a < b),
    binary(|a: f32, b: f32| a > b),
    binary(|a: f32, b: f32| a <= b),
    binary(|a: f32, b: f32| a >= b),
    binary(|a: f64, b: f64| a == b),
    binary(|a: f64, b: f64| a != b),
    binary(|a: f64, b: f64| a < b),
    binary(|a: f64, b: f64| a > b),
    binary(|a: f64, b: f64| a <= b),
    binary(|a: f64, b: f64| a >= b),
    unary(|a: u32| a.leading_zeros()),
    unary(|a: u32| a.trailing_zeros()),
    unary(|a: u32| a.count_ones()),
    binary(|a: u32, b: u32| a.wrapping_add(b)),
    binary(|a: u32, b: u32| a.wrapping_sub(b)),
    binary(|a: u32, b: u32| a.wrapping_mul(b)),
    try_binary(|a: i32, b: i32| match b {
        0 => Err(Trap::DivideByZero),
        _ => a.checked_div(b).ok_or(Trap::DivideOverflow),
    }),
    try_binary(|a: u32, b: u32| a.checked_div(b).ok_or(Trap::DivideByZero)),
    try_binary(|a: i32, b: i32| match b {
        0 => Err(Trap::RemainderByZero),
        _ => Ok(a.wrapping_rem(b)),
    }),
    try_binary(|a: u32, b: u32| a.checked_rem(b).ok_or(Trap::RemainderByZero)),
    binary(|a: u32, b: u32| a & b),
    binary(|a: u32, b: u32| a | b),
    binary(|a: u32, b: u32| a ^ b),
    binary(|a: u32, b: u32| a.wrapping_shl(b)),
    binary(|a: i32, b: u32| a.wrapping_shr(b)),
    binary(|a: u32, b: u32| a.wrapping_shr(b)),
    binary(|a: u32, b: u32| a.rotate_left(b & 31)),
    binary(|a: u32, b: u32| a.rotate_right(b & 31)),
    unary(|a: u64| a.leading_zeros()),
    unary(|a: u64| a.trailing_zeros()),
    unary(|a: u64| a.count_ones()),
    binary(|a: u64, b: u64| a.wrapping_add(b)),
    binary(|a: u64, b: u64| a.wrapping_sub(b)),
    binary(|a: u64, b: u64| a.wrapping_mul(b)),
    try_binary(|a: i64, b: i64| match b {
        0 => Err(Trap::DivideByZero),
        _ => a.checked_div(b).ok_or(Trap::DivideOverflow),
    }),
    try_binary(|a: u64, b: u64| a.checked_div(b).ok_or(Trap::DivideByZero)),
    try_binary(|a: i64, b: i64| match b {
        0 => Err(Trap::RemainderByZero),
        _ => Ok(a.wrapping_rem(b)),
    }),
    try_binary(|a: u64, b: u64| a.checked_rem(b).ok_or(Trap::RemainderByZero)),
    binary(|a: u64, b: u64| a & b),
    binary(|a: u64, b: u64| a | b),
    binary(|a: u64, b: u64| a ^ b),
    binary(|a: u64, b: u64| a.wrapping_shl(b as u32)),
    binary(|a: i64, b: u64| a.wrapping_shr(b as u32)),
    binary(|a: u64, b: u64| a.wrapping_shr(b as u32)),
    binary(|a: u64, b: u64| a.rotate_left(b as u32 & 63)),
    binary(|a: u64, b: u64| a.rotate_right(b as u32 & 63)),
    unary(|a: u32| a & 0x7fff_ffff),
    unary(|a: u32| a ^ 0x8000_0000),
    unary(|a: f32| quiet32(a.ceil())),
    unary(|a: f32| quiet32(a.floor())),
    unary(|a: f32| quiet32(a.trunc())),
    unary(|a: f32| quiet32(a.round_ties_even())),
    unary(|a: f32| a.sqrt()),
    binary(|a: f32, b: f32| a + b),
    binary(|a: f32, b: f32| a - b),
    binary(|a: f32, b: f32| a * b),
    binary(|a: f32, b: f32| a / b),
    binary(min32),
    binary(max32),
    binary(|a: u32, b: u32| a & 0x7fff_ffff | b & 0x8000_0000),
    unary(|a: u64| a & i64::MAX as u64),
    unary(|a: u64| a ^ i64::MIN as u64),
    unary(|a: f64| quiet64(a.ceil())),
    unary(|a: f64| quiet64(a.floor())),
    unary(|a: f64| quiet64(a.trunc())),
    unary(|a: f64| quiet64(a.round_ties_even())),
    unary(|a: f64| a.sqrt()),
    binary(|a: f64, b: f64| a + b),
    binary(|a: f64, b: f64| a - b),
    binary(|a: f64, b: f64| a * b),
    binary(|a: f64, b: f64| a / b),
    binary(min64),
    binary(max64),
    binary(|a: u64, b: u64| a & i64::MAX as u64 | b & i64::MIN as u64),
    unary(|a: u64| a as u32),
    try_unary(i32_f32),
    try_unary(u32_f32),
    try_unary(i32_f64),
    try_unary(u32_f64),
    unary(|a: i32| i64::from(a)),
    unary(|a: u32| a),
    try_unary(i64_f32),
    try_unary(u64_f32),
    try_unary(i64_f64),
    try_unary(u64_f64),
    unary(|a: i32| a as f32),
    unary(|a: u32| a as f32),
    unary(|a: i64| a as f32),
    unary(|a: u64| a as f32),
    unary(|a: f64| a as f32),
    unary(|a: i32| f64::from(a)),
    unary(|a: u32| f64::from(a)),
    unary(|a: i64| a as f64),
    unary(|a: u64| a as f64),
    unary(|a: f32| f64::from(a)),
    unary(|a: u32| a),
    unary(|a: u64| a),
    unary(|a: u32| a),
    unary(|a: u64| a),
    unary(|a: i32| i32::from(a as i8)),
    unary(|a: i32| i32::from(a as i16)),
    unary(|a: i64| i64::from(a as i8)),
    unary(|a: i64| i64::from(a as i16)),
    unary(|a: i64| i64::from(a as i32)),
];

/// The instructions whose second operand can be a small number: 0x46 to 0x4f,
/// 0x51 to 0x5a, 0x6a, 0x6c, 0x71 to 0x78, 0x7c, 0x7e and 0x83 to 0x8a.
const SMALL: [Handler; 40] = [
    small(|a: u32, b: u32| a == b),
    small(|a: u32, b: u32| a != b),
    small(|a: i32, b: i32| a < b),
    small(|a: u32, b: u32| a < b),
    small(|a: i32, b: i32| a > b),
    small(|a: u32, b: u32| a > b),
    small(|a: i32, b: i32| a <= b),
    small(|a: u32, b: u32| a <= b),
    small(|a: i32, b: i32| a >= b),
    small(|a: u32, b: u32| a >= b),
    small(|a: u64, b: u64| a == b),
    small(|a: u64, b: u64| a != b),
    small(|a: i64, b: i64| a < b),
    small(|a: u64, b: u64| a < b),
    small(|a: i64, b: i64| a > b),
    small(|a: u64, b: u64| a > b),
    small(|a: i64, b: i64| a <= b),
    small(|a: u64, b: u64| a <= b),
    small(|a: i64, b: i64| a >= b),
    small(|a: u64, b: u64| a >= b),
    small(|a: u32, b: u32| a.wrapping_add(b)),
    small(|a: u32, b: u32| a.wrapping_mul(b)),
    small(|a: u32, b: u32| a & b),
    small(|a: u32, b: u32| a | b),
    small(|a: u32, b: u32| a ^ b),
    small(|a: u32, b: u32| a.wrapping_shl(b)),
    small(|a: i32, b: i32| a.wrapping_shr(b as u32)),
    small(|a: u32, b: u32| a.wrapping_shr(b)),
    small(|a: u32, b: u32| a.rotate_left(b & 31)),
    small(|a: u32, b: u32| a.rotate_right(b & 31)),
    small(|a: u64, b: u64| a.wrapping_add(b)),
    small(|a: u64, b: u64| a.wrapping_mul(b)),
    small(|a: u64, b: u64| a & b),
    small(|a: u64, b: u64| a | b),
    small(|a: u64, b: u64| a ^ b),
    small(|a: u64, b: u64| a.wrapping_shl(b as u32)),
    small(|a: i64, b: i64| a.wrapping_shr(b as u32)),
    small(|a: u64, b: u64| a.wrapping_shr(b as u32)),
    small(|a: u64, b: u64| a.rotate_left(b as u32 & 63)),
    small(|a: u64, b: u64| a.rotate_right(b as u32 & 63)),
];

/// The jumps after the comparisons 0x46 to 0x4f and 0x51 to 0x5a.
const BRANCHES: [[Handler; 2]; 20] = [
    branch(|a: u32, b: u32| a == b),
    branch(|a: u32, b: u32| a != b),
    branch(|a: i32, b: i32| a < b),
    branch(|a: u32, b: u32| a < b),
    branch(|a: i32, b: i32| a > b),
    branch(|a: u32, b: u32| a > b),
    branch(|a: i32, b: i32| a <= b),
    branch(|a: u32, b: u32| a <= b),
    branch(|a: i32, b: i32| a >= b),
    branch(|a: u32, b: u32| a >= b),
    branch(|a: u64, b: u64| a == b),
    branch(|a: u64, b: u64| a != b),
    branch(|a: i64, b: i64| a < b),
    branch(|a: u64, b: u64| a < b),
    branch(|a: i64, b: i64| a > b),
    branch(|a: u64, b: u64| a > b),
    branch(|a: i64, b: i64| a <= b),
    branch(|a: u64, b: u64| a <= b),
    branch(|a: i64, b: i64| a >= b),
    branch(|a: u64, b: u64| a >= b),
];

/// The instructions 0xfc 0 to 7: rounding that never traps.
const ROUNDING: [Handler; 8] = [
    unary(|a: f32| a as i32),
    unary(|a: f32| a as u32),
    unary(|a: f64| a as i32),
    unary(|a: f64| a as u32),
    unary(|a: f32| a as i64),
    unary(|a: f32| a as u64),
    unary(|a: f64| a as i64),
    unary(|a: f64| a as u64),
];

/// The instructions 0x28 to 0x3e, then those for 16 bytes.
const MEMORY: [[Handler; 2]; 25] = [
    load(|a: u32| a),
    load(|a: u64| a),
    load(|a: u32| a),
    load(|a: u64| a),
    load(|a: i8| i32::from(a)),
    load(|a: u8| u32::from(a)),
    load(|a: i16| i32::from(a)),
    load(|a: u16| u32::from(a)),
    load(|a: i8| i64::from(a)),
    load(|a: u8| u64::from(a)),
    load(|a: i16| i64::from(a)),
    load(|a: u16| u64::from(a)),
    load(|a: i32| i64::from(a)),
    load(|a: u32| u64::from(a)),
    store(|a: u32| a),
    store(|a: u64| a),
    store(|a: u32| a),
    store(|a: u64| a),
    store(|a: u32| a as u8),
    store(|a: u32| a as u16),
    store(|a: u64| a as u8),
    store(|a: u64| a as u16),
    store(|a: u64| a as u32),
    load(|a: [u64; 2]| a),
    store(|a: [u64; 2]| a),
];

/// Declares the instructions that exist only inside.
macro_rules! inner {
    ($($(#[$note:meta])* $name:ident = $handler:expr,)*) => {
        /// The instructions that exist only inside.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u16)]
        pub(crate) enum Op {
            $($(#[$note])* $name,)*
        }

        /// What they do.
        const INNER: &[Handler] = &[$($handler,)*];
    };
}

inner! {
    /// Ends a run.
    Exit = exit,
    /// Traps.
    Unreachable = unreachable,
    /// a = b
    Copy = unary(|a: u64| a),
    /// The same for two slots.
    CopyPair = unary(|a: [u64; 2]| a),
    /// a = the operand of 32 bits
    Const = constant,
    /// a = the operand of 32 bits with its sign
    ConstSigned = constant_signed,
    /// a = the next word
    ConstWide = constant_wide,
    /// a = the next two words
    ConstPair = constant_pair,
    /// Sets the slots from a on, as many as the operand of 32 bits says, to 0.
    Zero = zero,
    /// Jumps.
    Jump = jump_always,
    /// Jumps if a is not 0.
    JumpIf = jump_if,
    /// Jumps if a is 0.
    JumpUnless = jump_unless,
    /// Jumps by the word of the table behind it that a says.
    JumpTable = jump_table,
    /// Jumps if the reference a is null.
    JumpNull = jump_null,
    /// Jumps if the reference a is not null.
    JumpFull = jump_full,
    /// Jumps if the reference a has the type in the next word.
    JumpCast = jump_cast,
    /// Jumps if it does not.
    JumpNotCast = jump_not_cast,
    /// Returns nothing. a is where the link is.
    Return = return_none,
    /// Returns b.
    ReturnOne = return_one,
    /// Returns c slots from b on.
    ReturnMany = return_many,
    /// Calls a function of the module with the slots from a on.
    Call = call,
    /// Calls an imported function.
    CallImport = call_import,
    /// Calls element b of table c, whose type is in the next word.
    CallIndirect = call_indirect,
    /// Calls the function b refers to.
    CallRef = call_ref,
    /// Calls a function of the module instead of returning. The next word is
    /// where the link is.
    TailCall = tail_call,
    /// Calls an imported function instead of returning.
    TailCallImport = tail_call_import,
    /// Calls an element instead of returning. The type comes before the link.
    TailCallIndirect = tail_call_indirect,
    /// Calls the function b refers to instead of returning.
    TailCallRef = tail_call_ref,
    /// a = if the slot in the next word is not 0 then b else c
    Select = select,
    /// The same for two slots.
    SelectPair = select_pair,
    /// a = variable
    GlobalGet = global_get,
    /// variable = a
    GlobalSet = global_set,
    /// The same for two slots.
    GlobalGetPair = global_get_pair,
    /// The same for two slots.
    GlobalSetPair = global_set_pair,
    /// a = the number of pages of memory c
    MemorySize = memory_size,
    /// a = that number before b pages were added
    MemoryGrow = memory_grow,
    /// Fills bytes of memory c. The operands start at a.
    MemoryFill = memory_fill,
    /// Copies bytes from memory c to memory b.
    MemoryCopy = memory_copy,
    /// Copies bytes of the data segment in the next word to memory b.
    MemoryInit = memory_init,
    /// Drops a data segment.
    DataDrop = data_drop,
    /// Throws an exception with a tag and the slots from a on.
    Throw = throw_new,
    /// Throws the exception a.
    ThrowRef = throw_ref,
}

/// Where the parts of [`TABLE`] start.
pub(crate) mod base {
    use super::*;

    /// The instructions 0x45 to 0xc4.
    pub const NUMERIC: usize = 0;
    /// Those with a small number.
    pub const SMALL: usize = NUMERIC + super::NUMERIC.len();
    /// The jumps after a comparison of slots.
    pub const BRANCH: usize = SMALL + super::SMALL.len();
    /// The jumps after a comparison with a small number.
    pub const SMALL_BRANCH: usize = BRANCH + BRANCHES.len();
    /// The instructions 0xfc 0 to 7.
    pub const ROUNDING: usize = SMALL_BRANCH + BRANCHES.len();
    /// The instructions for the first memory.
    pub const MEMORY: usize = ROUNDING + super::ROUNDING.len();
    /// The instructions for any memory.
    pub const WIDE_MEMORY: usize = MEMORY + super::MEMORY.len();
    /// The instructions with prefix 0xfd.
    pub const SIMD: usize = WIDE_MEMORY + super::MEMORY.len();
    /// The instructions with prefix 0xfe.
    pub const ATOMICS: usize = SIMD + super::SIMD.len();
    /// Those that exist only inside.
    pub const INNER: usize = ATOMICS + super::ATOMICS.len();
    /// Those for tables, structures and arrays.
    pub const HEAP: usize = INNER + super::INNER.len();
    /// The number of all.
    pub const COUNT: usize = HEAP + super::HEAP.len();
}

/// The functions of all instructions.
static TABLE: [Handler; base::COUNT] = {
    let mut table: [Handler; base::COUNT] = [unreachable; base::COUNT];
    let mut at = 0;
    while at < NUMERIC.len() {
        table[base::NUMERIC + at] = NUMERIC[at];
        at += 1;
    }
    at = 0;
    while at < SMALL.len() {
        table[base::SMALL + at] = SMALL[at];
        at += 1;
    }
    at = 0;
    while at < BRANCHES.len() {
        table[base::BRANCH + at] = BRANCHES[at][0];
        table[base::SMALL_BRANCH + at] = BRANCHES[at][1];
        at += 1;
    }
    at = 0;
    while at < ROUNDING.len() {
        table[base::ROUNDING + at] = ROUNDING[at];
        at += 1;
    }
    at = 0;
    while at < MEMORY.len() {
        table[base::MEMORY + at] = MEMORY[at][0];
        table[base::WIDE_MEMORY + at] = MEMORY[at][1];
        at += 1;
    }
    at = 0;
    while at < SIMD.len() {
        if let simd::Entry(_, Some(handler)) = SIMD[at] {
            table[base::SIMD + at] = handler;
        }
        at += 1;
    }
    at = 0;
    while at < ATOMICS.len() {
        if let Atomic(_, Some(handler)) = ATOMICS[at] {
            table[base::ATOMICS + at] = handler;
        }
        at += 1;
    }
    at = 0;
    while at < INNER.len() {
        table[base::INNER + at] = INNER[at];
        at += 1;
    }
    at = 0;
    while at < HEAP.len() {
        table[base::HEAP + at] = HEAP[at];
        at += 1;
    }
    table
};

handler! {
    /// Ends a run.
    unsafe fn exit(_: Ip, _: Fp, _: u64, _: *mut u8, _: usize, _: *mut Context) {}
}

handler! {
    /// Traps.
    unsafe fn unreachable(_: Ip, _: Fp, _: u64, _: *mut u8, _: usize, ctx: *mut Context) {
        unsafe { trap(ctx, Trap::Unreachable) }
    }
}

/// Defines the jumps with a distance of 32 bits after a test of a slot.
macro_rules! jumps {
    ($($(#[$note:meta])* $name:ident($slot:ident: $kind:ty) $test:expr;)*) => {
        $(handler! {
        $(#[$note])*
        unsafe fn $name(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
            unsafe {
                let $slot = <$kind>::get(fp, a(word));
                if $test {
                    return jump(ip, wide(word) as i32 as isize, fp, mem, len, ctx);
                }
                go(ip, fp, mem, len, ctx)
            }
        }
        })*
    };
}

jumps! {
    /// Jumps if a slot is not 0.
    jump_if(slot: u32) slot != 0;
    /// Jumps if a slot is 0.
    jump_unless(slot: u32) slot == 0;
    /// Jumps if a reference is null.
    jump_null(slot: u64) slot == 0;
    /// Jumps if a reference is not null.
    jump_full(slot: u64) slot != 0;
}

handler! {
    /// Jumps.
    unsafe fn jump_always(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe { jump(ip, wide(word) as i32 as isize, fp, mem, len, ctx) }
    }
}

handler! {
    /// Jumps by a word of a table.
    unsafe fn jump_table(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            let last = wide(word);
            let at = (u32::get(fp, a(word)) as usize).min(last);
            let by = ip.add(at).read() as isize;
            jump(ip, by, fp, mem, len, ctx)
        }
    }
}

/// Jumps depending on the type of a reference.
#[inline(always)]
unsafe fn cast_jump<const WANTED: bool>(
    ip: Ip,
    fp: Fp,
    word: u64,
    mem: *mut u8,
    len: usize,
    ctx: *mut Context,
) {
    unsafe {
        let is_it = heap::matches(u64::get(fp, a(word)), ip.read());
        let ip = ip.add(1);
        if is_it == WANTED {
            return jump(ip, wide(word) as i32 as isize, fp, mem, len, ctx);
        }
        go(ip, fp, mem, len, ctx)
    }
}

handler! {
    /// Jumps if a reference has a type.
    unsafe fn jump_cast(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe { cast_jump::<true>(ip, fp, word, mem, len, ctx) }
    }
}

handler! {
    /// Jumps if a reference does not have a type.
    unsafe fn jump_not_cast(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe { cast_jump::<false>(ip, fp, word, mem, len, ctx) }
    }
}

handler! {
    /// Goes back to a caller that belongs to another instance, which is given
    /// instead of the word.
    #[inline(never)]
    unsafe fn leave(ip: Ip, fp: Fp, word: u64, _: *mut u8, _: usize, ctx: *mut Context) {
        unsafe {
            (*ctx).enter(word as *const Instance);
            let (mem, len) = (*ctx).first_memory();
            go(ip, fp, mem, len, ctx)
        }
    }
}

/// Goes back to the caller.
#[inline(always)]
unsafe fn finish(link: Fp, mem: *mut u8, len: usize, ctx: *mut Context) {
    unsafe {
        let ip = link.read() as Ip;
        let fp = link.add(1).read() as Fp;
        let instance = link.add(2).read();
        if instance != (*ctx).instance as u64 {
            return leave(ip, fp, instance, mem, len, ctx);
        }
        go(ip, fp, mem, len, ctx)
    }
}

handler! {
    /// Returns nothing.
    unsafe fn return_none(_: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe { finish(fp.add(a(word)), mem, len, ctx) }
    }
}

handler! {
    /// Returns a slot. It is written to the first one, which is never part of the
    /// link if there are parameters and otherwise is, so the link is read before.
    unsafe fn return_one(_: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            let link = fp.add(a(word));
            let ip = link.read() as Ip;
            let caller = link.add(1).read() as Fp;
            let instance = link.add(2).read();
            fp.write(fp.add(b(word)).read());
            if instance != (*ctx).instance as u64 {
                return leave(ip, caller, instance, mem, len, ctx);
            }
            go(ip, caller, mem, len, ctx)
        }
    }
}

handler! {
    /// Returns several slots.
    unsafe fn return_many(_: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            let link = link_at(fp.add(a(word)));
            let from = fp.add(b(word));
            for at in 0..c(word) {
                fp.add(at).write_volatile(from.add(at).read());
            }
            let [ip, caller, instance] = link;
            if instance != (*ctx).instance as u64 {
                return leave(ip as Ip, caller as Fp, instance, mem, len, ctx);
            }
            go(ip as Ip, caller as Fp, mem, len, ctx)
        }
    }
}

/// Reads the link at a place.
#[inline(always)]
unsafe fn link_at(place: Fp) -> [u64; LINK as usize] {
    unsafe { [place.read(), place.add(1).read(), place.add(2).read()] }
}

/// Starts a function whose parameters are there already.
#[inline(always)]
unsafe fn start(
    code: *const u64,
    fp: Fp,
    link: [u64; LINK as usize],
    mem: *mut u8,
    len: usize,
    ctx: *mut Context,
) {
    unsafe {
        let head = code.read();
        if fp.wrapping_add(wide(head)) > (*ctx).limit {
            return trap(ctx, Trap::Overflow);
        }
        let place = fp.add(head as u16 as usize);
        place.write(link[0]);
        place.add(1).write(link[1]);
        place.add(2).write(link[2]);
        go(code.add(1), fp, mem, len, ctx)
    }
}

handler! {
    /// Calls a function of the module.
    unsafe fn call(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            let code = (*(*ctx).codes.add(wide(word))).load(Ordering::Acquire);
            if code.is_null() {
                return first_call(ip, fp, word, mem, len, ctx);
            }
            let link = [ip as u64, fp as u64, (*ctx).instance as u64];
            start(code, fp.add(a(word)), link, mem, len, ctx)
        }
    }
}

handler! {
    /// Compiles a function of the module and calls it.
    #[cold]
    #[inline(never)]
    unsafe fn first_call(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            compiled(&(*ctx).instance().module, wide(word));
            go(ip.sub(1), fp, mem, len, ctx)
        }
    }
}

/// Returns a function of a module, which is compiled if it never ran.
#[inline(never)]
fn compiled(module: &Module, index: usize) -> *const u64 {
    module
        .compile(index)
        .expect("a function that was checked can be compiled")
}

/// Calls any function. The link tells what follows.
#[inline(always)]
unsafe fn enter(
    own: *const Func,
    fp: Fp,
    link: [u64; LINK as usize],
    mem: *mut u8,
    len: usize,
    ctx: *mut Context,
) {
    unsafe {
        let own = &*own;
        let Some(instance) = own.instance else {
            (*ctx).link = link;
            return enter_host(own, fp, ctx);
        };
        let code = (*own.code).load(Ordering::Acquire);
        if code.is_null() || !std::ptr::eq(instance.as_ptr(), (*ctx).instance) {
            (*ctx).link = link;
            return enter_other(own, instance, fp, ctx);
        }
        start(code, fp, link, mem, len, ctx)
    }
}

handler! {
    /// Calls a function of another instance or one that never ran. The link is in
    /// the context.
    #[inline(never)]
    unsafe fn enter_other(own: &Func, instance: Gc<Instance>, fp: Fp, ctx: *mut Context) {
        unsafe {
            let module = &instance.module;
            let code = compiled(module, own.index as usize - module.imported_funcs);
            (*ctx).enter(instance.as_ptr());
            let (mem, len) = (*ctx).first_memory();
            start(code, fp, (*ctx).link, mem, len, ctx)
        }
    }
}

handler! {
    /// Calls a function of the host. Returns whether it returned; if not, the
    /// context has the failure.
    #[inline(never)]
    unsafe fn call_host(own: &Func, slots: Fp, ctx: *mut Context) -> bool {
        unsafe {
            let result = convert::call(&*(*ctx).vm, &*(*ctx).store, own, slots);
            (*ctx).failure = result.err();
            (*ctx).failure.is_none()
        }
    }
}

handler! {
    /// Lets the failure of a function of the host take its way.
    #[cold]
    #[inline(never)]
    unsafe fn fail_host(ip: Ip, fp: Fp, ctx: *mut Context) {
        unsafe {
            if let Some(failure) = (*ctx).failure.take() {
                fail(ip, fp, ctx, failure);
            }
        }
    }
}

handler! {
    /// Calls a function of the host. The link is in the context.
    #[inline(never)]
    unsafe fn enter_host(own: &Func, fp: Fp, ctx: *mut Context) {
        unsafe {
            let [ip, caller, instance] = (*ctx).link;
            let ty = crate::module::func(&own.ty);
            let count = FuncType::slots(&ty.params).max(FuncType::slots(&ty.results));
            let top = fp.wrapping_add(count as usize);
            if top > (*ctx).limit {
                return trap(ctx, Trap::Overflow);
            }
            (*ctx).top = top;
            if instance != (*ctx).instance as u64 {
                (*ctx).enter(instance as *const Instance);
            }
            if !call_host(own, fp, ctx) {
                return fail_host(ip as Ip, caller as Fp, ctx);
            }
            let (mem, len) = (*ctx).first_memory();
            go(ip as Ip, caller as Fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Calls an imported function.
    unsafe fn call_import(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            let own = import(ctx, wide(word));
            let link = [ip as u64, fp as u64, (*ctx).instance as u64];
            enter(own, fp.add(a(word)), link, mem, len, ctx)
        }
    }
}

/// Returns an imported function.
#[inline(always)]
unsafe fn import(ctx: *mut Context, index: usize) -> *const Func {
    let own = unsafe { (*ctx).instance().funcs.get_unchecked(index).get() };
    own.map_or(null(), |own| own.as_ptr())
}

/// Returns the function an element of a table refers to.
#[inline(always)]
unsafe fn element(fp: Fp, word: u64, wanted: u64, ctx: *mut Context) -> Result<*const Func, Trap> {
    unsafe {
        let table = (*ctx).instance().tables.get_unchecked(c(word));
        let index = u64::get(fp, b(word));
        let slots = &*table.slots.get();
        if index >= slots.len() as u64 {
            return Err(Trap::TableBounds);
        }
        let own = *slots.get_unchecked(index as usize) as *const Func;
        if own.is_null() {
            return Err(Trap::Signature);
        }
        let ty = (*own).ty;
        if ty.bits() != wanted && !ty.is(TypeRef::from_bits(wanted)) {
            return Err(Trap::Signature);
        }
        Ok(own)
    }
}

handler! {
    /// Calls an element of a table.
    unsafe fn call_indirect(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            match element(fp, word, ip.read(), ctx) {
                Ok(own) => {
                    let link = [ip.add(1) as u64, fp as u64, (*ctx).instance as u64];
                    enter(own, fp.add(a(word)), link, mem, len, ctx)
                }
                Err(why) => trap(ctx, why),
            }
        }
    }
}

handler! {
    /// Calls the function a slot refers to.
    unsafe fn call_ref(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            let own = u64::get(fp, b(word)) as *const Func;
            if own.is_null() {
                return trap(ctx, Trap::Null);
            }
            let link = [ip as u64, fp as u64, (*ctx).instance as u64];
            enter(own, fp.add(a(word)), link, mem, len, ctx)
        }
    }
}

/// Copies slots to others, which may be the same in part.
#[inline(never)]
unsafe fn move_slots(from: Fp, to: Fp, count: usize) {
    unsafe { to.copy_from(from, count) };
}

handler! {
    /// Calls a function instead of returning: its arguments replace those of the
    /// running function.
    #[inline(never)]
    unsafe fn replace(own: *const Func, fp: Fp, base: usize, place: usize, ctx: *mut Context) {
        unsafe {
            if (*(*ctx).interrupt).load(Ordering::Relaxed) {
                return trap(ctx, Trap::Interrupted);
            }
            let link = link_at(fp.add(place));
            let count = FuncType::slots(&crate::module::func(&(*own).ty).params);
            move_slots(fp.add(base), fp, count as usize);
            let (mem, len) = (*ctx).first_memory();
            enter(own, fp, link, mem, len, ctx)
        }
    }
}

handler! {
    /// Calls a function of the module instead of returning.
    unsafe fn tail_call(ip: Ip, fp: Fp, word: u64, mem: *mut u8, len: usize, ctx: *mut Context) {
        unsafe {
            if (*(*ctx).interrupt).load(Ordering::Relaxed) {
                return trap(ctx, Trap::Interrupted);
            }
            let mut code = (*(*ctx).codes.add(wide(word)))
                .load(Ordering::Acquire)
                .cast_const();
            if code.is_null() {
                code = compiled(&(*ctx).instance().module, wide(word));
            }
            let link = link_at(fp.add(ip.read() as usize));
            move_slots(fp.add(a(word)), fp, code.read() as u16 as usize);
            start(code, fp, link, mem, len, ctx)
        }
    }
}

handler! {
    /// Calls an imported function instead of returning.
    unsafe fn tail_call_import(ip: Ip, fp: Fp, word: u64, _: *mut u8, _: usize, ctx: *mut Context) {
        unsafe {
            replace(
                import(ctx, wide(word)),
                fp,
                a(word),
                ip.read() as usize,
                ctx,
            )
        }
    }
}

handler! {
    /// Calls an element of a table instead of returning.
    unsafe fn tail_call_indirect(ip: Ip, fp: Fp, word: u64, _: *mut u8, _: usize, ctx: *mut Context) {
        unsafe {
            match element(fp, word, ip.read(), ctx) {
                Ok(own) => replace(own, fp, a(word), ip.add(1).read() as usize, ctx),
                Err(why) => trap(ctx, why),
            }
        }
    }
}

handler! {
    /// Calls the function a slot refers to instead of returning.
    unsafe fn tail_call_ref(ip: Ip, fp: Fp, word: u64, _: *mut u8, _: usize, ctx: *mut Context) {
        unsafe {
            let own = u64::get(fp, b(word)) as *const Func;
            if own.is_null() {
                return trap(ctx, Trap::Null);
            }
            replace(own, fp, a(word), ip.read() as usize, ctx)
        }
    }
}

handlers! {
    go:
    /// Stores a number of 32 bits.
    fn constant(ip, fp, word, mem, len, ctx) {
        (word >> 32).put(fp, a(word));
    }

    /// Stores a number of 32 bits as one of 64 bits.
    fn constant_signed(ip, fp, word, mem, len, ctx) {
        (word as i64 >> 32).put(fp, a(word));
    }

    /// Stores the next word.
    fn constant_wide(ip, fp, word, mem, len, ctx) {
        ip.read().put(fp, a(word));
        ip = ip.add(1);
    }

    /// Stores the next two words.
    fn constant_pair(ip, fp, word, mem, len, ctx) {
        ip.cast::<[u64; 2]>().read().put(fp, a(word));
        ip = ip.add(2);
    }

    /// Clears slots.
    fn zero(ip, fp, word, mem, len, ctx) {
        for at in 0..wide(word) {
            fp.add(a(word) + at).write_volatile(0);
        }
    }

    /// Picks one of two slots.
    fn select(ip, fp, word, mem, len, ctx) {
        let is_first = u32::get(fp, ip.read() as usize) != 0;
        let from = if is_first { b(word) } else { c(word) };
        u64::get(fp, from).put(fp, a(word));
        ip = ip.add(1);
    }

    /// Picks one of two pairs of slots.
    fn select_pair(ip, fp, word, mem, len, ctx) {
        let is_first = u32::get(fp, ip.read() as usize) != 0;
        let from = if is_first { b(word) } else { c(word) };
        <[u64; 2]>::get(fp, from).put(fp, a(word));
        ip = ip.add(1);
    }

    /// Reads a variable.
    fn global_get(ip, fp, word, mem, len, ctx) {
        (*(*ctx).places.add(wide(word))).read().put(fp, a(word));
    }

    /// Writes a variable.
    fn global_set(ip, fp, word, mem, len, ctx) {
        (*(*ctx).places.add(wide(word))).write(u64::get(fp, a(word)));
    }

    /// Reads a variable of two slots.
    fn global_get_pair(ip, fp, word, mem, len, ctx) {
        let place = *(*ctx).places.add(wide(word));
        place.cast::<[u64; 2]>().read().put(fp, a(word));
    }

    /// Writes a variable of two slots.
    fn global_set_pair(ip, fp, word, mem, len, ctx) {
        let place = *(*ctx).places.add(wide(word));
        place.cast::<[u64; 2]>().write(<[u64; 2]>::get(fp, a(word)));
    }

    /// Tells how large a memory is.
    fn memory_size(ip, fp, word, mem, len, ctx) {
        (*ctx).memory(c(word)).pages().put(fp, a(word));
    }
}

handlers! {
    pause:
    /// Makes a memory larger.
    fn memory_grow(ip, fp, word, mem, len, ctx) {
        let memory = (*ctx).memory(c(word));
        let before = memory.grow(u64::get(fp, b(word)));
        match before {
            Some(before) => before.put(fp, a(word)),
            None if memory.ty.limits.is_wide => u64::MAX.put(fp, a(word)),
            None => u32::MAX.put(fp, a(word)),
        }
    }

    /// Fills bytes of a memory.
    fn memory_fill(ip, fp, word, mem, len, ctx) {
        let [to, value, count] = [0, 1, 2].map(|at| u64::get(fp, a(word) + at));
        let place = locate(ctx, c(word), to, 0, count as usize);
        match place {
            Some(place) => place.write_bytes(value as u8, count as usize),
            None => return trap(ctx, Trap::MemoryBounds),
        }
    }

    /// Copies bytes between memories.
    fn memory_copy(ip, fp, word, mem, len, ctx) {
        let [to, from, count] = [0, 1, 2].map(|at| u64::get(fp, a(word) + at));
        let to = locate(ctx, b(word), to, 0, count as usize);
        let from = locate(ctx, c(word), from, 0, count as usize);
        match (to, from) {
            (Some(to), Some(from)) => to.copy_from(from, count as usize),
            _ => return trap(ctx, Trap::MemoryBounds),
        }
    }

    /// Copies bytes of a data segment.
    fn memory_init(ip, fp, word, mem, len, ctx) {
        let [to, from, count] = [0, 1, 2].map(|at| u64::get(fp, a(word) + at));
        let to = locate(ctx, b(word), to, 0, count as usize);
        let from = data(ctx, ip.read() as usize, from as usize, count as usize);
        match (to, from) {
            (Some(to), Some(from)) => to.copy_from(from.as_ptr(), from.len()),
            _ => return trap(ctx, Trap::MemoryBounds),
        }
        ip = ip.add(1);
    }

    /// Drops a data segment.
    fn data_drop(ip, fp, word, mem, len, ctx) {
        (&(*ctx).instance().datas).borrow_mut()[wide(word)] = false;
    }
}

handler! {
    /// Returns bytes of a data segment. One that was dropped has none.
    pub(crate) unsafe fn data<'i>(
        ctx: *mut Context,
        segment: usize,
        from: usize,
        count: usize,
    ) -> Option<&'i [u8]> {
        let instance = unsafe { &*(*ctx).instance };
        let module = &instance.module;
        let is_there = instance.datas.borrow()[segment];
        let bytes: &[u8] = if is_there {
            &module.bytes[module.datas[segment].range.clone()]
        } else {
            &[]
        };
        bytes.get(from..from.checked_add(count)?)
    }
}

handler! {
    /// Throws a new exception.
    unsafe fn throw_new(ip: Ip, fp: Fp, word: u64, _: *mut u8, _: usize, ctx: *mut Context) {
        unsafe {
            let tag = (*ctx).instance().tags[wide(word)];
            let count = FuncType::slots(&crate::module::func(&tag.ty).params) as usize;
            let from = fp.add(a(word));
            (*ctx).top = from.add(count);
            let slots = std::slice::from_raw_parts(from, count).into();
            let exn = (*(*ctx).vm).heap.alloc(Exn {
                tag,
                slots,
                object: Default::default(),
            });
            throw(ip, fp, ctx, exn)
        }
    }
}

handler! {
    /// Throws the exception a slot refers to.
    unsafe fn throw_ref(ip: Ip, fp: Fp, word: u64, _: *mut u8, _: usize, ctx: *mut Context) {
        unsafe {
            let bits = u64::get(fp, a(word));
            if bits == 0 {
                return trap(ctx, Trap::Null);
            }
            throw(ip, fp, ctx, Gc::from_ptr(bits as *mut Exn))
        }
    }
}

/// How an exception is caught.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Catch {
    /// If it has a tag: what it carries is stored.
    Tag(u32),
    /// Like that, and the exception is stored behind.
    TagRef(u32),
    /// Always.
    All,
    /// Always, and the exception is stored.
    AllRef,
    /// If it has a tag, the old way: the exception is stored in front.
    Old(u32),
    /// Always, the old way.
    OldAll,
    /// Not here, but by blocks at most as deep.
    Delegate(u32),
}

/// Catches exceptions of some instructions.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Catcher {
    /// The first word.
    pub start: u32,
    /// The word after the last one.
    pub end: u32,
    /// The number of the block. Those inside have larger ones.
    pub block: u32,
    /// How it is caught.
    pub how: Catch,
    /// Where to go on.
    pub target: u32,
    /// The slot for what is stored.
    pub slot: u32,
}

/// Finds what catches an exception thrown at a word.
fn find_catcher(
    catchers: &[Catcher],
    at: u32,
    instance: &Instance,
    exn: Gc<Exn>,
) -> Option<Catcher> {
    let mut deepest = u32::MAX;
    for own in catchers {
        if at < own.start || at >= own.end || own.block > deepest {
            continue;
        }
        let is_it = match own.how {
            Catch::Tag(tag) | Catch::TagRef(tag) | Catch::Old(tag) => {
                instance.tags[tag as usize].ptr_eq(exn.tag)
            }
            Catch::Delegate(block) => {
                deepest = block;
                false
            }
            _ => true,
        };
        if is_it {
            return Some(*own);
        }
    }
    None
}

handler! {
    /// Throws an exception: tells the run to go on where it is caught.
    #[inline(never)]
    unsafe fn throw(mut ip: Ip, mut fp: Fp, ctx: *mut Context, exn: Gc<Exn>) {
        unsafe {
            loop {
                let place = ip as usize - 8;
                let instance = (*ctx).instance();
                let found = instance.module.with_code(place, |code| {
                    let start = code.words.as_ptr();
                    let at = (place - start as usize) / 8;
                    let catcher = find_catcher(&code.catchers, at as u32, instance, exn);
                    (start, code.words[0] as u16 as usize, catcher)
                });
                let Some((start, params, catcher)) = found else {
                    (*ctx).failure = Some(Failure::Exn(exn));
                    return;
                };
                if let Some(catcher) = catcher {
                    let mut slot = fp.add(catcher.slot as usize);
                    let bits = exn.as_ptr() as u64;
                    if matches!(catcher.how, Catch::Old(_) | Catch::OldAll) {
                        slot.write(bits);
                        slot = slot.add(1);
                    }
                    if matches!(
                        catcher.how,
                        Catch::Tag(_) | Catch::TagRef(_) | Catch::Old(_)
                    ) {
                        slot.copy_from(exn.slots.as_ptr(), exn.slots.len());
                        slot = slot.add(exn.slots.len());
                    }
                    if matches!(catcher.how, Catch::TagRef(_) | Catch::AllRef) {
                        slot.write(bits);
                    }
                    (*ctx).next = Some((start.add(catcher.target as usize), fp));
                    return;
                }
                let link = fp.add(params);
                ip = link.read() as Ip;
                fp = link.add(1).read() as Fp;
                (*ctx).enter(link.add(2).read() as *const Instance);
                if ip == &raw const EXIT {
                    (*ctx).failure = Some(Failure::Exn(exn));
                    return;
                }
            }
        }
    }
}

/// The word behind a call from outside.
static EXIT: u64 = (base::INNER + Op::Exit as usize) as u64;

/// Runs code with the slots at the top, which hold the parameters and later the
/// results.
///
/// # Errors
///
/// Fails when it traps or throws.
///
/// # Safety
///
/// The code must belong to the instance.
unsafe fn run(
    store: &Store,
    instance: Gc<Instance>,
    code: *const u64,
    slots: &mut [u64],
) -> Result<(), Failure> {
    let ctx = store.context.get();
    unsafe {
        let base = (*ctx).top;
        let before = (*ctx).instance;
        if base.wrapping_add(slots.len()) > (*ctx).limit {
            return Err(Failure::Trap(Trap::Overflow));
        }
        base.copy_from(slots.as_ptr(), slots.len());
        (*ctx).store = store;
        (*ctx).failure = None;
        (*ctx).enter(instance.as_ptr());
        let (mem, len) = (*ctx).first_memory();
        let link = [&raw const EXIT as u64, base as u64, before as u64];
        start(code, base, link, mem, len, ctx);
        while let Some((ip, fp)) = (*ctx).next.take() {
            let (mem, len) = (*ctx).first_memory();
            go(ip, fp, mem, len, ctx);
        }
        (*ctx).top = base;
        (*ctx).enter(before);
        if let Some(failure) = (*ctx).failure.take() {
            return Err(failure);
        }
        base.copy_to(slots.as_mut_ptr(), slots.len());
    }
    Ok(())
}

/// Calls a function. The slots hold the parameters and later the results, so
/// there must be enough for both.
///
/// # Errors
///
/// Fails when it traps or throws.
pub fn call_func(vm: &Vm, store: &Store, own: Gc<Func>, slots: &mut [u64]) -> Result<(), Failure> {
    let Some(instance) = own.instance else {
        return unsafe { convert::call(vm, store, &own, slots.as_mut_ptr()) };
    };
    let module = &instance.module;
    let code = compiled(module, own.index as usize - module.imported_funcs);
    unsafe { run(store, instance, code, slots) }
}

/// Runs the code of a constant expression.
///
/// # Errors
///
/// Fails when it traps.
pub(crate) fn evaluate(
    store: &Store,
    instance: Gc<Instance>,
    code: &[u64],
) -> Result<[u64; 2], Failure> {
    let mut slots = [0; 2];
    unsafe { run(store, instance, code.as_ptr(), &mut slots) }?;
    Ok(slots)
}

handler! {
    /// Returns a reference to a function of the running instance.
    pub(crate) unsafe fn reference(ctx: *mut Context, index: usize) -> u64 {
        unsafe {
            let instance = Gc::from_ptr((*ctx).instance.cast_mut());
            func(&*(*ctx).vm, instance, index as u32).as_ptr() as u64
        }
    }
}
