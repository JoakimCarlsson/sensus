//! Turning the coefficients of JPEG blocks into samples, with the arithmetic of
//! the slow whole-number transform of libjpeg.

use crate::wide;

/// Defines the transform on top of the functions of a module that work on eight
/// numbers at once.
macro_rules! transform {
    ($(#[$mark:meta])*) => {
        /// Turns the coefficients of all blocks into samples.
        $(#[$mark])*
        pub fn all(blocks: &[[i16; 64]], table: &[u16; 64], out: &mut [u8], stride: usize) {
            for (at, block) in blocks.iter().enumerate() {
                let to = at / (stride / 8) * 8 * stride + at % (stride / 8) * 8;
                one(block, table, &mut out[to..], stride);
            }
        }

        /// Turns coefficients into eight rows of samples.
        $(#[$mark])*
        #[inline]
        fn one(block: &[i16; 64], table: &[u16; 64], out: &mut [u8], stride: usize) {
            if block[1..].iter().fold(0, |all, value| all | value) == 0 {
                let value = i32::from(block[0]).wrapping_mul(i32::from(table[0]));
                let sample = (((value << 2) + 16 >> 5) + 128).clamp(0, 255) as u8;
                for y in 0..8 {
                    out[y * stride..y * stride + 8].fill(sample);
                }
                return;
            }
            let mut own = [[0i32; 8]; 8];
            let places = own.as_flattened_mut().iter_mut();
            for ((place, value), by) in places.zip(block).zip(table) {
                *place = i32::from(*value).wrapping_mul(i32::from(*by));
            }
            let rows = turn(waves(turn(waves(load(&own), 11)), 18));
            for (y, row) in numbers(rows).iter().enumerate() {
                let places = &mut out[y * stride..y * stride + 8];
                for (place, value) in places.iter_mut().zip(row) {
                    *place = (value + 128).clamp(0, 255) as u8;
                }
            }
        }

        /// Adds up the waves of eight coefficients, for eight places at once, and
        /// cuts bits off the results.
        $(#[$mark])*
        #[inline]
        fn waves(own: [Lanes; 8], shift: i32) -> [Lanes; 8] {
            let shared = mul(add(own[2], own[6]), 4433);
            let two = add(shared, mul(own[6], -15137));
            let three = add(shared, mul(own[2], 6270));
            let zero = begin(add(own[0], own[4]), shift);
            let one = begin(sub(own[0], own[4]), shift);
            let even = [add(zero, three), add(one, two), sub(one, two), sub(zero, three)];
            let (a, b, c, d) = (own[7], own[5], own[3], own[1]);
            let (z3, z4) = (add(a, c), add(b, d));
            let z5 = mul(add(z3, z4), 9633);
            let (z1, z2) = (mul(add(a, d), -7373), mul(add(b, c), -20995));
            let z3 = add(mul(z3, -16069), z5);
            let z4 = add(mul(z4, -3196), z5);
            let odd = [
                add(add(mul(d, 12299), z1), z4),
                add(add(mul(c, 25172), z2), z3),
                add(add(mul(b, 16819), z2), z4),
                add(add(mul(a, 2446), z1), z3),
            ];
            [
                cut(add(even[0], odd[0]), shift),
                cut(add(even[1], odd[1]), shift),
                cut(add(even[2], odd[2]), shift),
                cut(add(even[3], odd[3]), shift),
                cut(sub(even[3], odd[3]), shift),
                cut(sub(even[2], odd[2]), shift),
                cut(sub(even[1], odd[1]), shift),
                cut(sub(even[0], odd[0]), shift),
            ]
        }
    };
}

/// For all processors.
mod plain {
    /// Eight numbers.
    type Lanes = [i32; 8];

    /// Gets rows ready.
    fn load(rows: &[[i32; 8]; 8]) -> [Lanes; 8] {
        *rows
    }

    /// Returns the numbers of rows.
    fn numbers(rows: [Lanes; 8]) -> [[i32; 8]; 8] {
        rows
    }

    /// Swaps rows and columns.
    fn turn(rows: [Lanes; 8]) -> [Lanes; 8] {
        std::array::from_fn(|y| std::array::from_fn(|x| rows[x][y]))
    }

    /// Adds numbers.
    fn add(a: Lanes, b: Lanes) -> Lanes {
        std::array::from_fn(|at| a[at].wrapping_add(b[at]))
    }

    /// Subtracts numbers.
    fn sub(a: Lanes, b: Lanes) -> Lanes {
        std::array::from_fn(|at| a[at].wrapping_sub(b[at]))
    }

    /// Multiplies all numbers with one.
    fn mul(a: Lanes, by: i32) -> Lanes {
        a.map(|value| value.wrapping_mul(by))
    }

    /// Scales numbers and adds what makes [`cut`] round.
    fn begin(a: Lanes, shift: i32) -> Lanes {
        a.map(|value| (value << 13).wrapping_add(1 << (shift - 1)))
    }

    /// Cuts bits off numbers.
    fn cut(a: Lanes, shift: i32) -> Lanes {
        a.map(|value| value >> shift)
    }

    transform!();
}

/// For processors with AVX2.
#[cfg(target_arch = "x86_64")]
mod quick {
    use std::arch::x86_64::{
        __m256i, _mm_cvtsi32_si128, _mm256_add_epi32, _mm256_loadu_si256, _mm256_mullo_epi32,
        _mm256_permute2x128_si256, _mm256_set1_epi32, _mm256_slli_epi32, _mm256_sra_epi32,
        _mm256_storeu_si256, _mm256_sub_epi32, _mm256_unpackhi_epi32, _mm256_unpackhi_epi64,
        _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
    };

    /// Eight numbers.
    type Lanes = __m256i;

    /// Gets rows ready.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn load(rows: &[[i32; 8]; 8]) -> [Lanes; 8] {
        let mut out = [_mm256_set1_epi32(0); 8];
        for (place, row) in out.iter_mut().zip(rows) {
            *place = unsafe { _mm256_loadu_si256(row.as_ptr().cast()) };
        }
        out
    }

    /// Returns the numbers of rows.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn numbers(rows: [Lanes; 8]) -> [[i32; 8]; 8] {
        let mut out = [[0; 8]; 8];
        for (place, row) in out.iter_mut().zip(rows) {
            unsafe { _mm256_storeu_si256(place.as_mut_ptr().cast(), row) };
        }
        out
    }

    /// Swaps rows and columns.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn turn(rows: [Lanes; 8]) -> [Lanes; 8] {
        let [a, b, c, d, e, f, g, h] = rows;
        let (ab, ab2) = (_mm256_unpacklo_epi32(a, b), _mm256_unpackhi_epi32(a, b));
        let (cd, cd2) = (_mm256_unpacklo_epi32(c, d), _mm256_unpackhi_epi32(c, d));
        let (ef, ef2) = (_mm256_unpacklo_epi32(e, f), _mm256_unpackhi_epi32(e, f));
        let (gh, gh2) = (_mm256_unpacklo_epi32(g, h), _mm256_unpackhi_epi32(g, h));
        let (upper0, lower0) = (_mm256_unpacklo_epi64(ab, cd), _mm256_unpacklo_epi64(ef, gh));
        let (upper1, lower1) = (_mm256_unpackhi_epi64(ab, cd), _mm256_unpackhi_epi64(ef, gh));
        let (upper2, lower2) = (
            _mm256_unpacklo_epi64(ab2, cd2),
            _mm256_unpacklo_epi64(ef2, gh2),
        );
        let (upper3, lower3) = (
            _mm256_unpackhi_epi64(ab2, cd2),
            _mm256_unpackhi_epi64(ef2, gh2),
        );
        [
            _mm256_permute2x128_si256::<0x20>(upper0, lower0),
            _mm256_permute2x128_si256::<0x20>(upper1, lower1),
            _mm256_permute2x128_si256::<0x20>(upper2, lower2),
            _mm256_permute2x128_si256::<0x20>(upper3, lower3),
            _mm256_permute2x128_si256::<0x31>(upper0, lower0),
            _mm256_permute2x128_si256::<0x31>(upper1, lower1),
            _mm256_permute2x128_si256::<0x31>(upper2, lower2),
            _mm256_permute2x128_si256::<0x31>(upper3, lower3),
        ]
    }

    /// Adds numbers.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn add(a: Lanes, b: Lanes) -> Lanes {
        _mm256_add_epi32(a, b)
    }

    /// Subtracts numbers.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn sub(a: Lanes, b: Lanes) -> Lanes {
        _mm256_sub_epi32(a, b)
    }

    /// Multiplies all numbers with one.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn mul(a: Lanes, by: i32) -> Lanes {
        _mm256_mullo_epi32(a, _mm256_set1_epi32(by))
    }

    /// Scales numbers and adds what makes [`cut`] round.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn begin(a: Lanes, shift: i32) -> Lanes {
        add(
            _mm256_slli_epi32::<13>(a),
            _mm256_set1_epi32(1 << (shift - 1)),
        )
    }

    /// Cuts bits off numbers.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn cut(a: Lanes, shift: i32) -> Lanes {
        _mm256_sra_epi32(a, _mm_cvtsi32_si128(shift))
    }

    transform!(#[target_feature(enable = "avx2")]);
}

