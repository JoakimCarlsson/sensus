//! Predicts blocks from other pictures, as VP8 and VP9 both do: with weights
//! for eight samples in a row and then for eight below each other.

use super::sample::Sample;
#[cfg(target_arch = "x86_64")]
use super::sample::has_wide;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// The weights of eight samples, of which the fourth is the one at the place.
pub(crate) type Weights = [i16; 8];

/// The most samples on a side of a block.
pub(crate) const MOST_SIDE: usize = 64;
/// How many samples must follow the last that is read, so that whole registers
/// can be loaded.
pub(crate) const SLACK: usize = 32;
/// The room for the samples between the two directions.
const MIDDLE: usize = MOST_SIDE * (MOST_SIDE + 8) + SLACK;

/// Samples that are read from a place on.
#[derive(Clone, Copy)]
pub(crate) struct Source<'s, P> {
    /// The samples.
    pub samples: &'s [P],
    /// Where the first one is.
    pub at: usize,
    /// How many lie between two rows.
    pub stride: usize,
}

/// Samples that are written from a place on.
pub(crate) struct Target<'s, P> {
    /// The samples.
    pub samples: &'s mut [P],
    /// Where the first one is.
    pub at: usize,
    /// How many lie between two rows.
    pub stride: usize,
}

/// How a block is made of the samples of another picture.
#[derive(Clone, Copy)]
pub(crate) struct Blend<'w> {
    /// Samples in a row, a multiple of four.
    pub width: usize,
    /// Rows.
    pub height: usize,
    /// The weights to the right, if it does not start at whole samples.
    pub across: Option<&'w Weights>,
    /// The weights downwards.
    pub down: Option<&'w Weights>,
    /// Whether the mean with what is there is taken.
    pub is_mean: bool,
    /// The largest sample.
    pub most: i32,
}

/// Sums up eight rows with their weights.
#[inline(always)]
fn weigh<P: Sample>(rows: [&[P]; 8], weights: &Weights, most: i32, out: &mut [P]) {
    let mut sums = [64i32; MOST_SIDE];
    for (row, weight) in rows.into_iter().zip(weights) {
        for (sum, sample) in sums.iter_mut().zip(row) {
            *sum += i32::from(*weight) * (*sample).into();
        }
    }
    for (place, sum) in out.iter_mut().zip(sums) {
        *place = P::cut(sum >> 7, most);
    }
}

/// Predicts a block without wide instructions, or with those the compiler
/// finds.
#[inline(always)]
pub(crate) fn blend_plain<P: Sample>(from: Source<'_, P>, to: Target<'_, P>, how: Blend<'_>) {
    let mut middle = [P::default(); MIDDLE];
    let (width, height) = (how.width, how.height);
    let mut own = from;
    if let Some(weights) = how.across {
        let (above, rows) = if how.down.is_some() {
            (3, height + 7)
        } else {
            (0, height)
        };
        for y in 0..rows {
            let at = from.at + y * from.stride - above * from.stride - 3;
            let near = std::array::from_fn(|x| &from.samples[at + x..][..width]);
            let place = &mut middle[y * MOST_SIDE..][..width];
            weigh(near, weights, how.most, place);
        }
        own = Source {
            samples: &middle,
            at: above * MOST_SIDE,
            stride: MOST_SIDE,
        };
    }
    for y in 0..height {
        let place = &mut to.samples[to.at + y * to.stride..][..width];
        let at = own.at + y * own.stride;
        let mut row = [P::default(); MOST_SIDE];
        if let Some(weights) = how.down {
            let near = std::array::from_fn(|near| {
                &own.samples[at + near * own.stride - 3 * own.stride..][..width]
            });
            weigh(near, weights, how.most, &mut row[..width]);
        } else {
            row[..width].copy_from_slice(&own.samples[at..at + width]);
        }
        if how.is_mean {
            for (place, own) in place.iter_mut().zip(row) {
                let (a, b): (i32, i32) = ((*place).into(), own.into());
                *place = P::cut((a + b + 1) >> 1, how.most);
            }
        } else {
            place.copy_from_slice(&row[..width]);
        }
    }
}

