//! Work on many samples at once.

use std::arch::x86_64::*;
use std::mem::MaybeUninit;
use std::sync::OnceLock;

use super::inter::Place;

/// Returns whether the processor has the wide instructions.
#[inline(always)]
pub fn has_wide() -> bool {
    /// Whether it does, once that was asked.
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2")
            && is_x86_feature_detected!("lzcnt")
    })
}

/// Runs a function with the wide instructions of the processor, if it has them.
///
/// The function and all it calls must be marked `#[inline(always)]` to gain
/// from that.
#[inline(always)]
pub fn wide<R>(body: impl FnOnce() -> R) -> R {
    /// Runs a function that is compiled for them.
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
    fn run<R>(body: impl FnOnce() -> R) -> R {
        body()
    }
    if has_wide() {
        return unsafe { run(body) };
    }
    body()
}

/// Asks for some samples of four rows to be brought near, if they are there.
#[inline(always)]
pub fn fetch<P>(samples: &[P], at: usize, stride: usize) {
    for row in 0..4 {
        if let Some(sample) = samples.get(at.wrapping_add(row * stride)) {
            unsafe { _mm_prefetch::<_MM_HINT_T0>(std::ptr::from_ref(sample).cast()) };
        }
    }
}

/// Checks that `height` rows of `width` samples can be read or written.
#[inline(always)]
fn check(len: usize, at: usize, stride: usize, width: usize, height: usize) {
    assert!(height > 0 && at + (height - 1) * stride + width <= len);
}

/// Predicts a block of brightness between samples, in quarters of them.
///
/// # Panics
///
/// Panics when the samples are not all there: those of the block, two before
/// and three behind it, and as if it were 16 wide.
pub fn brightness(
    out: &mut [u8],
    step: usize,
    place: Place<u8>,
    (right, down): (i32, i32),
    (width, height): (usize, usize),
) {
    assert!(has_wide() && matches!(width, 4 | 8 | 16) && height <= 16);
    check(out.len(), 0, step, width, height);
    let stride = place.stride;
    let left = if right == 0 { 0 } else { 2 };
    let above = if down == 0 { 0 } else { 2 };
    let below = if down == 0 { 0 } else { 3 };
    let first = place.at - left - above * stride;
    check(
        place.from.len(),
        first,
        stride,
        left + 19,
        above + height + below,
    );
    unsafe {
        match width {
            16 => quarters::<16>(out.as_mut_ptr(), step, place, (right, down), height),
            8 => quarters::<8>(out.as_mut_ptr(), step, place, (right, down), height),
            _ => quarters::<4>(out.as_mut_ptr(), step, place, (right, down), height),
        }
    }
}

/// Where samples are, and how far their rows are apart.
type At = (*const u8, usize);

/// Predicts a block of `W` samples in a row between samples.
///
/// # Safety
///
/// All samples must be there, as [`brightness`] checks.
#[target_feature(enable = "avx2")]
unsafe fn quarters<const W: usize>(
    out: *mut u8,
    step: usize,
    place: Place<u8>,
    (right, down): (i32, i32),
    height: usize,
) {
    unsafe {
        let stride = place.stride;
        let from = place.from.as_ptr().add(place.at);
        let next = from.add(usize::from(right == 3));
        let below = from.add(usize::from(down == 3) * stride);
        let mut other = MaybeUninit::<[u8; 256]>::uninit();
        let tile = other.as_mut_ptr().cast::<u8>();
        let none = (from, 0);
        match (right, down) {
            (2, 0) => across::<W, false>(out, step, from, stride, height, none),
            (_, 0) => across::<W, true>(out, step, from, stride, height, (next, stride)),
            (0, 2) => along::<W, false>(out, step, from, stride, height, none),
            (0, _) => along::<W, true>(out, step, from, stride, height, (below, stride)),
            (2, 2) => middle::<W, false>(out, step, from, stride, height, none),
            (2, _) => {
                across::<W, false>(tile, 16, below, stride, height, none);
                middle::<W, true>(out, step, from, stride, height, (tile, 16));
            }
            (_, 2) => {
                along::<W, false>(tile, 16, next, stride, height, none);
                middle::<W, true>(out, step, from, stride, height, (tile, 16));
            }
            _ => {
                across::<W, false>(tile, 16, below, stride, height, none);
                along::<W, true>(out, step, next, stride, height, (tile, 16));
            }
        }
    }
}

/// Writes `W` samples of a row, or their mean with others.
///
/// # Safety
///
/// `out` must have room for `W` samples, and `other` have as many.
#[inline(always)]
unsafe fn store<const W: usize, const MEAN: bool>(out: *mut u8, row: __m128i, other: *const u8) {
    unsafe {
        match W {
            16 => {
                let row = match MEAN {
                    true => _mm_avg_epu8(row, _mm_loadu_si128(other.cast())),
                    false => row,
                };
                _mm_storeu_si128(out.cast(), row);
            }
            8 => {
                let row = match MEAN {
                    true => _mm_avg_epu8(row, _mm_loadl_epi64(other.cast())),
                    false => row,
                };
                _mm_storel_epi64(out.cast(), row);
            }
            _ => {
                let row = match MEAN {
                    true => {
                        let other = other.cast::<i32>().read_unaligned();
                        _mm_avg_epu8(row, _mm_cvtsi32_si128(other))
                    }
                    false => row,
                };
                out.cast::<i32>().write_unaligned(_mm_cvtsi128_si32(row));
            }
        }
    }
}

