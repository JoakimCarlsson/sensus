//! A small Fourier transform for sizes that are powers of two.

use std::f64::consts::TAU;

/// Transforms a number of real samples, which is a power of two, and back.
pub struct Spectrum {
    /// Half the number of samples.
    half: usize,
    /// Points of the unit circle, clockwise, for passes over half the samples.
    turns: Vec<(f64, f64)>,
    /// Those that take the two halves of the samples apart.
    parts: Vec<(f64, f64)>,
    /// Where each number goes before the first pass.
    places: Vec<u32>,
}

impl Spectrum {
    /// Makes a transform of `size` samples.
    ///
    /// # Panics
    ///
    /// Panics if that is no power of two or less than 4.
    pub fn new(size: usize) -> Spectrum {
        assert!(size.is_power_of_two() && size >= 4);
        let half = size / 2;
        let turn = |at: usize, whole: usize| {
            let (sin, cos) = (-TAU * at as f64 / whole as f64).sin_cos();
            (cos, sin)
        };
        let mut turns = Vec::with_capacity(half);
        let mut length = 2;
        while length <= half {
            turns.extend((0..length / 2).map(|at| turn(at, length)));
            length *= 2;
        }
        let shift = u32::BITS - half.trailing_zeros();
        Spectrum {
            half,
            turns,
            parts: (0..=half / 2).map(|at| turn(at, size)).collect(),
            places: (0..half as u32)
                .map(|at| at.reverse_bits() >> shift)
                .collect(),
        }
    }

    /// Returns the number of lines: half the samples and one.
    pub fn lines(&self) -> usize {
        self.half + 1
    }

    /// Does the first two passes, whose turns are quarters of the circle.
    fn begin(re: &mut [f64], im: &mut [f64]) {
        let fours = re.as_chunks_mut::<4>().0.iter_mut();
        for (re, im) in fours.zip(im.as_chunks_mut::<4>().0) {
            let (a, b) = (re[0] + re[1], im[0] + im[1]);
            let (c, d) = (re[0] - re[1], im[0] - im[1]);
            let (e, f) = (re[2] + re[3], im[2] + im[3]);
            let (g, h) = (im[2] - im[3], re[3] - re[2]);
            *re = [a + e, c + g, a - e, c - g];
            *im = [b + f, d + h, b - f, d - h];
        }
    }

    /// Transforms complex numbers that are in the order of [`Self::places`].
    fn run(&self, re: &mut [f64], im: &mut [f64]) {
        let (mut length, mut turns) = (2, &self.turns[..]);
        if self.half >= 4 {
            Self::begin(re, im);
            (length, turns) = (8, &turns[3..]);
        }
        while length <= self.half {
            let step = length / 2;
            let (own, rest) = turns.split_at(step);
            turns = rest;
            for (re, im) in re.chunks_exact_mut(length).zip(im.chunks_exact_mut(length)) {
                let (re_low, re_high) = re.split_at_mut(step);
                let (im_low, im_high) = im.split_at_mut(step);
                let low = re_low.iter_mut().zip(im_low);
                let high = re_high.iter_mut().zip(im_high);
                for (((a, b), (c, d)), (cos, sin)) in low.zip(high).zip(own) {
                    let (x, y) = (*c * cos - *d * sin, *c * sin + *d * cos);
                    (*c, *d) = (*a - x, *b - y);
                    (*a, *b) = (*a + x, *b + y);
                }
            }
            length *= 2;
        }
    }

    /// Turns samples into the real and imaginary parts of their lines.
    pub fn forward(&self, samples: &[f32], re: &mut [f64], im: &mut [f64]) {
        let half = self.half;
        for (at, place) in self.places.iter().enumerate() {
            let place = *place as usize * 2;
            (re[at], im[at]) = (samples[place].into(), samples[place + 1].into());
        }
        self.run(&mut re[..half], &mut im[..half]);
        (re[half], im[half]) = (re[0], im[0]);
        for at in 0..=half / 2 {
            let (cos, sin) = self.parts[at];
            let other = half - at;
            let (a, b, c, d) = (re[at], im[at], re[other], im[other]);
            let (even_re, even_im) = ((a + c) * 0.5, (b - d) * 0.5);
            let (odd_re, odd_im) = ((b + d) * 0.5, (c - a) * 0.5);
            let (x, y) = (odd_re * cos - odd_im * sin, odd_re * sin + odd_im * cos);
            (re[at], im[at]) = (even_re + x, even_im + y);
            (re[other], im[other]) = (even_re - x, y - even_im);
        }
    }

    /// Turns lines into samples, half the size times as large as those they came
    /// from. The lines are used up.
    pub fn inverse(&self, re: &mut [f64], im: &mut [f64], samples: &mut [f32]) {
        let half = self.half;
        for at in 0..=half / 2 {
            let (cos, sin) = self.parts[at];
            let other = half - at;
            let (a, b, c, d) = (re[at], im[at], re[other], im[other]);
            let (even_re, even_im) = ((a + c) * 0.5, (b - d) * 0.5);
            let (x, y) = ((a - c) * 0.5, (b + d) * 0.5);
            let (odd_re, odd_im) = (x * cos + y * sin, y * cos - x * sin);
            (re[at], im[at]) = (even_re - odd_im, even_im + odd_re);
            (re[other], im[other]) = (even_re + odd_im, odd_re - even_im);
        }
        for im in im.iter_mut().take(half) {
            *im = -*im;
        }
        for (at, place) in self.places.iter().enumerate() {
            let place = *place as usize;
            if at < place {
                re.swap(at, place);
                im.swap(at, place);
            }
        }
        self.run(&mut re[..half], &mut im[..half]);
        for (at, pair) in samples
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .enumerate()
            .take(half)
        {
            (pair[0], pair[1]) = (re[at] as f32, -im[at] as f32);
        }
    }
}
