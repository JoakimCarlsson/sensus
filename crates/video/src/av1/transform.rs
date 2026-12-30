//! Turns coefficients back into differences of pixels.

use super::area::Area;
use super::coef::{Found, MOST};
use super::shape::Shape;
use super::tables::Direction;
use std::sync::LazyLock;

/// The cosines of 128ths of a half turn from 0 to 64, times 4096.
const COSINES: [i32; 65] = [
    4096, 4095, 4091, 4085, 4076, 4065, 4052, 4036, 4017, 3996, 3973, 3948, 3920, 3889, 3857, 3822,
    3784, 3745, 3703, 3659, 3612, 3564, 3513, 3461, 3406, 3349, 3290, 3229, 3166, 3102, 3035, 2967,
    2896, 2824, 2751, 2675, 2598, 2520, 2440, 2359, 2276, 2191, 2106, 2019, 1931, 1842, 1751, 1660,
    1567, 1474, 1380, 1285, 1189, 1092, 995, 897, 799, 700, 601, 501, 401, 301, 201, 101, 0,
];

/// Returns the cosine of an angle in 128ths of a half turn, times 4096.
fn cosine(angle: usize) -> i32 {
    match angle & 255 {
        angle @ ..=64 => COSINES[angle],
        angle @ 65..=128 => -COSINES[128 - angle],
        angle @ 129..=192 => -COSINES[angle - 128],
        angle => COSINES[256 - angle],
    }
}

/// A transform in one direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    /// The cosine transform.
    Cosine,
    /// The sine transform.
    Sine,
    /// The sine transform, with its results turned around.
    Turned,
    /// None but a factor.
    Same,
}

/// A transform in both directions, numbered as in the specification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Transform(pub u8);

impl Transform {
    /// The cosine transform in both directions.
    pub const COSINE: Transform = Transform(0);
    /// No transform in either direction.
    pub const SAME: Transform = Transform(9);

    /// Returns the transforms down and across.
    fn lines(self) -> (Line, Line) {
        use Line::{Cosine, Same, Sine, Turned};
        const DOWN: [Line; 16] = [
            Cosine, Sine, Cosine, Sine, Turned, Cosine, Turned, Sine, Turned, Same, Cosine, Same,
            Sine, Same, Turned, Same,
        ];
        const ACROSS: [Line; 16] = [
            Cosine, Cosine, Sine, Sine, Cosine, Turned, Turned, Turned, Sine, Same, Same, Cosine,
            Same, Sine, Same, Turned,
        ];
        let at = usize::from(self.0 & 15);
        (DOWN[at], ACROSS[at])
    }

    /// Returns in which direction it works, as far as the order of
    /// coefficients goes.
    pub fn direction(self) -> Direction {
        match self.0 {
            10 | 12 | 14 => Direction::Down,
            11 | 13 | 15 => Direction::Across,
            _ => Direction::Both,
        }
    }
}

/// A step of a transform. It works on two of 64 places.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// Turns both by an angle, given its cosine and sine.
    Turn(u8, u8, i16, i16),
    /// The same where the second is 0.
    TurnFirst(u8, u8, i16, i16),
    /// The same where the first is 0.
    TurnSecond(u8, u8, i16, i16),
    /// Puts the sum into the first and the difference into the second.
    Add(u8, u8),
    /// The same where the second is 0.
    AddFirst(u8, u8),
    /// The same where the first is 0.
    AddSecond(u8, u8),
}

/// The steps of a transform in one direction.
#[derive(Debug, Default)]
struct Program {
    /// The numbers it reads, and the places these are put to.
    inputs: Vec<(u8, u8)>,
    /// The steps.
    steps: Vec<Step>,
    /// The places of the results, and whether these are negative.
    outputs: Vec<(u8, bool)>,
}

/// Writes a program, following the specification.
struct Writer {
    /// What is written.
    program: Program,
    /// The places that stand for those of the specification.
    places: [u8; 64],
    /// Which places are not 0.
    is_set: [bool; 64],
}

impl Writer {
    /// Starts with numbers in some order, of which only the first `used` are
    /// not 0.
    fn new(order: impl Iterator<Item = usize>, used: usize) -> Writer {
        let mut own = Writer {
            program: Program::default(),
            places: std::array::from_fn(|at| at as u8),
            is_set: [false; 64],
        };
        for (at, from) in order.enumerate() {
            if from < used {
                own.program.inputs.push((from as u8, at as u8));
                own.is_set[at] = true;
            }
        }
        own
    }