/// Turns the coefficients of all blocks into rows of samples of a length.
pub fn transform(blocks: &[[i16; 64]], table: &[u16; 64], out: &mut [u8], stride: usize) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        return unsafe { quick::all(blocks, table, out, stride) };
    }
    plain::all(blocks, table, out, stride);
}

/// The cosines of the first nine sixteenths of a half turn.
const COSINES: [f32; 9] = [
    1.0,
    0.980_785_25,
    0.923_879_5,
    0.831_469_6,
    0.707_106_77,
    0.555_570_24,
    0.382_683_43,
    0.195_090_32,
    0.0,
];

/// Returns the cosine of some sixteenths of a half turn.
fn cosine(sixteenths: usize) -> f32 {
    match sixteenths % 32 {
        at @ 0..=8 => COSINES[at],
        at @ 9..=16 => -COSINES[16 - at],
        at @ 17..=24 => -COSINES[at - 16],
        at => COSINES[32 - at],
    }
}

/// Returns by how much each of eight waves adds to `N` samples, each of which
/// is the average of the `8 / N` samples it stands for.
fn averages<const N: usize>() -> [[f32; N]; 8] {
    let count = 8 / N;
    std::array::from_fn(|wave| {
        let scale = if wave == 0 { COSINES[4] } else { 1.0 } / 2.0;
        std::array::from_fn(|sample| {
            let places = sample * count..(sample + 1) * count;
            let sum: f32 = places.map(|x| cosine((2 * x + 1) * wave)).sum();
            sum / count as f32 * scale
        })
    })
}

