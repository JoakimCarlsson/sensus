//! Turns coefficients back into differences of samples and adds them.
//!
//! Coefficients lie column by column, so that whole registers of the rows they
//! are first turned along can be read.

use super::pixel::Pixel;
use crate::vp8::motion::Target;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// The most samples on a side.
const MOST_SIDE: usize = 32;
/// The room for the coefficients of a block.
pub(super) const ROOM: usize = MOST_SIDE * MOST_SIDE + 16;

/// Turns rows with the sine transform.
pub(crate) const SINE_ROWS: u8 = 1;
/// Turns columns with the sine transform.
pub(crate) const SINE_COLUMNS: u8 = 2;

/// 16384 times the cosine of a 64th of half a turn.
const COSINES: [i32; 33] = [
    16384, 16364, 16305, 16207, 16069, 15893, 15679, 15426, 15137, 14811, 14449, 14053, 13623,
    13160, 12665, 12140, 11585, 11003, 10394, 9760, 9102, 8423, 7723, 7005, 6270, 5520, 4756, 3981,
    3196, 2404, 1606, 804, 0,
];
/// 16384 times the square root of 8 / 9 times the sines of ninths of half a
/// turn.
const NINTHS: [i32; 5] = [0, 5283, 9929, 13377, 15212];

/// Returns the cosine of an angle in 64ths of half a turn.
#[inline(always)]
fn cosine(angle: i32) -> i32 {
    let angle = (angle & 127) as usize;
    match angle {
        0..=32 => COSINES[angle],
        33..=64 => -COSINES[64 - angle],
        65..=96 => -COSINES[angle - 64],
        _ => COSINES[128 - angle],
    }
}

/// Returns the sine of an angle in 64ths of half a turn.
#[inline(always)]
fn sine(angle: i32) -> i32 {
    cosine(angle - 32)
}

/// How differences are turned and added.
#[derive(Clone, Copy)]
pub(super) struct Turn {
    /// The power of two of the size, less two.
    pub size: usize,
    /// [`SINE_ROWS`] and [`SINE_COLUMNS`] together.
    pub kind: u8,
    /// Beyond which row and column all is zero.
    pub reach: usize,
    /// Whether nothing is lost.
    pub is_lossless: bool,
    /// The largest sample.
    pub most: i32,
}

/// Numbers that are turned side by side.
pub(super) trait Lane<P: Pixel>: Copy {
    /// Sums before they are rounded.
    type Long: Copy;
    /// How many numbers there are.
    const COUNT: usize;

    /// Makes zeros.
    fn zero() -> Self;
    /// Adds numbers.
    fn plus(self, other: Self) -> Self;
    /// Subtracts numbers.
    fn minus(self, other: Self) -> Self;
    /// Adds this and other numbers, each times a factor.
    fn mix(self, other: Self, own: i32, by: i32) -> Self::Long;
    /// Adds sums.
    fn sum(a: Self::Long, b: Self::Long) -> Self::Long;
    /// Subtracts sums.
    fn difference(a: Self::Long, b: Self::Long) -> Self::Long;
    /// Divides sums by 16384.
    fn round(long: Self::Long) -> Self;
    /// Reads coefficients.
    fn read(from: &[P::Coefficient]) -> Self;
    /// Makes columns of as many rows as there are numbers in each.
    fn transpose(own: &mut [Self]);
    /// Divides by a power of two and adds up to `count` of the numbers to
    /// samples.
    fn add(self, to: &mut [P], count: usize, shift: i32, most: i32);
}

/// Turns two numbers around by an angle.
#[inline(always)]
fn turn<P: Pixel, L: Lane<P>>(own: &mut [L], a: usize, b: usize, angle: i32) {
    let (x, y) = (own[a], own[b]);
    own[a] = L::round(x.mix(y, cosine(angle), -sine(angle)));
    own[b] = L::round(x.mix(y, sine(angle), cosine(angle)));
}

/// Turns two numbers around by an angle and exchanges them.
#[inline(always)]
fn flip<P: Pixel, L: Lane<P>>(own: &mut [L], a: usize, b: usize, angle: i32) {
    turn::<P, L>(own, a, b, angle);
    own.swap(a, b);
}

