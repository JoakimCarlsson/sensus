//! Sixteen numbers that are worked on side by side, for smoothing edges.

use super::sample::Sample;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Sixteen numbers of samples side by side. Comparisons give numbers whose
/// bits are all alike.
pub(crate) trait Row<P>: Copy {
    /// Makes a row whose first and last eight numbers are alike.
    fn halves(first: i32, last: i32) -> Self;

    /// Makes a row of a number.
    #[inline(always)]
    fn all(value: i32) -> Self {
        Self::halves(value, value)
    }

    /// Adds two rows.
    fn plus(self, other: Self) -> Self;
    /// Subtracts a row.
    fn minus(self, other: Self) -> Self;
    /// Returns the smaller numbers.
    fn least(self, other: Self) -> Self;
    /// Returns the larger numbers.
    fn most(self, other: Self) -> Self;
    /// Shifts the numbers to the right.
    fn shift<const BY: i32>(self) -> Self;
    /// Reports where numbers are larger.
    fn over(self, other: Self) -> Self;
    /// Returns the bits that both have.
    fn and(self, other: Self) -> Self;
    /// Returns the bits that one of them has.
    fn or(self, other: Self) -> Self;
    /// Returns the bits that only this one has.
    fn without(self, other: Self) -> Self;
    /// Reports whether a comparison was right anywhere.
    fn has_any(self) -> bool;

    /// Returns the numbers of another row where a comparison was right.
    #[inline(always)]
    fn or_where(self, chosen: Self, other: Self) -> Self {
        self.without(chosen).or(other.and(chosen))
    }

    /// Returns how far the numbers of two rows are from each other.
    #[inline(always)]
    fn gap(self, other: Self) -> Self {
        self.minus(other).most(other.minus(self))
    }

    /// Multiplies with a small number.
    fn times(self, by: i32) -> Self;

    /// Reads two times eight samples.
    fn read(samples: &[P], at: [usize; 2]) -> Self;

    /// Writes two times eight samples, the first ones last.
    fn write(self, samples: &mut [P], at: [usize; 2]);

    /// Reads two squares of eight rows as columns.
    fn read_columns<const COUNT: usize>(
        samples: &[P],
        at: [usize; 2],
        stride: usize,
    ) -> [Self; COUNT];

    /// Writes two squares of eight rows from columns, the first one last.
    fn write_columns<const COUNT: usize>(
        own: [Self; COUNT],
        samples: &mut [P],
        at: [usize; 2],
        stride: usize,
    );
}

/// A row for every processor.
#[derive(Clone, Copy)]
pub(crate) struct Plain([i32; 16]);

impl Plain {
    /// Works out every number from those of two rows.
    #[inline(always)]
    fn with(self, other: Plain, body: impl Fn(i32, i32) -> i32) -> Plain {
        Plain(std::array::from_fn(|at| body(self.0[at], other.0[at])))
    }
}

impl<P: Sample> Row<P> for Plain {
    #[inline(always)]
    fn halves(first: i32, last: i32) -> Plain {
        Plain(std::array::from_fn(|at| if at < 8 { first } else { last }))
    }

    #[inline(always)]
    fn plus(self, other: Plain) -> Plain {
        self.with(other, |a, b| a + b)
    }

    #[inline(always)]
    fn minus(self, other: Plain) -> Plain {
        self.with(other, |a, b| a - b)
    }

    #[inline(always)]
    fn least(self, other: Plain) -> Plain {
        self.with(other, i32::min)
    }

    #[inline(always)]
    fn most(self, other: Plain) -> Plain {
        self.with(other, i32::max)
    }

    #[inline(always)]
    fn shift<const BY: i32>(self) -> Plain {
        self.with(self, |a, _| a >> BY)
    }

    #[inline(always)]
    fn over(self, other: Plain) -> Plain {
        self.with(other, |a, b| -i32::from(a > b))
    }

    #[inline(always)]
    fn and(self, other: Plain) -> Plain {
        self.with(other, |a, b| a & b)
    }

