//! Measures how far blocks of samples are from each other.

use crate::vp8::motion::Source;
use crate::vp8::sample::Sample;
use crate::wide;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Samples whose blocks can be compared.
pub(crate) trait Measure: Sample {
    /// Returns the sum of the differences of two blocks. The width is a multiple
    /// of four.
    fn sad(a: Source<'_, Self>, b: Source<'_, Self>, width: usize, height: usize) -> u32;

    /// Returns the sum of the squares of the differences of two blocks. The width
    /// is a multiple of four.
    fn squares(a: Source<'_, Self>, b: Source<'_, Self>, width: usize, height: usize) -> u64;

    /// Returns half the sum of the frequencies of the differences of two blocks,
    /// in squares of four by four samples. That is close to how many bits the
    /// differences need. Width and height are multiples of four.
    fn satd(a: Source<'_, Self>, b: Source<'_, Self>, width: usize, height: usize) -> u32;
}

/// Returns a row of a block.
#[inline(always)]
fn row<'s, P>(own: &Source<'s, P>, y: usize, width: usize) -> &'s [P] {
    let samples: &'s [P] = own.samples;
    &samples[own.at + y * own.stride..][..width]
}

/// Checks that whole blocks can be read, so that it need not be checked again.
///
/// # Panics
///
/// Panics if they cannot.
#[inline(always)]
fn check<P>(own: &Source<'_, P>, width: usize, height: usize) {
    assert!(width.is_multiple_of(4) && height > 0);
    assert!(own.at + (height - 1) * own.stride + width <= own.samples.len());
}

/// Works out [`Measure::sad`] for any samples.
#[inline(always)]
fn sad_plain<P: Sample>(a: Source<'_, P>, b: Source<'_, P>, width: usize, height: usize) -> u32 {
    let mut sum = 0;
    for y in 0..height {
        let pairs = row(&a, y, width).iter().zip(row(&b, y, width));
        sum += pairs
            .map(|(a, b)| ((*a).into() - (*b).into()).unsigned_abs())
            .sum::<u32>();
    }
    sum
}

/// Works out [`Measure::squares`] for any samples.
#[inline(always)]
fn squares_plain<P: Sample>(
    a: Source<'_, P>,
    b: Source<'_, P>,
    width: usize,
    height: usize,
) -> u64 {
    let mut sum = 0;
    for y in 0..height {
        let pairs = row(&a, y, width).iter().zip(row(&b, y, width));
        let own: u32 = pairs
            .map(|(a, b)| ((*a).into() - (*b).into()).pow(2) as u32)
            .sum();
        sum += u64::from(own);
    }
    sum
}

/// Works out the frequencies of eight times four numbers.
#[inline(always)]
fn turn_four(own: [[i32; 4]; 4]) -> [[i32; 4]; 4] {
    let [a, b, c, d] = own;
    let mut out = [[0; 4]; 4];
    for at in 0..4 {
        let (s, t, u, v) = (a[at] + b[at], a[at] - b[at], c[at] + d[at], c[at] - d[at]);
        (out[0][at], out[1][at], out[2][at], out[3][at]) = (s + u, t + v, s - u, t - v);
    }
    out
}

/// Works out [`Measure::satd`] for any samples.
#[inline(always)]
fn satd_plain<P: Sample>(a: Source<'_, P>, b: Source<'_, P>, width: usize, height: usize) -> u32 {
    let mut sum = 0;
    for y in (0..height).step_by(4) {
        let rows: [_; 4] =
            std::array::from_fn(|at| (row(&a, y + at, width), row(&b, y + at, width)));
        for x in (0..width).step_by(4) {
            let own: [[i32; 4]; 4] = std::array::from_fn(|y| {
                std::array::from_fn(|at| rows[y].0[x + at].into() - rows[y].1[x + at].into())
            });
            let own = turn_four(own);
            let own = std::array::from_fn(|y| std::array::from_fn(|x| own[x][y]));
            let own = turn_four(own);
            sum += own
                .iter()
                .flatten()
                .map(|it| it.unsigned_abs())
                .sum::<u32>();
        }
    }
    sum / 2
}

