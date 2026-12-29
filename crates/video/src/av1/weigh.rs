//! Filters with eight weights, which most of the time of decoding goes to.

use super::inter::round;

/// A number of 16 bits that is less than 32768.
pub(super) trait Sample: Copy {
    /// Returns the number.
    fn wide(self) -> i32;

    /// Makes a number that fits.
    fn narrow(value: i32) -> Self;
}

impl Sample for u16 {
    #[inline(always)]
    fn wide(self) -> i32 {
        i32::from(self)
    }

    #[inline(always)]
    fn narrow(value: i32) -> u16 {
        value as u16
    }
}

impl Sample for i16 {
    #[inline(always)]
    fn wide(self) -> i32 {
        i32::from(self)
    }

    #[inline(always)]
    fn narrow(value: i32) -> i16 {
        value as i16
    }
}

/// What happens to sums.
#[derive(Clone, Copy, Debug)]
pub(super) struct Finish {
    /// The bits that are cut first and then.
    pub shifts: [u32; 2],
    /// What is subtracted after that.
    pub bias: i32,
    /// The least and largest result.
    pub limits: [i16; 2],
}

impl Finish {
    /// Only cuts bits.
    pub fn cut(shift: u32) -> Finish {
        Finish {
            shifts: [shift, 0],
            bias: 0,
            limits: [i16::MIN, i16::MAX],
        }
    }

    /// Computes a result.
    #[inline(always)]
    fn apply(&self, sum: i32) -> i32 {
        let own = round(round(sum, self.shifts[0]), self.shifts[1]) - self.bias;
        own.clamp(self.limits[0].into(), self.limits[1].into())
    }
}

/// Weighs eight numbers that are `step` apart for each result. `from` and
/// `out` come with the distance of rows, `size` is the width and height of
/// what is computed.
///
/// # Panics
///
/// Panics if there are too few numbers.
pub(super) fn weigh<A: Sample, B: Sample>(
    from: (&[A], usize),
    step: usize,
    taps: &[i16; 8],
    finish: &Finish,
    out: (&mut [B], usize),
    size: [usize; 2],
) {
    let [width, height] = size;
    let needs = |stride: usize, reach: usize| (height - 1) * stride + reach + width;
    assert!(from.0.len() >= needs(from.1, 7 * step) && out.0.len() >= needs(out.1, 0));
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        let from = (from.0.as_ptr().cast(), from.1);
        let out = (out.0.as_mut_ptr().cast(), out.1);
        unsafe { fast::weigh(from, step, taps, finish, out, size) };
        return;
    }
    for line in 0..height {
        let from = &from.0[line * from.1..];
        for (at, to) in out.0[line * out.1..][..width].iter_mut().enumerate() {
            let own = taps.iter().enumerate();
            let sum = own.map(|(tap, weight)| from[at + tap * step].wide() * i32::from(*weight));
            *to = B::narrow(finish.apply(sum.sum()));
        }
    }
}

/// Eight times eight numbers and their weights.
type Eights<'a, A> = ([&'a [A; 8]; 8], [&'a [i16; 8]; 8]);

/// Weighs numbers with weights of their own. `each` returns those for a row of
/// results.
pub(super) fn weigh_each<'a, A: Sample + 'a>(
    each: impl Fn(usize) -> Eights<'a, A>,
    finish: &Finish,
    out: &mut [[i16; 8]],
) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        unsafe { fast::weigh_each(each, finish, out) };
        return;
    }
    for (line, out) in out.iter_mut().enumerate() {
        let (rows, taps) = each(line);
        for (to, (row, taps)) in out.iter_mut().zip(rows.iter().zip(taps)) {
            let pairs = row.iter().zip(taps);
            let sum = pairs.map(|(own, tap)| own.wide() * i32::from(*tap)).sum();
            *to = finish.apply(sum) as i16;
        }
    }
}

/// The same with the wide instructions of the processor.
#[cfg(target_arch = "x86_64")]
mod fast {
    use super::{Eights, Finish, Sample};
    use std::arch::x86_64::*;

    /// [`Finish`] as registers.
    #[derive(Clone, Copy)]
    struct Wide {
        /// What is added before bits are cut.
        halves: [__m256i; 2],
        /// The bits that are cut.
        shifts: [__m128i; 2],
        /// What is subtracted.
        bias: __m256i,
        /// The least and largest result.
        limits: [__m256i; 2],
    }

    impl Wide {
        /// Fills the registers.
        #[inline]
        #[target_feature(enable = "avx2")]
        fn new(finish: &Finish) -> Wide {
            let [one, two] = finish.shifts;
            let [least, most] = finish.limits;
            Wide {
                halves: [
                    _mm256_set1_epi32(1 << one >> 1),
                    _mm256_set1_epi32(1 << two >> 1),
                ],
                shifts: [_mm_cvtsi32_si128(one as i32), _mm_cvtsi32_si128(two as i32)],
                bias: _mm256_set1_epi32(finish.bias),
                limits: [_mm256_set1_epi16(least), _mm256_set1_epi16(most)],
            }
        }

        /// Cuts bits of sums.
        #[inline]
        #[target_feature(enable = "avx2")]
        fn cut(&self, sum: __m256i) -> __m256i {
            let sum = _mm256_sra_epi32(_mm256_add_epi32(sum, self.halves[0]), self.shifts[0]);
            let sum = _mm256_sra_epi32(_mm256_add_epi32(sum, self.halves[1]), self.shifts[1]);
            _mm256_sub_epi32(sum, self.bias)
        }

