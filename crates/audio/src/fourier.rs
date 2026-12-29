//! Fourier transforms, which decoders and programs that look at sound share.
//!
//! Plans hold the factors they need and their working memory, so that running
//! them allocates nothing. No transform here scales its result.

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::{
    __m128, __m256, _mm_add_ps, _mm_loadu_ps, _mm_mul_ps, _mm_set1_ps, _mm_storeu_ps, _mm_sub_ps,
    _mm256_add_ps, _mm256_loadu_ps, _mm256_mul_ps, _mm256_set1_ps, _mm256_storeu_ps, _mm256_sub_ps,
};
use std::f64::consts::PI;
/// A complex number.
type Pair = (f32, f32);

/// Multiplies two complex numbers.
#[inline(always)]
fn times(a: Pair, b: Pair) -> Pair {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

/// Adds two complex numbers.
#[inline(always)]
fn plus(a: Pair, b: Pair) -> Pair {
    (a.0 + b.0, a.1 + b.1)
}

/// Subtracts a complex number from another.
#[inline(always)]
fn minus(a: Pair, b: Pair) -> Pair {
    (a.0 - b.0, a.1 - b.1)
}

/// Returns the point of the unit circle that is `part` of `whole` turns
/// clockwise from 1.
fn turn(part: usize, whole: usize) -> Pair {
    let angle = -2.0 * PI * (part % whole) as f64 / whole as f64;
    (angle.cos() as f32, angle.sin() as f32)
}

/// Numbers that are worked on at once, such as a register holds.
pub(crate) trait Lane: Copy {
    /// How many numbers there are.
    const SIZE: usize;

    /// Reads numbers from a place on.
    fn load(from: &[f32], at: usize) -> Self;

    /// Writes the numbers from a place on.
    fn store(self, to: &mut [f32], at: usize);

    /// Repeats a number.
    fn all(number: f32) -> Self;

    /// Adds numbers.
    fn add(self, other: Self) -> Self;

    /// Subtracts numbers.
    fn sub(self, other: Self) -> Self;

    /// Multiplies numbers.
    fn mul(self, other: Self) -> Self;

    /// Writes the first number of each of the first `count` lanes, then the
    /// second of each and so on.
    #[inline(always)]
    fn weave(list: [Self; 5], count: usize, to: &mut [f32], at: usize) {
        let mut lines = [[0.0; 8]; 5];
        for k in 0..count {
            list[k].store(&mut lines[k], 0);
        }
        let to = &mut to[at..at + count * Self::SIZE];
        for place in 0..Self::SIZE {
            for k in 0..count {
                to[place * count + k] = lines[k][place];
            }
        }
    }
}

impl Lane for f32 {
    const SIZE: usize = 1;

    #[inline(always)]
    fn load(from: &[f32], at: usize) -> Self {
        from[at]
    }

    #[inline(always)]
    fn store(self, to: &mut [f32], at: usize) {
        to[at] = self;
    }

    #[inline(always)]
    fn all(number: f32) -> Self {
        number
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        self + other
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        self - other
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        self * other
    }
}

/// Makes a register of the processor a lane, given its type, size and
/// instructions. It may only be used where the processor has them, and it checks
/// itself that slices are long enough.
#[cfg(target_arch = "x86_64")]
macro_rules! register {
    ($name:ty, $size:literal, $load:ident, $store:ident, $all:ident, $add:ident, $sub:ident, $mul:ident) => {
        impl Lane for $name {
            const SIZE: usize = $size;

            #[inline(always)]
            fn load(from: &[f32], at: usize) -> Self {
                let from = &from[at..at + $size];
                unsafe { $load(from.as_ptr()) }
            }

            #[inline(always)]
            fn store(self, to: &mut [f32], at: usize) {
                let to = &mut to[at..at + $size];
                unsafe { $store(to.as_mut_ptr(), self) }
            }

            #[inline(always)]
            fn all(number: f32) -> Self {
                unsafe { $all(number) }
            }

            #[inline(always)]
            fn add(self, other: Self) -> Self {
                unsafe { $add(self, other) }
            }

            #[inline(always)]
            fn sub(self, other: Self) -> Self {
                unsafe { $sub(self, other) }
            }

            #[inline(always)]
            fn mul(self, other: Self) -> Self {
                unsafe { $mul(self, other) }
            }
        }
    };
}

#[cfg(target_arch = "x86_64")]
register!(
    __m128,
    4,
    _mm_loadu_ps,
    _mm_storeu_ps,
    _mm_set1_ps,
    _mm_add_ps,
    _mm_sub_ps,
    _mm_mul_ps
);

#[cfg(target_arch = "x86_64")]
register!(
    __m256,
    8,
    _mm256_loadu_ps,
    _mm256_storeu_ps,
    _mm256_set1_ps,
    _mm256_add_ps,
    _mm256_sub_ps,
    _mm256_mul_ps
);

/// The widest lane that every processor has.
#[cfg(target_arch = "x86_64")]
pub(crate) type Four = __m128;

/// The widest lane that every processor has.
#[cfg(not(target_arch = "x86_64"))]
pub(crate) type Four = f32;

/// Complex numbers that are worked on at once.
#[derive(Clone, Copy)]
struct Lanes<L> {
    /// The real parts.
    re: L,
    /// The imaginary parts.
    im: L,
}

impl<L: Lane> Lanes<L> {
    /// Reads numbers from a place on.
    #[inline(always)]
    fn load(from: Parts, at: usize) -> Self {
        Self {
            re: L::load(from.0, at),
            im: L::load(from.1, at),
        }
    }

    /// Repeats a number.
    #[inline(always)]
    fn all(re: f32, im: f32) -> Self {
        Self {
            re: L::all(re),
            im: L::all(im),
        }
    }

    /// Returns the numbers turned clockwise by a quarter, times `size`.
    #[inline(always)]
    fn quarter(self, size: f32) -> Self {
        Self {
            re: self.im.mul(L::all(size)),
            im: self.re.mul(L::all(-size)),
        }
    }

    /// Adds numbers.
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        Self {
            re: self.re.add(other.re),
            im: self.im.add(other.im),
        }
    }

    /// Subtracts numbers.
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        Self {
            re: self.re.sub(other.re),
            im: self.im.sub(other.im),
        }
    }

    /// Multiplies with real numbers.
    #[inline(always)]
    fn scale(self, factor: f32) -> Self {
        Self {
            re: self.re.mul(L::all(factor)),
            im: self.im.mul(L::all(factor)),
        }
    }

    /// Multiplies complex numbers.
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        Self {
            re: self.re.mul(other.re).sub(self.im.mul(other.im)),
            im: self.re.mul(other.im).add(self.im.mul(other.re)),
        }
    }
}

