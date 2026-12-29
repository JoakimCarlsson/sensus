//! Instructions for vectors of 128 bits, which take two slots.

use crate::run::{
    Context, Fp, Handler, Ip, Slot, Trap, a, b, binary, c, go, handler, handlers, locate, max32,
    max64, min32, min64, pause, quiet32, quiet64, run_wide_load, trap, unary,
};
use crate::types::Val;
use std::array::from_fn;

/// What the operands of an instruction are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Form {
    /// There is no such instruction.
    Missing,
    /// It reads from memory as many bytes as this binary logarithm says.
    Load(u8),
    /// It writes a vector to memory.
    Store,
    /// It is a constant.
    Const,
    /// It picks bytes of two vectors.
    Shuffle,
    /// It repeats a value.
    Splat(Val),
    /// It returns one of some lanes.
    Extract(Val, u8),
    /// It changes one of some lanes.
    Replace(Val, u8),
    /// It works on one vector.
    Unary,
    /// It works on two vectors.
    Binary,
    /// It works on three vectors.
    Ternary,
    /// It moves the bits of a vector by a number.
    Shift,
    /// It returns a number for a vector.
    Test,
    /// It reads a lane of so many bytes, as a binary logarithm, from memory.
    LoadLane(u8),
    /// It writes such a lane to memory.
    StoreLane(u8),
}

/// An instruction: its operands and its function, if it has one here.
#[derive(Clone, Copy)]
pub(crate) struct Entry(pub Form, pub Option<Handler>);

/// Implements [`Slot`] for vectors.
macro_rules! vectors {
    ($($name:ty)*) => {
        $(impl Slot for $name {
            #[inline(always)]
            unsafe fn get(fp: Fp, at: usize) -> Self {
                unsafe { fp.add(at).cast::<$name>().read_unaligned() }
            }

            #[inline(always)]
            unsafe fn put(self, fp: Fp, at: usize) {
                unsafe { fp.add(at).cast::<$name>().write_unaligned(self) };
            }
        })*
    };
}

vectors!([i8; 16] [u8; 16] [i16; 8] [u16; 8] [i32; 4] [u32; 4] [i64; 2] [u64; 2] [f32; 4] [f64; 2]);

/// Combines the lanes of two vectors.
#[inline(always)]
fn zip<A: Copy, B: Copy, R, const N: usize>(a: [A; N], b: [B; N], f: impl Fn(A, B) -> R) -> [R; N] {
    from_fn(|at| f(a[at], b[at]))
}

/// Compares the lanes of two vectors: all bits of a lane tell the result.
macro_rules! compare {
    ($lane:ty, $mask:ty, $count:literal, $test:expr) => {
        Entry(
            Form::Binary,
            Some(binary(
                |a: [$lane; $count], b: [$lane; $count]| -> [$mask; $count] {
                    zip(a, b, |a, b| if $test(&a, &b) { !0 } else { 0 })
                },
            )),
        )
    };
}

/// Works on the lanes of one vector.
macro_rules! each {
    ($lane:ty => $to:ty, $count:literal, $act:expr) => {
        Entry(
            Form::Unary,
            Some(unary(|a: [$lane; $count]| -> [$to; $count] { a.map($act) })),
        )
    };
}

/// Works on the lanes of two vectors.
macro_rules! both {
    ($lane:ty, $count:literal, $act:expr) => {
        Entry(
            Form::Binary,
            Some(binary(
                |a: [$lane; $count], b: [$lane; $count]| -> [$lane; $count] { zip(a, b, $act) },
            )),
        )
    };
}

/// Moves the bits of all lanes by a number.
macro_rules! shift {
    ($lane:ty, $count:literal, $act:expr) => {
        Entry(
            Form::Shift,
            Some(binary(|a: [$lane; $count], by: u32| -> [$lane; $count] {
                a.map(|a| $act(a, by))
            })),
        )
    };
}

/// Tells whether no lane is 0.
macro_rules! all_true {
    ($lane:ty, $count:literal) => {
        Entry(
            Form::Test,
            Some(unary(|a: [$lane; $count]| a.iter().all(|a| *a != 0))),
        )
    };
}

/// Returns the signs of all lanes.
macro_rules! bitmask {
    ($lane:ty, $count:literal) => {
        Entry(
            Form::Test,
            Some(unary(|a: [$lane; $count]| -> u32 {
                let signs = a.iter().rev();
                signs.fold(0, |all, a| all << 1 | u32::from(*a < 0))
            })),
        )
    };
}