impl Measure for u16 {
    fn sad(a: Source<'_, u16>, b: Source<'_, u16>, width: usize, height: usize) -> u32 {
        check(&a, width, height);
        check(&b, width, height);
        either!(
            unsafe { sad_words(a, b, width, height) },
            sad_plain(a, b, width, height)
        )
    }

    fn squares(a: Source<'_, u16>, b: Source<'_, u16>, width: usize, height: usize) -> u64 {
        wide(
            #[inline(always)]
            || squares_plain(a, b, width, height),
        )
    }

    fn satd(a: Source<'_, u16>, b: Source<'_, u16>, width: usize, height: usize) -> u32 {
        check(&a, width, height);
        check(&b, width, height);
        let is_paired = width >= 16 || width == 8 && height.is_multiple_of(8);
        if is_paired && (width % 16).is_multiple_of(8) {
            either!(
                unsafe { satd_wide(a, b, width, height) },
                satd_plain(a, b, width, height)
            )
        } else {
            satd_plain(a, b, width, height)
        }
    }
}

impl Measure for u8 {
    fn sad(a: Source<'_, u8>, b: Source<'_, u8>, width: usize, height: usize) -> u32 {
        check(&a, width, height);
        check(&b, width, height);
        either!(
            unsafe { sad_wide(a, b, width, height) },
            sad_plain(a, b, width, height)
        )
    }

    fn squares(a: Source<'_, u8>, b: Source<'_, u8>, width: usize, height: usize) -> u64 {
        check(&a, width, height);
        check(&b, width, height);
        either!(
            unsafe { squares_wide(a, b, width, height) },
            squares_plain(a, b, width, height)
        )
    }

    fn satd(a: Source<'_, u8>, b: Source<'_, u8>, width: usize, height: usize) -> u32 {
        check(&a, width, height);
        check(&b, width, height);
        let is_paired = width >= 16 || width == 8 && height.is_multiple_of(8);
        if is_paired && (width % 16).is_multiple_of(8) {
            either!(
                unsafe { satd_wide(a, b, width, height) },
                satd_plain(a, b, width, height)
            )
        } else {
            satd_plain(a, b, width, height)
        }
    }
}

/// Loads 4 or 8 bytes.
///
/// # Safety
///
/// So many must be there.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn few(from: *const u8, count: usize) -> __m128i {
    unsafe {
        match count {
            4 => _mm_cvtsi32_si128(from.cast::<i32>().read_unaligned()),
            _ => _mm_loadl_epi64(from.cast()),
        }
    }
}

/// Adds the two or four sums in a register.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
fn all(own: __m256i) -> u64 {
    let own = _mm_add_epi64(
        _mm256_castsi256_si128(own),
        _mm256_extracti128_si256::<1>(own),
    );
    (_mm_cvtsi128_si64(own) + _mm_extract_epi64::<1>(own)) as u64
}

/// Works out [`Measure::sad`].
///
/// # Safety
///
/// Both blocks must be there, and the processor must have AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
unsafe fn sad_wide(a: Source<'_, u8>, b: Source<'_, u8>, width: usize, height: usize) -> u32 {
    let mut sum = _mm256_setzero_si256();
    unsafe {
        let (first, second) = (a.samples.as_ptr().add(a.at), b.samples.as_ptr().add(b.at));
        for y in 0..height {
            let (a, b) = (first.add(y * a.stride), second.add(y * b.stride));
            let mut x = 0;
            while x + 32 <= width {
                let own = _mm256_loadu_si256(a.add(x).cast());
                let other = _mm256_loadu_si256(b.add(x).cast());
                sum = _mm256_add_epi64(sum, _mm256_sad_epu8(own, other));
                x += 32;
            }
            while x < width {
                let left = width - x;
                let (own, other, step) = match left {
                    16.. => (
                        _mm_loadu_si128(a.add(x).cast()),
                        _mm_loadu_si128(b.add(x).cast()),
                        16,
                    ),
                    8.. => (few(a.add(x), 8), few(b.add(x), 8), 8),
                    _ => (few(a.add(x), 4), few(b.add(x), 4), 4),
                };
                let own = _mm_sad_epu8(own, other);
                sum = _mm256_add_epi64(sum, _mm256_zextsi128_si256(own));
                x += step;
            }
        }
    }
    all(sum) as u32
}

