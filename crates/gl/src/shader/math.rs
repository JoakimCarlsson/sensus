//! Arithmetic on eight lanes at once: a plain version and one for processors
//! with AVX2, which give the same bits.

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::{
    __m128i, __m256, __m256d, __m256i, _CMP_EQ_OQ, _CMP_LE_OQ, _CMP_LT_OQ, _CMP_NEQ_UQ,
    _MM_FROUND_NO_EXC, _MM_FROUND_TO_NEAREST_INT, _mm_castps_si128, _mm256_add_epi32,
    _mm256_add_ps, _mm256_and_si256, _mm256_andnot_si256, _mm256_blendv_ps, _mm256_castps_si256,
    _mm256_castps256_ps128, _mm256_castsi128_si256, _mm256_castsi256_ps, _mm256_castsi256_si128,
    _mm256_ceil_ps, _mm256_cmp_ps, _mm256_cmpeq_epi32, _mm256_cmpgt_epi32, _mm256_cvtepi32_pd,
    _mm256_cvtepi32_ps, _mm256_cvtpd_epi32, _mm256_cvtpd_ps, _mm256_cvtps_pd, _mm256_cvttpd_epi32,
    _mm256_cvttps_epi32, _mm256_div_pd, _mm256_div_ps, _mm256_extractf128_ps,
    _mm256_extracti128_si256, _mm256_floor_ps, _mm256_inserti128_si256, _mm256_loadu_si256,
    _mm256_max_epi32, _mm256_max_epu32, _mm256_max_ps, _mm256_min_epi32, _mm256_min_epu32,
    _mm256_min_ps, _mm256_movemask_ps, _mm256_mul_pd, _mm256_mul_ps, _mm256_mullo_epi32,
    _mm256_or_si256, _mm256_round_pd, _mm256_round_ps, _mm256_set1_epi32, _mm256_set1_pd,
    _mm256_shuffle_epi32, _mm256_sllv_epi32, _mm256_sqrt_ps, _mm256_srav_epi32, _mm256_srlv_epi32,
    _mm256_storeu_si256, _mm256_sub_epi32, _mm256_sub_pd, _mm256_sub_ps, _mm256_unpackhi_epi64,
    _mm256_unpacklo_epi64, _mm256_xor_si256,
};
use std::f32::consts::{FRAC_PI_2, LN_2, LOG2_E, PI};

/// Eight numbers of 32 bits. Truth is all bits set.
pub(super) trait Wide: Copy {
    /// Puts the same bits into all lanes.
    fn splat(bits: u32) -> Self;
    /// Reads eight lanes.
    fn load(from: &[u32; 8]) -> Self;
    /// Writes eight lanes.
    fn store(self, to: &mut [u32; 8]);
    /// Returns the highest bit of each lane.
    fn bits(self) -> u32;

    /// Adds fractions.
    fn add(self, other: Self) -> Self;
    /// Subtracts fractions.
    fn sub(self, other: Self) -> Self;
    /// Multiplies fractions.
    fn mul(self, other: Self) -> Self;
    /// Divides fractions.
    fn div(self, other: Self) -> Self;
    /// Returns the smaller fraction, or the other if one is no number.
    fn min(self, other: Self) -> Self;
    /// Returns the greater fraction, or the other if one is no number.
    fn max(self, other: Self) -> Self;
    /// Returns square roots.
    fn sqrt(self) -> Self;
    /// Rounds down.
    fn floor(self) -> Self;
    /// Rounds up.
    fn ceil(self) -> Self;
    /// Rounds to zero.
    fn trunc(self) -> Self;
    /// Rounds to the nearest whole number, or the even one of two.
    fn round(self) -> Self;
    /// Compares fractions: less.
    fn less(self, other: Self) -> Self;
    /// Compares fractions: less or equal.
    fn less_equal(self, other: Self) -> Self;
    /// Compares fractions: equal.
    fn equal(self, other: Self) -> Self;
    /// Compares fractions: not equal, or no numbers.
    fn unequal(self, other: Self) -> Self;

