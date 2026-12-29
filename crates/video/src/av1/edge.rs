//! Finds edges in pixels and smooths along them, on processors with AVX2.

use super::cdef::{Around, DIRECTIONS, MISSING, STRIDE, Way};
use std::arch::x86_64::*;

/// Moves eight numbers by some places in sixteen that are zero otherwise. `LEFT`
/// is twice the number of places and `RIGHT` is 16 less that.
#[inline]
#[target_feature(enable = "avx2")]
fn moved<const LEFT: i32, const RIGHT: i32>(own: __m128i) -> [__m128i; 2] {
    [_mm_slli_si128::<LEFT>(own), _mm_srli_si128::<RIGHT>(own)]
}

/// Adds up numbers that were moved.
#[inline]
#[target_feature(enable = "avx2")]
fn total<const COUNT: usize>(all: [[__m128i; 2]; COUNT]) -> [__m128i; 2] {
    let mut sum = [_mm_setzero_si128(); 2];
    for [low, high] in all {
        sum = [_mm_add_epi16(sum[0], low), _mm_add_epi16(sum[1], high)];
    }
    sum
}

/// Adds the squares of sums, times weights. `order` says which number of the
/// second half belongs to each of the first.
#[inline]
#[target_feature(enable = "avx2")]
fn weighed([low, high]: [__m128i; 2], order: __m128i, weights: [__m128i; 2]) -> __m128i {
    let high = _mm_shuffle_epi8(high, order);
    let first = _mm_unpacklo_epi16(low, high);
    let last = _mm_unpackhi_epi16(low, high);
    _mm_add_epi32(
        _mm_mullo_epi32(_mm_madd_epi16(first, first), weights[0]),
        _mm_mullo_epi32(_mm_madd_epi16(last, last), weights[1]),
    )
}

/// Exchanges rows and columns.
#[inline]
#[target_feature(enable = "avx2")]
fn transposed(mut own: [__m128i; 8]) -> [__m128i; 8] {
    for _ in 0..3 {
        let old = own;
        for at in 0..4 {
            own[at * 2] = _mm_unpacklo_epi16(old[at], old[at + 4]);
            own[at * 2 + 1] = _mm_unpackhi_epi16(old[at], old[at + 4]);
        }
    }
    own
}

/// Returns the costs of the three directions along which rows are added up as
/// they are, or moved by one place every two rows to either side.
#[inline]
#[target_feature(enable = "avx2")]
fn steep(rows: &[__m128i; 8]) -> [__m128i; 3] {
    let two = |at: usize| _mm_add_epi16(rows[at * 2], rows[at * 2 + 1]);
    let [a, b, c, d] = [two(0), two(1), two(2), two(3)];
    let order = _mm_setr_epi8(4, 5, 2, 3, 0, 1, 14, 15, 14, 15, 14, 15, 14, 15, 14, 15);
    let weights = [_mm_setr_epi32(420, 210, 140, 105), _mm_set1_epi32(105)];
    let right = total([
        moved::<0, 16>(a),
        moved::<2, 14>(b),
        moved::<4, 12>(c),
        moved::<6, 10>(d),
    ]);
    let left = total([
        moved::<6, 10>(a),
        moved::<4, 12>(b),
        moved::<2, 14>(c),
        moved::<0, 16>(d),
    ]);
    let straight = _mm_add_epi16(_mm_add_epi16(a, b), _mm_add_epi16(c, d));
    let straight = _mm_madd_epi16(straight, straight);
    [
        _mm_mullo_epi32(straight, _mm_set1_epi32(105)),
        weighed(right, order, weights),
        weighed(left, order, weights),
    ]
}

/// Returns the costs of both diagonals.
#[inline]
#[target_feature(enable = "avx2")]
fn diagonal(rows: &[__m128i; 8]) -> [__m128i; 2] {
    let [a, b, c, d, e, f, g, h] = *rows;
    let order = _mm_setr_epi8(12, 13, 10, 11, 8, 9, 6, 7, 4, 5, 2, 3, 0, 1, 14, 15);
    let weights = [
        _mm_setr_epi32(840, 420, 280, 210),
        _mm_setr_epi32(168, 140, 120, 105),
    ];
    let sums = |[a, b, c, d, e, f, g, h]: [__m128i; 8]| {
        total([
            moved::<0, 16>(a),
            moved::<2, 14>(b),
            moved::<4, 12>(c),
            moved::<6, 10>(d),
            moved::<8, 8>(e),
            moved::<10, 6>(f),
            moved::<12, 4>(g),
            moved::<14, 2>(h),
        ])
    };
    [
        weighed(sums([a, b, c, d, e, f, g, h]), order, weights),
        weighed(sums([h, g, f, e, d, c, b, a]), order, weights),
    ]
}