/// Makes the lanes of two vectors half as wide.
macro_rules! narrow {
    ($from:ty, $to:ty, $half:literal, $all:literal) => {
        Entry(
            Form::Binary,
            Some(binary(
                |a: [$from; $half], b: [$from; $half]| -> [$to; $all] {
                    from_fn(|at| {
                        let lane = if at < $half { a[at] } else { b[at - $half] };
                        lane.clamp(<$to>::MIN as $from, <$to>::MAX as $from) as $to
                    })
                },
            )),
        )
    };
}

/// Makes the lanes of half a vector, from a place on, twice as wide.
macro_rules! extend {
    ($from:ty, $all:literal => $to:ty, $half:literal, $start:expr) => {
        Entry(
            Form::Unary,
            Some(unary(|a: [$from; $all]| -> [$to; $half] {
                from_fn(|at| a[$start + at] as $to)
            })),
        )
    };
}

/// Multiplies the lanes of half of two vectors, from a place on.
macro_rules! multiply {
    ($from:ty, $all:literal => $to:ty, $half:literal, $start:expr) => {
        Entry(
            Form::Binary,
            Some(binary(
                |a: [$from; $all], b: [$from; $all]| -> [$to; $half] {
                    from_fn(|at| (a[$start + at] as $to).wrapping_mul(b[$start + at] as $to))
                },
            )),
        )
    };
}

/// Adds neighbours.
macro_rules! pairwise {
    ($from:ty, $all:literal => $to:ty, $half:literal) => {
        Entry(
            Form::Unary,
            Some(unary(|a: [$from; $all]| -> [$to; $half] {
                from_fn(|at| (a[2 * at] as $to).wrapping_add(a[2 * at + 1] as $to))
            })),
        )
    };
}

/// Reads half a vector and makes its lanes twice as wide.
macro_rules! load_extend {
    ($from:ty => $to:ty, $count:literal) => {
        load(3, |a: [$from; $count]| -> [$to; $count] {
            a.map(|a| a as $to)
        })
    };
}

/// Repeats a value.
macro_rules! splat {
    ($val:ident, $from:ty => $to:ty, $count:literal) => {
        Entry(
            Form::Splat(Val::$val),
            Some(unary(|a: $from| -> [$to; $count] { [a as $to; $count] })),
        )
    };
}

/// Makes the entry for reading a vector from memory.
const fn load<M: Copy, R: Slot, F: Fn(M) -> R + Copy>(size: u8, _: F) -> Entry {
    Entry(Form::Load(size), Some(run_wide_load::<M, R, F>))
}

handler! {
    /// Returns a lane.
    unsafe fn extract<M: Copy + 'static, R: Slot + From<M>, const N: usize>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let lane = fp.add(b(word)).cast::<M>().add(c(word) & (N - 1)).read();
            R::from(lane).put(fp, a(word));
            go(ip, fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Changes a lane.
    unsafe fn replace<M: Copy, const N: usize>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            let lane = fp.add(c(word)).cast::<M>().read();
            <[u64; 2]>::get(fp, b(word)).put(fp, a(word));
            let place = fp.add(a(word)).cast::<M>();
            place.add(ip.read() as usize & (N - 1)).write(lane);
            go(ip.add(1), fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Reads a lane from memory.
    unsafe fn load_lane<M: Copy, const N: usize>(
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
            let which = ip.add(1).read();
            let lane = place.cast::<M>().read_unaligned();
            <[u64; 2]>::get(fp, which as u16 as usize).put(fp, a(word));
            let place = fp.add(a(word)).cast::<M>();
            place.add((which >> 16) as usize & (N - 1)).write(lane);
            go(ip.add(2), fp, mem, len, ctx)
        }
    }
}

handler! {
    /// Writes a lane to memory.
    unsafe fn store_lane<M: Copy, const N: usize>(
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
            let which = ip.add(1).read();
            let from = fp.add(which as u16 as usize).cast::<M>();
            let lane = from.add((which >> 16) as usize & (N - 1)).read();
            place.cast::<M>().write_unaligned(lane);
            go(ip.add(2), fp, mem, len, ctx)
        }
    }
}