    /// Turns two places by an angle and exchanges them if wanted, the
    /// function `B` of the specification.
    fn turn(&mut self, one: usize, other: usize, angle: usize, is_exchanged: bool) {
        let (first, second) = (self.places[one], self.places[other]);
        let (cos, sin) = (cosine(angle) as i16, cosine(angle + 192) as i16);
        let is_set = [first, second].map(|at| self.is_set[usize::from(at)]);
        let step = match is_set {
            [true, true] => Some(Step::Turn(first, second, cos, sin)),
            [true, false] => Some(Step::TurnFirst(first, second, cos, sin)),
            [false, true] => Some(Step::TurnSecond(first, second, cos, sin)),
            _ => None,
        };
        if let Some(step) = step {
            self.program.steps.push(step);
            self.is_set[usize::from(first)] = true;
            self.is_set[usize::from(second)] = true;
        }
        if is_exchanged {
            self.places.swap(one, other);
        }
    }

    /// Adds and subtracts two places, the function `H` of the specification.
    fn add(&mut self, one: usize, other: usize, is_exchanged: bool) {
        let (one, other) = if is_exchanged {
            (other, one)
        } else {
            (one, other)
        };
        let (first, second) = (self.places[one], self.places[other]);
        let is_set = [first, second].map(|at| self.is_set[usize::from(at)]);
        let step = match is_set {
            [true, true] => Step::Add(first, second),
            [true, false] => Step::AddFirst(first, second),
            [false, true] => Step::AddSecond(first, second),
            _ => return,
        };
        self.program.steps.push(step);
        self.is_set[usize::from(first)] = true;
        self.is_set[usize::from(second)] = true;
    }

    /// Ends with the results in some order.
    fn finish(mut self, outputs: impl Iterator<Item = (usize, bool)>) -> Program {
        let places = self.places;
        self.program.outputs = outputs
            .map(|(at, is_negative)| (places[at], is_negative))
            .collect();
        self.program
    }
}

/// Turns the order of the lowest bits of a number around.
fn reversed(bits: u32, number: usize) -> usize {
    number.reverse_bits() >> (usize::BITS - bits)
}

/// Writes the cosine transform of `1 << bits` numbers, of which only the
/// first `used` are not 0.
fn cosine_program(bits: u32, used: usize) -> Program {
    let count = 1 << bits;
    let own = &mut Writer::new((0..count).map(|at| reversed(bits, at)), used);
    if bits == 6 {
        for i in 0..16 {
            own.turn(32 + i, 63 - i, 63 - 4 * reversed(4, i), false);
        }
    }
    if bits >= 5 {
        for i in 0..8 {
            own.turn(16 + i, 31 - i, 6 + (reversed(3, 7 - i) << 3), false);
        }
    }
    if bits == 6 {
        for i in 0..16 {
            own.add(32 + i * 2, 33 + i * 2, i & 1 == 1);
        }
    }
    if bits >= 4 {
        for i in 0..4 {
            own.turn(8 + i, 15 - i, 12 + (reversed(2, 3 - i) << 4), false);
        }
    }
    if bits >= 5 {
        for i in 0..8 {
            own.add(16 + 2 * i, 17 + 2 * i, i & 1 == 1);
        }
    }
    if bits == 6 {
        for i in 0..4 {
            for j in 0..2 {
                let angle = 60 - 16 * reversed(2, i) + 64 * j;
                own.turn(62 - i * 4 - j, 33 + i * 4 + j, angle, true);
            }
        }
    }
    if bits >= 3 {
        for i in 0..2 {
            own.turn(4 + i, 7 - i, 56 - 32 * i, false);
        }
    }
    if bits >= 4 {
        for i in 0..4 {
            own.add(8 + 2 * i, 9 + 2 * i, i & 1 == 1);
        }
    }
    if bits >= 5 {
        for i in 0..2 {
            for j in 0..2 {
                let angle = 24 + (j << 6) + ((1 - i) << 5);
                own.turn(30 - 4 * i - j, 17 + 4 * i + j, angle, true);
            }
        }
    }
    if bits == 6 {
        for i in 0..8 {
            for j in 0..2 {
                own.add(32 + i * 4 + j, 35 + i * 4 - j, i & 1 == 1);
            }
        }
    }
    for i in 0..2 {
        own.turn(2 * i, 2 * i + 1, 32 + 16 * i, i == 0);
    }
    if bits >= 3 {
        for i in 0..2 {
            own.add(4 + 2 * i, 5 + 2 * i, i == 1);
        }
    }
    if bits >= 4 {
        for i in 0..2 {
            own.turn(14 - i, 9 + i, 48 + 64 * i, true);
        }
    }
    if bits >= 5 {
        for i in 0..4 {
            for j in 0..2 {
                own.add(16 + 4 * i + j, 19 + 4 * i - j, i & 1 == 1);
            }
        }
    }
    if bits == 6 {
        for i in 0..2 {
            for j in 0..4 {
                let angle = 56 - i * 32 + (j >> 1) * 64;
                own.turn(61 - i * 8 - j, 34 + i * 8 + j, angle, true);
            }
        }
    }
    for i in 0..2 {
        own.add(i, 3 - i, false);
    }
    if bits >= 3 {
        own.turn(6, 5, 32, true);
    }
    if bits >= 4 {
        for i in 0..2 {
            for j in 0..2 {
                own.add(8 + 4 * i + j, 11 + 4 * i - j, i == 1);
            }
        }
    }
    if bits >= 5 {
        for i in 0..4 {
            own.turn(29 - i, 18 + i, 48 + (i >> 1) * 64, true);
        }
    }
    if bits == 6 {
        for i in 0..4 {
            for j in 0..4 {
                own.add(32 + 8 * i + j, 39 + 8 * i - j, i & 1 == 1);
            }
        }
    }
    if bits >= 3 {
        for i in 0..4 {
            own.add(i, 7 - i, false);
        }
    }
    if bits >= 4 {
        for i in 0..2 {
            own.turn(13 - i, 10 + i, 32, true);
        }
    }
    if bits >= 5 {
        for i in 0..2 {
            for j in 0..4 {
                own.add(16 + i * 8 + j, 23 + i * 8 - j, i == 1);
            }
        }
    }
    if bits == 6 {
        for i in 0..8 {
            own.turn(59 - i, 36 + i, if i < 4 { 48 } else { 112 }, true);
        }
    }
    if bits >= 4 {
        for i in 0..8 {
            own.add(i, 15 - i, false);
        }
    }
    if bits >= 5 {
        for i in 0..4 {
            own.turn(27 - i, 20 + i, 32, true);
        }
    }
    if bits == 6 {
        for i in 0..8 {
            own.add(32 + i, 47 - i, false);
            own.add(48 + i, 63 - i, true);
        }
    }
    if bits >= 5 {
        for i in 0..16 {
            own.add(i, 31 - i, false);
        }
    }
    if bits == 6 {
        for i in 0..8 {
            own.turn(55 - i, 40 + i, 32, true);
        }
        for i in 0..32 {
            own.add(i, 63 - i, false);
        }
    }
    let own = std::mem::replace(own, Writer::new(std::iter::empty(), 0));
    own.finish((0..count).map(|at| (at, false)))
}

