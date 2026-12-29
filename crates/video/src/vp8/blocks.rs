//! What reading and writing blocks of VP8 have in common.

use super::tables::{FIRST_STEPS, STEPS};
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// Which chances a coefficient has, by where it is.
pub const BANDS: [u8; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
/// Where the coefficients of a block go, in the order they are written.
pub const ORDER: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
/// The least value and the chances of the bits of large coefficients.
pub const LARGE: [(i32, &[u8]); 6] = [
    (5, &[159]),
    (7, &[165, 145]),
    (11, &[173, 148, 140]),
    (19, &[176, 155, 140, 135]),
    (35, &[180, 157, 141, 134, 130]),
    (67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129]),
];

/// Predicts the mean of the neighbors.
pub const DC: u8 = 0;
/// Predicts from the slope between the neighbors.
pub const TM: u8 = 1;
/// Predicts from above.
pub const VE: u8 = 2;
/// Predicts from the left.
pub const HE: u8 = 3;

/// What samples above the picture are.
pub(super) const ABOVE: u8 = 127;
/// What samples to the left of the picture are.
const BESIDE: u8 = 129;

/// What coefficients of a segment are multiplied with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Steps {
    /// Those of brightness.
    pub bright: [i32; 2],
    /// Those of the means of brightness.
    pub means: [i32; 2],
    /// Those of color differences.
    pub tint: [i32; 2],
}

impl Steps {
    /// Returns those of a coarseness from 0 to 127, to which gaps are added.
    pub fn at(own: i32, gaps: [i32; 5]) -> Steps {
        let at = |gap: i32| (own + gap).clamp(0, 127) as usize;
        let first = |gap: i32| i32::from(FIRST_STEPS[at(gap)]);
        let other = |gap: i32| i32::from(STEPS[at(gap)]);
        Steps {
            bright: [first(gaps[0]), other(0)],
            means: [first(gaps[1]) * 2, (other(gaps[2]) * 155 / 100).max(8)],
            tint: [first(gaps[3]).min(132), other(gaps[4])],
        }
    }
}

/// The samples around a square.
struct Around {
    /// Those above.
    above: [u8; 16],
    /// Those to the left.
    left: [u8; 16],
    /// The one above to the left.
    corner: u8,
}

impl Around {
    /// Takes the samples around a square of a plane.
    #[inline(always)]
    fn of(samples: &[u8], stride: usize, (x, y): (usize, usize), size: usize) -> Around {
        let at = y * stride + x;
        let mut out = Around {
            above: [ABOVE; 16],
            left: [BESIDE; 16],
            corner: if y == 0 { ABOVE } else { BESIDE },
        };
        if y > 0 {
            out.above[..size].copy_from_slice(&samples[at - stride..][..size]);
        }
        if x > 0 {
            for (row, own) in out.left[..size].iter_mut().enumerate() {
                *own = samples[at + row * stride - 1];
            }
            if y > 0 {
                out.corner = samples[at - stride - 1];
            }
        }
        out
    }

    /// Predicts a square from the slope between its neighbors.
    #[inline(always)]
    fn slope(&self, samples: &mut [u8], stride: usize, at: usize, size: usize) {
        for row in 0..size {
            let base = i16::from(self.left[row]) - i16::from(self.corner);
            let places = &mut samples[at + row * stride..][..size];
            for (place, above) in places.iter_mut().zip(&self.above) {
                *place = (base + i16::from(*above)).clamp(0, 255) as u8;
            }
        }
    }
}

/// Predicts a square of 8 or 16 samples from its neighbors.
pub fn predict(samples: &mut [u8], stride: usize, (x, y): (usize, usize), size: usize, mode: u8) {
    let around = Around::of(samples, stride, (x, y), size);
    let at = y * stride + x;
    let rows = |samples: &mut [u8], own: &dyn Fn(usize, &mut [u8])| {
        for row in 0..size {
            own(row, &mut samples[at + row * stride..][..size]);
        }
    };
    match mode {
        DC => {
            let sum = |own: &[u8]| own[..size].iter().map(|it| u32::from(*it)).sum::<u32>();
            let (top, left) = (sum(&around.above), sum(&around.left));
            let half = size as u32 / 2;
            let shift = size.trailing_zeros();
            let mean = match (x > 0, y > 0) {
                (true, true) => (top + left + size as u32) >> (shift + 1),
                (true, false) => (left + half) >> shift,
                (false, true) => (top + half) >> shift,
                (false, false) => 128,
            };
            rows(samples, &|_, place| place.fill(mean as u8));
        }
        VE => rows(samples, &|_, place| {
            place.copy_from_slice(&around.above[..size]);
        }),
        HE => rows(samples, &|row, place| place.fill(around.left[row])),
        _ => around.slope(samples, stride, at, size),
    }
}