/// Weights the samples around each place of a row, without rounding.
///
/// # Safety
///
/// There must be samples from two before to 19 behind `from`.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn sums(from: *const u8) -> __m256i {
    unsafe {
        let low = _mm_loadu_si128(from.sub(2).cast());
        let high = _mm_loadu_si128(from.add(3).cast());
        let row = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(low), high);
        let outer = _mm256_setr_epi8(
            0, 5, 1, 6, 2, 7, 3, 8, 4, 9, 5, 10, 6, 11, 7, 12, 3, 8, 4, 9, 5, 10, 6, 11, 7, 12, 8,
            13, 9, 14, 10, 15,
        );
        let near = _mm256_setr_epi8(
            1, 4, 2, 5, 3, 6, 4, 7, 5, 8, 6, 9, 7, 10, 8, 11, 4, 7, 5, 8, 6, 9, 7, 10, 8, 11, 9,
            12, 10, 13, 11, 14,
        );
        let inner = _mm256_setr_epi8(
            2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11,
            11, 12, 12, 13,
        );
        let outer = _mm256_maddubs_epi16(_mm256_shuffle_epi8(row, outer), _mm256_set1_epi8(1));
        let near = _mm256_maddubs_epi16(_mm256_shuffle_epi8(row, near), _mm256_set1_epi8(-5));
        let inner = _mm256_maddubs_epi16(_mm256_shuffle_epi8(row, inner), _mm256_set1_epi8(20));
        _mm256_add_epi16(_mm256_add_epi16(outer, near), inner)
    }
}

/// Makes samples of the low eight or all 16 sums.
#[inline]
#[target_feature(enable = "avx2")]
fn pack(sums: __m256i) -> __m128i {
    let bytes = _mm256_packus_epi16(sums, sums);
    _mm256_castsi256_si128(_mm256_permute4x64_epi64::<0b1000>(bytes))
}

/// Predicts samples half way to the right.
///
/// # Safety
///
/// All samples must be there, as [`brightness`] checks.
#[target_feature(enable = "avx2")]
unsafe fn across<const W: usize, const MEAN: bool>(
    out: *mut u8,
    step: usize,
    from: *const u8,
    stride: usize,
    height: usize,
    other: At,
) {
    unsafe {
        let round = _mm256_set1_epi16(16);
        for y in 0..height {
            let sums = _mm256_add_epi16(sums(from.add(y * stride)), round);
            let row = pack(_mm256_srai_epi16::<5>(sums));
            store::<W, MEAN>(out.add(y * step), row, other.0.add(y * other.1));
        }
    }
}

/// Weights six rows of numbers without rounding.
#[inline]
#[target_feature(enable = "avx2")]
fn six(rows: [__m256i; 6]) -> __m256i {
    let outer = _mm256_add_epi16(rows[0], rows[5]);
    let near = _mm256_add_epi16(rows[1], rows[4]);
    let inner = _mm256_slli_epi16::<2>(_mm256_add_epi16(rows[2], rows[3]));
    let rest = _mm256_mullo_epi16(_mm256_sub_epi16(inner, near), _mm256_set1_epi16(5));
    _mm256_add_epi16(outer, rest)
}

/// Predicts samples half way down.
///
/// # Safety
///
/// All samples must be there, as [`brightness`] checks.
#[target_feature(enable = "avx2")]
unsafe fn along<const W: usize, const MEAN: bool>(
    out: *mut u8,
    step: usize,
    from: *const u8,
    stride: usize,
    height: usize,
    other: At,
) {
    unsafe {
        let load = |y: usize| {
            _mm256_cvtepu8_epi16(_mm_loadu_si128(from.add(y * stride).sub(2 * stride).cast()))
        };
        let round = _mm256_set1_epi16(16);
        let mut rows = [load(0), load(0), load(1), load(2), load(3), load(4)];
        for y in 0..height {
            rows = [rows[1], rows[2], rows[3], rows[4], rows[5], load(y + 5)];
            let sums = _mm256_add_epi16(six(rows), round);
            let row = pack(_mm256_srai_epi16::<5>(sums));
            store::<W, MEAN>(out.add(y * step), row, other.0.add(y * other.1));
        }
    }
}