/// Replaces two numbers by their sum and their difference.
#[inline(always)]
fn cross<P: Pixel, L: Lane<P>>(own: &mut [L], a: usize, b: usize) {
    let (x, y) = (own[a], own[b]);
    own[a] = x.plus(y);
    own[b] = x.minus(y);
}

/// Takes some numbers of a row: so many from a first one on, each a step after
/// the last.
#[inline(always)]
fn pick<L: Copy, const COUNT: usize>(own: &[L], step: usize) -> [L; COUNT] {
    let mut out = [own[0]; COUNT];
    for (at, out) in out.iter_mut().enumerate() {
        *out = own[at * step];
    }
    out
}

/// Joins what comes of the even numbers with the turned odd ones.
#[inline(always)]
fn join<P: Pixel, L: Lane<P>, const HALF: usize, const SIZE: usize>(
    even: [L; HALF],
    odd: [L; HALF],
) -> [L; SIZE] {
    let mut out = [even[0]; SIZE];
    for at in 0..HALF {
        out[at] = even[at].plus(odd[HALF - 1 - at]);
        out[SIZE - 1 - at] = even[at].minus(odd[HALF - 1 - at]);
    }
    out
}

/// Turns four numbers with the cosine transform.
#[inline(always)]
fn cosine_4<P: Pixel, L: Lane<P>>(own: [L; 4]) -> [L; 4] {
    let mut even = [own[0], own[2]];
    flip::<P, L>(&mut even, 0, 1, 16);
    let mut odd = [own[1], own[3]];
    turn::<P, L>(&mut odd, 0, 1, 24);
    join::<P, L, 2, 4>(even, odd)
}

/// Turns eight numbers with the cosine transform.
#[inline(always)]
fn cosine_8<P: Pixel, L: Lane<P>>(own: [L; 8]) -> [L; 8] {
    let even = cosine_4::<P, L>(pick(&own, 2));
    let mut odd = [own[1], own[5], own[3], own[7]];
    turn::<P, L>(&mut odd, 0, 3, 28);
    turn::<P, L>(&mut odd, 1, 2, 12);
    cross::<P, L>(&mut odd, 0, 1);
    cross::<P, L>(&mut odd, 3, 2);
    flip::<P, L>(&mut odd, 2, 1, 16);
    join::<P, L, 4, 8>(even, odd)
}

/// Turns sixteen numbers with the cosine transform.
#[inline(always)]
fn cosine_16<P: Pixel, L: Lane<P>>(own: [L; 16]) -> [L; 16] {
    let even = cosine_8::<P, L>(pick(&own, 2));
    let mut odd = [
        own[1], own[9], own[5], own[13], own[3], own[11], own[7], own[15],
    ];
    for (at, angle) in [30, 14, 22, 6].into_iter().enumerate() {
        turn::<P, L>(&mut odd, at, 7 - at, angle);
    }
    for (a, b) in [(0, 1), (3, 2), (4, 5), (7, 6)] {
        cross::<P, L>(&mut odd, a, b);
    }
    flip::<P, L>(&mut odd, 6, 1, 24);
    flip::<P, L>(&mut odd, 2, 5, 72);
    for (a, b) in [(0, 3), (1, 2), (7, 4), (6, 5)] {
        cross::<P, L>(&mut odd, a, b);
    }
    flip::<P, L>(&mut odd, 5, 2, 16);
    flip::<P, L>(&mut odd, 4, 3, 16);
    join::<P, L, 8, 16>(even, odd)
}

