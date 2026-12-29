//! What differs between pictures of 8 and of more bits.

use super::edges::{self, Edges};
use super::transform::{self, Turn};
use crate::vp8::motion::Target;
use crate::vp8::row::Plain;
#[cfg(target_arch = "x86_64")]
use crate::vp8::row::{Row, Wide};
use crate::vp8::sample::Sample;

/// A sample with what VP9 does to it.
pub(super) trait Pixel: Sample {
    /// A coefficient.
    type Coefficient: Copy + Default + Into<i32> + Send + std::fmt::Debug;

    /// Makes a coefficient.
    fn coefficient(value: i32) -> Self::Coefficient;

    /// Turns coefficients back, adds them to samples and clears them.
    fn inverse(own: &mut [Self::Coefficient], to: Target<'_, Self>, how: Turn);

    /// Smooths the edges of a square of 64 by 64 pixels.
    fn smooth(to: Target<'_, Self>, edges: &Edges, depth: u8);
}

/// Smooths the edges on processors with wide instructions.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
fn smooth_wide<P: Pixel, R: Row<P>>(to: Target<'_, P>, edges: &Edges, depth: u8) {
    edges::smooth::<P, R>(to, edges, depth);
}

impl Pixel for u8 {
    type Coefficient = i16;

    #[inline(always)]
    fn coefficient(value: i32) -> i16 {
        value as i16
    }

    fn inverse(own: &mut [i16], to: Target<'_, u8>, how: Turn) {
        transform::inverse_bytes(own, to, how);
    }

    fn smooth(to: Target<'_, u8>, edges: &Edges, depth: u8) {
        either!(
            unsafe { smooth_wide::<u8, Wide>(to, edges, depth) },
            edges::smooth::<u8, Plain>(to, edges, depth)
        );
    }
}

impl Pixel for u16 {
    type Coefficient = i32;

    #[inline(always)]
    fn coefficient(value: i32) -> i32 {
        value
    }

    fn inverse(own: &mut [i32], to: Target<'_, u16>, how: Turn) {
        transform::inverse_words(own, to, how);
    }

    fn smooth(to: Target<'_, u16>, edges: &Edges, depth: u8) {
        either!(
            match depth {
                ..=10 => unsafe { smooth_wide::<u16, Wide>(to, edges, depth) },
                _ => unsafe { smooth_wide::<u16, Plain>(to, edges, depth) },
            },
            edges::smooth::<u16, Plain>(to, edges, depth)
        );
    }
}
