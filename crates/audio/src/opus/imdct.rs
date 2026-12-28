//! The cosine transform behind overlapping blocks, which Vorbis uses as well.

use std::f64::consts::PI;
use std::ops::{Add, Mul, Sub};

/// How many values are worked on at once.
const WIDE: usize = 4;

/// Some values next to each other.
#[derive(Clone, Copy)]
struct Lanes<const W: usize>([f32; W]);

impl<const W: usize> Lanes<W> {
    /// Combines two lists of values one by one.
    #[inline(always)]
    fn zip(self, other: Self, with: impl Fn(f32, f32) -> f32) -> Self {
        Lanes(std::array::from_fn(|n| with(self.0[n], other.0[n])))
    }

    /// Reads the values at a place of a list.
    #[inline(always)]
    fn read(list: &[f32], at: usize) -> Self {
        let mut lanes = [0.0; W];
        lanes.copy_from_slice(&list[at..at + W]);
        Lanes(lanes)
    }

    /// Writes the values to a place of a list.
    #[inline(always)]
    fn write(self, list: &mut [f32], at: usize) {
        list[at..at + W].copy_from_slice(&self.0);
    }
}

impl<const W: usize> Add for Lanes<W> {
    type Output = Self;

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        self.zip(other, |a, b| a + b)
    }
}

impl<const W: usize> Sub for Lanes<W> {
    type Output = Self;

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        self.zip(other, |a, b| a - b)
    }
}

impl<const W: usize> Mul for Lanes<W> {
    type Output = Self;

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        self.zip(other, |a, b| a * b)
    }
}

/// Complex numbers next to each other.
#[derive(Clone, Copy)]
struct Complex<const W: usize> {
    /// The real parts.
    real: Lanes<W>,
    /// The imaginary parts.
    imaginary: Lanes<W>,
}

impl<const W: usize> Complex<W> {
    /// The same number everywhere.
    #[inline(always)]
    fn all(real: f32, imaginary: f32) -> Self {
        Complex {
            real: Lanes([real; W]),
            imaginary: Lanes([imaginary; W]),
        }
    }

    /// Multiplies with a real number.
    #[inline(always)]
    fn scale(self, by: f32) -> Self {
        let by = Lanes([by; W]);
        Complex {
            real: self.real * by,
            imaginary: self.imaginary * by,
        }
    }

    /// Turns by a quarter clockwise.
    #[inline(always)]
    fn quarter(self) -> Self {
        Complex {
            real: self.imaginary,
            imaginary: Lanes([0.0; W]) - self.real,
        }
    }
}

impl<const W: usize> Add for Complex<W> {
    type Output = Self;

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        Complex {
            real: self.real + other.real,
            imaginary: self.imaginary + other.imaginary,
        }
    }
}

impl<const W: usize> Sub for Complex<W> {
    type Output = Self;

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        Complex {
            real: self.real - other.real,
            imaginary: self.imaginary - other.imaginary,
        }
    }
}

impl<const W: usize> Mul for Complex<W> {
    type Output = Self;

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        Complex {
            real: self.real * other.real - self.imaginary * other.imaginary,
            imaginary: self.real * other.imaginary + self.imaginary * other.real,
        }
    }
}

/// Transforms the first `RADIX` of the values.
#[inline(always)]
fn small<const RADIX: usize, const W: usize>(v: [Complex<W>; 5]) -> [Complex<W>; 5] {
    let [a, b, c, d, e] = v;
    match RADIX {
        2 => [a + b, a - b, c, d, e],
        3 => {
            let sum = b + c;
            let side = (b - c).scale(0.866_025_4).quarter();
            let middle = a - sum.scale(0.5);
            [a + sum, middle + side, middle - side, d, e]
        }
        4 => {
            let (even, even_side) = (a + c, a - c);
            let (odd, odd_side) = (b + d, (b - d).quarter());
            [
                even + odd,
                even_side + odd_side,
                even - odd,
                even_side - odd_side,
                e,
            ]
        }
        _ => {
            let (near, near_side) = (b + e, b - e);
            let (far, far_side) = (c + d, c - d);
            let one = a + near.scale(0.309_017) - far.scale(0.809_017);
            let two = a - near.scale(0.809_017) + far.scale(0.309_017);
            let one_side = near_side.scale(0.951_056_5) + far_side.scale(0.587_785_25);
            let two_side = near_side.scale(0.587_785_25) - far_side.scale(0.951_056_5);
            let (one_side, two_side) = (one_side.quarter(), two_side.quarter());
            [
                a + near + far,
                one + one_side,
                two + two_side,
                two - two_side,
                one - one_side,
            ]
        }
    }
}