/// Turns the coefficients of all blocks into `N` rows of `N` samples each.
#[inline(always)]
fn shrink<const N: usize>(blocks: &[[i16; 64]], table: &[u16; 64], out: &mut [u8], stride: usize) {
    let shares = averages::<N>();
    for (at, block) in blocks.iter().enumerate() {
        let to = at / (stride / N) * N * stride + at % (stride / N) * N;
        let mut down = [[0.0f32; 8]; N];
        let rows = block
            .as_chunks::<8>()
            .0
            .iter()
            .zip(table.as_chunks::<8>().0);
        for ((row, by), shares) in rows.zip(&shares) {
            let own: [f32; 8] = std::array::from_fn(|x| f32::from(row[x]) * f32::from(by[x]));
            for (line, share) in down.iter_mut().zip(shares) {
                for (sum, value) in line.iter_mut().zip(&own) {
                    *sum += value * share;
                }
            }
        }
        for (y, line) in down.iter().enumerate() {
            let mut sums = [128.5f32; N];
            for (value, shares) in line.iter().zip(&shares) {
                for (sum, share) in sums.iter_mut().zip(shares) {
                    *sum += value * share;
                }
            }
            out[to + y * stride..][..N].copy_from_slice(&sums.map(|sum| sum as u8));
        }
    }
}

/// Does what [`transform`] does, but each sample is the average of `1 << shift`
/// samples across and down.
pub fn transform_small(
    blocks: &[[i16; 64]],
    table: &[u16; 64],
    out: &mut [u8],
    stride: usize,
    shift: u32,
) {
    wide(
        #[inline(always)]
        || match shift {
            0 => transform(blocks, table, out, stride),
            1 => shrink::<4>(blocks, table, out, stride),
            2 => shrink::<2>(blocks, table, out, stride),
            _ => shrink::<1>(blocks, table, out, stride),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::{plain, transform, transform_small};

    /// Returns blocks with coefficients made by chance and what they are
    /// multiplied with.
    fn blocks(most: i16) -> (Vec<[i16; 64]>, [u16; 64]) {
        let mut blocks = vec![[0i16; 64]; 32];
        let mut state = 1u32;
        for (at, value) in blocks.as_flattened_mut().iter_mut().enumerate() {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            if state >> 28 > at as u32 / 64 / 2 {
                *value = (state >> 16) as i16 % most;
            }
        }
        (blocks, std::array::from_fn(|at| at as u16 / 4 + 1))
    }

    #[test]
    fn both_ways_give_the_same() {
        let (blocks, table) = blocks(200);
        let (mut one, mut other) = (vec![0; 32 * 64], vec![0; 32 * 64]);
        plain::all(&blocks, &table, &mut one, 64);
        transform(&blocks, &table, &mut other, 64);
        assert_eq!(one, other);
    }

    #[test]
    fn small_samples_are_averages() {
        let (blocks, table) = blocks(3);
        let mut whole = vec![0; 32 * 64];
        transform(&blocks, &table, &mut whole, 64);
        for shift in 1..=3 {
            let (count, stride) = (1 << shift, 64 >> shift);
            let mut small = vec![0; 32 * 64 >> (2 * shift)];
            transform_small(&blocks, &table, &mut small, stride, shift);
            for (at, sample) in small.iter().enumerate() {
                let from = at / stride * count * 64 + at % stride * count;
                let square = (0..count * count).map(|n| whole[from + n / count * 64 + n % count]);
                let sum: usize = square.map(usize::from).sum();
                let far = sum as f32 / (count * count) as f32 - f32::from(*sample);
                assert!(far.abs() <= 1.5, "{shift} {at} {far}");
            }
        }
    }
}