/// Writes the sine transform of 8 or 16 numbers, of which only the first
/// `used` are not 0.
fn sine_program(bits: u32, used: usize) -> Program {
    let count = 1usize << bits;
    let order = (0..count).map(|i| if i & 1 == 1 { i - 1 } else { count - i - 1 });
    let mut own = Writer::new(order, used);
    if bits == 3 {
        for i in 0..4 {
            own.turn(2 * i, 2 * i + 1, 60 - 16 * i, true);
        }
        for i in 0..4 {
            own.add(i, 4 + i, false);
        }
        for i in 0..2 {
            own.turn(4 + 3 * i, 5 + i, 48 - 32 * i, true);
        }
        for i in 0..2 {
            for j in 0..2 {
                own.add(4 * j + i, 2 + 4 * j + i, false);
            }
        }
        for i in 0..2 {
            own.turn(2 + 4 * i, 3 + 4 * i, 32, true);
        }
    } else {
        for i in 0..8 {
            own.turn(2 * i, 2 * i + 1, 62 - 8 * i, true);
        }
        for i in 0..8 {
            own.add(i, 8 + i, false);
        }
        for i in 0..2 {
            own.turn(8 + 2 * i, 9 + 2 * i, 56 - 32 * i, true);
            own.turn(13 + 2 * i, 12 + 2 * i, 8 + 32 * i, true);
        }
        for i in 0..4 {
            for j in 0..2 {
                own.add(8 * j + i, 4 + 8 * j + i, false);
            }
        }
        for i in 0..2 {
            for j in 0..2 {
                own.turn(4 + 8 * j + 3 * i, 5 + 8 * j + i, 48 - 32 * i, true);
            }
        }
        for i in 0..2 {
            for j in 0..4 {
                own.add(4 * j + i, 2 + 4 * j + i, false);
            }
        }
        for i in 0..4 {
            own.turn(2 + 4 * i, 3 + 4 * i, 32, true);
        }
    }
    own.finish((0..count).map(|i| {
        let bit = |at: usize| i >> at & 1;
        let (a, b, c, d) = (bit(3), bit(2) ^ bit(3), bit(1) ^ bit(2), bit(0) ^ bit(1));
        ((d << 3 | c << 2 | b << 1 | a) >> (4 - bits), i & 1 == 1)
    }))
}