    /// Adds whole numbers.
    fn add_int(self, other: Self) -> Self;
    /// Subtracts whole numbers.
    fn sub_int(self, other: Self) -> Self;
    /// Multiplies whole numbers.
    fn mul_int(self, other: Self) -> Self;
    /// Divides whole numbers with a sign. What has no result is the least
    /// number.
    fn div_int(self, other: Self) -> Self;
    /// Shifts left by less than 32.
    fn shift_left(self, by: Self) -> Self;
    /// Shifts right by less than 32 and keeps the sign.
    fn shift_right(self, by: Self) -> Self;
    /// Shifts right by less than 32 and fills with zeros.
    fn shift_down(self, by: Self) -> Self;
    /// Compares whole numbers with a sign: less.
    fn less_int(self, other: Self) -> Self;
    /// Compares whole numbers: equal.
    fn equal_int(self, other: Self) -> Self;
    /// Returns the smaller whole number with a sign.
    fn min_int(self, other: Self) -> Self;
    /// Returns the greater whole number with a sign.
    fn max_int(self, other: Self) -> Self;
    /// Returns the smaller whole number without a sign.
    fn min_uint(self, other: Self) -> Self;
    /// Returns the greater whole number without a sign.
    fn max_uint(self, other: Self) -> Self;

    /// Returns the bits set in both.
    fn and(self, other: Self) -> Self;
    /// Returns the bits set in this but not in the other.
    fn and_not(self, other: Self) -> Self;
    /// Returns the bits set in one of both.
    fn or(self, other: Self) -> Self;
    /// Returns the bits that differ.
    fn xor(self, other: Self) -> Self;
    /// Takes the lanes of `then` where this is true, otherwise those of
    /// `other`.
    fn select(self, then: Self, other: Self) -> Self;

    /// Turns whole numbers with a sign into fractions.
    fn int_to_float(self) -> Self;
    /// Turns fractions into whole numbers with a sign. What does not fit is
    /// the least number.
    fn to_int_raw(self) -> Self;
    /// Splits angles into quarters of a circle: what is left of them and
    /// their number.
    fn quarters(self) -> (Self, Self);
    /// Subtracts the left from the right pixel in each row of the squares.
    fn change_right(self) -> Self;
    /// Subtracts the upper from the lower pixel in each column of the squares.
    fn change_down(self) -> Self;

    /// Puts the same fraction into all lanes.
    #[inline(always)]
    fn float(value: f32) -> Self {
        Self::splat(value.to_bits())
    }

    /// Computes each lane on its own.
    #[inline(always)]
    fn each(self, f: impl Fn(u32) -> u32) -> Self {
        let mut lanes = [0; 8];
        self.store(&mut lanes);
        Self::load(&lanes.map(f))
    }

    /// Computes each lane on its own with that of another.
    #[inline(always)]
    fn each_with(self, other: Self, f: impl Fn(u32, u32) -> u32) -> Self {
        let (mut lanes, mut others) = ([0; 8], [0; 8]);
        self.store(&mut lanes);
        other.store(&mut others);
        for (lane, other) in lanes.iter_mut().zip(others) {
            *lane = f(*lane, other);
        }
        Self::load(&lanes)
    }
}

/// Eight lanes without anything special of the processor.
#[derive(Clone, Copy)]
pub(super) struct Plain([u32; 8]);

impl Plain {
    /// Computes fractions of two operands.
    #[inline(always)]
    fn floats(self, other: Self, f: impl Fn(f32, f32) -> f32) -> Self {
        let mut out = [0; 8];
        for ((out, a), b) in out.iter_mut().zip(self.0).zip(other.0) {
            *out = f(f32::from_bits(a), f32::from_bits(b)).to_bits();
        }
        Self(out)
    }

    /// Computes fractions of one operand.
    #[inline(always)]
    fn float_of(self, f: impl Fn(f32) -> f32) -> Self {
        Self(self.0.map(|bits| f(f32::from_bits(bits)).to_bits()))
    }

    /// Compares fractions.
    #[inline(always)]
    fn compare(self, other: Self, f: impl Fn(f32, f32) -> bool) -> Self {
        let mut out = [0; 8];
        for ((out, a), b) in out.iter_mut().zip(self.0).zip(other.0) {
            *out = mask(f(f32::from_bits(a), f32::from_bits(b)));
        }
        Self(out)
    }

    /// Computes words of two operands.
    #[inline(always)]
    fn words(self, other: Self, f: impl Fn(u32, u32) -> u32) -> Self {
        let mut out = [0; 8];
        for ((out, a), b) in out.iter_mut().zip(self.0).zip(other.0) {
            *out = f(a, b);
        }
        Self(out)
    }

    /// Computes whole numbers with a sign of two operands.
    #[inline(always)]
    fn ints(self, other: Self, f: impl Fn(i32, i32) -> i32) -> Self {
        self.words(other, |a, b| {
            f(a.cast_signed(), b.cast_signed()).cast_unsigned()
        })
    }
}

/// Returns all bits set for true.
#[inline(always)]
fn mask(is_true: bool) -> u32 {
    if is_true { u32::MAX } else { 0 }
}