/// Predicts samples half way to the right and down.
///
/// # Safety
///
/// All samples must be there, as [`brightness`] checks.
#[target_feature(enable = "avx2")]
unsafe fn middle<const W: usize, const MEAN: bool>(
    out: *mut u8,
    step: usize,
    from: *const u8,
    stride: usize,
    height: usize,
    other: At,
) {
    unsafe {
        let load = |y: usize| sums(from.add(y * stride).sub(2 * stride));
        let round = _mm256_set1_epi16(32);
        let mut rows = [load(0), load(0), load(1), load(2), load(3), load(4)];
        for y in 0..height {
            rows = [rows[1], rows[2], rows[3], rows[4], rows[5], load(y + 5)];
            let outer = _mm256_add_epi16(rows[0], rows[5]);
            let near = _mm256_add_epi16(rows[1], rows[4]);
            let inner = _mm256_add_epi16(rows[2], rows[3]);
            let part = _mm256_srai_epi16::<2>(_mm256_sub_epi16(outer, near));
            let part = _mm256_add_epi16(_mm256_sub_epi16(part, near), inner);
            let sums = _mm256_add_epi16(_mm256_srai_epi16::<2>(part), inner);
            let row = pack(_mm256_srai_epi16::<6>(_mm256_add_epi16(sums, round)));
            store::<W, MEAN>(out.add(y * step), row, other.0.add(y * other.1));
        }
    }
}

/// Predicts a block of colour between samples, in eighths of them.
///
/// # Panics
///
/// Panics when the samples are not all there: those of the block, a row below
/// it, and 16 in each row.
pub fn color(
    out: &mut [u8],
    step: usize,
    from: &[u8],
    stride: usize,
    (right, down): (i32, i32),
    (width, height): (usize, usize),
) {
    assert!(has_wide() && matches!(width, 2 | 4 | 8));
    check(out.len(), 0, step, width, height);
    check(from.len(), 0, stride, 16, height + 1);
    /// Does it.
    ///
    /// # Safety
    ///
    /// All samples must be there.
    #[target_feature(enable = "avx2")]
    unsafe fn run(
        out: *mut u8,
        step: usize,
        from: *const u8,
        stride: usize,
        (right, down): (i32, i32),
        (width, height): (usize, usize),
    ) {
        unsafe {
            let pairs = _mm_setr_epi8(0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8);
            let across = _mm_set1_epi16((right << 8 | (8 - right)) as i16);
            let load = |y: usize| {
                let row = _mm_loadu_si128(from.add(y * stride).cast());
                _mm_maddubs_epi16(_mm_shuffle_epi8(row, pairs), across)
            };
            let (near, far) = (
                _mm_set1_epi16((8 - down) as i16),
                _mm_set1_epi16(down as i16),
            );
            let round = _mm_set1_epi16(32);
            let mut above = load(0);
            for y in 0..height {
                let below = load(y + 1);
                let sum = _mm_add_epi16(_mm_mullo_epi16(above, near), _mm_mullo_epi16(below, far));
                let sum = _mm_srli_epi16::<6>(_mm_add_epi16(sum, round));
                let row = _mm_packus_epi16(sum, sum);
                let out = out.add(y * step);
                match width {
                    8 => _mm_storel_epi64(out.cast(), row),
                    4 => out.cast::<i32>().write_unaligned(_mm_cvtsi128_si32(row)),
                    _ => out
                        .cast::<i16>()
                        .write_unaligned(_mm_extract_epi16::<0>(row) as i16),
                }
                above = below;
            }
        }
    }
    let place = (right, down);
    unsafe {
        run(
            out.as_mut_ptr(),
            step,
            from.as_ptr(),
            stride,
            place,
            (width, height),
        )
    }
}

/// Takes the mean of a block and another one.
///
/// # Panics
///
/// Panics when the samples are not all there.
pub fn mean(out: &mut [u8], step: usize, other: &[u8], (width, height): (usize, usize)) {
    assert!(has_wide() && matches!(width, 4 | 8 | 16));
    check(out.len(), 0, step, width, height);
    check(other.len(), 0, 16, 16, height);
    /// Does it for rows of `W` samples.
    ///
    /// # Safety
    ///
    /// All samples must be there.
    #[target_feature(enable = "avx2")]
    unsafe fn run<const W: usize>(out: *mut u8, step: usize, other: *const u8, height: usize) {
        unsafe {
            for y in 0..height {
                let row = _mm_loadu_si128(other.add(y * 16).cast());
                let out = out.add(y * step);
                store::<W, true>(out, row, out);
            }
        }
    }
    let (out, other) = (out.as_mut_ptr(), other.as_ptr());
    unsafe {
        match width {
            16 => run::<16>(out, step, other, height),
            8 => run::<8>(out, step, other, height),
            _ => run::<4>(out, step, other, height),
        }
    }
}