/// The programs of cosine transforms, by the bits of their size less 2 and
/// the bits of how many numbers are not 0.
static COSINE_PROGRAMS: LazyLock<Vec<Vec<Program>>> = LazyLock::new(|| {
    let sizes = 2..=6;
    sizes
        .map(|bits| {
            (0..=bits)
                .map(|used| cosine_program(bits, 1 << used))
                .collect()
        })
        .collect()
});

/// The programs of sine transforms of 8 and 16 numbers.
static SINE_PROGRAMS: LazyLock<Vec<Vec<Program>>> = LazyLock::new(|| {
    let sizes = 3..=4;
    sizes
        .map(|bits| {
            (0..=bits)
                .map(|used| sine_program(bits, 1 << used))
                .collect()
        })
        .collect()
});

/// The least and largest number of a direction.
type Limits = (i32, i32);

/// What transforms compute with: 16 bits for samples of 8 bits, else 32. In
/// streams that follow the specification, nothing leaves 16 bits then.
trait Number: Copy {
    /// Nothing.
    const ZERO: Self;

    /// Returns the number with 32 bits.
    fn wide(self) -> i32;

    /// Makes the nearest number there is.
    fn narrow(value: i32) -> Self;

    /// Adds a number and stays within limits.
    fn plus(self, other: Self, limits: Limits) -> Self;

    /// Subtracts a number and stays within limits.
    fn minus(self, other: Self, limits: Limits) -> Self;

    /// Returns the nearest number within limits.
    fn within(self, limits: Limits) -> Self;

    /// Divides by a power of two and rounds.
    fn cut(self, shift: u32) -> Self;

    /// Multiplies two lines, adds the products and divides by 4096.
    #[inline(always)]
    fn mix<const L: usize>(one: &[Self; L], other: &[Self; L], by: [i16; 2]) -> [Self; L] {
        std::array::from_fn(|at| {
            let one = one[at].wide().wrapping_mul(by[0].into());
            let other = other[at].wide().wrapping_mul(by[1].into());
            Self::narrow(round(one.wrapping_add(other), 12))
        })
    }

    /// Weaves two lines into each other: their first halves, then the others.
    #[inline(always)]
    fn weave<const L: usize>(one: &[Self; L], other: &[Self; L]) -> [[Self; L]; 2] {
        std::array::from_fn(|half| {
            std::array::from_fn(|at| {
                let from = [one, other][at & 1];
                from[half * L / 2 + at / 2]
            })
        })
    }
}

impl Number for i32 {
    const ZERO: i32 = 0;

    #[inline(always)]
    fn wide(self) -> i32 {
        self
    }

    #[inline(always)]
    fn narrow(value: i32) -> i32 {
        value
    }

    #[inline(always)]
    fn plus(self, other: i32, (least, most): Limits) -> i32 {
        self.wrapping_add(other).clamp(least, most)
    }

    #[inline(always)]
    fn minus(self, other: i32, (least, most): Limits) -> i32 {
        self.wrapping_sub(other).clamp(least, most)
    }

    #[inline(always)]
    fn within(self, (least, most): Limits) -> i32 {
        self.clamp(least, most)
    }

    #[inline(always)]
    fn cut(self, shift: u32) -> i32 {
        round(self, shift)
    }
}

impl Number for i16 {
    const ZERO: i16 = 0;

    #[inline(always)]
    fn wide(self) -> i32 {
        i32::from(self)
    }

    #[inline(always)]
    fn narrow(value: i32) -> i16 {
        value.clamp(i16::MIN.into(), i16::MAX.into()) as i16
    }

    #[inline(always)]
    fn plus(self, other: i16, _: Limits) -> i16 {
        self.saturating_add(other)
    }

    #[inline(always)]
    fn minus(self, other: i16, _: Limits) -> i16 {
        self.saturating_sub(other)
    }

    #[inline(always)]
    fn within(self, _: Limits) -> i16 {
        self
    }

    #[inline(always)]
    fn cut(self, shift: u32) -> i16 {
        let half = 1i16 << shift >> 1;
        (self >> shift) + i16::from(self & half != 0)
    }

    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    fn mix<const L: usize>(one: &[i16; L], other: &[i16; L], by: [i16; 2]) -> [i16; L] {
        debug_assert!(crate::vp8::sample::has_wide());
        unsafe { short::mix(one, other, by) }
    }

    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    fn weave<const L: usize>(one: &[i16; L], other: &[i16; L]) -> [[i16; L]; 2] {
        debug_assert!(crate::vp8::sample::has_wide());
        unsafe { short::weave(one, other) }
    }
}

/// Numbers at the same place of several lines.
type Lanes<T, const L: usize> = [T; L];

/// Divides by a power of two and rounds.
#[inline(always)]
fn round(value: i32, shift: u32) -> i32 {
    value.wrapping_add(1 << shift >> 1) >> shift
}