handlers! {
    pause:
    /// Picks bytes of two vectors.
    fn shuffle(ip, fp, word, mem, len, ctx) {
        let mut bytes = [0u8; 32];
        bytes[..16].copy_from_slice(&<[u8; 16]>::get(fp, b(word)));
        bytes[16..].copy_from_slice(&<[u8; 16]>::get(fp, c(word)));
        let lanes = ip.cast::<[u8; 16]>().read();
        lanes.map(|lane| bytes[lane as usize & 31]).put(fp, a(word));
        ip = ip.add(2);
    }
}

/// Computes with three vectors.
#[inline(never)]
unsafe fn apply_ternary<T: Slot, C: Slot, F: Fn(T, T, C) -> C + Copy>(ip: Ip, fp: Fp, word: u64) {
    const { assert!(size_of::<F>() == 0) };
    unsafe {
        let act = std::ptr::NonNull::<F>::dangling().read();
        let last = C::get(fp, ip.read() as usize);
        act(T::get(fp, b(word)), T::get(fp, c(word)), last).put(fp, a(word));
    }
}

handler! {
    /// Runs an instruction with three vectors, the last one in the next word.
    unsafe fn run_ternary<T: Slot, C: Slot, F: Fn(T, T, C) -> C + Copy>(
        ip: Ip,
        fp: Fp,
        word: u64,
        mem: *mut u8,
        len: usize,
        ctx: *mut Context,
    ) {
        unsafe {
            apply_ternary::<T, C, F>(ip, fp, word);
            go(ip.add(1), fp, mem, len, ctx)
        }
    }
}

/// Makes the entry for a function with three vectors.
const fn ternary<T: Slot, C: Slot, F: Fn(T, T, C) -> C + Copy>(_: F) -> Entry {
    Entry(Form::Ternary, Some(run_ternary::<T, C, F>))
}

/// Picks the bits of two vectors by those of a third one.
const SELECT: Entry = ternary(|a: [u64; 2], b: [u64; 2], mask: [u64; 2]| -> [u64; 2] {
    from_fn(|at| a[at] & mask[at] | b[at] & !mask[at])
});

/// Picks bytes of a vector by the numbers in another one.
const SWIZZLE: Entry = Entry(
    Form::Binary,
    Some(binary(|a: [u8; 16], b: [u8; 16]| -> [u8; 16] {
        b.map(|at| if at < 16 { a[at as usize] } else { 0 })
    })),
);

/// Multiplies fractions of 15 bits.
const FRACTIONS: Entry = both!(i16, 8, |a, b| {
    let product = (i32::from(a) * i32::from(b) + 0x4000) >> 15;
    product.min(i16::MAX.into()) as i16
});

/// Rounds doubles to the lower half of a vector of integers.
macro_rules! round_low {
    ($to:ty) => {
        Entry(
            Form::Unary,
            Some(unary(|a: [f64; 2]| -> [$to; 4] {
                [a[0] as $to, a[1] as $to, 0, 0]
            })),
        )
    };
}

/// The instructions 0 to 0x22.
const FIRST: [Entry; 35] = [
    load(4, |a: [u64; 2]| a),
    load_extend!(i8 => i16, 8),
    load_extend!(u8 => u16, 8),
    load_extend!(i16 => i32, 4),
    load_extend!(u16 => u32, 4),
    load_extend!(i32 => i64, 2),
    load_extend!(u32 => u64, 2),
    load(0, |a: u8| [a; 16]),
    load(1, |a: u16| [a; 8]),
    load(2, |a: u32| [a; 4]),
    load(3, |a: u64| [a; 2]),
    Entry(Form::Store, None),
    Entry(Form::Const, None),
    Entry(Form::Shuffle, Some(shuffle)),
    SWIZZLE,
    splat!(I32, u32 => u8, 16),
    splat!(I32, u32 => u16, 8),
    splat!(I32, u32 => u32, 4),
    splat!(I64, u64 => u64, 2),
    splat!(F32, f32 => f32, 4),
    splat!(F64, f64 => f64, 2),
    Entry(Form::Extract(Val::I32, 16), Some(extract::<i8, i32, 16>)),
    Entry(Form::Extract(Val::I32, 16), Some(extract::<u8, u32, 16>)),
    Entry(Form::Replace(Val::I32, 16), Some(replace::<u8, 16>)),
    Entry(Form::Extract(Val::I32, 8), Some(extract::<i16, i32, 8>)),
    Entry(Form::Extract(Val::I32, 8), Some(extract::<u16, u32, 8>)),
    Entry(Form::Replace(Val::I32, 8), Some(replace::<u16, 8>)),
    Entry(Form::Extract(Val::I32, 4), Some(extract::<u32, u32, 4>)),
    Entry(Form::Replace(Val::I32, 4), Some(replace::<u32, 4>)),
    Entry(Form::Extract(Val::I64, 2), Some(extract::<u64, u64, 2>)),
    Entry(Form::Replace(Val::I64, 2), Some(replace::<u64, 2>)),
    Entry(Form::Extract(Val::F32, 4), Some(extract::<u32, u32, 4>)),
    Entry(Form::Replace(Val::F32, 4), Some(replace::<u32, 4>)),
    Entry(Form::Extract(Val::F64, 2), Some(extract::<u64, u64, 2>)),
    Entry(Form::Replace(Val::F64, 2), Some(replace::<u64, 2>)),
];