/// Weights a block and another one, and adds them up.
///
/// # Panics
///
/// Panics when `out` is too small.
pub fn weigh_both(
    out: &mut [u8],
    step: usize,
    other: &[u8],
    (width, height): (usize, usize),
    shift: u32,
    [first, second]: [i32; 2],
    offset: i32,
) {
    assert!(has_wide() && matches!(width, 4 | 8 | 16));
    check(out.len(), 0, step, width, height);
    check(other.len(), 0, 16, 16, height);
    /// Does it.
    ///
    /// # Safety
    ///
    /// All samples must be there.
    #[target_feature(enable = "avx2")]
    unsafe fn run(
        out: *mut u8,
        step: usize,
        other: *const u8,
        (width, height): (usize, usize),
        shift: u32,
        factors: i32,
        offset: i32,
    ) {
        unsafe {
            let factors = _mm256_set1_epi32(factors);
            let round = _mm256_set1_epi32(1 << shift);
            let shift = _mm_cvtsi32_si128(shift as i32 + 1);
            let offset = _mm256_set1_epi16(offset as i16);
            for y in 0..height {
                let to = out.add(y * step);
                let own = match width {
                    16 => _mm_loadu_si128(to.cast()),
                    8 => _mm_loadl_epi64(to.cast()),
                    _ => _mm_cvtsi32_si128(to.cast::<i32>().read_unaligned()),
                };
                let own = _mm256_cvtepu8_epi16(own);
                let other = _mm256_cvtepu8_epi16(_mm_loadu_si128(other.add(y * 16).cast()));
                let scale = |pairs| {
                    let sums = _mm256_add_epi32(_mm256_madd_epi16(pairs, factors), round);
                    _mm256_sra_epi32(sums, shift)
                };
                let low = scale(_mm256_unpacklo_epi16(own, other));
                let high = scale(_mm256_unpackhi_epi16(own, other));
                let row = pack(_mm256_add_epi16(_mm256_packs_epi32(low, high), offset));
                match width {
                    16 => _mm_storeu_si128(to.cast(), row),
                    8 => _mm_storel_epi64(to.cast(), row),
                    _ => to.cast::<i32>().write_unaligned(_mm_cvtsi128_si32(row)),
                }
            }
        }
    }
    let factors = second << 16 | first & 0xffff;
    let size = (width, height);
    unsafe {
        run(
            out.as_mut_ptr(),
            step,
            other.as_ptr(),
            size,
            shift,
            factors,
            offset,
        )
    }
}

/// Transforms 16 levels and adds them to a block.
///
/// # Panics
///
/// Panics when `out` is too small.
pub fn add_small(out: &mut [u8], step: usize, levels: &[i16; 16]) {
    assert!(has_wide());
    check(out.len(), 0, step, 4, 4);
    /// Transforms four columns.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn turn(rows: [__m128i; 4]) -> [__m128i; 4] {
        let a = _mm_add_epi16(rows[0], rows[2]);
        let b = _mm_sub_epi16(rows[0], rows[2]);
        let c = _mm_sub_epi16(_mm_srai_epi16::<1>(rows[1]), rows[3]);
        let d = _mm_add_epi16(rows[1], _mm_srai_epi16::<1>(rows[3]));
        [
            _mm_add_epi16(a, d),
            _mm_add_epi16(b, c),
            _mm_sub_epi16(b, c),
            _mm_sub_epi16(a, d),
        ]
    }
    /// Swaps rows and columns, of which only four numbers count.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn swap(rows: [__m128i; 4]) -> [__m128i; 4] {
        let a = _mm_unpacklo_epi16(rows[0], rows[1]);
        let b = _mm_unpacklo_epi16(rows[2], rows[3]);
        let low = _mm_unpacklo_epi32(a, b);
        let high = _mm_unpackhi_epi32(a, b);
        [
            low,
            _mm_unpackhi_epi64(low, low),
            high,
            _mm_unpackhi_epi64(high, high),
        ]
    }
    /// Does it.
    ///
    /// # Safety
    ///
    /// `out` must have four rows of four samples.
    #[target_feature(enable = "avx2")]
    unsafe fn run(out: *mut u8, step: usize, levels: &[i16; 16]) {
        unsafe {
            let from = levels.as_ptr();
            let rows = [
                _mm_loadl_epi64(from.cast()),
                _mm_loadl_epi64(from.add(4).cast()),
                _mm_loadl_epi64(from.add(8).cast()),
                _mm_loadl_epi64(from.add(12).cast()),
            ];
            let rows = turn(swap(rows));
            let mut rows = swap(rows);
            rows[0] = _mm_add_epi16(rows[0], _mm_set1_epi16(32));
            let rows = turn(rows);
            for (y, row) in rows.into_iter().enumerate() {
                let out = out.add(y * step).cast::<i32>();
                let own = _mm_cvtepu8_epi16(_mm_cvtsi32_si128(out.read_unaligned()));
                let sum = _mm_add_epi16(own, _mm_srai_epi16::<6>(row));
                out.write_unaligned(_mm_cvtsi128_si32(_mm_packus_epi16(sum, sum)));
            }
        }
    }
    unsafe { run(out.as_mut_ptr(), step, levels) }
}

/// Swaps rows and columns.
#[inline]
#[target_feature(enable = "avx2")]
fn swap_eight(r: [__m128i; 8]) -> [__m128i; 8] {
    let a = _mm_unpacklo_epi16(r[0], r[1]);
    let b = _mm_unpackhi_epi16(r[0], r[1]);
    let c = _mm_unpacklo_epi16(r[2], r[3]);
    let d = _mm_unpackhi_epi16(r[2], r[3]);
    let e = _mm_unpacklo_epi16(r[4], r[5]);
    let f = _mm_unpackhi_epi16(r[4], r[5]);
    let g = _mm_unpacklo_epi16(r[6], r[7]);
    let h = _mm_unpackhi_epi16(r[6], r[7]);
    let i = _mm_unpacklo_epi32(a, c);
    let j = _mm_unpackhi_epi32(a, c);
    let k = _mm_unpacklo_epi32(b, d);
    let l = _mm_unpackhi_epi32(b, d);
    let m = _mm_unpacklo_epi32(e, g);
    let n = _mm_unpackhi_epi32(e, g);
    let o = _mm_unpacklo_epi32(f, h);
    let p = _mm_unpackhi_epi32(f, h);
    [
        _mm_unpacklo_epi64(i, m),
        _mm_unpackhi_epi64(i, m),
        _mm_unpacklo_epi64(j, n),
        _mm_unpackhi_epi64(j, n),
        _mm_unpacklo_epi64(k, o),
        _mm_unpackhi_epi64(k, o),
        _mm_unpacklo_epi64(l, p),
        _mm_unpackhi_epi64(l, p),
    ]
}

