//! What stands in for the wide instructions on processors this has none for.
//! Nothing here but [`wide`], [`fetch`] and [`has_wide`] is ever called.

use super::inter::Place;

/// Returns whether the processor has the wide instructions.
#[inline(always)]
pub fn has_wide() -> bool {
    false
}

/// Runs a function.
#[inline(always)]
pub fn wide<R>(body: impl FnOnce() -> R) -> R {
    body()
}

/// Asks for samples to be brought near, which is left to the processor.
#[inline(always)]
pub fn fetch<P>(_: &[P], _: usize, _: usize) {}

/// How an edge of 16 samples of brightness or eight of colour is smoothed.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Edge {
    /// How far the samples at the edge may differ.
    pub alpha: u8,
    /// How far samples beside each other may differ.
    pub beta: u8,
    /// By how much each quarter of the edge may be changed, or -1 where it is
    /// not smoothed; nothing where it is smoothed strongly.
    pub limits: Option<[i8; 4]>,
}

/// Declares functions that are only called where there are wide instructions.
macro_rules! absent {
    ($($name:ident($($kind:ty),*);)*) => {
        $(/// Is never called, as [`has_wide`] says that there is no such thing.
        pub fn $name($(_: $kind),*) {
            unreachable!("there are no wide instructions")
        })*
    };
}

absent! {
    brightness(&mut [u8], usize, Place<u8>, (i32, i32), (usize, usize));
    color(&mut [u8], usize, &[u8], usize, (i32, i32), (usize, usize));
    mean(&mut [u8], usize, &[u8], (usize, usize));
    weigh_both(&mut [u8], usize, &[u8], (usize, usize), u32, [i32; 2], i32);
    add_small(&mut [u8], usize, &[i16; 16]);
    add_wide(&mut [u8], usize, &[i16; 64]);
    smooth_across(&mut [u8], usize, usize, Edge);
    smooth_along(&mut [u8], usize, usize, Edge);
    smooth_color_across(&mut [u8], usize, usize, Edge);
    smooth_color_along(&mut [u8], usize, usize, Edge);
}