impl Wide for Plain {
    #[inline(always)]
    fn splat(bits: u32) -> Self {
        Self([bits; 8])
    }
    #[inline(always)]
    fn load(from: &[u32; 8]) -> Self {
        Self(*from)
    }
    #[inline(always)]
    fn store(self, to: &mut [u32; 8]) {
        *to = self.0;
    }
    #[inline(always)]
    fn bits(self) -> u32 {
        self.0
            .iter()
            .rev()
            .fold(0, |bits, lane| bits << 1 | lane >> 31)
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        self.floats(other, |a, b| a + b)
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        self.floats(other, |a, b| a - b)
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        self.floats(other, |a, b| a * b)
    }
    #[inline(always)]
    fn div(self, other: Self) -> Self {
        self.floats(other, |a, b| a / b)
    }
    #[inline(always)]
    fn min(self, other: Self) -> Self {
        self.floats(other, |a, b| if a < b { a } else { b })
    }
    #[inline(always)]
    fn max(self, other: Self) -> Self {
        self.floats(other, |a, b| if a > b { a } else { b })
    }
    #[inline(always)]
    fn sqrt(self) -> Self {
        self.float_of(f32::sqrt)
    }
    #[inline(always)]
    fn floor(self) -> Self {
        self.float_of(f32::floor)
    }
    #[inline(always)]
    fn ceil(self) -> Self {
        self.float_of(f32::ceil)
    }
    #[inline(always)]
    fn trunc(self) -> Self {
        self.float_of(f32::trunc)
    }
    #[inline(always)]
    fn round(self) -> Self {
        self.float_of(f32::round_ties_even)
    }
    #[inline(always)]
    fn less(self, other: Self) -> Self {
        self.compare(other, |a, b| a < b)
    }
    #[inline(always)]
    fn less_equal(self, other: Self) -> Self {
        self.compare(other, |a, b| a <= b)
    }
    #[inline(always)]
    fn equal(self, other: Self) -> Self {
        self.compare(other, |a, b| a == b)
    }
    #[inline(always)]
    fn unequal(self, other: Self) -> Self {
        self.compare(other, |a, b| a != b)
    }
    #[inline(always)]
    fn add_int(self, other: Self) -> Self {
        self.words(other, u32::wrapping_add)
    }
    #[inline(always)]
    fn sub_int(self, other: Self) -> Self {
        self.words(other, u32::wrapping_sub)
    }
    #[inline(always)]
    fn mul_int(self, other: Self) -> Self {
        self.words(other, u32::wrapping_mul)
    }
    #[inline(always)]
    fn div_int(self, other: Self) -> Self {
        self.ints(other, |a, b| a.checked_div(b).unwrap_or(i32::MIN))
    }
    #[inline(always)]
    fn shift_left(self, by: Self) -> Self {
        self.words(by, u32::wrapping_shl)
    }
    #[inline(always)]
    fn shift_right(self, by: Self) -> Self {
        self.words(by, |a, b| a.cast_signed().wrapping_shr(b).cast_unsigned())
    }
    #[inline(always)]
    fn shift_down(self, by: Self) -> Self {
        self.words(by, u32::wrapping_shr)
    }
    #[inline(always)]
    fn less_int(self, other: Self) -> Self {
        self.words(other, |a, b| mask(a.cast_signed() < b.cast_signed()))
    }
    #[inline(always)]
    fn equal_int(self, other: Self) -> Self {
        self.words(other, |a, b| mask(a == b))
    }
    #[inline(always)]
    fn min_int(self, other: Self) -> Self {
        self.ints(other, Ord::min)
    }
    #[inline(always)]
    fn max_int(self, other: Self) -> Self {
        self.ints(other, Ord::max)
    }
    #[inline(always)]
    fn min_uint(self, other: Self) -> Self {
        self.words(other, Ord::min)
    }
    #[inline(always)]
    fn max_uint(self, other: Self) -> Self {
        self.words(other, Ord::max)
    }
    #[inline(always)]
    fn and(self, other: Self) -> Self {
        self.words(other, |a, b| a & b)
    }
    #[inline(always)]
    fn and_not(self, other: Self) -> Self {
        self.words(other, |a, b| a & !b)
    }
    #[inline(always)]
    fn or(self, other: Self) -> Self {
        self.words(other, |a, b| a | b)
    }
    #[inline(always)]
    fn xor(self, other: Self) -> Self {
        self.words(other, |a, b| a ^ b)
    }
    #[inline(always)]
    fn select(self, then: Self, other: Self) -> Self {
        let mut out = other.0;
        for ((out, then), mask) in out.iter_mut().zip(then.0).zip(self.0) {
            if mask >> 31 != 0 {
                *out = then;
            }
        }
        Self(out)
    }
    #[inline(always)]
    #[expect(
        clippy::cast_precision_loss,
        reason = "that is what the conversion does"
    )]
    fn int_to_float(self) -> Self {
        Self(self.0.map(|bits| (bits.cast_signed() as f32).to_bits()))
    }
    #[inline(always)]
    #[expect(clippy::cast_possible_truncation, reason = "the range is checked")]
    fn to_int_raw(self) -> Self {
        Self(self.0.map(|bits| {
            let value = f32::from_bits(bits);
            let is_fine = (-2_147_483_648.0..2_147_483_648.0).contains(&value);
            (if is_fine { value as i32 } else { i32::MIN }).cast_unsigned()
        }))
    }
    #[inline(always)]
    #[expect(clippy::cast_possible_truncation, reason = "the range is checked")]
    fn quarters(self) -> (Self, Self) {
        let (mut rest, mut count) = ([0; 8], [0; 8]);
        for ((rest, count), bits) in rest.iter_mut().zip(&mut count).zip(self.0) {
            let angle = f64::from(f32::from_bits(bits));
            let turns = (angle * std::f64::consts::FRAC_2_PI).round_ties_even();
            *rest = ((angle - turns * std::f64::consts::FRAC_PI_2) as f32).to_bits();
            let is_fine = (-2_147_483_648.0..2_147_483_648.0).contains(&turns);
            *count = (if is_fine { turns as i32 } else { i32::MIN }).cast_unsigned();
        }
        (Self(rest), Self(count))
    }
    #[inline(always)]
    fn change_right(self) -> Self {
        let [a, b, c, d, e, f, g, h] = self.0;
        Self([b, b, d, d, f, f, h, h]).sub(Self([a, a, c, c, e, e, g, g]))
    }
    #[inline(always)]
    fn change_down(self) -> Self {
        let [a, b, c, d, e, f, g, h] = self.0;
        Self([c, d, c, d, g, h, g, h]).sub(Self([a, b, a, b, e, f, e, f]))
    }
}