/// Returns the costs of all directions in eight by eight pixels, given from a
/// place on.
///
/// # Panics
///
/// Panics if the pixels are not all there.
#[target_feature(enable = "avx2")]
pub(super) fn costs(own: &Around, start: usize, shift: u32) -> [i32; 8] {
    let (shift, middle) = (_mm_cvtsi32_si128(shift as i32), _mm_set1_epi16(128));
    let mut rows = [_mm_setzero_si128(); 8];
    for (y, row) in rows.iter_mut().enumerate() {
        let own = &own[start + y * STRIDE..][..8];
        let own = unsafe { _mm_loadu_si128(own.as_ptr().cast()) };
        *row = _mm_sub_epi16(_mm_sra_epi16(own, shift), middle);
    }
    let [falling, rising] = diagonal(&rows);
    let [upright, seventh, fifth] = steep(&rows);
    let [lying, first, third] = steep(&transposed(rows));
    let low = _mm_hadd_epi32(_mm_hadd_epi32(falling, first), _mm_hadd_epi32(lying, third));
    let high = _mm_hadd_epi32(
        _mm_hadd_epi32(rising, fifth),
        _mm_hadd_epi32(upright, seventh),
    );
    let mut out = [0; 8];
    unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), _mm256_set_m128i(high, low)) };
    out
}

/// Loads two rows of eight pixels, or four rows of four.
///
/// # Safety
///
/// So many pixels must be there.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn load<const W: usize>(from: *const i16) -> __m256i {
    unsafe {
        if W == 8 {
            _mm256_set_m128i(
                _mm_loadu_si128(from.add(STRIDE).cast()),
                _mm_loadu_si128(from.cast()),
            )
        } else {
            let row = |at: usize| _mm_loadl_epi64(from.add(at * STRIDE).cast());
            _mm256_set_m128i(
                _mm_unpacklo_epi64(row(2), row(3)),
                _mm_unpacklo_epi64(row(0), row(1)),
            )
        }
    }
}

/// Stores what [`load`] loads, with another number of pixels between two rows.
///
/// # Safety
///
/// So many pixels must be there.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn store<const W: usize>(own: __m256i, to: *mut u16, stride: usize) {
    let (low, high) = (
        _mm256_castsi256_si128(own),
        _mm256_extracti128_si256::<1>(own),
    );
    unsafe {
        if W == 8 {
            _mm_storeu_si128(to.cast(), low);
            _mm_storeu_si128(to.add(stride).cast(), high);
        } else {
            _mm_storel_epi64(to.cast(), low);
            _mm_storeh_pd(to.add(stride).cast(), _mm_castsi128_pd(low));
            _mm_storel_epi64(to.add(2 * stride).cast(), high);
            _mm_storeh_pd(to.add(3 * stride).cast(), _mm_castsi128_pd(high));
        }
    }
}