/// The comparisons of integers in the order of the binary form.
macro_rules! comparisons {
    ($signed:ty, $unsigned:ty, $count:literal) => {
        [
            compare!($unsigned, $unsigned, $count, <$unsigned>::eq),
            compare!($unsigned, $unsigned, $count, <$unsigned>::ne),
            compare!($signed, $unsigned, $count, <$signed>::lt),
            compare!($unsigned, $unsigned, $count, <$unsigned>::lt),
            compare!($signed, $unsigned, $count, <$signed>::gt),
            compare!($unsigned, $unsigned, $count, <$unsigned>::gt),
            compare!($signed, $unsigned, $count, <$signed>::le),
            compare!($unsigned, $unsigned, $count, <$unsigned>::le),
            compare!($signed, $unsigned, $count, <$signed>::ge),
            compare!($unsigned, $unsigned, $count, <$unsigned>::ge),
        ]
    };
}

/// The comparisons of floats in the order of the binary form.
macro_rules! float_comparisons {
    ($lane:ty, $mask:ty, $count:literal) => {
        [
            compare!($lane, $mask, $count, <$lane>::eq),
            compare!($lane, $mask, $count, <$lane>::ne),
            compare!($lane, $mask, $count, <$lane>::lt),
            compare!($lane, $mask, $count, <$lane>::gt),
            compare!($lane, $mask, $count, <$lane>::le),
            compare!($lane, $mask, $count, <$lane>::ge),
        ]
    };
}

/// The instructions 0x4d to 0x5f.
const BITS: [Entry; 19] = [
    each!(u64 => u64, 2, |a| !a),
    both!(u64, 2, |a, b| a & b),
    both!(u64, 2, |a, b| a & !b),
    both!(u64, 2, |a, b| a | b),
    both!(u64, 2, |a, b| a ^ b),
    SELECT,
    Entry(Form::Test, Some(unary(|a: [u64; 2]| a[0] | a[1] != 0))),
    Entry(Form::LoadLane(0), Some(load_lane::<u8, 16>)),
    Entry(Form::LoadLane(1), Some(load_lane::<u16, 8>)),
    Entry(Form::LoadLane(2), Some(load_lane::<u32, 4>)),
    Entry(Form::LoadLane(3), Some(load_lane::<u64, 2>)),
    Entry(Form::StoreLane(0), Some(store_lane::<u8, 16>)),
    Entry(Form::StoreLane(1), Some(store_lane::<u16, 8>)),
    Entry(Form::StoreLane(2), Some(store_lane::<u32, 4>)),
    Entry(Form::StoreLane(3), Some(store_lane::<u64, 2>)),
    load(2, |a: u32| [a, 0, 0, 0]),
    load(3, |a: u64| [a, 0]),
    Entry(
        Form::Unary,
        Some(unary(|a: [f64; 2]| [a[0] as f32, a[1] as f32, 0.0, 0.0])),
    ),
    Entry(
        Form::Unary,
        Some(unary(|a: [f32; 4]| [f64::from(a[0]), f64::from(a[1])])),
    ),
];