    #[inline(always)]
    fn or(self, other: Plain) -> Plain {
        self.with(other, |a, b| a | b)
    }

    #[inline(always)]
    fn without(self, other: Plain) -> Plain {
        self.with(other, |a, b| a & !b)
    }

    #[inline(always)]
    fn has_any(self) -> bool {
        self.0.iter().fold(0, |all, own| all | own) != 0
    }

    #[inline(always)]
    fn times(self, by: i32) -> Plain {
        self.with(self, |a, _| a * by)
    }

    #[inline(always)]
    fn read(samples: &[P], at: [usize; 2]) -> Plain {
        let halves = at.map(|at| &samples[at..at + 8]);
        Plain(std::array::from_fn(|at| halves[at / 8][at % 8].into()))
    }

    #[inline(always)]
    fn write(self, samples: &mut [P], at: [usize; 2]) {
        for (half, at) in at.into_iter().enumerate().rev() {
            for (place, own) in samples[at..at + 8].iter_mut().zip(&self.0[half * 8..]) {
                *place = P::cut(*own, i32::from(u16::MAX));
            }
        }
    }

    #[inline(always)]
    fn read_columns<const COUNT: usize>(
        samples: &[P],
        at: [usize; 2],
        stride: usize,
    ) -> [Plain; COUNT] {
        let mut out = [Plain([0; 16]); COUNT];
        for row in 0..16 {
            let own = &samples[at[row / 8] + row % 8 * stride..][..COUNT];
            for (out, sample) in out.iter_mut().zip(own) {
                out.0[row] = (*sample).into();
            }
        }
        out
    }

    #[inline(always)]
    fn write_columns<const COUNT: usize>(
        own: [Plain; COUNT],
        samples: &mut [P],
        at: [usize; 2],
        stride: usize,
    ) {
        for row in (0..16).rev() {
            let places = &mut samples[at[row / 8] + row % 8 * stride..][..COUNT];
            for (place, own) in places.iter_mut().zip(&own) {
                *place = P::cut(own.0[row], i32::from(u16::MAX));
            }
        }
    }
}

/// A row in a register of a processor with AVX2. It must only be used where
/// the processor was found to have that.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
pub(crate) struct Wide(__m256i);

/// Moves the first half of all samples between those of the second half, so
/// many times.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn shuffle<const COUNT: usize>(mut own: [__m128i; COUNT], times: usize) -> [__m128i; COUNT] {
    for _ in 0..times {
        let old = own;
        for at in 0..COUNT / 2 {
            let (a, b) = (old[at], old[at + COUNT / 2]);
            unsafe {
                own[at * 2] = _mm_unpacklo_epi8(a, b);
                own[at * 2 + 1] = _mm_unpackhi_epi8(a, b);
            }
        }
    }
    own
}

/// Returns eight bytes from a place on as a number.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn eight(samples: &[u8], at: usize) -> i64 {
    let bytes = samples[at..].first_chunk::<8>();
    i64::from_le_bytes(*bytes.unwrap_or(&[0; 8]))
}

/// Returns where the two halves of a register are in two squares of eight rows:
/// two rows of eight samples or both halves of one of sixteen.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn halves_of(row: usize, count: usize, at: [usize; 2], stride: usize) -> [usize; 2] {
    let place = |row: usize| at[row / 8] + row % 8 * stride;
    if count == 8 {
        [place(row * 2), place(row * 2 + 1)]
    } else {
        [place(row), place(row) + 8]
    }
}

#[cfg(target_arch = "x86_64")]
impl<P: Stored> Row<P> for Wide {
    #[inline(always)]
    fn halves(first: i32, last: i32) -> Wide {
        unsafe {
            let (first, last) = (_mm_set1_epi16(first as i16), _mm_set1_epi16(last as i16));
            Wide(_mm256_set_m128i(last, first))
        }
    }

    #[inline(always)]
    fn all(value: i32) -> Wide {
        Wide(unsafe { _mm256_set1_epi16(value as i16) })
    }