/// Transforms the first `radix` numbers, which are 2 to 5.
#[inline(always)]
fn small<L: Lane>(radix: usize, [a, b, c, d, e]: [Lanes<L>; 5]) -> [Lanes<L>; 5] {
    /// The sine of a third of a turn.
    const THIRD: f32 = 0.866_025_4;
    /// The cosine of a fifth of a turn.
    const COSINE1: f32 = 0.309_017;
    /// The cosine of two fifths of a turn.
    const COSINE2: f32 = -0.809_017;
    /// The sine of a fifth of a turn.
    const SINE1: f32 = 0.951_056_5;
    /// The sine of two fifths of a turn.
    const SINE2: f32 = 0.587_785_25;
    match radix {
        2 => [a.add(b), a.sub(b), c, d, e],
        3 => {
            let sum = b.add(c);
            let middle = a.sub(sum.scale(0.5));
            let side = b.sub(c).quarter(THIRD);
            [a.add(sum), middle.add(side), middle.sub(side), d, e]
        }
        4 => {
            let (even, odd) = (a.add(c), a.sub(c));
            let (sum, gap) = (b.add(d), b.sub(d));
            let one = Lanes {
                re: odd.re.add(gap.im),
                im: odd.im.sub(gap.re),
            };
            let three = Lanes {
                re: odd.re.sub(gap.im),
                im: odd.im.add(gap.re),
            };
            [even.add(sum), one, even.sub(sum), three, e]
        }
        _ => {
            let (outer, outer_gap) = (b.add(e), b.sub(e));
            let (inner, inner_gap) = (c.add(d), c.sub(d));
            let first = a.add(outer.scale(COSINE1)).add(inner.scale(COSINE2));
            let second = a.add(outer.scale(COSINE2)).add(inner.scale(COSINE1));
            let first_side = outer_gap.quarter(SINE1).add(inner_gap.quarter(SINE2));
            let second_side = outer_gap.quarter(SINE2).sub(inner_gap.quarter(SINE1));
            [
                a.add(outer).add(inner),
                first.add(first_side),
                second.add(second_side),
                second.sub(second_side),
                first.sub(first_side),
            ]
        }
    }
}