/// Work on lines of 4, 8 or 16 numbers of 16 bits.
#[cfg(target_arch = "x86_64")]
mod short {
    use std::arch::x86_64::*;

    /// See [`super::Number::mix`].
    #[inline]
    #[target_feature(enable = "avx2")]
    pub fn mix<const L: usize>(one: &[i16; L], other: &[i16; L], by: [i16; 2]) -> [i16; L] {
        const { assert!(L == 4 || L == 8 || L == 16) }
        let by = i32::from(by[0]) & 0xffff | i32::from(by[1]) << 16;
        let mut made = [0i16; L];
        let (one, other, to) = (one.as_ptr(), other.as_ptr(), made.as_mut_ptr());
        let (by, half) = (_mm256_set1_epi32(by), _mm256_set1_epi32(2048));
        let cut = |pairs: __m256i| {
            _mm256_srai_epi32::<12>(_mm256_add_epi32(_mm256_madd_epi16(pairs, by), half))
        };
        if L == 16 {
            let one = unsafe { _mm256_loadu_si256(one.cast()) };
            let other = unsafe { _mm256_loadu_si256(other.cast()) };
            let low = cut(_mm256_unpacklo_epi16(one, other));
            let high = cut(_mm256_unpackhi_epi16(one, other));
            unsafe { _mm256_storeu_si256(to.cast(), _mm256_packs_epi32(low, high)) };
            return made;
        }
        let (by, half) = (_mm256_castsi256_si128(by), _mm256_castsi256_si128(half));
        let cut =
            |pairs: __m128i| _mm_srai_epi32::<12>(_mm_add_epi32(_mm_madd_epi16(pairs, by), half));
        if L == 8 {
            let one = unsafe { _mm_loadu_si128(one.cast()) };
            let other = unsafe { _mm_loadu_si128(other.cast()) };
            let low = cut(_mm_unpacklo_epi16(one, other));
            let high = cut(_mm_unpackhi_epi16(one, other));
            unsafe { _mm_storeu_si128(to.cast(), _mm_packs_epi32(low, high)) };
        } else {
            let one = unsafe { _mm_loadl_epi64(one.cast()) };
            let other = unsafe { _mm_loadl_epi64(other.cast()) };
            let low = cut(_mm_unpacklo_epi16(one, other));
            unsafe { _mm_storel_epi64(to.cast(), _mm_packs_epi32(low, low)) };
        }
        made
    }

    /// See [`super::Number::weave`].
    #[inline]
    #[target_feature(enable = "avx2")]
    pub fn weave<const L: usize>(one: &[i16; L], other: &[i16; L]) -> [[i16; L]; 2] {
        const { assert!(L == 4 || L == 8 || L == 16) }
        let mut made = [[0i16; L]; 2];
        let (one, other) = (one.as_ptr(), other.as_ptr());
        let [first, second] = made.each_mut().map(|half| half.as_mut_ptr());
        match L {
            16 => unsafe {
                let one = _mm256_loadu_si256(one.cast());
                let other = _mm256_loadu_si256(other.cast());
                let low = _mm256_unpacklo_epi16(one, other);
                let high = _mm256_unpackhi_epi16(one, other);
                _mm256_storeu_si256(first.cast(), _mm256_permute2x128_si256::<0x20>(low, high));
                _mm256_storeu_si256(second.cast(), _mm256_permute2x128_si256::<0x31>(low, high));
            },
            8 => unsafe {
                let one = _mm_loadu_si128(one.cast());
                let other = _mm_loadu_si128(other.cast());
                _mm_storeu_si128(first.cast(), _mm_unpacklo_epi16(one, other));
                _mm_storeu_si128(second.cast(), _mm_unpackhi_epi16(one, other));
            },
            _ => unsafe {
                let both =
                    _mm_unpacklo_epi16(_mm_loadl_epi64(one.cast()), _mm_loadl_epi64(other.cast()));
                _mm_storel_epi64(first.cast(), both);
                _mm_storel_epi64(second.cast(), _mm_unpackhi_epi64(both, both));
            },
        }
        made
    }
}

/// Multiplies and divides by 4096.
#[inline(always)]
fn scaled<T: Number>(one: T, by: i16) -> T {
    T::narrow(round(one.wide().wrapping_mul(by.into()), 12))
}

/// Computes numbers from those at the same place of two lines.
#[inline(always)]
fn each<T: Number, const L: usize>(
    one: Lanes<T, L>,
    other: Lanes<T, L>,
    compute: impl Fn(T, T) -> T,
) -> Lanes<T, L> {
    std::array::from_fn(|at| compute(one[at], other[at]))
}