/// Eight lanes in a register of AVX2. Values of it may only be made in
/// functions that are compiled for AVX2 and run on such a processor.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
pub(super) struct Fast(__m256i);

#[cfg(target_arch = "x86_64")]
impl Fast {
    /// Returns the lanes as fractions.
    #[inline(always)]
    fn floats(self) -> __m256 {
        unsafe { _mm256_castsi256_ps(self.0) }
    }

    /// Takes fractions as lanes.
    #[inline(always)]
    fn of(floats: __m256) -> Self {
        Self(unsafe { _mm256_castps_si256(floats) })
    }

    /// Joins the results of four lanes each.
    #[inline(always)]
    fn join(low: __m128i, high: __m128i) -> Self {
        Self(unsafe { _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(low), high) })
    }

    /// Splits four angles into quarters of a circle.
    #[inline(always)]
    fn split(angle: __m256d) -> (__m128i, __m128i) {
        unsafe {
            let turns = _mm256_round_pd::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(
                _mm256_mul_pd(angle, _mm256_set1_pd(std::f64::consts::FRAC_2_PI)),
            );
            let whole = _mm256_mul_pd(turns, _mm256_set1_pd(std::f64::consts::FRAC_PI_2));
            let rest = _mm256_cvtpd_ps(_mm256_sub_pd(angle, whole));
            (_mm_castps_si128(rest), _mm256_cvtpd_epi32(turns))
        }
    }
}