/// Transforms 64 levels and adds them to a block.
///
/// # Panics
///
/// Panics when `out` is too small.
pub fn add_wide(out: &mut [u8], step: usize, levels: &[i16; 64]) {
    assert!(has_wide());
    check(out.len(), 0, step, 8, 8);
    /// Transforms eight columns.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn turn(r: [__m128i; 8]) -> [__m128i; 8] {
        let half = |x| _mm_srai_epi16::<1>(x);
        let quarter = |x| _mm_srai_epi16::<2>(x);
        let add = |x, y| _mm_add_epi16(x, y);
        let sub = |x, y| _mm_sub_epi16(x, y);
        let a0 = add(r[0], r[4]);
        let a2 = sub(r[0], r[4]);
        let a4 = sub(half(r[2]), r[6]);
        let a6 = add(half(r[6]), r[2]);
        let b0 = add(a0, a6);
        let b2 = add(a2, a4);
        let b4 = sub(a2, a4);
        let b6 = sub(a0, a6);
        let a1 = sub(sub(r[5], r[3]), add(r[7], half(r[7])));
        let a3 = sub(add(r[1], r[7]), add(r[3], half(r[3])));
        let a5 = add(sub(r[7], r[1]), add(r[5], half(r[5])));
        let a7 = add(add(r[3], r[5]), add(r[1], half(r[1])));
        let b1 = add(quarter(a7), a1);
        let b7 = sub(a7, quarter(a1));
        let b3 = add(a3, quarter(a5));
        let b5 = sub(quarter(a3), a5);
        [
            add(b0, b7),
            add(b2, b5),
            add(b4, b3),
            add(b6, b1),
            sub(b6, b1),
            sub(b4, b3),
            sub(b2, b5),
            sub(b0, b7),
        ]
    }
    /// Does it.
    ///
    /// # Safety
    ///
    /// `out` must have eight rows of eight samples.
    #[target_feature(enable = "avx2")]
    unsafe fn run(out: *mut u8, step: usize, levels: &[i16; 64]) {
        unsafe {
            let mut rows = [_mm_setzero_si128(); 8];
            for (y, row) in rows.iter_mut().enumerate() {
                *row = _mm_loadu_si128(levels.as_ptr().add(y * 8).cast());
            }
            let mut rows = swap_eight(turn(swap_eight(rows)));
            rows[0] = _mm_add_epi16(rows[0], _mm_set1_epi16(32));
            for (y, row) in turn(rows).into_iter().enumerate() {
                let out = out.add(y * step);
                let own = _mm_cvtepu8_epi16(_mm_loadl_epi64(out.cast()));
                let sum = _mm_add_epi16(own, _mm_srai_epi16::<6>(row));
                _mm_storel_epi64(out.cast(), _mm_packus_epi16(sum, sum));
            }
        }
    }
    unsafe { run(out.as_mut_ptr(), step, levels) }
}

/// How an edge of 16 samples of brightness or eight of colour is smoothed.
#[derive(Clone, Copy)]
pub struct Edge {
    /// How far the samples at the edge may differ.
    pub alpha: u8,
    /// How far samples beside each other may differ.
    pub beta: u8,
    /// By how much each quarter of the edge may be changed, or -1 where it is
    /// not smoothed; nothing where it is smoothed strongly.
    pub limits: Option<[i8; 4]>,
}