/// Turns 32 numbers with the cosine transform.
#[inline(always)]
fn cosine_32<P: Pixel, L: Lane<P>>(own: [L; 32]) -> [L; 32] {
    let even = cosine_16::<P, L>(pick(&own, 2));
    let mut odd = [
        own[1], own[17], own[9], own[25], own[5], own[21], own[13], own[29], own[3], own[19],
        own[11], own[27], own[7], own[23], own[15], own[31],
    ];
    for (at, angle) in [31, 15, 23, 7, 27, 11, 19, 3].into_iter().enumerate() {
        turn::<P, L>(&mut odd, at, 15 - at, angle);
    }
    for at in [0, 4, 8, 12] {
        cross::<P, L>(&mut odd, at, at + 1);
        cross::<P, L>(&mut odd, at + 3, at + 2);
    }
    flip::<P, L>(&mut odd, 14, 1, 28);
    flip::<P, L>(&mut odd, 10, 5, 12);
    flip::<P, L>(&mut odd, 6, 9, 84);
    flip::<P, L>(&mut odd, 2, 13, 68);
    for at in [0, 8] {
        for (a, b) in [(0, 3), (1, 2), (7, 4), (6, 5)] {
            cross::<P, L>(&mut odd, at + a, at + b);
        }
    }
    flip::<P, L>(&mut odd, 13, 2, 24);
    flip::<P, L>(&mut odd, 12, 3, 24);
    flip::<P, L>(&mut odd, 5, 10, 72);
    flip::<P, L>(&mut odd, 4, 11, 72);
    for at in 0..4 {
        cross::<P, L>(&mut odd, at, 7 - at);
        cross::<P, L>(&mut odd, 15 - at, 8 + at);
    }
    for at in 0..4 {
        flip::<P, L>(&mut odd, 11 - at, 4 + at, 16);
    }
    join::<P, L, 16, 32>(even, odd)
}

/// Turns four numbers with the sine transform.
#[inline(always)]
fn sine_4<P: Pixel, L: Lane<P>>(own: [L; 4]) -> [L; 4] {
    let [a, b, c, d] = own;
    let [_, one, two, three, four] = NINTHS;
    [
        L::round(L::sum(a.mix(b, one, three), c.mix(d, four, two))),
        L::round(L::sum(a.mix(b, two, three), c.mix(d, -one, -four))),
        L::round(L::sum(a.mix(c, three, -three), d.mix(d, three, 0))),
        L::round(L::sum(
            a.mix(b, one + two, -three),
            c.mix(d, four - one, two - four),
        )),
    ]
}

/// Turns pairs around, each by its angle, and then crosses the first half of
/// the pairs with the second.
#[inline(always)]
fn spin<P: Pixel, L: Lane<P>, const HALF: usize>(own: &mut [L], angles: [i32; HALF]) {
    let old: [L; 16] = {
        let mut old = [own[0]; 16];
        old[..HALF * 2].copy_from_slice(&own[..HALF * 2]);
        old
    };
    for at in 0..HALF / 2 {
        let far = at + HALF / 2;
        let (x, y) = (old[at * 2], old[at * 2 + 1]);
        let (z, w) = (old[far * 2], old[far * 2 + 1]);
        let (a, b) = (angles[at], angles[far]);
        let first = x.mix(y, sine(a), cosine(a));
        let second = z.mix(w, sine(b), cosine(b));
        own[at * 2] = L::round(L::sum(first, second));
        own[HALF + at * 2] = L::round(L::difference(first, second));
        let first = x.mix(y, cosine(a), -sine(a));
        let second = z.mix(w, cosine(b), -sine(b));
        own[at * 2 + 1] = L::round(L::sum(first, second));
        own[HALF + at * 2 + 1] = L::round(L::difference(first, second));
    }
}

/// Turns eight numbers with the sine transform.
#[inline(always)]
fn sine_8<P: Pixel, L: Lane<P>>(own: [L; 8]) -> [L; 8] {
    let mut out = [
        own[7], own[0], own[5], own[2], own[3], own[4], own[1], own[6],
    ];
    spin::<P, L, 4>(&mut out, [30, 22, 14, 6]);
    spin::<P, L, 2>(&mut out[4..], [24, -8]);
    cross::<P, L>(&mut out, 0, 2);
    cross::<P, L>(&mut out, 1, 3);
    flip::<P, L>(&mut out, 2, 3, 16);
    flip::<P, L>(&mut out, 6, 7, 16);
    let zero = L::zero();
    [
        out[0],
        zero.minus(out[4]),
        out[6],
        zero.minus(out[2]),
        out[3],
        zero.minus(out[7]),
        out[5],
        zero.minus(out[1]),
    ]
}