/// Exchanges rows and columns, by weaving both halves of the rows into each
/// other until all are in place.
#[inline(always)]
fn turned<T: Number, const L: usize>(from: &[Lanes<T, L>; L]) -> [Lanes<T, L>; L] {
    let mut own = *from;
    for _ in 0..L.ilog2() {
        let mut next = own;
        let (first, second) = own.split_at(L / 2);
        let pairs = first.iter().zip(second);
        for (to, (one, other)) in next.as_chunks_mut::<2>().0.iter_mut().zip(pairs) {
            *to = T::weave(one, other);
        }
        own = next;
    }
    own
}

/// Room for lines while they are transformed. What it holds at first does not
/// matter.
struct Room<T, const L: usize> {
    /// The results of the first direction: for each group of rows all
    /// columns.
    middle: Vec<Lanes<T, L>>,
    /// What goes into a direction.
    lines: [Lanes<T, L>; 64],
    /// What comes out of it.
    made: [Lanes<T, L>; 64],
    /// The places programs work on.
    places: [Lanes<T, L>; 64],
}

impl<T: Number, const L: usize> Room<T, L> {
    /// Makes room.
    fn new() -> Room<T, L> {
        Room {
            middle: vec![[T::ZERO; L]; 32 / L * 64],
            lines: [[T::ZERO; L]; 64],
            made: [[T::ZERO; L]; 64],
            places: [[T::ZERO; L]; 64],
        }
    }
}

/// Runs a program on the lines of a room. Numbers stay between two limits.
#[inline(always)]
fn run<T: Number, const L: usize>(program: &Program, limits: Limits, room: &mut Room<T, L>) {
    let Room {
        lines: input,
        made: output,
        places: own,
        ..
    } = room;
    for (from, to) in &program.inputs {
        own[usize::from(*to) & 63] = input[usize::from(*from) & 63];
    }
    for step in &program.steps {
        let (one, other, new_one, new_other) = match *step {
            Step::Turn(one, other, cos, sin) => {
                let (x, y) = (own[usize::from(one) & 63], own[usize::from(other) & 63]);
                (
                    one,
                    other,
                    T::mix(&x, &y, [cos, -sin]),
                    T::mix(&x, &y, [sin, cos]),
                )
            }
            Step::TurnFirst(one, other, cos, sin) => {
                let x = own[usize::from(one) & 63];
                (
                    one,
                    other,
                    T::mix(&x, &x, [cos, 0]),
                    T::mix(&x, &x, [sin, 0]),
                )
            }
            Step::TurnSecond(one, other, cos, sin) => {
                let y = own[usize::from(other) & 63];
                (
                    one,
                    other,
                    T::mix(&y, &y, [-sin, 0]),
                    T::mix(&y, &y, [cos, 0]),
                )
            }
            Step::Add(one, other) => {
                let (x, y) = (own[usize::from(one) & 63], own[usize::from(other) & 63]);
                let first = each(
                    x,
                    y,
                    #[inline(always)]
                    |x, y| x.plus(y, limits),
                );
                let second = each(
                    x,
                    y,
                    #[inline(always)]
                    |x, y| x.minus(y, limits),
                );
                (one, other, first, second)
            }
            Step::AddFirst(one, other) => {
                let x = own[usize::from(one) & 63];
                let first = each(
                    x,
                    x,
                    #[inline(always)]
                    |x, _| x.within(limits),
                );
                (one, other, first, first)
            }
            Step::AddSecond(one, other) => {
                let y = own[usize::from(other) & 63];
                let first = each(
                    y,
                    y,
                    #[inline(always)]
                    |y, _| y.within(limits),
                );
                let second = each(
                    y,
                    y,
                    #[inline(always)]
                    |y, _| T::ZERO.minus(y, limits),
                );
                (one, other, first, second)
            }
        };
        own[usize::from(one) & 63] = new_one;
        own[usize::from(other) & 63] = new_other;
    }
    for (out, (from, is_negative)) in output.iter_mut().zip(&program.outputs) {
        let own = own[usize::from(*from) & 63];
        *out = if *is_negative {
            each(
                own,
                own,
                #[inline(always)]
                |own, _| T::narrow(own.wide().wrapping_neg()),
            )
        } else {
            own
        };
    }
}

/// Runs the sine transform of four numbers on the lines of a room.
#[inline(always)]
fn small_sine<T: Number, const L: usize>(room: &mut Room<T, L>) {
    let (input, output) = (&room.lines, &mut room.made);
    for lane in 0..L {
        let [a, b, c, d] = [0, 1, 2, 3].map(|at| input[at][lane].wide());
        let by = |value: i32, factor: i32| value.wrapping_mul(factor);
        let first = by(a, 1321)
            .wrapping_add(by(c, 3803))
            .wrapping_add(by(d, 2482));
        let second = by(a, 2482)
            .wrapping_sub(by(c, 1321))
            .wrapping_sub(by(d, 3803));
        let third = by(a.wrapping_sub(c).wrapping_add(d), 3344);
        let both = by(b, 3344);
        output[0][lane] = T::narrow(round(first.wrapping_add(both), 12));
        output[1][lane] = T::narrow(round(second.wrapping_add(both), 12));
        output[2][lane] = T::narrow(round(third, 12));
        let last = first.wrapping_add(second).wrapping_sub(both);
        output[3][lane] = T::narrow(round(last, 12));
    }
}