/// Smooths an edge between samples `p` and `q`, the nearest of which come first.
/// Returns the samples in the same order.
#[inline]
#[target_feature(enable = "avx2")]
fn smooth(p: [__m128i; 4], q: [__m128i; 4], edge: Edge) -> ([__m128i; 3], [__m128i; 3]) {
    let zero = _mm_setzero_si128();
    let far = |a, b| _mm_or_si128(_mm_subs_epu8(a, b), _mm_subs_epu8(b, a));
    let (alpha, beta) = (
        _mm_set1_epi8(edge.alpha as i8),
        _mm_set1_epi8(edge.beta as i8),
    );
    let is_below = |distance, limit| {
        let is_not = _mm_cmpeq_epi8(_mm_subs_epu8(limit, distance), zero);
        _mm_xor_si128(is_not, _mm_set1_epi8(-1))
    };
    let gap = far(p[0], q[0]);
    let nears = _mm_max_epu8(far(p[1], p[0]), far(q[1], q[0]));
    let mut mask = _mm_and_si128(is_below(gap, alpha), is_below(nears, beta));
    let has_p = is_below(far(p[2], p[0]), beta);
    let has_q = is_below(far(q[2], q[0]), beta);
    let Some(limits) = edge.limits else {
        return smooth_strongly(p, q, edge.alpha, [gap, mask, has_p, has_q]);
    };
    let spread = _mm_setr_epi8(0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3);
    let limits = _mm_shuffle_epi8(
        _mm_cvtsi32_si128(i32::from_le_bytes(limits.map(|l| l as u8))),
        spread,
    );
    mask = _mm_and_si128(mask, _mm_cmpgt_epi8(limits, _mm_set1_epi8(-1)));
    if _mm_movemask_epi8(mask) == 0 {
        return ([p[0], p[1], p[2]], [q[0], q[1], q[2]]);
    }
    let least = _mm_and_si128(limits, mask);
    let has_p = _mm_and_si128(has_p, mask);
    let has_q = _mm_and_si128(has_q, mask);
    let most = _mm_sub_epi8(_mm_sub_epi8(least, has_p), has_q);
    let widen = |x| _mm256_cvtepu8_epi16(x);
    let (p0, p1, q0, q1) = (widen(p[0]), widen(p[1]), widen(q[0]), widen(q[1]));
    let step = _mm256_slli_epi16::<2>(_mm256_sub_epi16(q0, p0));
    let step = _mm256_add_epi16(step, _mm256_sub_epi16(p1, q1));
    let step = _mm256_srai_epi16::<3>(_mm256_add_epi16(step, _mm256_set1_epi16(4)));
    let most = widen(most);
    let none = _mm256_setzero_si256();
    let step = _mm256_max_epi16(_mm256_min_epi16(step, most), _mm256_sub_epi16(none, most));
    let new_p = pack(_mm256_add_epi16(p0, step));
    let new_q = pack(_mm256_sub_epi16(q0, step));
    let mean = widen(_mm_avg_epu8(p[0], q[0]));
    let least = widen(least);
    let lowest = _mm256_sub_epi16(none, least);
    let bend = |near, outer: __m128i, has| {
        let step = _mm256_sub_epi16(
            _mm256_add_epi16(widen(outer), mean),
            _mm256_add_epi16(near, near),
        );
        let step = _mm256_srai_epi16::<1>(step);
        let step = _mm256_max_epi16(_mm256_min_epi16(step, least), lowest);
        let step = _mm256_and_si256(step, _mm256_cvtepi8_epi16(has));
        pack(_mm256_add_epi16(near, step))
    };
    (
        [new_p, bend(p1, p[2], has_p), p[2]],
        [new_q, bend(q1, q[2], has_q), q[2]],
    )
}

/// Smooths an edge strongly. The masks tell how far the samples at the edge
/// differ, which are smoothed, and on which sides three samples are.
#[inline]
#[target_feature(enable = "avx2")]
fn smooth_strongly(
    p: [__m128i; 4],
    q: [__m128i; 4],
    alpha: u8,
    [gap, mask, has_p, has_q]: [__m128i; 4],
) -> ([__m128i; 3], [__m128i; 3]) {
    let limit = _mm_set1_epi8(((alpha >> 2) + 1) as i8);
    let is_flat = _mm_cmpeq_epi8(_mm_subs_epu8(gap, limit), _mm_setzero_si128());
    let is_flat = _mm_and_si128(is_flat, mask);
    let widen = |x| _mm256_cvtepu8_epi16(x);
    let add = |x, y| _mm256_add_epi16(x, y);
    let side = |near: [__m128i; 4], other: [__m128i; 4], has| {
        let (n0, n1, n2, n3) = (
            widen(near[0]),
            widen(near[1]),
            widen(near[2]),
            widen(near[3]),
        );
        let (o0, o1) = (widen(other[0]), widen(other[1]));
        let two = _mm256_set1_epi16(2);
        let core = add(add(n0, n1), o0);
        let four = _mm256_set1_epi16(4);
        let first = add(add(add(core, core), add(n2, o1)), four);
        let first = _mm256_srli_epi16::<3>(first);
        let second = _mm256_srli_epi16::<2>(add(add(core, n2), two));
        let third = add(add(add(n3, n3), add(n2, add(n2, n2))), add(core, four));
        let third = _mm256_srli_epi16::<3>(third);
        let plain = _mm256_srli_epi16::<2>(add(add(add(n1, n1), add(n0, o1)), two));
        let is_flat = _mm_and_si128(is_flat, has);
        let nearest = _mm_blendv_epi8(pack(plain), pack(first), is_flat);
        [
            _mm_blendv_epi8(near[0], nearest, mask),
            _mm_blendv_epi8(near[1], pack(second), is_flat),
            _mm_blendv_epi8(near[2], pack(third), is_flat),
        ]
    };
    (side(p, q, has_p), side(q, p, has_q))
}