/// One step of a transform, which splits it into `radix` smaller ones.
struct Pass {
    /// Into how many transforms it splits.
    radix: usize,
    /// How long those are.
    rest: usize,
    /// How many transforms lie side by side.
    stride: usize,
    /// The real parts of the factors: `rest` of them for each output but the
    /// first.
    re: Vec<f32>,
    /// The imaginary parts of the factors.
    im: Vec<f32>,
}

/// The numbers a pass reads or a program hands over: real and imaginary parts.
type Parts<'a> = (&'a [f32], &'a [f32]);

/// The numbers a pass writes.
type PartsMut<'a> = (&'a mut [f32], &'a mut [f32]);

impl Pass {
    /// Transforms numbers that lie side by side, from `at` on, of the `R`
    /// transforms at `place`.
    #[inline(always)]
    fn wide<const R: usize, L: Lane>(
        &self,
        (place, at): (usize, usize),
        from: Parts,
        to: &mut PartsMut,
    ) {
        let Self { rest, stride, .. } = *self;
        let mut list = [Lanes::<L>::all(0.0, 0.0); 5];
        for (k, numbers) in list.iter_mut().enumerate().take(R) {
            *numbers = Lanes::load(from, (place + k * rest) * stride + at);
        }
        list = small(R, list);
        for (k, numbers) in list.iter_mut().enumerate().take(R).skip(1) {
            let factor = (k - 1) * rest + place;
            *numbers = numbers.mul(Lanes::all(self.re[factor], self.im[factor]));
        }
        for (k, numbers) in list.iter().enumerate().take(R) {
            let at = (place * R + k) * stride + at;
            numbers.re.store(to.0, at);
            numbers.im.store(to.1, at);
        }
    }

    /// Transforms the numbers at places from `place` on, for a stride of one.
    #[inline(always)]
    fn narrow<const R: usize, L: Lane>(&self, place: usize, from: Parts, to: &mut PartsMut) {
        let rest = self.rest;
        let mut list = [Lanes::<L>::all(0.0, 0.0); 5];
        for (k, numbers) in list.iter_mut().enumerate().take(R) {
            *numbers = Lanes::load(from, place + k * rest);
        }
        list = small(R, list);
        for (k, numbers) in list.iter_mut().enumerate().take(R).skip(1) {
            *numbers = numbers.mul(Lanes::load((&self.re, &self.im), (k - 1) * rest + place));
        }
        let [a, b, c, d, e] = list;
        L::weave([a.re, b.re, c.re, d.re, e.re], R, to.0, place * R);
        L::weave([a.im, b.im, c.im, d.im, e.im], R, to.1, place * R);
    }

    /// Runs the pass for a radix of `R`.
    #[inline(always)]
    fn fixed<const R: usize, L: Lane>(&self, from: Parts, mut to: PartsMut) {
        let (rest, stride) = (self.rest, self.stride);
        if stride == 1 {
            let mut place = 0;
            while place + Four::SIZE <= rest {
                self.narrow::<R, Four>(place, from, &mut to);
                place += Four::SIZE;
            }
            while place < rest {
                self.narrow::<R, f32>(place, from, &mut to);
                place += 1;
            }
            return;
        }
        for place in 0..rest {
            let mut at = 0;
            while at + L::SIZE <= stride {
                self.wide::<R, L>((place, at), from, &mut to);
                at += L::SIZE;
            }
            while at + Four::SIZE <= stride {
                self.wide::<R, Four>((place, at), from, &mut to);
                at += Four::SIZE;
            }
            while at < stride {
                self.wide::<R, f32>((place, at), from, &mut to);
                at += 1;
            }
        }
    }