/// Turns sixteen numbers with the sine transform.
#[inline(always)]
fn sine_16<P: Pixel, L: Lane<P>>(own: [L; 16]) -> [L; 16] {
    let mut out = own;
    for at in 0..8 {
        out[at * 2] = own[15 - at * 2];
        out[at * 2 + 1] = own[at * 2];
    }
    spin::<P, L, 8>(&mut out, [31, 27, 23, 19, 15, 11, 7, 3]);
    spin::<P, L, 4>(&mut out[8..], [28, 12, -4, -20]);
    for at in 0..4 {
        cross::<P, L>(&mut out, at, 4 + at);
    }
    for at in [4, 12] {
        spin::<P, L, 2>(&mut out[at..], [24, -8]);
    }
    for at in [0, 8] {
        cross::<P, L>(&mut out, at, at + 2);
        cross::<P, L>(&mut out, at + 1, at + 3);
    }
    turn::<P, L>(&mut out, 2, 3, 48);
    turn::<P, L>(&mut out, 6, 7, 112);
    turn::<P, L>(&mut out, 10, 11, 112);
    turn::<P, L>(&mut out, 14, 15, 48);
    let mut turned = out;
    for (at, turned) in turned.iter_mut().enumerate() {
        let [a, b, c, d] = [at >> 3 & 1, at >> 2 & 1, at >> 1 & 1, at & 1];
        let value = out[(d ^ c) << 3 | (c ^ b) << 2 | (b ^ a) << 1 | a];
        *turned = if matches!(at, 1 | 3 | 13 | 15) {
            L::zero().minus(value)
        } else {
            value
        };
    }
    turned
}

/// Turns 4, 8, 16 or 32 numbers.
#[inline(always)]
fn line<P: Pixel, L: Lane<P>, const SINE: bool>(own: &mut [L]) {
    match (own.len(), SINE) {
        (4, true) => own.copy_from_slice(&sine_4::<P, L>(pick(own, 1))),
        (4, false) => own.copy_from_slice(&cosine_4::<P, L>(pick(own, 1))),
        (8, true) => own.copy_from_slice(&sine_8::<P, L>(pick(own, 1))),
        (8, false) => own.copy_from_slice(&cosine_8::<P, L>(pick(own, 1))),
        (16, true) => own.copy_from_slice(&sine_16::<P, L>(pick(own, 1))),
        (16, false) => own.copy_from_slice(&cosine_16::<P, L>(pick(own, 1))),
        _ => own.copy_from_slice(&cosine_32::<P, L>(pick(own, 1))),
    }
}

/// Turns the rows and then the columns of a block and adds it to samples.
/// `GROUPS` is how often the numbers side by side fit into the size. `ROWS` and
/// `COLUMNS` tell which are turned with the sine transform.
#[inline(always)]
fn inverse<
    P: Pixel,
    L: Lane<P>,
    const SIZE: usize,
    const GROUPS: usize,
    const ROWS: bool,
    const COLUMNS: bool,
>(
    own: &mut [P::Coefficient],
    to: Target<'_, P>,
    how: Turn,
) {
    let mut middle = [[L::zero(); SIZE]; GROUPS];
    for group in 0..how.reach.div_ceil(L::COUNT) {
        let first = group * L::COUNT;
        let mut lanes = [L::zero(); SIZE];
        for (at, lane) in lanes[..how.reach.min(SIZE)].iter_mut().enumerate() {
            *lane = L::read(&own[at * SIZE + first..]);
        }
        line::<P, L, ROWS>(&mut lanes);
        for (at, middle) in middle.iter_mut().enumerate() {
            let mut tile = [L::zero(); 16];
            let tile = &mut tile[..L::COUNT];
            let count = L::COUNT.min(SIZE);
            tile[..count].copy_from_slice(&lanes[at * L::COUNT..][..count]);
            L::transpose(tile);
            middle[first..][..count].copy_from_slice(&tile[..count]);
        }
    }
    let shift = (SIZE.ilog2() as i32 + 2).min(6);
    for (at, middle) in middle.iter_mut().enumerate() {
        line::<P, L, COLUMNS>(middle);
        for (y, lane) in middle.iter().enumerate() {
            let place = &mut to.samples[to.at + y * to.stride + at * L::COUNT..];
            lane.add(place, SIZE, shift, how.most);
        }
    }
    for column in own.as_chunks_mut::<SIZE>().0.iter_mut().take(how.reach) {
        column[..how.reach].fill(P::Coefficient::default());
    }
}

