//! Instructions for memory several threads use.

use crate::run::{Context, Fp, Handler, Ip, Slot, Trap, a, b, c, go, handler, locate, trap};
use js::vm::Vm;
use std::ptr;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::SeqCst};

/// What an instruction works on: whether its value has 64 bits and the binary
/// logarithm of the number of bytes. Its function follows, if there is one.
pub(crate) struct Atomic(pub (bool, u8), pub Option<Handler>);

handler! {
    /// Runs an instruction on an address. The offset is in the next word, the slots
    /// of the value and of another one in the word behind.
    unsafe fn run<M, R: Slot, F: Fn(&mut Context, *mut M, u64, u64) -> Result<R, Trap> + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        const { assert!(size_of::<F>() == 0) };
        unsafe {
            let act = ptr::NonNull::<F>::dangling().read();
            let index = u64::get(fp, b(word));
            let Some(place) = locate(ctx, c(word), index, ip.read(), size_of::<M>()) else {
                return trap(ctx, Trap::MemoryBounds);
            };
            if !(place as usize).is_multiple_of(size_of::<M>()) {
                return trap(ctx, Trap::Unaligned);
            }
            let slots = ip.add(1).read();
            let value = u64::get(fp, slots as u16 as usize);
            let other = u64::get(fp, (slots >> 16) as u16 as usize);
            match act(&mut *ctx, place.cast(), value, other) {
                Ok(result) => result.put(fp, a(word)),
                Err(why) => return trap(ctx, why),
            }
            go(ip.add(2), fp, mem, len, ctx)
        }
    }
}

/// Makes the handler for a function on an address.
const fn on<M, R: Slot, F: Fn(&mut Context, *mut M, u64, u64) -> Result<R, Trap> + Copy>(
    _: F,
) -> Option<Handler> {
    Some(run::<M, R, F>)
}

/// Waits at an address of shared memory.
fn wait(ctx: &Context, place: *mut u8, size: usize, wanted: i64, limit: i64) -> Result<u32, Trap> {
    let vm: &Vm = unsafe { &*ctx.vm };
    let is_shared = |block: &js::buffer::Block| {
        block.start() <= place && place < block.start().wrapping_add(block.len())
    };
    let mut memories = ctx.instance().memories.iter();
    let memory = memories.find(|own| is_shared(&own.block));
    if !vm.can_block.get() || !memory.is_some_and(|own| own.ty.is_shared) {
        return Err(Trap::Wait);
    }
    let limit = if limit < 0 {
        f64::INFINITY
    } else {
        limit as f64 / 1e6
    };
    Ok(match js::wait::wait(place, size, wanted, limit) {
        "ok" => 0,
        "not-equal" => 1,
        _ => 2,
    })
}

/// Lists the seven widths of an instruction. The function is given an atomic
/// and the value.
macro_rules! widths {
    (|$own:ident, $value:ident, $other:ident| $body:expr) => {
        [
            Atomic(
                (false, 2),
                on(|_, place: *mut u32, value, other| {
                    let ($own, $value, $other) = (
                        unsafe { AtomicU32::from_ptr(place) },
                        value as u32,
                        other as u32,
                    );
                    Ok($body)
                }),
            ),
            Atomic(
                (true, 3),
                on(|_, place: *mut u64, value, other| {
                    let ($own, $value, $other) =
                        (unsafe { AtomicU64::from_ptr(place) }, value, other);
                    Ok($body)
                }),
            ),
            Atomic(
                (false, 0),
                on(|_, place: *mut u8, value, other| {
                    let ($own, $value, $other) = (
                        unsafe { AtomicU8::from_ptr(place) },
                        value as u8,
                        other as u8,
                    );
                    Ok(u32::from($body))
                }),
            ),
            Atomic(
                (false, 1),
                on(|_, place: *mut u16, value, other| {
                    let ($own, $value, $other) = (
                        unsafe { AtomicU16::from_ptr(place) },
                        value as u16,
                        other as u16,
                    );
                    Ok(u32::from($body))
                }),
            ),
            Atomic(
                (true, 0),
                on(|_, place: *mut u8, value, other| {
                    let ($own, $value, $other) = (
                        unsafe { AtomicU8::from_ptr(place) },
                        value as u8,
                        other as u8,
                    );
                    Ok(u64::from($body))
                }),
            ),
            Atomic(
                (true, 1),
                on(|_, place: *mut u16, value, other| {
                    let ($own, $value, $other) = (
                        unsafe { AtomicU16::from_ptr(place) },
                        value as u16,
                        other as u16,
                    );
                    Ok(u64::from($body))
                }),
            ),
            Atomic(
                (true, 2),
                on(|_, place: *mut u32, value, other| {
                    let ($own, $value, $other) = (
                        unsafe { AtomicU32::from_ptr(place) },
                        value as u32,
                        other as u32,
                    );
                    Ok(u64::from($body))
                }),
            ),
        ]
    };
}

/// The instructions from 16 on by kind.
const KINDS: [[Atomic; 7]; 9] = [
    widths!(|own, _value, _other| own.load(SeqCst)),
    widths!(|own, value, _other| {
        own.store(value, SeqCst);
        value
    }),
    widths!(|own, value, _other| own.fetch_add(value, SeqCst)),
    widths!(|own, value, _other| own.fetch_sub(value, SeqCst)),
    widths!(|own, value, _other| own.fetch_and(value, SeqCst)),
    widths!(|own, value, _other| own.fetch_or(value, SeqCst)),
    widths!(|own, value, _other| own.fetch_xor(value, SeqCst)),
    widths!(|own, value, _other| own.swap(value, SeqCst)),
    widths!(|own, value, other| {
        match own.compare_exchange(value, other, SeqCst, SeqCst) {
            Ok(before) | Err(before) => before,
        }
    }),
];

/// The instructions with prefix 0xfe by number.
pub(crate) const ATOMICS: [Atomic; 79] = {
    let mut all = [const { Atomic((false, 0), None) }; 79];
    all[0] = Atomic(
        (false, 2),
        on(|_, place: *mut u32, count, _| {
            Ok(js::wait::wake(place as usize, f64::from(count as u32)) as u32)
        }),
    );
    all[1] = Atomic(
        (false, 2),
        on(|ctx: &mut Context, place: *mut u32, value, limit| {
            wait(ctx, place.cast(), 4, (value as i32).into(), limit as i64)
        }),
    );
    all[2] = Atomic(
        (true, 3),
        on(|ctx: &mut Context, place: *mut u64, value, limit| {
            wait(ctx, place.cast(), 8, value as i64, limit as i64)
        }),
    );
    let mut at = 0;
    while at < 63 {
        let Atomic(ty, handler) = KINDS[at / 7][at % 7];
        all[16 + at] = Atomic(ty, handler);
        at += 1;
    }
    all
};