    /// Runs the pass for a radix that has no transform of its own.
    fn general(&self, (from_re, from_im): Parts, (to_re, to_im): PartsMut) {
        let (radix, rest, stride) = (self.radix, self.rest, self.stride);
        for place in 0..rest {
            for output in 0..radix {
                let to = (place * radix + output) * stride;
                to_re[to..to + stride].fill(0.0);
                to_im[to..to + stride].fill(0.0);
                for input in 0..radix {
                    let factor = turn(place * output + input * output * rest, radix * rest);
                    let from = (place + input * rest) * stride;
                    for at in 0..stride {
                        let part = times((from_re[from + at], from_im[from + at]), factor);
                        to_re[to + at] += part.0;
                        to_im[to + at] += part.1;
                    }
                }
            }
        }
    }

    /// Runs the pass, with lanes of the given kind where they fit.
    #[inline(always)]
    fn run<L: Lane>(&self, from: Parts, to: PartsMut) {
        match self.radix {
            2 => self.fixed::<2, L>(from, to),
            3 => self.fixed::<3, L>(from, to),
            4 => self.fixed::<4, L>(from, to),
            5 => self.fixed::<5, L>(from, to),
            _ => self.general(from, to),
        }
    }
}

/// Runs passes one after the other, from the given numbers to `other` and back.
#[inline(always)]
fn run_all<L: Lane>(passes: &[Pass], (re, im): PartsMut, (other_re, other_im): PartsMut) {
    let mut at = 0;
    while at + 1 < passes.len() {
        passes[at].run::<L>((re, im), (other_re, other_im));
        passes[at + 1].run::<L>((other_re, other_im), (re, im));
        at += 2;
    }
    if at < passes.len() {
        passes[at].run::<L>((re, im), (other_re, other_im));
        re.copy_from_slice(other_re);
        im.copy_from_slice(other_im);
    }
}

/// Runs passes with the wide registers of AVX2, to the same bits.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn run_all_wide(passes: &[Pass], data: PartsMut, other: PartsMut) {
    run_all::<__m256>(passes, data, other);
}

/// Transforms a number of complex numbers.
///
/// Fast for sizes that are products of 2, 3 and 5; right for all others too.
pub struct Fourier {
    /// The steps.
    passes: Vec<Pass>,
    /// Room for the real parts between steps.
    re: Vec<f32>,
    /// Room for the imaginary parts between steps.
    im: Vec<f32>,
    /// Whether the processor has AVX2.
    #[cfg(target_arch = "x86_64")]
    wide: bool,
}

impl Fourier {
    /// Plans the transform of `size` numbers.
    pub fn new(size: usize) -> Self {
        let mut passes = Vec::new();
        let (mut left, mut stride, mut radix) = (size, 1, 4);
        while left > 1 {
            if left % radix != 0 {
                radix = match radix {
                    4 => 2,
                    2 => 3,
                    _ if radix * radix > left => left,
                    _ => radix + 2,
                };
                continue;
            }
            let rest = left / radix;
            let factors =
                (1..radix).flat_map(|k| (0..rest).map(move |place| turn(k * place, left)));
            let (re, im) = factors.unzip();
            passes.push(Pass {
                radix,
                rest,
                stride,
                re,
                im,
            });
            stride *= radix;
            left = rest;
        }
        Self {
            passes,
            re: vec![0.0; size],
            im: vec![0.0; size],
            #[cfg(target_arch = "x86_64")]
            wide: is_x86_feature_detected!("avx2"),
        }
    }

    /// Returns how many numbers it transforms.
    pub fn size(&self) -> usize {
        self.re.len()
    }