/// Turns a block of any size. `L` takes the small ones and `M` the large ones.
#[inline(always)]
fn inverse_any<P: Pixel, L: Lane<P>, M: Lane<P>, const TWO: usize, const FOUR: usize>(
    own: &mut [P::Coefficient],
    to: Target<'_, P>,
    how: Turn,
) {
    match (how.size, how.kind) {
        (0, 0) => inverse::<P, L, 4, 1, false, false>(own, to, how),
        (0, SINE_ROWS) => inverse::<P, L, 4, 1, true, false>(own, to, how),
        (0, SINE_COLUMNS) => inverse::<P, L, 4, 1, false, true>(own, to, how),
        (0, _) => inverse::<P, L, 4, 1, true, true>(own, to, how),
        (1, 0) => inverse::<P, L, 8, 1, false, false>(own, to, how),
        (1, SINE_ROWS) => inverse::<P, L, 8, 1, true, false>(own, to, how),
        (1, SINE_COLUMNS) => inverse::<P, L, 8, 1, false, true>(own, to, how),
        (1, _) => inverse::<P, L, 8, 1, true, true>(own, to, how),
        (2, 0) => inverse::<P, M, 16, TWO, false, false>(own, to, how),
        (2, SINE_ROWS) => inverse::<P, M, 16, TWO, true, false>(own, to, how),
        (2, SINE_COLUMNS) => inverse::<P, M, 16, TWO, false, true>(own, to, how),
        (2, _) => inverse::<P, M, 16, TWO, true, true>(own, to, how),
        _ => inverse::<P, M, 32, FOUR, false, false>(own, to, how),
    }
}

/// Adds a number to every sample of a square.
#[inline(always)]
fn add_all<P: Pixel>(to: Target<'_, P>, side: usize, value: i32, most: i32) {
    for y in 0..side {
        for sample in &mut to.samples[to.at + y * to.stride..][..side] {
            *sample = P::cut((*sample).into() + value, most);
        }
    }
}

/// Turns four numbers with the Walsh-Hadamard transform.
fn walsh([a, c, d, b]: [i32; 4]) -> [i32; 4] {
    let a = a.wrapping_add(c);
    let d = d.wrapping_sub(b);
    let e = a.wrapping_sub(d) >> 1;
    let (b, c) = (e.wrapping_sub(b), e.wrapping_sub(c));
    [a.wrapping_sub(b), b, c, d.wrapping_add(c)]
}

/// Turns a block that lost nothing and adds it to samples.
fn inverse_lossless<P: Pixel>(own: &mut [P::Coefficient], to: Target<'_, P>, most: i32) {
    let middle: [[i32; 4]; 4] =
        std::array::from_fn(|y| walsh(std::array::from_fn(|x| own[x * 4 + y].into() >> 2)));
    for x in 0..4 {
        let column = walsh(std::array::from_fn(|y| middle[y][x]));
        for (y, value) in column.into_iter().enumerate() {
            let place = &mut to.samples[to.at + y * to.stride + x];
            *place = P::cut((*place).into().wrapping_add(value), most);
        }
    }
    own[..16].fill(P::Coefficient::default());
}

/// Turns a block on processors with wide instructions.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
fn inverse_wide<P: Pixel, L: Lane<P>, M: Lane<P>, const TWO: usize, const FOUR: usize>(
    own: &mut [P::Coefficient],
    to: Target<'_, P>,
    how: Turn,
) {
    inverse_any::<P, L, M, TWO, FOUR>(own, to, how);
}