    #[inline(always)]
    fn plus(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_add_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn minus(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_sub_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn least(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_min_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn most(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_max_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn shift<const BY: i32>(self) -> Wide {
        Wide(unsafe { _mm256_srai_epi16::<BY>(self.0) })
    }

    #[inline(always)]
    fn over(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_cmpgt_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn and(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_and_si256(self.0, other.0) })
    }

    #[inline(always)]
    fn or(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_or_si256(self.0, other.0) })
    }

    #[inline(always)]
    fn without(self, other: Wide) -> Wide {
        Wide(unsafe { _mm256_andnot_si256(other.0, self.0) })
    }

    #[inline(always)]
    fn has_any(self) -> bool {
        unsafe { _mm256_testz_si256(self.0, self.0) == 0 }
    }

    #[inline(always)]
    fn times(self, by: i32) -> Wide {
        Wide(unsafe { _mm256_mullo_epi16(self.0, _mm256_set1_epi16(by as i16)) })
    }

    #[inline(always)]
    fn read(samples: &[P], at: [usize; 2]) -> Wide {
        P::read_wide(samples, at)
    }

    #[inline(always)]
    fn write(self, samples: &mut [P], at: [usize; 2]) {
        P::write_wide(self, samples, at);
    }

    #[inline(always)]
    fn read_columns<const COUNT: usize>(
        samples: &[P],
        at: [usize; 2],
        stride: usize,
    ) -> [Wide; COUNT] {
        P::read_wide_columns(samples, at, stride)
    }

    #[inline(always)]
    fn write_columns<const COUNT: usize>(
        own: [Wide; COUNT],
        samples: &mut [P],
        at: [usize; 2],
        stride: usize,
    ) {
        P::write_wide_columns(own, samples, at, stride);
    }
}

/// Samples that can be read into a [`Wide`] row, as [`Row`] describes it. Those of
/// 16 bits must not use more than ten of them.
#[cfg(target_arch = "x86_64")]
pub(crate) trait Stored: Copy {
    /// Reads two times eight samples.
    fn read_wide(samples: &[Self], at: [usize; 2]) -> Wide;

    /// Writes two times eight samples.
    fn write_wide(own: Wide, samples: &mut [Self], at: [usize; 2]);

    /// Reads two squares of eight rows as columns.
    fn read_wide_columns<const COUNT: usize>(
        samples: &[Self],
        at: [usize; 2],
        stride: usize,
    ) -> [Wide; COUNT];

    /// Writes two squares of eight rows from columns.
    fn write_wide_columns<const COUNT: usize>(
        own: [Wide; COUNT],
        samples: &mut [Self],
        at: [usize; 2],
        stride: usize,
    );
}

#[cfg(target_arch = "x86_64")]
impl Stored for u8 {
    #[inline(always)]
    fn read_wide(samples: &[u8], at: [usize; 2]) -> Wide {
        let (first, last) = (eight(samples, at[0]), eight(samples, at[1]));
        Wide(unsafe { _mm256_cvtepu8_epi16(_mm_set_epi64x(last, first)) })
    }

    #[inline(always)]
    fn write_wide(own: Wide, samples: &mut [u8], at: [usize; 2]) {
        let own = own.bytes();
        let (first, last) = unsafe { (_mm_cvtsi128_si64(own), _mm_extract_epi64::<1>(own)) };
        samples[at[1]..at[1] + 8].copy_from_slice(&last.to_le_bytes());
        samples[at[0]..at[0] + 8].copy_from_slice(&first.to_le_bytes());
    }

    #[inline(always)]
    fn read_wide_columns<const COUNT: usize>(
        samples: &[u8],
        at: [usize; 2],
        stride: usize,
    ) -> [Wide; COUNT] {
        let mut rows = [unsafe { _mm_setzero_si128() }; COUNT];
        for (row, own) in rows.iter_mut().enumerate() {
            let [first, last] = halves_of(row, COUNT, at, stride);
            *own = unsafe { _mm_set_epi64x(eight(samples, last), eight(samples, first)) };
        }
        let mut out = [Row::<u8>::all(0); COUNT];
        for (out, own) in out.iter_mut().zip(shuffle(rows, 4)) {
            *out = Wide(unsafe { _mm256_cvtepu8_epi16(own) });
        }
        out
    }