    /// Transforms numbers in place: output `k` is the sum of each input `n`
    /// turned clockwise by `n * k / size` turns. Swapping `re` and `im` gives
    /// the inverse, times the size.
    ///
    /// # Panics
    ///
    /// Panics when the slices are not as long as the plan says.
    pub fn run(&mut self, re: &mut [f32], im: &mut [f32]) {
        assert!(re.len() == self.size() && im.len() == self.size());
        let other = (&mut self.re[..], &mut self.im[..]);
        #[cfg(target_arch = "x86_64")]
        if self.wide {
            unsafe { run_all_wide(&self.passes, (re, im), other) };
            return;
        }
        run_all::<Four>(&self.passes, (re, im), other);
    }
}

/// Transforms an even number of real numbers, and back.
pub struct Real {
    /// The transform of half the size.
    half: Fourier,
    /// What the bins are turned by, for the first half of them.
    turns: Vec<Pair>,
    /// Room for the real parts.
    re: Vec<f32>,
    /// Room for the imaginary parts.
    im: Vec<f32>,
}

impl Real {
    /// Plans the transform of `size` real numbers.
    ///
    /// # Panics
    ///
    /// Panics when `size` is odd or zero.
    pub fn new(size: usize) -> Self {
        assert!(size > 0 && size.is_multiple_of(2));
        let half = size / 2;
        Self {
            half: Fourier::new(half),
            turns: (0..=half / 2).map(|k| turn(k, size)).collect(),
            re: vec![0.0; half],
            im: vec![0.0; half],
        }
    }

    /// Returns how many real numbers it transforms.
    pub fn size(&self) -> usize {
        self.re.len() * 2
    }

    /// Transforms `input` to `size / 2 + 1` bins, from the constant part to
    /// half the rate.
    ///
    /// # Panics
    ///
    /// Panics when the slices are not as long as the plan says.
    pub fn forward(&mut self, input: &[f32], re: &mut [f32], im: &mut [f32]) {
        let half = self.re.len();
        assert!(input.len() == half * 2 && re.len() == half + 1 && im.len() == half + 1);
        for (at, pair) in input.as_chunks::<2>().0.iter().enumerate() {
            [re[at], im[at]] = *pair;
        }
        self.half.run(&mut re[..half], &mut im[..half]);
        (re[half], im[half]) = (re[0], im[0]);
        for (low, &factor) in self.turns.iter().enumerate() {
            let high = half - low;
            let (a, b) = ((re[low], im[low]), (re[high], -im[high]));
            let even = (0.5 * (a.0 + b.0), 0.5 * (a.1 + b.1));
            let odd = times((0.5 * (a.1 - b.1), -0.5 * (a.0 - b.0)), factor);
            (re[low], im[low]) = plus(even, odd);
            let other = minus(even, odd);
            (re[high], im[high]) = (other.0, -other.1);
        }
    }

    /// Turns `size / 2 + 1` bins back into real numbers, times `size`.
    ///
    /// # Panics
    ///
    /// Panics when the slices are not as long as the plan says.
    pub fn inverse(&mut self, re: &[f32], im: &[f32], output: &mut [f32]) {
        let half = self.re.len();
        assert!(output.len() == half * 2 && re.len() == half + 1 && im.len() == half + 1);
        for (low, &(cosine, sine)) in self.turns.iter().enumerate() {
            let high = half - low;
            let (a, b) = ((re[low], im[low]), (re[high], -im[high]));
            let even = plus(a, b);
            let odd = times(minus(a, b), (cosine, -sine));
            let other = (even.0 + odd.1, odd.0 - even.1);
            (self.re[low], self.im[low]) = (even.0 - odd.1, even.1 + odd.0);
            if high < half {
                (self.re[high], self.im[high]) = other;
            }
        }
        self.half.run(&mut self.im, &mut self.re);
        for (at, pair) in output.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *pair = [self.re[at], self.im[at]];
        }
    }
}

/// The modified discrete cosine transform between an even number of lines and
/// twice as many samples, as AAC, MP3, Vorbis and Opus use it.
pub struct Mdct {
    /// The transform of half the size.
    half: Fourier,
    /// What numbers are turned by before and after it.
    turns: Vec<Pair>,
    /// Room for the real parts.
    re: Vec<f32>,
    /// Room for the imaginary parts.
    im: Vec<f32>,
    /// Room for the lines.
    lines: Vec<f32>,
}