/// Predicts a block of samples of 16 bits, of which at most 12 are used.
pub(crate) fn blend_words(from: Source<'_, u16>, to: Target<'_, u16>, how: Blend<'_>) {
    either!(fast_words(from, to, how), blend_plain(from, to, how));
}

/// The same with wide instructions.
#[cfg(target_arch = "x86_64")]
fn fast_words(from: Source<'_, u16>, to: Target<'_, u16>, how: Blend<'_>) {
    assert!(has_wide());
    let (width, height) = (how.width, how.height);
    assert!(width <= MOST_SIDE && (1..=MOST_SIDE).contains(&height));
    let (left, right) = if how.across.is_some() { (3, 4) } else { (0, 0) };
    let (above, below) = if how.down.is_some() { (3, 4) } else { (0, 0) };
    assert!(from.at >= above * from.stride + left);
    assert!(
        from.at + (height - 1 + below) * from.stride + width + right + SLACK <= from.samples.len()
    );
    assert!(to.at + (height - 1) * to.stride + width <= to.samples.len());
    unsafe {
        let source = from.samples.as_ptr().add(from.at);
        let place = to.samples.as_mut_ptr().add(to.at);
        if how.is_mean {
            blend_words_wide::<true>(source, place, (from.stride, to.stride), how);
        } else {
            blend_words_wide::<false>(source, place, (from.stride, to.stride), how);
        }
    }
}

/// The same for processors that [`has_wide`] tells of. `steps` is how many
/// samples lie between two rows of the source and of the target.
///
/// # Safety
///
/// Both must have the samples that the size and the weights ask for, the source
/// with [`SLACK`] behind them.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn blend_words_wide<const MEAN: bool>(
    source: *const u16,
    place: *mut u16,
    steps: (usize, usize),
    how: Blend<'_>,
) {
    let size = (how.width, how.height);
    unsafe {
        match (how.across, how.down) {
            (None, None) => copy_words::<MEAN>(source, place, steps, size),
            (Some(weights), None) => {
                weigh_words::<MEAN>((source, 1), place, steps, size, (weights, how.most));
            }
            (None, Some(weights)) => {
                weigh_words::<MEAN>((source, steps.0), place, steps, size, (weights, how.most));
            }
            (Some(first), Some(second)) => {
                let mut middle = std::mem::MaybeUninit::<[u16; MIDDLE]>::uninit();
                let start = middle.as_mut_ptr().cast::<u16>();
                let own = source.sub(3 * steps.0);
                let rows = (how.width.next_multiple_of(16), how.height + 7);
                let between = (steps.0, MOST_SIDE);
                weigh_words::<false>((own, 1), start, between, rows, (first, how.most));
                let own = start.add(3 * MOST_SIDE).cast_const();
                let after = (MOST_SIDE, steps.1);
                weigh_words::<MEAN>((own, MOST_SIDE), place, after, size, (second, how.most));
            }
        }
    }
}

/// Writes 4, 8 or 16 samples of 16 bits, or their mean with what is there.
///
/// # Safety
///
/// So many samples must be there.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn put_words<const MEAN: bool>(place: *mut u16, value: __m256i, count: usize) {
    let low = _mm256_castsi256_si128(value);
    unsafe {
        match count {
            16.. => {
                let own = if MEAN {
                    _mm256_avg_epu16(value, _mm256_loadu_si256(place.cast()))
                } else {
                    value
                };
                _mm256_storeu_si256(place.cast(), own);
            }
            8.. => {
                let own = if MEAN {
                    _mm_avg_epu16(low, _mm_loadu_si128(place.cast()))
                } else {
                    low
                };
                _mm_storeu_si128(place.cast(), own);
            }
            _ => {
                let own = if MEAN {
                    _mm_avg_epu16(low, _mm_loadl_epi64(place.cast()))
                } else {
                    low
                };
                _mm_storel_epi64(place.cast(), own);
            }
        }
    }
}