/// Real and imaginary parts in lists of their own.
#[derive(Clone, Default)]
struct Parts {
    /// The real parts.
    real: Vec<f32>,
    /// The imaginary parts.
    imaginary: Vec<f32>,
}

impl Parts {
    /// Makes zeros.
    fn new(length: usize) -> Self {
        Parts {
            real: vec![0.0; length],
            imaginary: vec![0.0; length],
        }
    }

    /// Reads the numbers at a place.
    #[inline(always)]
    fn read<const W: usize>(&self, at: usize) -> Complex<W> {
        Complex {
            real: Lanes::read(&self.real, at),
            imaginary: Lanes::read(&self.imaginary, at),
        }
    }

    /// Writes numbers to a place.
    #[inline(always)]
    fn write<const W: usize>(&mut self, at: usize, value: Complex<W>) {
        value.real.write(&mut self.real, at);
        value.imaginary.write(&mut self.imaginary, at);
    }
}

/// One step of the Fourier transform.
#[derive(Clone)]
struct Step {
    /// How many values are transformed together.
    radix: usize,
    /// How many transforms lie side by side.
    stride: usize,
    /// How each group is turned: a list for each value but the first, one after
    /// the other.
    turns: Parts,
}

impl Step {
    /// Runs the first step, whose transforms do not lie side by side.
    fn first(&self, from: &Parts, to: &mut Parts) {
        let groups = from.real.len() / 4;
        let whole = groups / WIDE * WIDE;
        for group in (0..whole).step_by(WIDE) {
            self.group::<WIDE>(from, to, groups, group);
        }
        for group in whole..groups {
            self.group::<1>(from, to, groups, group);
        }
    }

    /// Transforms some groups of the first step.
    #[inline(always)]
    fn group<const W: usize>(&self, from: &Parts, to: &mut Parts, groups: usize, group: usize) {
        let mut values = [Complex::<W>::all(0.0, 0.0); 5];
        for (n, value) in values[..4].iter_mut().enumerate() {
            *value = from.read(n * groups + group);
        }
        values = small::<4, W>(values);
        for (n, value) in values[1..4].iter_mut().enumerate() {
            *value = *value * self.turns.read(n * groups + group);
        }
        let real = &mut to.real[group * 4..(group + W) * 4];
        let imaginary = &mut to.imaginary[group * 4..(group + W) * 4];
        for lane in 0..W {
            for n in 0..4 {
                real[lane * 4 + n] = values[n].real.0[lane];
                imaginary[lane * 4 + n] = values[n].imaginary.0[lane];
            }
        }
    }

    /// Runs a later step.
    #[inline(always)]
    fn run<const RADIX: usize>(&self, from: &Parts, to: &mut Parts) {
        let part = from.real.len() / RADIX;
        let groups = part / self.stride;
        for group in 0..groups {
            let mut turns = [Complex::<WIDE>::all(1.0, 0.0); 5];
            for (n, turn) in turns[1..RADIX].iter_mut().enumerate() {
                let at = n * groups + group;
                *turn = Complex::all(self.turns.real[at], self.turns.imaginary[at]);
            }
            for side in (0..self.stride).step_by(WIDE) {
                let mut values = [Complex::<WIDE>::all(0.0, 0.0); 5];
                for (n, value) in values[..RADIX].iter_mut().enumerate() {
                    *value = from.read(n * part + group * self.stride + side);
                }
                values = small::<RADIX, WIDE>(values);
                let at = group * RADIX * self.stride + side;
                to.write(at, values[0]);
                for n in 1..RADIX {
                    to.write(at + n * self.stride, values[n] * turns[n]);
                }
            }
        }
    }
}

/// Transforms blocks of one size.
#[derive(Clone)]
pub struct Imdct {
    /// How many coefficients a block has.
    size: usize,
    /// How values are turned before and after the Fourier transform.
    turns: Parts,
    /// The steps of the Fourier transform.
    steps: Vec<Step>,
    /// Where steps read from.
    from: Parts,
    /// Where steps write to.
    to: Parts,
}