impl Mdct {
    /// Plans the transform of `lines` lines.
    ///
    /// # Panics
    ///
    /// Panics when `lines` is odd or zero.
    pub fn new(lines: usize) -> Self {
        assert!(lines > 0 && lines.is_multiple_of(2));
        let half = lines / 2;
        Self {
            half: Fourier::new(half),
            turns: (0..half).map(|k| turn(8 * k + 1, 16 * lines)).collect(),
            re: vec![0.0; half],
            im: vec![0.0; half],
            lines: vec![0.0; lines],
        }
    }

    /// Returns how many lines it transforms.
    pub fn size(&self) -> usize {
        2 * self.re.len()
    }

    /// Replaces the `size` numbers x of `data` by their cosine transform of
    /// the fourth kind: output k is the sum over n of
    /// `x[n] * cos(PI / size * (n + 1/2) * (k + 1/2))`.
    ///
    /// This holds all that the inverse gives: with h the half of the size, the
    /// samples are `data[h..]`, then all of `data` negated from the end to the
    /// start, then `data[..h]` negated.
    ///
    /// # Panics
    ///
    /// Panics when the slice is not as long as the plan says.
    pub fn fold(&mut self, data: &mut [f32]) {
        let size = self.size();
        assert!(data.len() == size);
        let room = self.re.iter_mut().zip(&mut self.im);
        for (k, (&factor, (re, im))) in self.turns.iter().zip(room).enumerate() {
            (*re, *im) = times((data[2 * k], data[size - 1 - 2 * k]), factor);
        }
        self.half.run(&mut self.re, &mut self.im);
        let room = self.re.iter().zip(&self.im);
        for (k, (&factor, (&re, &im))) in self.turns.iter().zip(room).enumerate() {
            let out = times((re, im), factor);
            data[2 * k] = out.0;
            data[size - 1 - 2 * k] = -out.1;
        }
    }

    /// Turns `size` lines into `2 * size` samples: sample n is the sum over k
    /// of `lines[k] * cos(PI / size * (n + 1/2 + size / 2) * (k + 1/2))`.
    ///
    /// # Panics
    ///
    /// Panics when the slices are not as long as the plan says.
    pub fn inverse(&mut self, lines: &[f32], samples: &mut [f32]) {
        let size = self.size();
        assert!(samples.len() == 2 * size);
        let mut data = std::mem::take(&mut self.lines);
        data.copy_from_slice(lines);
        self.fold(&mut data);
        let (low, high) = data.split_at(size / 2);
        samples[..size / 2].copy_from_slice(high);
        for (to, from) in samples[size / 2..].iter_mut().zip(data.iter().rev()) {
            *to = -from;
        }
        for (to, from) in samples[size * 3 / 2..].iter_mut().zip(low) {
            *to = -from;
        }
        self.lines = data;
    }