        /// Computes results from two halves of sums.
        #[inline]
        #[target_feature(enable = "avx2")]
        fn apply(&self, low: __m256i, high: __m256i) -> __m256i {
            let all = _mm256_packs_epi32(self.cut(low), self.cut(high));
            _mm256_min_epi16(_mm256_max_epi16(all, self.limits[0]), self.limits[1])
        }
    }

    /// See [`super::weigh`].
    ///
    /// # Safety
    ///
    /// All numbers must be there.
    #[target_feature(enable = "avx2")]
    pub unsafe fn weigh(
        from: (*const i16, usize),
        step: usize,
        taps: &[i16; 8],
        finish: &Finish,
        out: (*mut i16, usize),
        size: [usize; 2],
    ) {
        let is_off = |all: &[usize]| all.iter().all(|at| taps[*at] == 0);
        let wide = Wide::new(finish);
        unsafe {
            if !is_off(&[0, 7]) {
                rows::<0, 4>(from, step, taps, &wide, out, size);
            } else if !is_off(&[1, 2, 5, 6]) {
                rows::<1, 3>(from, step, taps, &wide, out, size);
            } else {
                rows::<3, 1>(from, step, taps, &wide, out, size);
            }
        }
    }

    /// Weighs with `PAIRS` pairs of weights from `FIRST` on.
    ///
    /// # Safety
    ///
    /// All numbers must be there.
    #[target_feature(enable = "avx2")]
    unsafe fn rows<const FIRST: usize, const PAIRS: usize>(
        (from, stride): (*const i16, usize),
        step: usize,
        taps: &[i16; 8],
        wide: &Wide,
        (out, out_stride): (*mut i16, usize),
        [width, height]: [usize; 2],
    ) {
        let pairs: [__m256i; PAIRS] = std::array::from_fn(|at| {
            let [one, two] = [0, 1].map(|next| i32::from(taps[FIRST + 2 * at + next]));
            _mm256_set1_epi32(one & 0xffff | two << 16)
        });
        for line in 0..height {
            let (from, out) = unsafe { (from.add(line * stride), out.add(line * out_stride)) };
            let mut at = 0;
            while at + 16 <= width {
                let load = |tap: usize| unsafe {
                    _mm256_loadu_si256(from.add(at + (FIRST + tap) * step).cast())
                };
                let mut low = _mm256_setzero_si256();
                let mut high = low;
                for (pair, weights) in pairs.iter().enumerate() {
                    let (one, two) = (load(2 * pair), load(2 * pair + 1));
                    let own = _mm256_madd_epi16(_mm256_unpacklo_epi16(one, two), *weights);
                    low = _mm256_add_epi32(low, own);
                    let own = _mm256_madd_epi16(_mm256_unpackhi_epi16(one, two), *weights);
                    high = _mm256_add_epi32(high, own);
                }
                unsafe { _mm256_storeu_si256(out.add(at).cast(), wide.apply(low, high)) };
                at += 16;
            }
            while at < width {
                let count = match width - at {
                    8.. => 8,
                    4.. => 4,
                    _ => 1,
                };
                let load = |tap: usize| unsafe {
                    let from = from.add(at + (FIRST + tap) * step);
                    match count {
                        8 => _mm_loadu_si128(from.cast()),
                        4 => _mm_loadl_epi64(from.cast()),
                        _ => _mm_cvtsi32_si128(i32::from(*from)),
                    }
                };
                let mut sum = _mm256_setzero_si256();
                for (pair, weights) in pairs.iter().enumerate() {
                    let (one, two) = (load(2 * pair), load(2 * pair + 1));
                    let low = _mm_unpacklo_epi16(one, two);
                    let both = _mm256_inserti128_si256::<1>(
                        _mm256_castsi128_si256(low),
                        _mm_unpackhi_epi16(one, two),
                    );
                    sum = _mm256_add_epi32(sum, _mm256_madd_epi16(both, *weights));
                }
                let all = wide.apply(sum, sum);
                let all = _mm_unpacklo_epi64(
                    _mm256_castsi256_si128(all),
                    _mm256_extracti128_si256::<1>(all),
                );
                unsafe {
                    let out = out.add(at);
                    match count {
                        8 => _mm_storeu_si128(out.cast(), all),
                        4 => _mm_storel_epi64(out.cast(), all),
                        _ => *out = _mm_cvtsi128_si32(all) as i16,
                    }
                }
                at += count;
            }
        }
    }

    /// See [`super::weigh_each`].
    #[target_feature(enable = "avx2")]
    pub fn weigh_each<'a, A: Sample + 'a>(
        each: impl Fn(usize) -> Eights<'a, A>,
        finish: &Finish,
        out: &mut [[i16; 8]],
    ) {
        let wide = Wide::new(finish);
        for (line, out) in out.iter_mut().enumerate() {
            let (rows, taps) = each(line);
            let sums: [__m256i; 4] = std::array::from_fn(|at| unsafe {
                let weights = [at + 4, at].map(|at| taps[at].as_ptr().cast());
                let own = [at + 4, at].map(|at| rows[at].as_ptr().cast());
                _mm256_madd_epi16(
                    _mm256_loadu2_m128i(own[0], own[1]),
                    _mm256_loadu2_m128i(weights[0], weights[1]),
                )
            });
            let sum = _mm256_hadd_epi32(
                _mm256_hadd_epi32(sums[0], sums[1]),
                _mm256_hadd_epi32(sums[2], sums[3]),
            );
            let all = wide.apply(sum, sum);
            let all = _mm_unpacklo_epi64(
                _mm256_castsi256_si128(all),
                _mm256_extracti128_si256::<1>(all),
            );
            unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), all) };
        }
    }
}