/// Predicts a small block. `right` are the four samples above to the right of
/// it.
pub(super) fn predict_small(
    samples: &mut [u8],
    stride: usize,
    (x, y): (usize, usize),
    mode: u8,
    right: [u8; 4],
) {
    let around = Around::of(samples, stride, (x, y), 4);
    let start = y * stride + x;
    if mode == TM {
        return around.slope(samples, stride, start, 4);
    }
    let mut edge = [0u32; 13];
    for at in 0..4 {
        edge[3 - at] = around.left[at].into();
        edge[5 + at] = around.above[at].into();
        edge[9 + at] = right[at].into();
    }
    edge[4] = around.corner.into();
    let two = |at: usize| (edge[at] + edge[at + 1] + 1) >> 1;
    let three = |a: usize, b: usize, c: usize| (edge[a] + edge[b] * 2 + edge[c] + 2) >> 2;
    let next = |at: usize| three(at, at + 1, at + 2);
    let own: [[u32; 4]; 4] = match mode {
        DC => {
            let sum: u32 = edge[..4].iter().chain(&edge[5..9]).sum();
            [[(sum + 4) >> 3; 4]; 4]
        }
        VE => [[next(4), next(5), next(6), next(7)]; 4],
        HE => [
            [next(2); 4],
            [next(1); 4],
            [next(0); 4],
            [three(1, 0, 0); 4],
        ],
        4 => std::array::from_fn(|y| {
            std::array::from_fn(|x| three(5 + x + y, 6 + x + y, (7 + x + y).min(12)))
        }),
        5 => std::array::from_fn(|y| std::array::from_fn(|x| next(3 + x - y))),
        6 => [
            [two(4), two(5), two(6), two(7)],
            [next(3), next(4), next(5), next(6)],
            [next(2), two(4), two(5), two(6)],
            [next(1), next(3), next(4), next(5)],
        ],
        7 => [
            [two(5), two(6), two(7), two(8)],
            [next(5), next(6), next(7), next(8)],
            [two(6), two(7), two(8), next(9)],
            [next(6), next(7), next(8), next(10)],
        ],
        8 => [
            [two(3), next(3), next(4), next(5)],
            [two(2), next(2), two(3), next(3)],
            [two(1), next(1), two(2), next(2)],
            [two(0), next(0), two(1), next(1)],
        ],
        _ => {
            let last = edge[0];
            [
                [two(2), next(1), two(1), next(0)],
                [two(1), next(0), two(0), three(1, 0, 0)],
                [two(0), three(1, 0, 0), last, last],
                [last; 4],
            ]
        }
    };
    for (row, values) in own.iter().enumerate() {
        let places = &mut samples[start + row * stride..][..4];
        for (place, value) in places.iter_mut().zip(values) {
            *place = *value as u8;
        }
    }
}

/// Turns four frequencies of four rows back, which lie in the low halves.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn turn(own: [__m128i; 4], round: __m128i) -> [__m128i; 4] {
    unsafe {
        let one = |own: __m128i| _mm_add_epi16(_mm_mulhi_epi16(own, _mm_set1_epi16(20091)), own);
        let factor = _mm_set1_epi16(35468u16 as i16);
        let two = |own: __m128i| _mm_add_epi16(_mm_mulhi_epi16(own, factor), own);
        let first = _mm_add_epi16(own[0], round);
        let (a, b) = (_mm_add_epi16(first, own[2]), _mm_sub_epi16(first, own[2]));
        let c = _mm_sub_epi16(two(own[1]), one(own[3]));
        let d = _mm_add_epi16(one(own[1]), two(own[3]));
        [
            _mm_add_epi16(a, d),
            _mm_add_epi16(b, c),
            _mm_sub_epi16(b, c),
            _mm_sub_epi16(a, d),
        ]
    }
}

/// Swaps rows and columns of four by four numbers in the low halves.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn swap([a, b, c, d]: [__m128i; 4]) -> [__m128i; 4] {
    unsafe {
        let (first, last) = (_mm_unpacklo_epi16(a, b), _mm_unpacklo_epi16(c, d));
        let (top, bottom) = (
            _mm_unpacklo_epi32(first, last),
            _mm_unpackhi_epi32(first, last),
        );
        [
            top,
            _mm_unpackhi_epi64(top, top),
            bottom,
            _mm_unpackhi_epi64(bottom, bottom),
        ]
    }
}