/// The instructions 0x60 to 0x7f.
const BYTES: [Entry; 32] = [
    each!(i8 => i8, 16, |a| a.wrapping_abs()),
    each!(i8 => i8, 16, |a| a.wrapping_neg()),
    each!(u8 => u8, 16, |a| a.count_ones() as u8),
    all_true!(u8, 16),
    bitmask!(i8, 16),
    narrow!(i16, i8, 8, 16),
    narrow!(i16, u8, 8, 16),
    each!(f32 => f32, 4, |a| quiet32(a.ceil())),
    each!(f32 => f32, 4, |a| quiet32(a.floor())),
    each!(f32 => f32, 4, |a| quiet32(a.trunc())),
    each!(f32 => f32, 4, |a| quiet32(a.round_ties_even())),
    shift!(u8, 16, |a: u8, by| a.wrapping_shl(by)),
    shift!(i8, 16, |a: i8, by| a.wrapping_shr(by)),
    shift!(u8, 16, |a: u8, by| a.wrapping_shr(by)),
    both!(u8, 16, |a, b| a.wrapping_add(b)),
    both!(i8, 16, |a, b| a.saturating_add(b)),
    both!(u8, 16, |a, b| a.saturating_add(b)),
    both!(u8, 16, |a, b| a.wrapping_sub(b)),
    both!(i8, 16, |a, b| a.saturating_sub(b)),
    both!(u8, 16, |a, b| a.saturating_sub(b)),
    each!(f64 => f64, 2, |a| quiet64(a.ceil())),
    each!(f64 => f64, 2, |a| quiet64(a.floor())),
    both!(i8, 16, |a, b| a.min(b)),
    both!(u8, 16, |a, b| a.min(b)),
    both!(i8, 16, |a, b| a.max(b)),
    both!(u8, 16, |a, b| a.max(b)),
    each!(f64 => f64, 2, |a| quiet64(a.trunc())),
    both!(u8, 16, |a, b| (u16::from(a) + u16::from(b)).div_ceil(2)
        as u8),
    pairwise!(i8, 16 => i16, 8),
    pairwise!(u8, 16 => u16, 8),
    pairwise!(i16, 8 => i32, 4),
    pairwise!(u16, 8 => u32, 4),
];

/// A hole between instructions.
const MISSING: Entry = Entry(Form::Missing, None);

/// The instructions 0x80 to 0x9f.
const SHORTS: [Entry; 32] = [
    each!(i16 => i16, 8, |a| a.wrapping_abs()),
    each!(i16 => i16, 8, |a| a.wrapping_neg()),
    FRACTIONS,
    all_true!(u16, 8),
    bitmask!(i16, 8),
    narrow!(i32, i16, 4, 8),
    narrow!(i32, u16, 4, 8),
    extend!(i8, 16 => i16, 8, 0),
    extend!(i8, 16 => i16, 8, 8),
    extend!(u8, 16 => u16, 8, 0),
    extend!(u8, 16 => u16, 8, 8),
    shift!(u16, 8, |a: u16, by| a.wrapping_shl(by)),
    shift!(i16, 8, |a: i16, by| a.wrapping_shr(by)),
    shift!(u16, 8, |a: u16, by| a.wrapping_shr(by)),
    both!(u16, 8, |a, b| a.wrapping_add(b)),
    both!(i16, 8, |a, b| a.saturating_add(b)),
    both!(u16, 8, |a, b| a.saturating_add(b)),
    both!(u16, 8, |a, b| a.wrapping_sub(b)),
    both!(i16, 8, |a, b| a.saturating_sub(b)),
    both!(u16, 8, |a, b| a.saturating_sub(b)),
    each!(f64 => f64, 2, |a| quiet64(a.round_ties_even())),
    both!(u16, 8, |a, b| a.wrapping_mul(b)),
    both!(i16, 8, |a, b| a.min(b)),
    both!(u16, 8, |a, b| a.min(b)),
    both!(i16, 8, |a, b| a.max(b)),
    both!(u16, 8, |a, b| a.max(b)),
    MISSING,
    both!(u16, 8, |a, b| (u32::from(a) + u32::from(b)).div_ceil(2)
        as u16),
    multiply!(i8, 16 => i16, 8, 0),
    multiply!(i8, 16 => i16, 8, 8),
    multiply!(u8, 16 => u16, 8, 0),
    multiply!(u8, 16 => u16, 8, 8),
];

/// Adds the products of neighbours.
const DOT: Entry = Entry(
    Form::Binary,
    Some(binary(|a: [i16; 8], b: [i16; 8]| -> [i32; 4] {
        let product = |at: usize| i32::from(a[at]) * i32::from(b[at]);
        from_fn(|at| product(2 * at).wrapping_add(product(2 * at + 1)))
    })),
);

