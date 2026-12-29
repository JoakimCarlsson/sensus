//! Samples of 8 and of more bits.

use super::motion::{Blend, Source, Target, blend_bytes, blend_words};
use crate::Samples;

/// Reports whether the processor has AVX2 and what came with it.
///
/// What a function calls that is compiled for that must be marked
/// `#[inline(always)]` and be no closure to gain from it.
#[cfg(target_arch = "x86_64")]
#[inline]
pub(crate) fn has_wide() -> bool {
    is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("bmi1")
        && is_x86_feature_detected!("bmi2")
        && is_x86_feature_detected!("lzcnt")
}

/// A sample of a plane.
pub(crate) trait Sample:
    Copy + Default + PartialEq + Into<i32> + Send + Sync + std::fmt::Debug + 'static
{
    /// Makes a sample of a number, which is cut to what fits.
    fn cut(value: i32, most: i32) -> Self;

    /// Returns the samples of a plane, or none if they are of the other kind.
    fn of(samples: &Samples) -> &[Self];

    /// Returns the samples of a plane to change them.
    fn of_mut(samples: &mut Samples) -> &mut [Self];

    /// Makes the samples of a plane.
    fn pack(samples: Vec<Self>) -> Samples;

    /// Predicts a block from another picture.
    fn blend(from: Source<'_, Self>, to: Target<'_, Self>, how: Blend<'_>);
}

impl Sample for u8 {
    #[inline(always)]
    fn cut(value: i32, _most: i32) -> u8 {
        value.clamp(0, 255) as u8
    }

    fn of(samples: &Samples) -> &[u8] {
        match samples {
            Samples::Bytes(samples) => samples,
            Samples::Words(_) => &[],
        }
    }

    fn of_mut(samples: &mut Samples) -> &mut [u8] {
        match samples {
            Samples::Bytes(samples) => samples,
            Samples::Words(_) => &mut [],
        }
    }

    fn pack(samples: Vec<u8>) -> Samples {
        Samples::Bytes(samples)
    }

    fn blend(from: Source<'_, u8>, to: Target<'_, u8>, how: Blend<'_>) {
        blend_bytes(from, to, how);
    }
}

impl Sample for u16 {
    #[inline(always)]
    fn cut(value: i32, most: i32) -> u16 {
        value.clamp(0, most) as u16
    }

    fn of(samples: &Samples) -> &[u16] {
        match samples {
            Samples::Words(samples) => samples,
            Samples::Bytes(_) => &[],
        }
    }

    fn of_mut(samples: &mut Samples) -> &mut [u16] {
        match samples {
            Samples::Words(samples) => samples,
            Samples::Bytes(_) => &mut [],
        }
    }

    fn pack(samples: Vec<u16>) -> Samples {
        Samples::Words(samples)
    }

    fn blend(from: Source<'_, u16>, to: Target<'_, u16>, how: Blend<'_>) {
        blend_words(from, to, how);
    }
}