/// Turns a block of samples of 8 bits.
pub(super) fn inverse_bytes(own: &mut [i16], to: Target<'_, u8>, how: Turn) {
    if how.is_lossless {
        inverse_lossless(own, to, how.most);
    } else if how.reach == 1 && how.kind == 0 {
        let value = mean::<true>(std::mem::take(&mut own[0]).into(), how.size);
        add_all(to, 4 << how.size, value, how.most);
    } else {
        either!(
            unsafe { inverse_wide::<u8, Eight, Sixteen, 1, 2>(own, to, how) },
            inverse_any::<u8, Plain<true>, Plain<true>, 2, 4>(own, to, how)
        );
    }
}

/// Turns a block of samples of 16 bits.
pub(super) fn inverse_words(own: &mut [i32], to: Target<'_, u16>, how: Turn) {
    if how.is_lossless {
        inverse_lossless(own, to, how.most);
    } else if how.reach == 1 && how.kind == 0 {
        let value = mean::<false>(std::mem::take(&mut own[0]), how.size);
        add_all(to, 4 << how.size, value, how.most);
    } else {
        either!(
            unsafe { inverse_wide::<u16, Plain<false>, Plain<false>, 2, 4>(own, to, how) },
            inverse_any::<u16, Plain<false>, Plain<false>, 2, 4>(own, to, how)
        );
    }
}

/// Returns what is added to all samples when there is only the first
/// coefficient.
fn mean<const SMALL: bool>(own: i32, size: usize) -> i32 {
    let once = |own: i32| Plain::<SMALL>::cut((i64::from(own) * 11585 + 8192) >> 14);
    let shift = (size + 4).min(6);
    Plain::<SMALL>::cut(i64::from(once(once(own))) + (1 << (shift - 1))) >> shift
}

/// Numbers for every processor. `SMALL` ones are cut to 16 bits.
#[derive(Clone, Copy)]
struct Plain<const SMALL: bool>([i32; 8]);

impl<const SMALL: bool> Plain<SMALL> {
    /// Cuts a number to what fits.
    #[inline(always)]
    fn cut(value: i64) -> i32 {
        if SMALL {
            value.clamp(-32768, 32767) as i32
        } else {
            value as i32
        }
    }
}

impl<P: Pixel, const SMALL: bool> Lane<P> for Plain<SMALL> {
    type Long = [i64; 8];
    const COUNT: usize = 8;

    #[inline(always)]
    fn zero() -> Self {
        Plain([0; 8])
    }

    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        Plain(std::array::from_fn(|at| {
            let sum = self.0[at].wrapping_add(other.0[at]);
            if SMALL { sum.clamp(-32768, 32767) } else { sum }
        }))
    }

    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        Plain(std::array::from_fn(|at| {
            let sum = self.0[at].wrapping_sub(other.0[at]);
            if SMALL { sum.clamp(-32768, 32767) } else { sum }
        }))
    }

    #[inline(always)]
    fn mix(self, other: Self, own: i32, by: i32) -> [i64; 8] {
        std::array::from_fn(|at| {
            i64::from(self.0[at]) * i64::from(own) + i64::from(other.0[at]) * i64::from(by)
        })
    }

    #[inline(always)]
    fn sum(a: [i64; 8], b: [i64; 8]) -> [i64; 8] {
        std::array::from_fn(|at| a[at] + b[at])
    }

    #[inline(always)]
    fn difference(a: [i64; 8], b: [i64; 8]) -> [i64; 8] {
        std::array::from_fn(|at| a[at] - b[at])
    }

    #[inline(always)]
    fn round(long: [i64; 8]) -> Self {
        Plain(std::array::from_fn(|at| {
            let sum = long[at] + 8192;
            Self::cut(if SMALL { i64::from(sum as i32) } else { sum } >> 14)
        }))
    }

    #[inline(always)]
    fn read(from: &[P::Coefficient]) -> Self {
        let from = &from[..8];
        Plain(std::array::from_fn(|at| from[at].into()))
    }

    #[inline(always)]
    fn transpose(own: &mut [Self]) {
        let old: [Self; 8] = std::array::from_fn(|at| own[at]);
        for (at, own) in own.iter_mut().enumerate() {
            own.0 = std::array::from_fn(|from| old[from].0[at]);
        }
    }

    #[inline(always)]
    fn add(self, to: &mut [P], count: usize, shift: i32, most: i32) {
        for (place, own) in to[..count.min(8)].iter_mut().zip(self.0) {
            let sum = own.wrapping_add(1 << (shift - 1));
            let sum = if SMALL { sum.min(32767) } else { sum };
            *place = P::cut((*place).into() + (sum >> shift), most);
        }
    }
}