/// Copies a block of samples of 16 bits, or takes the mean of both.
///
/// # Safety
///
/// Both must have so many samples, the source with [`SLACK`] behind it.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy_words<const MEAN: bool>(
    source: *const u16,
    place: *mut u16,
    steps: (usize, usize),
    (width, height): (usize, usize),
) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        for y in 0..height {
            let (source, place) = (source.add(y * steps.0), place.add(y * steps.1));
            let mut x = 0;
            while x < width {
                let own = _mm256_loadu_si256(source.add(x).cast());
                put_words::<MEAN>(place.add(x), own, width - x);
                x += piece(width - x);
            }
        }
    }
}

/// Weighs samples of 16 bits. The source comes with how far the samples that
/// are weighed together lie apart: one, or a row. The weights come with the
/// largest sample.
///
/// # Safety
///
/// Both must have so many samples, the source with three such steps before each
/// sample, four after it and [`SLACK`] behind that.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn weigh_words<const MEAN: bool>(
    (source, apart): (*const u16, usize),
    place: *mut u16,
    steps: (usize, usize),
    (width, height): (usize, usize),
    (weights, most): (&Weights, i32),
) {
    #[cfg(target_arch = "x86_64")]
    let weights: [__m256i; 4] = std::array::from_fn(|at| {
        let (low, high) = (weights[at * 2], weights[at * 2 + 1]);
        _mm256_set1_epi32(i32::from(low as u16) | i32::from(high) << 16)
    });
    let half = _mm256_set1_epi32(64);
    let most = _mm256_set1_epi16(most as i16);
    unsafe {
        for y in 0..height {
            let source = source.add(y * steps.0).sub(3 * apart);
            let place = place.add(y * steps.1);
            let mut x = 0;
            while x < width {
                let (mut low, mut high) = (half, half);
                for (at, weights) in weights.iter().enumerate() {
                    let near = source.add(x + at * 2 * apart);
                    let one = _mm256_loadu_si256(near.cast());
                    let other = _mm256_loadu_si256(near.add(apart).cast());
                    let first = _mm256_unpacklo_epi16(one, other);
                    let last = _mm256_unpackhi_epi16(one, other);
                    low = _mm256_add_epi32(low, _mm256_madd_epi16(first, *weights));
                    high = _mm256_add_epi32(high, _mm256_madd_epi16(last, *weights));
                }
                let low = _mm256_srai_epi32::<7>(low);
                let high = _mm256_srai_epi32::<7>(high);
                let out = _mm256_min_epu16(_mm256_packus_epi32(low, high), most);
                put_words::<MEAN>(place.add(x), out, width - x);
                x += piece(width - x);
            }
        }
    }
}

/// Predicts a block of samples of 8 bits.
pub(crate) fn blend_bytes(from: Source<'_, u8>, to: Target<'_, u8>, how: Blend<'_>) {
    either!(fast_bytes(from, to, how), blend_plain(from, to, how));
}

/// The same with wide instructions.
#[cfg(target_arch = "x86_64")]
fn fast_bytes(from: Source<'_, u8>, to: Target<'_, u8>, how: Blend<'_>) {
    assert!(has_wide());
    let (width, height) = (how.width, how.height);
    assert!(width <= MOST_SIDE && (1..=MOST_SIDE).contains(&height));
    let (left, right) = if how.across.is_some() { (3, 4) } else { (0, 0) };
    let (above, below) = if how.down.is_some() { (3, 4) } else { (0, 0) };
    assert!(from.at >= above * from.stride + left);
    assert!(
        from.at + (height - 1 + below) * from.stride + width + right + SLACK <= from.samples.len()
    );
    assert!(to.at + (height - 1) * to.stride + width <= to.samples.len());
    unsafe {
        let source = from.samples.as_ptr().add(from.at);
        let place = to.samples.as_mut_ptr().add(to.at);
        let steps = (from.stride, to.stride);
        let size = (width, height);
        match (how.across, how.down) {
            (None, None) if how.is_mean => copy::<true>(source, place, steps, size),
            (None, None) => copy::<false>(source, place, steps, size),
            (Some(weights), None) if how.is_mean => {
                across::<true>(source, place, steps, size, weights);
            }
            (Some(weights), None) => across::<false>(source, place, steps, size, weights),
            (None, Some(weights)) if how.is_mean => {
                down::<true>(source, place, steps, size, weights);
            }
            (None, Some(weights)) => down::<false>(source, place, steps, size, weights),
            (Some(first), Some(second)) => {
                let mut middle = std::mem::MaybeUninit::<[u8; MIDDLE]>::uninit();
                let start = middle.as_mut_ptr().cast::<u8>();
                let own = source.sub(3 * from.stride);
                let rows = (width.next_multiple_of(16), height + 7);
                across::<false>(own, start, (from.stride, MOST_SIDE), rows, first);
                let own = start.add(3 * MOST_SIDE).cast_const();
                if how.is_mean {
                    down::<true>(own, place, (MOST_SIDE, to.stride), size, second);
                } else {
                    down::<false>(own, place, (MOST_SIDE, to.stride), size, second);
                }
            }
        }
    }
}