/// Smooths the edge above 16 samples of brightness that start at `at`.
///
/// # Panics
///
/// Panics when not all samples are there.
pub fn smooth_across(plane: &mut [u8], at: usize, step: usize, edge: Edge) {
    assert!(has_wide() && at >= 4 * step);
    check(plane.len(), at - 4 * step, step, 16, 8);
    /// Does it.
    ///
    /// # Safety
    ///
    /// Four rows of 16 samples must be on both sides.
    #[target_feature(enable = "avx2")]
    unsafe fn run(at: *mut u8, step: usize, edge: Edge) {
        unsafe {
            let mut p = [_mm_setzero_si128(); 4];
            let mut q = p;
            for i in 0..4 {
                p[i] = _mm_loadu_si128(at.sub((i + 1) * step).cast());
                q[i] = _mm_loadu_si128(at.add(i * step).cast());
            }
            let (p, q) = smooth(p, q, edge);
            let count = if edge.limits.is_none() { 3 } else { 2 };
            for i in 0..count {
                _mm_storeu_si128(at.sub((i + 1) * step).cast(), p[i]);
                _mm_storeu_si128(at.add(i * step).cast(), q[i]);
            }
        }
    }
    unsafe { run(plane.as_mut_ptr().add(at), step, edge) }
}

/// Smooths the edge to the left of 16 rows of brightness that start at `at`.
///
/// # Panics
///
/// Panics when not all samples are there.
pub fn smooth_along(plane: &mut [u8], at: usize, step: usize, edge: Edge) {
    assert!(has_wide() && at >= 4);
    check(plane.len(), at - 4, step, 8, 16);
    /// Swaps 16 rows of eight samples with columns.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn swap(r: [__m128i; 16]) -> [__m128i; 8] {
        let mut a = [_mm_setzero_si128(); 8];
        for i in 0..8 {
            a[i] = _mm_unpacklo_epi8(r[i], r[i + 8]);
        }
        let mut b = a;
        for i in 0..4 {
            b[i * 2] = _mm_unpacklo_epi8(a[i], a[i + 4]);
            b[i * 2 + 1] = _mm_unpackhi_epi8(a[i], a[i + 4]);
        }
        let c = [
            _mm_unpacklo_epi8(b[0], b[4]),
            _mm_unpackhi_epi8(b[0], b[4]),
            _mm_unpacklo_epi8(b[1], b[5]),
            _mm_unpackhi_epi8(b[1], b[5]),
            _mm_unpacklo_epi8(b[2], b[6]),
            _mm_unpackhi_epi8(b[2], b[6]),
            _mm_unpacklo_epi8(b[3], b[7]),
            _mm_unpackhi_epi8(b[3], b[7]),
        ];
        [
            _mm_unpacklo_epi8(c[0], c[4]),
            _mm_unpackhi_epi8(c[0], c[4]),
            _mm_unpacklo_epi8(c[1], c[5]),
            _mm_unpackhi_epi8(c[1], c[5]),
            _mm_unpacklo_epi8(c[2], c[6]),
            _mm_unpackhi_epi8(c[2], c[6]),
            _mm_unpacklo_epi8(c[3], c[7]),
            _mm_unpackhi_epi8(c[3], c[7]),
        ]
    }
    /// Swaps eight columns of 16 samples with rows.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn swap_back(c: [__m128i; 8]) -> [__m128i; 8] {
        let mut halves = [_mm_setzero_si128(); 8];
        for half in 0..2 {
            let mix = |x, y| match half {
                0 => _mm_unpacklo_epi8(x, y),
                _ => _mm_unpackhi_epi8(x, y),
            };
            let a = [
                mix(c[0], c[1]),
                mix(c[2], c[3]),
                mix(c[4], c[5]),
                mix(c[6], c[7]),
            ];
            let b = [
                _mm_unpacklo_epi16(a[0], a[1]),
                _mm_unpackhi_epi16(a[0], a[1]),
                _mm_unpacklo_epi16(a[2], a[3]),
                _mm_unpackhi_epi16(a[2], a[3]),
            ];
            halves[half * 4] = _mm_unpacklo_epi32(b[0], b[2]);
            halves[half * 4 + 1] = _mm_unpackhi_epi32(b[0], b[2]);
            halves[half * 4 + 2] = _mm_unpacklo_epi32(b[1], b[3]);
            halves[half * 4 + 3] = _mm_unpackhi_epi32(b[1], b[3]);
        }
        halves
    }
    /// Does it.
    ///
    /// # Safety
    ///
    /// Sixteen rows of four samples must be on both sides.
    #[target_feature(enable = "avx2")]
    unsafe fn run(from: *mut u8, step: usize, edge: Edge) {
        unsafe {
            let mut rows = [_mm_setzero_si128(); 16];
            for (y, row) in rows.iter_mut().enumerate() {
                *row = _mm_loadl_epi64(from.add(y * step).cast());
            }
            let c = swap(rows);
            let (p, q) = smooth([c[3], c[2], c[1], c[0]], [c[4], c[5], c[6], c[7]], edge);
            let rows = swap_back([c[0], p[2], p[1], p[0], q[0], q[1], q[2], c[7]]);
            for (y, row) in rows.into_iter().enumerate() {
                _mm_storel_epi64(from.add(2 * y * step).cast(), row);
                _mm_storeh_pd(from.add((2 * y + 1) * step).cast(), _mm_castsi128_pd(row));
            }
        }
    }
    unsafe { run(plane.as_mut_ptr().add(at - 4), step, edge) }
}