    /// Turns `2 * size` samples into `size` lines, each the sum over n of
    /// `samples[n] * cos(PI / size * (n + 1/2 + size / 2) * (k + 1/2))`.
    ///
    /// # Panics
    ///
    /// Panics when the slices are not as long as the plan says.
    pub fn forward(&mut self, samples: &[f32], lines: &mut [f32]) {
        let size = self.size();
        assert!(samples.len() == 2 * size && lines.len() == size);
        let (first, second) = samples.split_at(size);
        let half = size / 2;
        for at in 0..half {
            lines[at] = -second[half + at] - second[half - 1 - at];
            lines[half + at] = first[at] - first[size - 1 - at];
        }
        self.fold(lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns numbers from -1 to 1 that look random.
    fn noise(count: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        (0..count).map(|_| next()).collect()
    }

    /// Asserts that numbers are close to exact ones, next to their size.
    fn close(got: &[f32], want: &[f64], what: &str) {
        let power: f64 = want.iter().map(|x| x * x).sum();
        let error: f64 = got
            .iter()
            .zip(want)
            .map(|(&g, w)| (f64::from(g) - w).powi(2))
            .sum();
        let ratio = (error / power).sqrt();
        assert!(ratio < 2.5e-7, "{what}: {ratio:e}");
    }

    /// Transforms slowly and exactly.
    fn slow(re: &[f32], im: &[f32]) -> (Vec<f64>, Vec<f64>) {
        let size = re.len();
        (0..size)
            .map(|k| {
                (0..size).fold((0.0, 0.0), |sum, n| {
                    let (sine, cosine) =
                        (-2.0 * PI * (n * k % size) as f64 / size as f64).sin_cos();
                    let (a, b) = (f64::from(re[n]), f64::from(im[n]));
                    (sum.0 + a * cosine - b * sine, sum.1 + a * sine + b * cosine)
                })
            })
            .unzip()
    }

    /// All kinds of sizes agree with the definition, and plain and wide code
    /// give the same bits.
    #[test]
    fn complex() {
        for size in [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 25, 30, 32, 49, 60, 64, 77, 120, 128, 240, 256,
            480, 512, 960, 1000, 1024, 2048,
        ] {
            let (re, im) = (noise(size, 1), noise(size, 2));
            let mut plan = Fourier::new(size);
            let (mut a, mut b) = (re.clone(), im.clone());
            plan.run(&mut a, &mut b);
            let (want_re, want_im) = slow(&re, &im);
            let got = [&a[..], &b].concat();
            close(
                &got,
                &[want_re, want_im].concat(),
                &format!("complex {size}"),
            );
            #[cfg(target_arch = "x86_64")]
            {
                plan.wide = false;
                let (mut c, mut d) = (re.clone(), im.clone());
                plan.run(&mut c, &mut d);
                assert!(a == c && b == d, "{size}");
            }
            plan.run(&mut b, &mut a);
            let scaled = |list: &[f32]| list.iter().map(|&x| f64::from(x) * size as f64).collect();
            let (want_re, want_im): (Vec<f64>, Vec<f64>) = (scaled(&re), scaled(&im));
            close(
                &[a, b].concat(),
                &[want_re, want_im].concat(),
                &format!("inverse {size}"),
            );
        }
    }

    /// Real numbers give the bins that complex ones do, and come back.
    #[test]
    fn real() {
        for size in [2, 4, 6, 8, 10, 32, 128, 480, 1024, 2048] {
            let input = noise(size, 3);
            let (mut re, mut im) = (vec![0.0; size / 2 + 1], vec![0.0; size / 2 + 1]);
            let mut plan = Real::new(size);
            plan.forward(&input, &mut re, &mut im);
            let (want_re, want_im) = slow(&input, &vec![0.0; size]);
            let want = [&want_re[..=size / 2], &want_im[..=size / 2]].concat();
            close(&[&re[..], &im].concat(), &want, &format!("real {size}"));
            let mut back = vec![0.0; size];
            plan.inverse(&re, &im, &mut back);
            let want: Vec<f64> = input.iter().map(|&x| f64::from(x) * size as f64).collect();
            close(&back, &want, &format!("real inverse {size}"));
        }
    }

    /// The cosine transform agrees with its definition both ways.
    #[test]
    fn mdct() {
        for size in [
            2, 4, 6, 12, 18, 32, 36, 64, 120, 128, 240, 480, 960, 1024, 1920,
        ] {
            let factor = |n: usize, k: usize| {
                let turns = ((2 * n + 1 + size) * (2 * k + 1)) % (8 * size);
                (PI * turns as f64 / (4 * size) as f64).cos()
            };
            let mut plan = Mdct::new(size);
            let lines = noise(size, 4);
            let mut samples = vec![0.0; 2 * size];
            plan.inverse(&lines, &mut samples);
            let sum = |n| (0..size).map(|k| f64::from(lines[k]) * factor(n, k)).sum();
            let want: Vec<f64> = (0..2 * size).map(sum).collect();
            close(&samples, &want, &format!("inverse {size}"));
            let samples = noise(2 * size, 5);
            let mut lines = vec![0.0; size];
            plan.forward(&samples, &mut lines);
            let sum = |k| {
                (0..2 * size)
                    .map(|n| f64::from(samples[n]) * factor(n, k))
                    .sum()
            };
            let want: Vec<f64> = (0..size).map(sum).collect();
            close(&lines, &want, &format!("forward {size}"));
        }
    }
}