/// Writes 4, 8 or 16 samples, or their mean with what is there.
///
/// # Safety
///
/// So many samples must be there.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn put<const MEAN: bool>(place: *mut u8, value: __m128i, count: usize) {
    unsafe {
        match count {
            16.. => {
                let own = if MEAN {
                    _mm_avg_epu8(value, _mm_loadu_si128(place.cast()))
                } else {
                    value
                };
                _mm_storeu_si128(place.cast(), own);
            }
            8.. => {
                let own = if MEAN {
                    _mm_avg_epu8(value, _mm_loadl_epi64(place.cast()))
                } else {
                    value
                };
                _mm_storel_epi64(place.cast(), own);
            }
            _ => {
                let own = if MEAN {
                    let old = place.cast::<i32>().read_unaligned();
                    _mm_avg_epu8(value, _mm_cvtsi32_si128(old))
                } else {
                    value
                };
                place.cast::<i32>().write_unaligned(_mm_cvtsi128_si32(own));
            }
        }
    }
}

/// Copies a block, or takes the mean of both.
///
/// # Safety
///
/// Both must have so many samples, the source with [`SLACK`] behind it.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy<const MEAN: bool>(
    source: *const u8,
    place: *mut u8,
    steps: (usize, usize),
    (width, height): (usize, usize),
) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        for y in 0..height {
            let (source, place) = (source.add(y * steps.0), place.add(y * steps.1));
            let mut x = 0;
            while x + 32 <= width {
                let mut own = _mm256_loadu_si256(source.add(x).cast());
                if MEAN {
                    own = _mm256_avg_epu8(own, _mm256_loadu_si256(place.add(x).cast()));
                }
                _mm256_storeu_si256(place.add(x).cast(), own);
                x += 32;
            }
            while x < width {
                let own = _mm_loadu_si128(source.add(x).cast());
                put::<MEAN>(place.add(x), own, width - x);
                x += piece(width - x);
            }
        }
    }
}

/// Returns how many samples are written at once when so many are left.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn piece(left: usize) -> usize {
    match left {
        16.. => 16,
        8.. => 8,
        _ => 4,
    }
}

/// Returns four pairs of weights, each repeated.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
fn pairs(weights: &Weights) -> [__m256i; 4] {
    std::array::from_fn(|at| {
        let low = weights[at * 2] as u8;
        let high = weights[at * 2 + 1] as u8;
        _mm256_set1_epi16(i16::from_le_bytes([low, high]))
    })
}

/// Sums up samples with their weights. The outer ones are small, and of the
/// inner ones the smaller sum comes first, so that nothing is cut that would
/// not be cut at the end.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
fn sum(near: [__m256i; 4], weights: &[__m256i; 4]) -> __m256i {
    let outer = _mm256_add_epi16(
        _mm256_maddubs_epi16(near[0], weights[0]),
        _mm256_maddubs_epi16(near[3], weights[3]),
    );
    let one = _mm256_maddubs_epi16(near[1], weights[1]);
    let other = _mm256_maddubs_epi16(near[2], weights[2]);
    let most = _mm256_adds_epi16(outer, _mm256_min_epi16(one, other));
    let all = _mm256_adds_epi16(most, _mm256_max_epi16(one, other));
    _mm256_srai_epi16::<7>(_mm256_adds_epi16(all, _mm256_set1_epi16(64)))
}