/// Works out [`Measure::squares`].
///
/// # Safety
///
/// Both blocks must be there, and the processor must have AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
unsafe fn squares_wide(a: Source<'_, u8>, b: Source<'_, u8>, width: usize, height: usize) -> u64 {
    let mut total = 0;
    unsafe {
        let (first, second) = (a.samples.as_ptr().add(a.at), b.samples.as_ptr().add(b.at));
        for y in 0..height {
            let (a, b) = (first.add(y * a.stride), second.add(y * b.stride));
            let mut sum = _mm256_setzero_si256();
            let mut x = 0;
            while x < width {
                let left = width - x;
                let (own, other, step) = match left {
                    16.. => (
                        _mm_loadu_si128(a.add(x).cast()),
                        _mm_loadu_si128(b.add(x).cast()),
                        16,
                    ),
                    8.. => (few(a.add(x), 8), few(b.add(x), 8), 8),
                    _ => (few(a.add(x), 4), few(b.add(x), 4), 4),
                };
                let gap = _mm256_sub_epi16(_mm256_cvtepu8_epi16(own), _mm256_cvtepu8_epi16(other));
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(gap, gap));
                x += step;
            }
            let low = _mm256_unpacklo_epi32(sum, _mm256_setzero_si256());
            let high = _mm256_unpackhi_epi32(sum, _mm256_setzero_si256());
            total += all(_mm256_add_epi64(low, high));
        }
    }
    total
}

/// Works out the frequencies of four rows with numbers of 16 bits.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
fn turn_wide([a, b, c, d]: [__m256i; 4]) -> [__m256i; 4] {
    let (s, t) = (_mm256_add_epi16(a, b), _mm256_sub_epi16(a, b));
    let (u, v) = (_mm256_add_epi16(c, d), _mm256_sub_epi16(c, d));
    [
        _mm256_add_epi16(s, u),
        _mm256_add_epi16(t, v),
        _mm256_sub_epi16(s, u),
        _mm256_sub_epi16(t, v),
    ]
}

/// Works out [`Measure::sad`] for samples of two bytes.
///
/// # Safety
///
/// Both blocks must be there, their width a multiple of 4, the processor must
/// have AVX2 and the samples must have at most 12 bits.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
unsafe fn sad_words(a: Source<'_, u16>, b: Source<'_, u16>, width: usize, height: usize) -> u32 {
    let mut sum = _mm256_setzero_si256();
    let ones = _mm256_set1_epi16(1);
    unsafe {
        let (first, second) = (a.samples.as_ptr().add(a.at), b.samples.as_ptr().add(b.at));
        for y in 0..height {
            let (a, b) = (first.add(y * a.stride), second.add(y * b.stride));
            let mut x = 0;
            while x < width {
                let (own, other, step) = match width - x {
                    16.. => (
                        _mm256_loadu_si256(a.add(x).cast()),
                        _mm256_loadu_si256(b.add(x).cast()),
                        16,
                    ),
                    8.. => (
                        _mm256_zextsi128_si256(_mm_loadu_si128(a.add(x).cast())),
                        _mm256_zextsi128_si256(_mm_loadu_si128(b.add(x).cast())),
                        8,
                    ),
                    _ => (
                        _mm256_zextsi128_si256(_mm_loadl_epi64(a.add(x).cast())),
                        _mm256_zextsi128_si256(_mm_loadl_epi64(b.add(x).cast())),
                        4,
                    ),
                };
                let gap = _mm256_abs_epi16(_mm256_sub_epi16(own, other));
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(gap, ones));
                x += step;
            }
        }
    }
    let low = _mm256_unpacklo_epi32(sum, _mm256_setzero_si256());
    let high = _mm256_unpackhi_epi32(sum, _mm256_setzero_si256());
    all(_mm256_add_epi64(low, high)) as u32
}