/// Smooths eight rows of eight pixels, or four or eight rows of four.
///
/// # Panics
///
/// Panics if the pixels, two more around them and room for what is written are
/// not all there.
#[target_feature(enable = "avx2")]
pub(super) fn smooth<const W: usize>(
    own: &Around,
    start: usize,
    ways: &[Way; 3],
    rows: usize,
    out: &mut [u16],
    stride: usize,
) {
    let step = 16 / W;
    assert!((W == 8 || W == 4) && rows > 0 && rows.is_multiple_of(step));
    assert!(start >= 2 * STRIDE + 2 && start + (rows + 1) * STRIDE + W + 2 <= own.len());
    assert!((rows - 1) * stride + W <= out.len());
    let missing = _mm256_set1_epi16(MISSING);
    for y in (0..rows).step_by(step) {
        let from = unsafe { own.as_ptr().add(start + y * STRIDE) };
        let row = unsafe { load::<W>(from) };
        let (mut sum, mut least, mut most) = (_mm256_setzero_si256(), row, row);
        for (direction, (limit, shift, weights)) in ways {
            if *limit == 0 {
                continue;
            }
            let limit = _mm256_set1_epi16(*limit);
            let shift = _mm_cvtsi32_si128(i32::from(*shift));
            for (offset, weight) in DIRECTIONS[*direction].into_iter().zip(weights) {
                let mut both = _mm256_setzero_si256();
                for offset in [offset, -offset] {
                    let other = unsafe { load::<W>(from.offset(offset)) };
                    let gap = _mm256_sub_epi16(other, row);
                    let size = _mm256_abs_epi16(gap);
                    let left = _mm256_subs_epu16(limit, _mm256_srl_epi16(size, shift));
                    let change = _mm256_sign_epi16(_mm256_min_epi16(size, left), gap);
                    both = _mm256_add_epi16(both, change);
                    let is_missing = _mm256_cmpeq_epi16(other, missing);
                    least = _mm256_min_epi16(least, other);
                    most = _mm256_max_epi16(most, _mm256_andnot_si256(is_missing, other));
                }
                sum = _mm256_add_epi16(sum, _mm256_mullo_epi16(both, _mm256_set1_epi16(*weight)));
            }
        }
        let sum = _mm256_add_epi16(sum, _mm256_srai_epi16::<15>(sum));
        let change = _mm256_srai_epi16::<4>(_mm256_add_epi16(sum, _mm256_set1_epi16(8)));
        let made = _mm256_add_epi16(row, change);
        let made = _mm256_min_epi16(_mm256_max_epi16(made, least), most);
        unsafe { store::<W>(made, out.as_mut_ptr().add(y * stride), stride) };
    }
}

#[cfg(test)]
mod tests {
    use super::super::cdef::{self, Strength};
    use super::*;
    use crate::vp8::sample::has_wide;

    /// Makes pixels of so many bits that look random, some of them missing.
    fn pixels(seed: u32, depth: u32, has_gaps: bool) -> Box<Around> {
        let mut state = seed.wrapping_mul(2_654_435_769) | 1;
        Box::new(std::array::from_fn(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if has_gaps && state.is_multiple_of(5) {
                MISSING
            } else {
                (state >> 8 & ((1 << depth) - 1)) as i16
            }
        }))
    }

    /// Both ways to find costs give the same.
    #[test]
    fn finds_the_same_costs() {
        for seed in 1..200 {
            let depth = [8, 10, 12][seed as usize % 3];
            let own = pixels(seed, depth, false);
            let start = 2 * STRIDE + 2 + seed as usize % 48;
            if has_wide() {
                let fast = unsafe { costs(&own, start, depth - 8) };
                assert_eq!(fast, cdef::costs(&own, start, depth - 8));
            }
        }
    }

    /// Both ways to smooth give the same.
    #[test]
    fn smooths_the_same() {
        for seed in 1..2000 {
            let depth = [8, 10, 12][seed as usize % 3];
            let own = pixels(seed, depth, true);
            let start = 2 * STRIDE + 2 + seed as usize % 48;
            let strength = Strength {
                along: (seed as i32 % 16) << (depth - 8),
                beside: [0, 1, 2, 4][seed as usize / 16 % 4] << (depth - 8),
                damping: 2 + seed as i32 / 7 % 5 + depth as i32 - 8,
                direction: seed as usize / 3 % 8,
            };
            let ways = strength.ways(depth);
            let (mut plain, mut fast) = ([[0; 100]; 2], [[0; 100]; 2]);
            cdef::smooth::<8, 2>(&own, start, &ways, 8, &mut plain[0], 11);
            cdef::smooth::<4, 4>(&own, start, &ways, 8, &mut plain[1], 11);
            if has_wide() {
                unsafe {
                    smooth::<8>(&own, start, &ways, 8, &mut fast[0], 11);
                    smooth::<4>(&own, start, &ways, 8, &mut fast[1], 11);
                }
                assert_eq!(fast, plain);
            }
        }
    }
}