/// Eight numbers in a register. It must only be used where the processor was
/// found to have AVX2.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
struct Eight(__m128i);

/// Returns two factors as a register wants them.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn factors(own: i32, by: i32) -> i32 {
    own & 0xffff | by << 16
}

#[cfg(target_arch = "x86_64")]
impl Lane<u8> for Eight {
    type Long = [__m128i; 2];
    const COUNT: usize = 8;

    #[inline(always)]
    fn zero() -> Eight {
        Eight(unsafe { _mm_setzero_si128() })
    }

    #[inline(always)]
    fn plus(self, other: Eight) -> Eight {
        Eight(unsafe { _mm_adds_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn minus(self, other: Eight) -> Eight {
        Eight(unsafe { _mm_subs_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn mix(self, other: Eight, own: i32, by: i32) -> [__m128i; 2] {
        unsafe {
            let by = _mm_set1_epi32(factors(own, by));
            [
                _mm_madd_epi16(_mm_unpacklo_epi16(self.0, other.0), by),
                _mm_madd_epi16(_mm_unpackhi_epi16(self.0, other.0), by),
            ]
        }
    }

    #[inline(always)]
    fn sum(a: [__m128i; 2], b: [__m128i; 2]) -> [__m128i; 2] {
        unsafe { [_mm_add_epi32(a[0], b[0]), _mm_add_epi32(a[1], b[1])] }
    }

    #[inline(always)]
    fn difference(a: [__m128i; 2], b: [__m128i; 2]) -> [__m128i; 2] {
        unsafe { [_mm_sub_epi32(a[0], b[0]), _mm_sub_epi32(a[1], b[1])] }
    }

    #[inline(always)]
    fn round(long: [__m128i; 2]) -> Eight {
        unsafe {
            let half = _mm_set1_epi32(8192);
            let first = _mm_srai_epi32::<14>(_mm_add_epi32(long[0], half));
            let last = _mm_srai_epi32::<14>(_mm_add_epi32(long[1], half));
            Eight(_mm_packs_epi32(first, last))
        }
    }

    #[inline(always)]
    fn read(from: &[i16]) -> Eight {
        let from = &from[..8];
        Eight(unsafe { _mm_loadu_si128(from.as_ptr().cast()) })
    }

    #[inline(always)]
    fn transpose(own: &mut [Eight]) {
        for _ in 0..3 {
            let old: [Eight; 8] = pick(own, 1);
            for (at, own) in own.iter_mut().enumerate() {
                let (a, b) = (old[at / 2].0, old[at / 2 + 4].0);
                own.0 = unsafe {
                    if at % 2 == 0 {
                        _mm_unpacklo_epi16(a, b)
                    } else {
                        _mm_unpackhi_epi16(a, b)
                    }
                };
            }
        }
    }

    #[inline(always)]
    fn add(self, to: &mut [u8], count: usize, shift: i32, _most: i32) {
        unsafe {
            let half = _mm_set1_epi16(1 << (shift - 1));
            let by = _mm_cvtsi32_si128(shift);
            let own = _mm_sra_epi16(_mm_adds_epi16(self.0, half), by);
            if count == 4 {
                let to = &mut to[..4];
                let old = _mm_cvtsi32_si128(i32::from_le_bytes([to[0], to[1], to[2], to[3]]));
                let sum = _mm_adds_epi16(own, _mm_cvtepu8_epi16(old));
                let out = _mm_cvtsi128_si32(_mm_packus_epi16(sum, sum));
                to.copy_from_slice(&out.to_le_bytes());
            } else {
                let to = &mut to[..8];
                let old = _mm_loadl_epi64(to.as_ptr().cast());
                let sum = _mm_adds_epi16(own, _mm_cvtepu8_epi16(old));
                _mm_storel_epi64(to.as_mut_ptr().cast(), _mm_packus_epi16(sum, sum));
            }
        }
    }
}

/// Sixteen numbers in a register. It must only be used where the processor was
/// found to have AVX2.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
struct Sixteen(__m256i);

#[cfg(target_arch = "x86_64")]
impl Lane<u8> for Sixteen {
    type Long = [__m256i; 2];
    const COUNT: usize = 16;

    #[inline(always)]
    fn zero() -> Sixteen {
        Sixteen(unsafe { _mm256_setzero_si256() })
    }

    #[inline(always)]
    fn plus(self, other: Sixteen) -> Sixteen {
        Sixteen(unsafe { _mm256_adds_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn minus(self, other: Sixteen) -> Sixteen {
        Sixteen(unsafe { _mm256_subs_epi16(self.0, other.0) })
    }

    #[inline(always)]
    fn mix(self, other: Sixteen, own: i32, by: i32) -> [__m256i; 2] {
        unsafe {
            let by = _mm256_set1_epi32(factors(own, by));
            [
                _mm256_madd_epi16(_mm256_unpacklo_epi16(self.0, other.0), by),
                _mm256_madd_epi16(_mm256_unpackhi_epi16(self.0, other.0), by),
            ]
        }
    }

    #[inline(always)]
    fn sum(a: [__m256i; 2], b: [__m256i; 2]) -> [__m256i; 2] {
        unsafe { [_mm256_add_epi32(a[0], b[0]), _mm256_add_epi32(a[1], b[1])] }
    }

    #[inline(always)]
    fn difference(a: [__m256i; 2], b: [__m256i; 2]) -> [__m256i; 2] {
        unsafe { [_mm256_sub_epi32(a[0], b[0]), _mm256_sub_epi32(a[1], b[1])] }
    }

    #[inline(always)]
    fn round(long: [__m256i; 2]) -> Sixteen {
        unsafe {
            let half = _mm256_set1_epi32(8192);
            let first = _mm256_srai_epi32::<14>(_mm256_add_epi32(long[0], half));
            let last = _mm256_srai_epi32::<14>(_mm256_add_epi32(long[1], half));
            Sixteen(_mm256_packs_epi32(first, last))
        }
    }

    #[inline(always)]
    fn read(from: &[i16]) -> Sixteen {
        let from = &from[..16];
        Sixteen(unsafe { _mm256_loadu_si256(from.as_ptr().cast()) })
    }

    #[inline(always)]
    fn transpose(own: &mut [Sixteen]) {
        let old: [Sixteen; 16] = pick(own, 1);
        for at in 0..8 {
            let (a, b) = (old[at].0, old[at + 8].0);
            unsafe {
                own[at].0 = _mm256_permute2x128_si256::<0x20>(a, b);
                own[at + 8].0 = _mm256_permute2x128_si256::<0x31>(a, b);
            }
        }
        for own in own.as_chunks_mut::<8>().0 {
            for _ in 0..3 {
                let old: [Sixteen; 8] = pick(own, 1);
                for (at, own) in own.iter_mut().enumerate() {
                    let (a, b) = (old[at / 2].0, old[at / 2 + 4].0);
                    own.0 = unsafe {
                        if at % 2 == 0 {
                            _mm256_unpacklo_epi16(a, b)
                        } else {
                            _mm256_unpackhi_epi16(a, b)
                        }
                    };
                }
            }
        }
    }

    #[inline(always)]
    fn add(self, to: &mut [u8], _count: usize, shift: i32, _most: i32) {
        let to = &mut to[..16];
        unsafe {
            let half = _mm256_set1_epi16(1 << (shift - 1));
            let by = _mm_cvtsi32_si128(shift);
            let own = _mm256_sra_epi16(_mm256_adds_epi16(self.0, half), by);
            let old = _mm256_cvtepu8_epi16(_mm_loadu_si128(to.as_ptr().cast()));
            let sum = _mm256_adds_epi16(own, old);
            let out = _mm_packus_epi16(
                _mm256_castsi256_si128(sum),
                _mm256_extracti128_si256::<1>(sum),
            );
            _mm_storeu_si128(to.as_mut_ptr().cast(), out);
        }
    }
}