/// Works out [`Measure::satd`] for samples of one or two bytes.
///
/// # Safety
///
/// Both blocks must be there, their width a multiple of 16, or 8 with a height
/// that is a multiple of 8, or such a sum. The processor must have AVX2, and
/// samples of two bytes must have at most 12 bits.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
unsafe fn satd_wide<P: Sample>(
    a: Source<'_, P>,
    b: Source<'_, P>,
    width: usize,
    height: usize,
) -> u32 {
    #[cfg(target_arch = "x86_64")]
    let mut sum = _mm256_setzero_si256();
    let ones = _mm256_set1_epi16(1);
    let is_byte = size_of::<P>() == 1;
    unsafe {
        let (first, second) = (a.samples.as_ptr().add(a.at), b.samples.as_ptr().add(b.at));
        let sixteen = |from: *const P| match is_byte {
            true => _mm256_cvtepu8_epi16(_mm_loadu_si128(from.cast())),
            false => _mm256_loadu_si256(from.cast()),
        };
        let gap = |x: usize, y: usize| {
            let own = sixteen(first.add(y * a.stride + x));
            _mm256_sub_epi16(own, sixteen(second.add(y * b.stride + x)))
        };
        let half = |x: usize, y: usize| {
            let pair = |start: *const P, stride: usize| match is_byte {
                true => {
                    let up = few(start.cast(), 8);
                    let down = few(start.add(4 * stride).cast(), 8);
                    _mm256_cvtepu8_epi16(_mm_unpacklo_epi64(up, down))
                }
                false => _mm256_loadu2_m128i(start.add(4 * stride).cast(), start.cast()),
            };
            let own = pair(first.add(y * a.stride + x), a.stride);
            _mm256_sub_epi16(own, pair(second.add(y * b.stride + x), b.stride))
        };
        let is_half = width == 8;
        let step = if is_half { 8 } else { 4 };
        for y in (0..height).step_by(step) {
            for x in (0..width).step_by(16) {
                let rows = if is_half {
                    [half(x, y), half(x, y + 1), half(x, y + 2), half(x, y + 3)]
                } else {
                    [gap(x, y), gap(x, y + 1), gap(x, y + 2), gap(x, y + 3)]
                };
                let [a, b, c, d] = turn_wide(rows);
                let (e, f) = (_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b));
                let (g, h) = (_mm256_unpacklo_epi16(c, d), _mm256_unpackhi_epi16(c, d));
                let (i, j) = (_mm256_unpacklo_epi32(e, g), _mm256_unpackhi_epi32(e, g));
                let (k, l) = (_mm256_unpacklo_epi32(f, h), _mm256_unpackhi_epi32(f, h));
                let columns = [
                    _mm256_unpacklo_epi64(i, k),
                    _mm256_unpackhi_epi64(i, k),
                    _mm256_unpacklo_epi64(j, l),
                    _mm256_unpackhi_epi64(j, l),
                ];
                let [a, b, c, d] = columns;
                let (s, t) = (_mm256_add_epi16(a, b), _mm256_sub_epi16(a, b));
                let (u, v) = (_mm256_add_epi16(c, d), _mm256_sub_epi16(c, d));
                for (one, other) in [(s, u), (t, v)] {
                    let most = _mm256_max_epi16(_mm256_abs_epi16(one), _mm256_abs_epi16(other));
                    sum = _mm256_add_epi32(sum, _mm256_madd_epi16(most, ones));
                }
            }
        }
        let low = _mm256_unpacklo_epi32(sum, _mm256_setzero_si256());
        let high = _mm256_unpackhi_epi32(sum, _mm256_setzero_si256());
        all(_mm256_add_epi64(low, high)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns samples that look like chance.
    fn noise(count: usize, mut state: u32) -> Vec<u8> {
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        (0..count).map(|_| next()).collect()
    }

    /// Wide instructions give the same numbers as plain ones.
    #[test]
    fn alike() {
        let (first, second) = (noise(80 * 80, 1), noise(80 * 80, 2));
        for (width, height) in [
            (4, 4),
            (4, 8),
            (8, 4),
            (8, 8),
            (8, 16),
            (16, 8),
            (16, 16),
            (32, 64),
            (64, 64),
        ] {
            let from = |samples, at| Source {
                samples,
                at,
                stride: 80,
            };
            let (a, b) = (from(&first[..], 3), from(&second[..], 85));
            assert_eq!(u8::sad(a, b, width, height), sad_plain(a, b, width, height));
            assert_eq!(
                u8::squares(a, b, width, height),
                squares_plain(a, b, width, height)
            );
            assert_eq!(
                u8::satd(a, b, width, height),
                satd_plain(a, b, width, height)
            );
        }
    }
}