/// The instructions 0xa0 to 0xbf.
const WORDS: [Entry; 32] = [
    each!(i32 => i32, 4, |a| a.wrapping_abs()),
    each!(i32 => i32, 4, |a| a.wrapping_neg()),
    MISSING,
    all_true!(u32, 4),
    bitmask!(i32, 4),
    MISSING,
    MISSING,
    extend!(i16, 8 => i32, 4, 0),
    extend!(i16, 8 => i32, 4, 4),
    extend!(u16, 8 => u32, 4, 0),
    extend!(u16, 8 => u32, 4, 4),
    shift!(u32, 4, |a: u32, by| a.wrapping_shl(by)),
    shift!(i32, 4, |a: i32, by| a.wrapping_shr(by)),
    shift!(u32, 4, |a: u32, by| a.wrapping_shr(by)),
    both!(u32, 4, |a, b| a.wrapping_add(b)),
    MISSING,
    MISSING,
    both!(u32, 4, |a, b| a.wrapping_sub(b)),
    MISSING,
    MISSING,
    MISSING,
    both!(u32, 4, |a, b| a.wrapping_mul(b)),
    both!(i32, 4, |a, b| a.min(b)),
    both!(u32, 4, |a, b| a.min(b)),
    both!(i32, 4, |a, b| a.max(b)),
    both!(u32, 4, |a, b| a.max(b)),
    DOT,
    MISSING,
    multiply!(i16, 8 => i32, 4, 0),
    multiply!(i16, 8 => i32, 4, 4),
    multiply!(u16, 8 => u32, 4, 0),
    multiply!(u16, 8 => u32, 4, 4),
];

/// The instructions 0xc0 to 0xdf.
const LONGS: [Entry; 32] = [
    each!(i64 => i64, 2, |a| a.wrapping_abs()),
    each!(i64 => i64, 2, |a| a.wrapping_neg()),
    MISSING,
    all_true!(u64, 2),
    bitmask!(i64, 2),
    MISSING,
    MISSING,
    extend!(i32, 4 => i64, 2, 0),
    extend!(i32, 4 => i64, 2, 2),
    extend!(u32, 4 => u64, 2, 0),
    extend!(u32, 4 => u64, 2, 2),
    shift!(u64, 2, |a: u64, by| a.wrapping_shl(by)),
    shift!(i64, 2, |a: i64, by| a.wrapping_shr(by)),
    shift!(u64, 2, |a: u64, by| a.wrapping_shr(by)),
    both!(u64, 2, |a, b| a.wrapping_add(b)),
    MISSING,
    MISSING,
    both!(u64, 2, |a, b| a.wrapping_sub(b)),
    MISSING,
    MISSING,
    MISSING,
    both!(u64, 2, |a, b| a.wrapping_mul(b)),
    compare!(u64, u64, 2, u64::eq),
    compare!(u64, u64, 2, u64::ne),
    compare!(i64, u64, 2, i64::lt),
    compare!(i64, u64, 2, i64::gt),
    compare!(i64, u64, 2, i64::le),
    compare!(i64, u64, 2, i64::ge),
    multiply!(i32, 4 => i64, 2, 0),
    multiply!(i32, 4 => i64, 2, 2),
    multiply!(u32, 4 => u64, 2, 0),
    multiply!(u32, 4 => u64, 2, 2),
];