impl Imdct {
    /// Prepares for blocks of `size` coefficients, which is a multiple of 8 made
    /// up of the factors 2, 3 and 5. Results are multiplied with `scale`.
    pub fn new(size: usize, scale: f64) -> Self {
        let half = size / 2;
        let mut turns = Parts::new(half);
        for n in 0..half {
            let angle = -PI * (8 * n + 1) as f64 / (8 * size) as f64;
            turns.real[n] = (angle.cos() * scale.sqrt()) as f32;
            turns.imaginary[n] = (angle.sin() * scale.sqrt()) as f32;
        }
        let mut steps = Vec::new();
        let (mut left, mut stride) = (half, 1);
        while left > 1 {
            let radix = [4, 2, 3, 5]
                .into_iter()
                .find(|radix| left % radix == 0)
                .unwrap_or(left);
            let groups = left / radix;
            let mut turns = Parts::new((radix - 1) * groups);
            for n in 1..radix {
                for group in 0..groups {
                    let angle = -2.0 * PI * (n * group) as f64 / left as f64;
                    turns.real[(n - 1) * groups + group] = angle.cos() as f32;
                    turns.imaginary[(n - 1) * groups + group] = angle.sin() as f32;
                }
            }
            steps.push(Step {
                radix,
                stride,
                turns,
            });
            left = groups;
            stride *= radix;
        }
        Imdct {
            size,
            turns,
            steps,
            from: Parts::new(half),
            to: Parts::new(half),
        }
    }

    /// Transforms every `stride`th value of `input` to `output`, which gets
    /// `size` values: sample `n` is the sum over `k` of coefficient `k` times
    /// the cosine of `pi / size * (n + 1/2) * (k + 1/2)`. The samples of the
    /// block that overlaps its neighbors are, from its start, the second half
    /// of them, then all backwards and negated, then the first half negated.
    pub fn run(&mut self, input: &[f32], stride: usize, output: &mut [f32]) {
        let last = self.size - 1;
        let input = &input[..last * stride + 1];
        let turns = self.turns.real.iter().zip(&self.turns.imaginary);
        let from = self.from.real.iter_mut().zip(&mut self.from.imaginary);
        for (n, ((real, imaginary), (cos, sin))) in from.zip(turns).enumerate() {
            let (a, b) = (input[2 * n * stride], input[(last - 2 * n) * stride]);
            *real = a * cos - b * sin;
            *imaginary = a * sin + b * cos;
        }
        for step in &self.steps {
            match (step.stride, step.radix) {
                (1, _) => step.first(&self.from, &mut self.to),
                (_, 2) => step.run::<2>(&self.from, &mut self.to),
                (_, 3) => step.run::<3>(&self.from, &mut self.to),
                (_, 4) => step.run::<4>(&self.from, &mut self.to),
                _ => step.run::<5>(&self.from, &mut self.to),
            }
            std::mem::swap(&mut self.from, &mut self.to);
        }
        let output = &mut output[..self.size];
        let turns = self.turns.real.iter().zip(&self.turns.imaginary);
        let from = self.from.real.iter().zip(&self.from.imaginary);
        for (n, ((real, imaginary), (cos, sin))) in from.zip(turns).enumerate() {
            output[2 * n] = real * cos - imaginary * sin;
            output[last - 2 * n] = -(real * sin + imaginary * cos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compares with the sum the transform stands for.
    #[test]
    fn matches_the_sum() {
        for size in [32, 120, 240, 480, 960, 1024] {
            let input: Vec<f32> = (0..size).map(|n| (n * n % 17) as f32 - 8.0).collect();
            let mut output = vec![0.0; size];
            Imdct::new(size, 0.5).run(&input, 1, &mut output);
            for (n, &sample) in output.iter().enumerate() {
                let step = PI / size as f64 * (n as f64 + 0.5);
                let sum: f64 = input
                    .iter()
                    .enumerate()
                    .map(|(k, &x)| f64::from(x) * (step * (k as f64 + 0.5)).cos())
                    .sum();
                assert!((sum / 2.0 - f64::from(sample)).abs() < 1e-2, "{size} {n}");
            }
        }
    }
}