/// Adds what a small block differs from its prediction, which is given as its
/// frequencies.
#[cfg(target_arch = "x86_64")]
#[inline]
pub fn add(samples: &mut [u8], stride: usize, at: usize, own: &[i16; 16]) {
    unsafe {
        let rows = std::array::from_fn(|row| _mm_loadl_epi64(own.as_ptr().add(row * 4).cast()));
        let middle = swap(turn(rows, _mm_setzero_si128()));
        let out = swap(turn(middle, _mm_set1_epi16(4)));
        for (row, own) in out.into_iter().enumerate() {
            put(samples, at + row * stride, _mm_srai_epi16::<3>(own));
        }
    }
}

/// Adds a small block that only has a mean.
#[cfg(target_arch = "x86_64")]
#[inline]
pub(super) fn add_mean(samples: &mut [u8], stride: usize, at: usize, mean: i16) {
    unsafe {
        let own = _mm_set1_epi16(((i32::from(mean) + 4) >> 3) as i16);
        for row in 0..4 {
            put(samples, at + row * stride, own);
        }
    }
}

/// Adds four numbers to samples.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn put(samples: &mut [u8], at: usize, own: __m128i) {
    let Some(place) = samples[at..].first_chunk_mut::<4>() else {
        return;
    };
    unsafe {
        let old = _mm_cvtsi32_si128(i32::from_le_bytes(*place));
        let old = _mm_unpacklo_epi8(old, _mm_setzero_si128());
        let new = _mm_add_epi16(old, own);
        *place = _mm_cvtsi128_si32(_mm_packus_epi16(new, new)).to_le_bytes();
    }
}

/// Turns four frequencies.
#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
fn turn([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    let one = |own: i32| own + (own * 20091 >> 16);
    let two = |own: i32| own * 35468 >> 16;
    let (e, f) = (a + c, a - c);
    let (g, h) = (two(b) - one(d), one(b) + two(d));
    [e + h, f + g, f - g, e - h]
}

/// Adds what a small block differs from its prediction, which is given as its
/// frequencies.
#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub fn add(samples: &mut [u8], stride: usize, at: usize, own: &[i16; 16]) {
    let mut middle = [[0; 4]; 4];
    for x in 0..4 {
        let column = turn(std::array::from_fn(|y| i32::from(own[y * 4 + x])));
        for (row, value) in middle.iter_mut().zip(column) {
            row[x] = value;
        }
    }
    for (y, [first, rest @ ..]) in middle.into_iter().enumerate() {
        let [a, b, c] = rest;
        let row = turn([first + 4, a, b, c]);
        put(samples, at + y * stride, row.map(|value| value >> 3));
    }
}

/// Adds a small block that only has a mean.
#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub(super) fn add_mean(samples: &mut [u8], stride: usize, at: usize, mean: i16) {
    for row in 0..4 {
        put(samples, at + row * stride, [(i32::from(mean) + 4) >> 3; 4]);
    }
}

/// Adds four numbers to samples.
#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
fn put(samples: &mut [u8], at: usize, own: [i32; 4]) {
    let Some(place) = samples[at..].first_chunk_mut::<4>() else {
        return;
    };
    for (sample, own) in place.iter_mut().zip(own) {
        *sample = (i32::from(*sample) + own).clamp(0, 255) as u8;
    }
}

/// Returns the means of all small blocks of a block of 16 by 16 samples from
/// their frequencies.
pub fn spread(means: &[i16; 16]) -> [i16; 16] {
    let means = means.map(i32::from);
    let mut middle = [0; 16];
    for x in 0..4 {
        let (a, b) = (means[x] + means[x + 12], means[x + 4] + means[x + 8]);
        let (c, d) = (means[x + 4] - means[x + 8], means[x] - means[x + 12]);
        (middle[x], middle[x + 8]) = (a + b, a - b);
        (middle[x + 4], middle[x + 12]) = (d + c, d - c);
    }
    let mut out = [0; 16];
    for (row, out) in middle
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0)
    {
        let (a, b) = (row[0] + 3 + row[3], row[1] + row[2]);
        let (c, d) = (row[1] - row[2], row[0] + 3 - row[3]);
        *out = [a + b, d + c, a - b, d - c].map(|value| (value >> 3) as i16);
    }
    out
}