/// The instructions 0xe0 to 0xff.
const FLOATS: [Entry; 32] = [
    each!(u32 => u32, 4, |a| a & 0x7fff_ffff),
    each!(u32 => u32, 4, |a| a ^ 0x8000_0000),
    MISSING,
    each!(f32 => f32, 4, |a| a.sqrt()),
    both!(f32, 4, |a, b| a + b),
    both!(f32, 4, |a, b| a - b),
    both!(f32, 4, |a, b| a * b),
    both!(f32, 4, |a, b| a / b),
    both!(f32, 4, min32),
    both!(f32, 4, max32),
    both!(f32, 4, |a, b| if b < a { b } else { a }),
    both!(f32, 4, |a, b| if a < b { b } else { a }),
    each!(u64 => u64, 2, |a| a & i64::MAX as u64),
    each!(u64 => u64, 2, |a| a ^ i64::MIN as u64),
    MISSING,
    each!(f64 => f64, 2, |a| a.sqrt()),
    both!(f64, 2, |a, b| a + b),
    both!(f64, 2, |a, b| a - b),
    both!(f64, 2, |a, b| a * b),
    both!(f64, 2, |a, b| a / b),
    both!(f64, 2, min64),
    both!(f64, 2, max64),
    both!(f64, 2, |a, b| if b < a { b } else { a }),
    both!(f64, 2, |a, b| if a < b { b } else { a }),
    each!(f32 => i32, 4, |a| a as i32),
    each!(f32 => u32, 4, |a| a as u32),
    each!(i32 => f32, 4, |a| a as f32),
    each!(u32 => f32, 4, |a| a as f32),
    round_low!(i32),
    round_low!(u32),
    extend!(i32, 4 => f64, 2, 0),
    extend!(u32, 4 => f64, 2, 0),
];

/// Adds the products of two pairs of bytes. The second bytes should have 7
/// bits; larger ones count as processors take them: without sign.
fn dot(a: &[i8; 16], b: &[i8; 16], at: usize) -> i16 {
    let product = |at: usize| i16::from(a[at]) * i16::from(b[at].cast_unsigned());
    product(at).saturating_add(product(at + 1))
}

/// The instructions 0x100 to 0x113, whose results may differ in rare cases.
const RELAXED: [Entry; 20] = [
    SWIZZLE,
    FLOATS[0x18],
    FLOATS[0x19],
    FLOATS[0x1c],
    FLOATS[0x1d],
    ternary(|a: [f32; 4], b: [f32; 4], c: [f32; 4]| -> [f32; 4] {
        from_fn(|at| a[at] * b[at] + c[at])
    }),
    ternary(|a: [f32; 4], b: [f32; 4], c: [f32; 4]| -> [f32; 4] {
        from_fn(|at| c[at] - a[at] * b[at])
    }),
    ternary(|a: [f64; 2], b: [f64; 2], c: [f64; 2]| -> [f64; 2] {
        from_fn(|at| a[at] * b[at] + c[at])
    }),
    ternary(|a: [f64; 2], b: [f64; 2], c: [f64; 2]| -> [f64; 2] {
        from_fn(|at| c[at] - a[at] * b[at])
    }),
    SELECT,
    SELECT,
    SELECT,
    SELECT,
    FLOATS[0x8],
    FLOATS[0x9],
    FLOATS[0x14],
    FLOATS[0x15],
    FRACTIONS,
    Entry(
        Form::Binary,
        Some(binary(|a: [i8; 16], b: [i8; 16]| -> [i16; 8] {
            from_fn(|at| dot(&a, &b, 2 * at))
        })),
    ),
    ternary(|a: [i8; 16], b: [i8; 16], c: [i32; 4]| -> [i32; 4] {
        from_fn(|at| {
            let [low, high] = [4 * at, 4 * at + 2].map(|at| i32::from(dot(&a, &b, at)));
            (low + high).wrapping_add(c[at])
        })
    }),
];

/// The number of instructions.
const COUNT: usize = 0x114;

/// The instructions with prefix 0xfd by number.
pub(crate) const SIMD: [Entry; COUNT] = {
    /// Copies entries to their place.
    const fn place(all: &mut [Entry; COUNT], start: usize, entries: &[Entry]) {
        let mut at = 0;
        while at < entries.len() {
            all[start + at] = entries[at];
            at += 1;
        }
    }
    let mut all = [MISSING; COUNT];
    place(&mut all, 0, &FIRST);
    place(&mut all, 0x23, &comparisons!(i8, u8, 16));
    place(&mut all, 0x2d, &comparisons!(i16, u16, 8));
    place(&mut all, 0x37, &comparisons!(i32, u32, 4));
    place(&mut all, 0x41, &float_comparisons!(f32, u32, 4));
    place(&mut all, 0x47, &float_comparisons!(f64, u64, 2));
    place(&mut all, 0x4d, &BITS);
    place(&mut all, 0x60, &BYTES);
    place(&mut all, 0x80, &SHORTS);
    place(&mut all, 0xa0, &WORDS);
    place(&mut all, 0xc0, &LONGS);
    place(&mut all, 0xe0, &FLOATS);
    place(&mut all, 0x100, &RELAXED);
    all
};