/// Runs a transform of `4 << power` numbers on the lines of a room. Only the
/// first `used` numbers may be other than 0.
#[inline(always)]
fn line<T: Number, const L: usize>(
    kind: Line,
    power: u8,
    used: usize,
    limits: Limits,
    room: &mut Room<T, L>,
) {
    let size = 4 << power;
    let power = usize::from(power);
    let bits = used.next_power_of_two().ilog2() as usize;
    match kind {
        Line::Cosine => run(&COSINE_PROGRAMS[power][bits], limits, room),
        Line::Sine | Line::Turned if power == 0 => small_sine(room),
        Line::Sine | Line::Turned => run(&SINE_PROGRAMS[power - 1][bits], limits, room),
        Line::Same => {
            let lines = room.lines[..size].iter();
            for (out, own) in room.made.iter_mut().zip(lines) {
                *out = match power {
                    0 => each(
                        *own,
                        *own,
                        #[inline(always)]
                        |own, _| scaled(own, 5793),
                    ),
                    1 => each(
                        *own,
                        *own,
                        #[inline(always)]
                        |own, _| T::narrow(own.wide() * 2),
                    ),
                    2 => each(
                        *own,
                        *own,
                        #[inline(always)]
                        |own, _| scaled(own, 11586),
                    ),
                    _ => each(
                        *own,
                        *own,
                        #[inline(always)]
                        |own, _| T::narrow(own.wide() * 4),
                    ),
                };
            }
        }
    }
    if kind == Line::Turned {
        room.made[..size].reverse();
    }
}

/// Where coefficients are and how they are turned into pixels.
pub(super) struct Job<'a> {
    /// The transform.
    pub transform: Transform,
    /// The size.
    pub shape: Shape,
    /// What is known about the coefficients.
    pub found: Found,
    /// The bits of samples.
    pub depth: u32,
    /// The coefficients, column after column. They are left all 0.
    pub coefficients: &'a mut [i32; MOST],
    /// The place of the pixels.
    pub place: [usize; 2],
}

/// Runs both directions, `L` lines at once.
#[inline(always)]
fn both<T: Number, const L: usize>(job: &mut Job, room: &mut Room<T, L>, out: &mut Area) {
    let Job {
        transform,
        shape,
        found,
        depth,
        ref mut coefficients,
        place: [x, y],
    } = *job;
    let (width, height) = (shape.width(), shape.height());
    let stored = height.min(32);
    let (down, across) = transform.lines();
    let is_halved = shape.across.abs_diff(shape.down) == 1;
    let shift = first_shift(shape);
    let limits = |bits: u32| (-(1 << (bits - 1)), (1 << (bits - 1)) - 1);
    let row_limits = limits(depth + 8);
    let column_limits = limits((depth + 6).max(16));
    let columns = found.columns.next_power_of_two();
    let rows = found.rows.next_multiple_of(L);
    for from in (0..rows).step_by(L) {
        for (column, line) in room.lines[..columns].iter_mut().enumerate() {
            let own = &mut coefficients[column * stored + from..][..L];
            for (to, value) in line.iter_mut().zip(&*own) {
                *to = T::narrow(*value);
            }
            if is_halved {
                *line = T::mix(line, line, [2896, 0]);
            }
            own.fill(0);
        }
        room.lines[columns..width].fill([T::ZERO; L]);
        line(across, shape.across, columns, row_limits, room);
        let group = &mut room.middle[from / L * 64..][..width];
        for (to, from) in group.iter_mut().zip(&room.made) {
            *to = each(
                *from,
                *from,
                #[inline(always)]
                |own, _| own.cut(shift).within(column_limits),
            );
        }
    }
    let most = ((1i32 << depth) - 1) as i16;
    for start in (0..width).step_by(L) {
        for (group, to) in room.lines[..rows]
            .as_chunks_mut::<L>()
            .0
            .iter_mut()
            .enumerate()
        {
            let from: &[Lanes<T, L>; L] = room.middle[group * 64 + start..]
                .first_chunk()
                .expect("the room is that large");
            *to = turned(from);
        }
        room.lines[rows..height].fill([T::ZERO; L]);
        line(down, shape.down, rows, column_limits, room);
        for (row, from) in room.made[..height].iter().enumerate() {
            let to: &mut [u16; L] = out
                .row_mut(x + start, y + row, L)
                .first_chunk_mut()
                .expect("the row is that long");
            for (to, from) in to.iter_mut().zip(from) {
                let change = i16::narrow(from.cut(4).wide());
                *to = (*to as i16).saturating_add(change).clamp(0, most) as u16;
            }
        }
    }
}