    #[inline(always)]
    fn write_wide_columns<const COUNT: usize>(
        own: [Wide; COUNT],
        samples: &mut [u8],
        at: [usize; 2],
        stride: usize,
    ) {
        let mut rows = [unsafe { _mm_setzero_si128() }; COUNT];
        for (row, own) in rows.iter_mut().zip(own) {
            *row = own.bytes();
        }
        let rows = shuffle(rows, COUNT.ilog2() as usize);
        for (row, own) in rows.into_iter().enumerate().rev() {
            let [first, last] = halves_of(row, COUNT, at, stride);
            let halves = unsafe { [_mm_cvtsi128_si64(own), _mm_extract_epi64::<1>(own)] };
            samples[first..first + 8].copy_from_slice(&halves[0].to_le_bytes());
            samples[last..last + 8].copy_from_slice(&halves[1].to_le_bytes());
        }
    }
}

/// Exchanges rows and columns in each half of eight registers.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn exchange(mut own: [__m256i; 8]) -> [__m256i; 8] {
    for _ in 0..3 {
        let old = own;
        for at in 0..4 {
            let (a, b) = (old[at], old[at + 4]);
            unsafe {
                own[at * 2] = _mm256_unpacklo_epi16(a, b);
                own[at * 2 + 1] = _mm256_unpackhi_epi16(a, b);
            }
        }
    }
    own
}

#[cfg(target_arch = "x86_64")]
impl Stored for u16 {
    #[inline(always)]
    fn read_wide(samples: &[u16], at: [usize; 2]) -> Wide {
        let [first, last] = at.map(|at| &samples[at..at + 8]);
        unsafe {
            Wide(_mm256_set_m128i(
                _mm_loadu_si128(last.as_ptr().cast()),
                _mm_loadu_si128(first.as_ptr().cast()),
            ))
        }
    }

    #[inline(always)]
    fn write_wide(own: Wide, samples: &mut [u16], at: [usize; 2]) {
        let last = &mut samples[at[1]..at[1] + 8];
        unsafe {
            let own = _mm256_extracti128_si256::<1>(own.0);
            _mm_storeu_si128(last.as_mut_ptr().cast(), own);
        }
        let first = &mut samples[at[0]..at[0] + 8];
        unsafe { _mm_storeu_si128(first.as_mut_ptr().cast(), _mm256_castsi256_si128(own.0)) };
    }

    #[inline(always)]
    fn read_wide_columns<const COUNT: usize>(
        samples: &[u16],
        at: [usize; 2],
        stride: usize,
    ) -> [Wide; COUNT] {
        let mut out = [Row::<u16>::all(0); COUNT];
        for (part, out) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let place = |row: usize| at.map(|at| at + part * 8 + row * stride);
            let rows = std::array::from_fn(|row| u16::read_wide(samples, place(row)).0);
            *out = exchange(rows).map(Wide);
        }
        out
    }

    #[inline(always)]
    fn write_wide_columns<const COUNT: usize>(
        own: [Wide; COUNT],
        samples: &mut [u16],
        at: [usize; 2],
        stride: usize,
    ) {
        for (part, own) in own.as_chunks::<8>().0.iter().enumerate() {
            for (row, own) in exchange(own.map(|own| own.0)).into_iter().enumerate() {
                let place = at.map(|at| at + part * 8 + row * stride);
                u16::write_wide(Wide(own), samples, place);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
impl Wide {
    /// Returns the numbers as bytes.
    #[inline(always)]
    fn bytes(self) -> __m128i {
        unsafe {
            _mm_packus_epi16(
                _mm256_castsi256_si128(self.0),
                _mm256_extracti128_si256::<1>(self.0),
            )
        }
    }
}