/// Weighs samples that lie in rows.
///
/// # Safety
///
/// Both must have so many samples, the source with three before each row and
/// four and [`SLACK`] behind it.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn across<const MEAN: bool>(
    source: *const u8,
    place: *mut u8,
    steps: (usize, usize),
    (width, height): (usize, usize),
    weights: &Weights,
) {
    #[cfg(target_arch = "x86_64")]
    let weights = pairs(weights);
    let orders: [__m256i; 4] = std::array::from_fn(|at| {
        let first = _mm_setr_epi8(0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8);
        let own = _mm_add_epi8(first, _mm_set1_epi8(at as i8 * 2));
        _mm256_broadcastsi128_si256(own)
    });
    unsafe {
        for y in 0..height {
            let (source, place) = (source.add(y * steps.0).sub(3), place.add(y * steps.1));
            let mut x = 0;
            while x < width {
                let low = _mm_loadu_si128(source.add(x).cast());
                let high = _mm_loadu_si128(source.add(x + 8).cast());
                let own = _mm256_set_m128i(high, low);
                let near = [
                    _mm256_shuffle_epi8(own, orders[0]),
                    _mm256_shuffle_epi8(own, orders[1]),
                    _mm256_shuffle_epi8(own, orders[2]),
                    _mm256_shuffle_epi8(own, orders[3]),
                ];
                let out = sum(near, &weights);
                let out = _mm_packus_epi16(
                    _mm256_castsi256_si128(out),
                    _mm256_extracti128_si256::<1>(out),
                );
                put::<MEAN>(place.add(x), out, width - x);
                x += piece(width - x);
            }
        }
    }
}

/// Weighs samples that lie below each other.
///
/// # Safety
///
/// Both must have so many samples, the source with three rows above and four
/// below them and [`SLACK`] behind it.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn down<const MEAN: bool>(
    source: *const u8,
    place: *mut u8,
    steps: (usize, usize),
    (width, height): (usize, usize),
    weights: &Weights,
) {
    #[cfg(target_arch = "x86_64")]
    let weights = pairs(weights);
    unsafe {
        let source = source.sub(3 * steps.0);
        let mut x = 0;
        while x + 32 <= width {
            let row = |y: usize| _mm256_loadu_si256(source.add(x + y * steps.0).cast());
            let two = |y: usize| {
                let (a, b) = (row(y), row(y + 1));
                (_mm256_unpacklo_epi8(a, b), _mm256_unpackhi_epi8(a, b))
            };
            let mut before = [two(0), two(1), two(2), two(3), two(4), two(5)];
            for y in 0..height {
                let last = two(y + 6);
                let low = sum([before[0].0, before[2].0, before[4].0, last.0], &weights);
                let high = sum([before[0].1, before[2].1, before[4].1, last.1], &weights);
                let mut out = _mm256_packus_epi16(low, high);
                let place = place.add(x + y * steps.1);
                if MEAN {
                    out = _mm256_avg_epu8(out, _mm256_loadu_si256(place.cast()));
                }
                _mm256_storeu_si256(place.cast(), out);
                before = [before[1], before[2], before[3], before[4], before[5], last];
            }
            x += 32;
        }
        while x < width {
            let row = |y: usize| _mm_loadu_si128(source.add(x + y * steps.0).cast());
            let two = |y: usize| {
                let (a, b) = (row(y), row(y + 1));
                _mm256_set_m128i(_mm_unpackhi_epi8(a, b), _mm_unpacklo_epi8(a, b))
            };
            let mut before = [two(0), two(1), two(2), two(3), two(4), two(5)];
            for y in 0..height {
                let last = two(y + 6);
                let out = sum([before[0], before[2], before[4], last], &weights);
                let out = _mm_packus_epi16(
                    _mm256_castsi256_si128(out),
                    _mm256_extracti128_si256::<1>(out),
                );
                put::<MEAN>(place.add(x + y * steps.1), out, width - x);
                before = [before[1], before[2], before[3], before[4], before[5], last];
            }
            x += piece(width - x);
        }
    }
}