/// Adds the same difference to all pixels, which is what a cosine transform
/// makes of the first coefficient alone.
#[inline(always)]
fn flat(shape: Shape, depth: u32, value: i32, [x, y]: [usize; 2], out: &mut Area) {
    let most = (1i32 << depth) - 1;
    for row in 0..shape.height() {
        for to in out.row_mut(x, y + row, shape.width()) {
            *to = (i32::from(*to) + value).clamp(0, most) as u16;
        }
    }
}

/// Returns by how many bits results of the first direction are divided.
fn first_shift(shape: Shape) -> u32 {
    const SQUARE: [u32; 5] = [0, 1, 2, 2, 2];
    let least = usize::from(shape.least());
    match shape.most() - shape.least() {
        0 => SQUARE[least],
        1 => [0, 1, 1, 1][least],
        _ => [1, 2, 2][least],
    }
}

/// Room for all transforms.
pub(super) struct Rooms {
    /// Room for four lines at once.
    small: Room<i32, 4>,
    /// Room for eight lines at once.
    large: Room<i32, 8>,
    /// Room for four lines of 16 bits.
    short_small: Room<i16, 4>,
    /// Room for eight lines of 16 bits.
    short_middle: Room<i16, 8>,
    /// Room for 16 lines of 16 bits.
    short_large: Room<i16, 16>,
}

impl Rooms {
    /// Makes room.
    pub fn new() -> Rooms {
        Rooms {
            small: Room::new(),
            large: Room::new(),
            short_small: Room::new(),
            short_middle: Room::new(),
            short_large: Room::new(),
        }
    }
}

/// Transforms coefficients and adds the results to pixels.
pub(super) fn apply(job: &mut Job, rooms: &mut Rooms, out: &mut Area) {
    let Job { shape, depth, .. } = *job;
    if job.found.count == 1 && job.transform == Transform::COSINE {
        let mut value = std::mem::take(&mut job.coefficients[0]);
        if shape.across.abs_diff(shape.down) == 1 {
            value = round(value * 2896, 12);
        }
        let limit = 1 << (depth.max(10) + 5);
        value = round(round(value * 2896, 12), first_shift(shape)).clamp(-limit, limit - 1);
        value = round(round(value * 2896, 12), 4);
        crate::wide(
            #[inline(always)]
            || flat(shape, depth, value, job.place, out),
        );
        return;
    }
    let is_short = depth == 8 && either!(true, cfg!(not(target_arch = "x86_64")));
    match (is_short, shape.least()) {
        (true, 0) => crate::wide(
            #[inline(always)]
            || both(job, &mut rooms.short_small, out),
        ),
        (true, 1) => crate::wide(
            #[inline(always)]
            || both(job, &mut rooms.short_middle, out),
        ),
        (true, _) => crate::wide(
            #[inline(always)]
            || both(job, &mut rooms.short_large, out),
        ),
        (_, 0) => crate::wide(
            #[inline(always)]
            || both(job, &mut rooms.small, out),
        ),
        _ => crate::wide(
            #[inline(always)]
            || both(job, &mut rooms.large, out),
        ),
    }
}

/// Undoes the transform of 4 by 4 pixels that loses nothing.
pub(super) fn apply_lossless(
    depth: u32,
    own: &mut [i32; MOST],
    [x, y]: [usize; 2],
    out: &mut Area,
) {
    let turn = |values: [i32; 4], shift: u32| {
        let [mut a, mut c, mut d, mut b] = values.map(|value| value >> shift);
        a = a.wrapping_add(c);
        d = d.wrapping_sub(b);
        let e = a.wrapping_sub(d) >> 1;
        b = e.wrapping_sub(b);
        c = e.wrapping_sub(c);
        [a.wrapping_sub(b), b, c, d.wrapping_add(c)]
    };
    let rows: [[i32; 4]; 4] =
        std::array::from_fn(|row| turn(std::array::from_fn(|column| own[column * 4 + row]), 2));
    own[..16].fill(0);
    let most = (1i32 << depth) - 1;
    for column in 0..4 {
        let made = turn(rows.map(|row| row[column]), 0);
        for (row, value) in made.into_iter().enumerate() {
            let to = &mut out.row_mut(x + column, y + row, 1)[0];
            *to = i32::from(*to).wrapping_add(value).clamp(0, most) as u16;
        }
    }
}