/// Smooths an edge of colour between samples `p` and `q`, the nearest of which
/// come first. Each limit is for a quarter of eight samples.
#[inline]
#[target_feature(enable = "avx2")]
fn smooth_color(p: [__m128i; 2], q: [__m128i; 2], edge: Edge) -> (__m128i, __m128i) {
    let widen = |x| _mm_cvtepu8_epi16(x);
    let (p0, p1, q0, q1) = (widen(p[0]), widen(p[1]), widen(q[0]), widen(q[1]));
    let far = |a, b| _mm_abs_epi16(_mm_sub_epi16(a, b));
    let (alpha, beta) = (
        _mm_set1_epi16(edge.alpha.into()),
        _mm_set1_epi16(edge.beta.into()),
    );
    let mask = _mm_and_si128(
        _mm_cmpgt_epi16(alpha, far(p0, q0)),
        _mm_cmpgt_epi16(beta, _mm_max_epi16(far(p1, p0), far(q1, q0))),
    );
    let (new_p, new_q) = match edge.limits {
        Some(limits) => {
            let limits = _mm_cvtsi32_si128(i32::from_le_bytes(limits.map(|l| l as u8)));
            let limits = _mm_cvtepi8_epi16(_mm_unpacklo_epi8(limits, limits));
            let most = _mm_and_si128(_mm_add_epi16(limits, _mm_set1_epi16(1)), mask);
            let step = _mm_slli_epi16::<2>(_mm_sub_epi16(q0, p0));
            let step = _mm_add_epi16(step, _mm_sub_epi16(p1, q1));
            let step = _mm_srai_epi16::<3>(_mm_add_epi16(step, _mm_set1_epi16(4)));
            let lowest = _mm_sub_epi16(_mm_setzero_si128(), most);
            let step = _mm_max_epi16(_mm_min_epi16(step, most), lowest);
            (_mm_add_epi16(p0, step), _mm_sub_epi16(q0, step))
        }
        None => {
            let side = |near: __m128i, next: __m128i, other: __m128i| {
                let sum = _mm_add_epi16(_mm_add_epi16(next, next), _mm_add_epi16(near, other));
                let new = _mm_srli_epi16::<2>(_mm_add_epi16(sum, _mm_set1_epi16(2)));
                _mm_blendv_epi8(near, new, mask)
            };
            (side(p0, p1, q1), side(q0, q1, p1))
        }
    };
    (
        _mm_packus_epi16(new_p, new_p),
        _mm_packus_epi16(new_q, new_q),
    )
}

/// Smooths the edge above eight samples of colour that start at `at`.
///
/// # Panics
///
/// Panics when not all samples are there.
pub fn smooth_color_across(plane: &mut [u8], at: usize, step: usize, edge: Edge) {
    assert!(has_wide() && at >= 2 * step);
    check(plane.len(), at - 2 * step, step, 8, 4);
    /// Does it.
    ///
    /// # Safety
    ///
    /// Two rows of eight samples must be on both sides.
    #[target_feature(enable = "avx2")]
    unsafe fn run(at: *mut u8, step: usize, edge: Edge) {
        unsafe {
            let load = |at: *mut u8| _mm_loadl_epi64(at.cast());
            let p = [load(at.sub(step)), load(at.sub(2 * step))];
            let q = [load(at), load(at.add(step))];
            let (p, q) = smooth_color(p, q, edge);
            _mm_storel_epi64(at.sub(step).cast(), p);
            _mm_storel_epi64(at.cast(), q);
        }
    }
    unsafe { run(plane.as_mut_ptr().add(at), step, edge) }
}

/// Smooths the edge to the left of eight rows of colour that start at `at`.
///
/// # Panics
///
/// Panics when not all samples are there.
pub fn smooth_color_along(plane: &mut [u8], at: usize, step: usize, edge: Edge) {
    assert!(has_wide() && at >= 2);
    check(plane.len(), at - 2, step, 4, 8);
    /// Does it.
    ///
    /// # Safety
    ///
    /// Eight rows of two samples must be on both sides.
    #[target_feature(enable = "avx2")]
    unsafe fn run(from: *mut u8, step: usize, edge: Edge) {
        unsafe {
            let load = |y: usize| from.add(y * step).cast::<i32>().read_unaligned();
            let low = _mm_setr_epi32(load(0), load(1), load(2), load(3));
            let high = _mm_setr_epi32(load(4), load(5), load(6), load(7));
            let columns = _mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15);
            let low = _mm_shuffle_epi8(low, columns);
            let high = _mm_shuffle_epi8(high, columns);
            let left = _mm_unpacklo_epi32(low, high);
            let right = _mm_unpackhi_epi32(low, high);
            let p = [_mm_unpackhi_epi64(left, left), left];
            let q = [right, _mm_unpackhi_epi64(right, right)];
            let (p, q) = smooth_color(p, q, edge);
            let mut pairs = [0i16; 8];
            _mm_storeu_si128(pairs.as_mut_ptr().cast(), _mm_unpacklo_epi8(p, q));
            for (y, pair) in pairs.into_iter().enumerate() {
                from.add(y * step + 1).cast::<i16>().write_unaligned(pair);
            }
        }
    }
    unsafe { run(plane.as_mut_ptr().add(at - 2), step, edge) }
}