#[cfg(target_arch = "x86_64")]
impl Wide for Fast {
    #[inline(always)]
    fn splat(bits: u32) -> Self {
        Self(unsafe { _mm256_set1_epi32(bits.cast_signed()) })
    }
    #[inline(always)]
    fn load(from: &[u32; 8]) -> Self {
        Self(unsafe { _mm256_loadu_si256(from.as_ptr().cast()) })
    }
    #[inline(always)]
    fn store(self, to: &mut [u32; 8]) {
        unsafe { _mm256_storeu_si256(to.as_mut_ptr().cast(), self.0) }
    }
    #[inline(always)]
    fn bits(self) -> u32 {
        unsafe { _mm256_movemask_ps(self.floats()) }.cast_unsigned()
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_add_ps(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_sub_ps(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_mul_ps(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn div(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_div_ps(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn min(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_min_ps(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn max(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_max_ps(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn sqrt(self) -> Self {
        Self::of(unsafe { _mm256_sqrt_ps(self.floats()) })
    }
    #[inline(always)]
    fn floor(self) -> Self {
        Self::of(unsafe { _mm256_floor_ps(self.floats()) })
    }
    #[inline(always)]
    fn ceil(self) -> Self {
        Self::of(unsafe { _mm256_ceil_ps(self.floats()) })
    }
    #[inline(always)]
    fn trunc(self) -> Self {
        Self::of(unsafe { _mm256_round_ps::<{ 3 | _MM_FROUND_NO_EXC }>(self.floats()) })
    }
    #[inline(always)]
    fn round(self) -> Self {
        Self::of(unsafe {
            _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(self.floats())
        })
    }
    #[inline(always)]
    fn less(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_cmp_ps::<_CMP_LT_OQ>(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn less_equal(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_cmp_ps::<_CMP_LE_OQ>(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn equal(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_cmp_ps::<_CMP_EQ_OQ>(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn unequal(self, other: Self) -> Self {
        Self::of(unsafe { _mm256_cmp_ps::<_CMP_NEQ_UQ>(self.floats(), other.floats()) })
    }
    #[inline(always)]
    fn add_int(self, other: Self) -> Self {
        Self(unsafe { _mm256_add_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn sub_int(self, other: Self) -> Self {
        Self(unsafe { _mm256_sub_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn mul_int(self, other: Self) -> Self {
        Self(unsafe { _mm256_mullo_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn div_int(self, other: Self) -> Self {
        unsafe {
            let low = _mm256_cvttpd_epi32(_mm256_div_pd(
                _mm256_cvtepi32_pd(_mm256_castsi256_si128(self.0)),
                _mm256_cvtepi32_pd(_mm256_castsi256_si128(other.0)),
            ));
            let high = _mm256_cvttpd_epi32(_mm256_div_pd(
                _mm256_cvtepi32_pd(_mm256_extracti128_si256::<1>(self.0)),
                _mm256_cvtepi32_pd(_mm256_extracti128_si256::<1>(other.0)),
            ));
            Self::join(low, high)
        }
    }
    #[inline(always)]
    fn shift_left(self, by: Self) -> Self {
        Self(unsafe { _mm256_sllv_epi32(self.0, by.and(Self::splat(31)).0) })
    }
    #[inline(always)]
    fn shift_right(self, by: Self) -> Self {
        Self(unsafe { _mm256_srav_epi32(self.0, by.and(Self::splat(31)).0) })
    }
    #[inline(always)]
    fn shift_down(self, by: Self) -> Self {
        Self(unsafe { _mm256_srlv_epi32(self.0, by.and(Self::splat(31)).0) })
    }
    #[inline(always)]
    fn less_int(self, other: Self) -> Self {
        Self(unsafe { _mm256_cmpgt_epi32(other.0, self.0) })
    }
    #[inline(always)]
    fn equal_int(self, other: Self) -> Self {
        Self(unsafe { _mm256_cmpeq_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn min_int(self, other: Self) -> Self {
        Self(unsafe { _mm256_min_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn max_int(self, other: Self) -> Self {
        Self(unsafe { _mm256_max_epi32(self.0, other.0) })
    }
    #[inline(always)]
    fn min_uint(self, other: Self) -> Self {
        Self(unsafe { _mm256_min_epu32(self.0, other.0) })
    }
    #[inline(always)]
    fn max_uint(self, other: Self) -> Self {
        Self(unsafe { _mm256_max_epu32(self.0, other.0) })
    }
    #[inline(always)]
    fn and(self, other: Self) -> Self {
        Self(unsafe { _mm256_and_si256(self.0, other.0) })
    }
    #[inline(always)]
    fn and_not(self, other: Self) -> Self {
        Self(unsafe { _mm256_andnot_si256(other.0, self.0) })
    }
    #[inline(always)]
    fn or(self, other: Self) -> Self {
        Self(unsafe { _mm256_or_si256(self.0, other.0) })
    }
    #[inline(always)]
    fn xor(self, other: Self) -> Self {
        Self(unsafe { _mm256_xor_si256(self.0, other.0) })
    }
    #[inline(always)]
    fn select(self, then: Self, other: Self) -> Self {
        Self::of(unsafe { _mm256_blendv_ps(other.floats(), then.floats(), self.floats()) })
    }
    #[inline(always)]
    fn int_to_float(self) -> Self {
        Self::of(unsafe { _mm256_cvtepi32_ps(self.0) })
    }
    #[inline(always)]
    fn to_int_raw(self) -> Self {
        Self(unsafe { _mm256_cvttps_epi32(self.floats()) })
    }
    #[inline(always)]
    fn quarters(self) -> (Self, Self) {
        unsafe {
            let low = Self::split(_mm256_cvtps_pd(_mm256_castps256_ps128(self.floats())));
            let high = Self::split(_mm256_cvtps_pd(_mm256_extractf128_ps::<1>(self.floats())));
            (Self::join(low.0, high.0), Self::join(low.1, high.1))
        }
    }
    #[inline(always)]
    fn change_right(self) -> Self {
        unsafe {
            let right = Self(_mm256_shuffle_epi32::<0b11_11_01_01>(self.0));
            right.sub(Self(_mm256_shuffle_epi32::<0b10_10_00_00>(self.0)))
        }
    }
    #[inline(always)]
    fn change_down(self) -> Self {
        unsafe {
            Self(_mm256_unpackhi_epi64(self.0, self.0))
                .sub(Self(_mm256_unpacklo_epi64(self.0, self.0)))
        }
    }
}

/// The bit that is the sign of a fraction.
const SIGN: u32 = 1 << 31;

/// Computes a polynomial, the coefficient of the highest power first.
#[inline(always)]
fn polynomial<S: Wide, const N: usize>(x: S, coefficients: [f32; N]) -> S {
    let mut sum = S::float(coefficients[0]);
    for coefficient in &coefficients[1..] {
        sum = sum.mul(x).add(S::float(*coefficient));
    }
    sum
}

/// Returns the fraction without its sign.
#[inline(always)]
pub(super) fn abs<S: Wide>(x: S) -> S {
    x.and(S::splat(!SIGN))
}

/// Returns the fraction with the other sign.
#[inline(always)]
pub(super) fn negate<S: Wide>(x: S) -> S {
    x.xor(S::splat(SIGN))
}

/// Returns -1, 0 or 1.
#[inline(always)]
pub(super) fn sign<S: Wide>(x: S) -> S {
    let one = S::float(1.0);
    S::float(0.0)
        .less(x)
        .and(one)
        .or(x.less(S::float(0.0)).and(S::float(-1.0)))
}

/// Turns fractions into whole numbers with a sign, the nearest ones that
/// exist.
#[inline(always)]
pub(super) fn to_int<S: Wide>(x: S) -> S {
    let is_large = S::float(2_147_483_648.0).less_equal(x);
    x.to_int_raw().xor(is_large).and(x.equal(x))
}

/// Turns fractions into whole numbers without a sign, the nearest ones that
/// exist.
#[inline(always)]
pub(super) fn to_uint<S: Wide>(x: S) -> S {
    let half = S::float(2_147_483_648.0);
    let x = x.max(S::float(0.0));
    let is_upper = half.less_equal(x);
    let lower = x.sub(is_upper.and(half)).to_int_raw();
    let is_large = S::float(4_294_967_296.0).less_equal(x);
    lower.xor(is_upper.and(S::splat(SIGN))).or(is_large)
}

/// Turns whole numbers without a sign into fractions.
#[inline(always)]
pub(super) fn from_uint<S: Wide>(x: S) -> S {
    let high = x
        .shift_down(S::splat(16))
        .int_to_float()
        .mul(S::float(65536.0));
    high.add(x.and(S::splat(0xffff)).int_to_float())
}

/// Returns the sine of what is left of an angle.
#[inline(always)]
fn sine_part<S: Wide>(rest: S) -> S {
    let square = rest.mul(rest);
    let sum = polynomial(
        square,
        [
            2.832_765_6e-6,
            -1.985_307_5e-4,
            0.008_333_379,
            -0.166_666_67,
        ],
    );
    sum.mul(square).mul(rest).add(rest)
}

/// Returns the cosine of what is left of an angle.
#[inline(always)]
fn cosine_part<S: Wide>(rest: S) -> S {
    let square = rest.mul(rest);
    let sum = polynomial(square, [2.443_232_7e-5, -0.001_388_731, 0.041_666_646]);
    let half = square.mul(S::float(0.5));
    let one = S::float(1.0).sub(half);
    let lost = S::float(1.0).sub(one).sub(half);
    one.add(sum.mul(square).mul(square).add(lost))
}

/// Returns the sine of an angle that was split into quarters.
#[inline(always)]
fn sine_of<S: Wide>(rest: S, count: S) -> S {
    let is_odd = count.shift_left(S::splat(31));
    let value = is_odd.select(cosine_part(rest), sine_part(rest));
    value.xor(count.and(S::splat(2)).shift_left(S::splat(30)))
}

/// Returns sines.
#[inline(always)]
pub(super) fn sin<S: Wide>(x: S) -> S {
    let (rest, count) = x.quarters();
    sine_of(rest, count)
}

/// Returns cosines.
#[inline(always)]
pub(super) fn cos<S: Wide>(x: S) -> S {
    let (rest, count) = x.quarters();
    sine_of(rest, count.add_int(S::splat(1)))
}

/// Returns tangents.
#[inline(always)]
pub(super) fn tan<S: Wide>(x: S) -> S {
    let (rest, count) = x.quarters();
    let is_odd = count.shift_left(S::splat(31));
    let (sine, cosine) = (sine_part(rest), cosine_part(rest));
    let above = is_odd.select(negate(cosine), sine);
    above.div(is_odd.select(sine, cosine))
}

/// Returns the arc sine for up to a half.
#[inline(always)]
fn arc_sine_part<S: Wide>(x: S) -> S {
    let square = x.mul(x);
    let coefficients = [
        0.042_158_306,
        0.024_184_778,
        0.045_469_15,
        0.074_953_094,
        0.166_667_52,
    ];
    polynomial(square, coefficients).mul(square).mul(x).add(x)
}

/// Returns arc sines.
#[inline(always)]
pub(super) fn asin<S: Wide>(x: S) -> S {
    let size = abs(x);
    let half = S::float(0.5);
    let is_large = half.less(size);
    let root = S::float(1.0).sub(size).mul(half).sqrt();
    let part = arc_sine_part(is_large.select(root, size));
    let large = S::float(FRAC_PI_2).sub(part.add(part));
    is_large.select(large, part).or(x.and(S::splat(SIGN)))
}

/// Returns arc cosines.
#[inline(always)]
pub(super) fn acos<S: Wide>(x: S) -> S {
    let size = abs(x);
    let half = S::float(0.5);
    let is_large = half.less(size);
    let root = S::float(1.0).sub(size).mul(half).sqrt();
    let part = arc_sine_part(is_large.select(root, x));
    let double = part.add(part);
    let is_negative = x.less(S::float(0.0));
    let large = is_negative.select(S::float(PI).sub(double), double);
    is_large.select(large, S::float(FRAC_PI_2).sub(part))
}

/// Returns the arc tangent from 0 to 1.
#[inline(always)]
fn arc_tangent_part<S: Wide>(x: S) -> S {
    let square = x.mul(x);
    let coefficients = [
        0.002_919_76,
        -0.016_364_245,
        0.043_205_976,
        -0.075_517_29,
        0.106_657_86,
        -0.142_110_03,
        0.199_937_67,
        -0.333_331_53,
    ];
    polynomial(square, coefficients).mul(square).mul(x).add(x)
}

/// Returns arc tangents.
#[inline(always)]
pub(super) fn atan<S: Wide>(x: S) -> S {
    let size = abs(x);
    let one = S::float(1.0);
    let is_large = one.less(size);
    let part = arc_tangent_part(is_large.select(one, size).div(is_large.select(size, one)));
    let value = is_large.select(S::float(FRAC_PI_2).sub(part), part);
    value.or(x.and(S::splat(SIGN)))
}

/// Returns the angles of points.
#[inline(always)]
pub(super) fn atan2<S: Wide>(y: S, x: S) -> S {
    let (high, wide) = (abs(y), abs(x));
    let is_steep = wide.less(high);
    let below = is_steep.select(high, wide).max(S::float(f32::MIN_POSITIVE));
    let part = arc_tangent_part(is_steep.select(wide, high).div(below));
    let value = is_steep.select(S::float(FRAC_PI_2).sub(part), part);
    let value = x.less(S::float(0.0)).select(S::float(PI).sub(value), value);
    value.or(y.and(S::splat(SIGN)))
}

/// Multiplies with a power of two whose whole exponent is given as a fraction
/// from -252 to 254.
#[inline(always)]
fn scale<S: Wide>(x: S, exponent: S) -> S {
    let exponent = exponent.to_int_raw();
    let half = exponent.shift_right(S::splat(1));
    let power = |by: S| by.add_int(S::splat(127)).shift_left(S::splat(23));
    x.mul(power(half)).mul(power(exponent.sub_int(half)))
}

/// Returns powers of two.
#[inline(always)]
pub(super) fn exp2<S: Wide>(x: S) -> S {
    let x = S::float(-160.0).max(S::float(160.0).min(x));
    let whole = x.round();
    let rest = x.sub(whole);
    let coefficients = [
        1.532_646_3e-4,
        0.001_339_080_6,
        0.009_618_506,
        0.055_503_6,
        0.240_226_48,
        LN_2,
        1.0,
    ];
    scale(polynomial(rest, coefficients), whole)
}

/// Returns powers of e.
#[inline(always)]
pub(super) fn exp<S: Wide>(x: S) -> S {
    let x = S::float(-110.0).max(S::float(110.0).min(x));
    let whole = x.mul(S::float(LOG2_E)).round();
    let rest = x
        .sub(whole.mul(S::float(0.693_359_4)))
        .sub(whole.mul(S::float(-2.121_944_4e-4)));
    let coefficients = [
        0.001_382_147_8,
        0.008_368_663,
        0.041_668_255,
        0.166_665_21,
        0.499_999_94,
        1.0,
        1.0,
    ];
    scale(polynomial(rest, coefficients), whole)
}

/// Returns what whole numbers are divided by: a number of ones instead of 0.
#[inline(always)]
pub(super) fn divisor<S: Wide>(by: S) -> S {
    by.or(by.equal_int(S::splat(0)))
}

/// Returns logarithms to the base of two of numbers without their sign, and
/// `of_zero` for 0.
#[inline(always)]
fn log2_or<S: Wide>(x: S, of_zero: f32) -> S {
    let x = abs(x);
    let is_tiny = x.less(S::float(f32::MIN_POSITIVE));
    let scaled = is_tiny.select(x.mul(S::float(8_388_608.0)), x);
    let start = S::splat(0x3f35_04f3);
    let bits = scaled.sub_int(start);
    let exponent = bits.shift_right(S::splat(23));
    let rest = bits
        .and(S::splat(0x7f_ffff))
        .add_int(start)
        .sub(S::float(1.0));
    let coefficients = [
        0.125_843_42,
        -0.206_787_47,
        0.215_480_76,
        -0.239_014_85,
        0.287_953_5,
        -0.360_700_58,
        0.480_908_96,
        -0.721_347_4,
        LOG2_E,
    ];
    let exponent = exponent.int_to_float().sub(is_tiny.and(S::float(23.0)));
    let value = polynomial(rest, coefficients).mul(rest).add(exponent);
    let value = x.equal(S::float(f32::INFINITY)).select(x, value);
    let special = x
        .equal(S::float(0.0))
        .select(S::float(of_zero), S::float(f32::NAN));
    S::float(0.0).less(x).select(value, special)
}

/// Returns logarithms to the base of two of numbers without their sign.
#[inline(always)]
pub(super) fn log2<S: Wide>(x: S) -> S {
    log2_or(x, f32::NEG_INFINITY)
}

/// Returns natural logarithms of numbers without their sign.
#[inline(always)]
pub(super) fn log<S: Wide>(x: S) -> S {
    log2(x).mul(S::float(LN_2))
}

/// Raises numbers without their sign to a power.
#[inline(always)]
pub(super) fn pow<S: Wide>(x: S, y: S) -> S {
    exp2(log2_or(x, f32::MIN).mul(y))
}

/// Turns a fraction into one of 16 bits, rounded to the nearest.
pub(super) fn to_half(bits: u32) -> u32 {
    let sign = bits >> 16 & 0x8000;
    let size = bits & !SIGN;
    if size > 0x7f80_0000 {
        return sign | 0x7e00;
    }
    if size >= 0x477f_f000 {
        return sign | 0x7c00;
    }
    let (fraction, shift) = if size >= 0x3880_0000 {
        (size - 0x3800_0000, 13)
    } else {
        let shift = 126 - (size >> 23).min(126);
        if shift > 24 {
            return sign;
        }
        (size & 0x7f_ffff | 0x80_0000, shift)
    };
    let kept = fraction >> shift;
    let lost = fraction & ((1 << shift) - 1);
    let half = 1 << (shift - 1);
    sign | (kept + u32::from(lost > half || lost == half && kept & 1 == 1))
}

/// Turns a fraction of 16 bits into one of 32.
#[expect(clippy::cast_precision_loss, reason = "the number is small")]
pub(super) fn from_half(bits: u32) -> u32 {
    let sign = (bits & 0x8000) << 16;
    let size = bits & 0x7fff;
    match size >> 10 {
        0 => sign | (size as f32 / 16_777_216.0).to_bits(),
        31 => sign | 0x7f80_0000 | (size & 0x3ff) << 13,
        _ => sign | ((size << 13) + 0x3800_0000),
    }
}
