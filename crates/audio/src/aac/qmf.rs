//! The filter bank that spectral band replication works between.

use super::tables::BANK;
use crate::fourier::Fourier;
use std::f64::consts::PI;

/// How large full scale is in subbands.
const FULL: f32 = 32768.0;

/// The real or the imaginary parts of the samples of all subbands at a time.
pub(crate) type Row = [f32; 64];

/// Samples of subbands: first by time, then by subband.
#[derive(Clone)]
pub(crate) struct Subbands {
    /// The real parts.
    pub re: Vec<Row>,
    /// The imaginary parts.
    pub im: Vec<Row>,
}

impl Subbands {
    /// Makes silence for a number of times.
    pub fn new(times: usize) -> Self {
        Self {
            re: vec![[0.0; 64]; times],
            im: vec![[0.0; 64]; times],
        }
    }
}

/// Returns a factor of the window, which is given only up to its middle.
fn window(at: usize) -> f32 {
    match at {
        ..=320 => BANK[at],
        _ => {
            let sign = if (at / 128) % 2 == 1 { -1.0 } else { 1.0 };
            let mirror = BANK[640 - at];
            let own = if ((640 - at) / 128) % 2 == 1 {
                -1.0
            } else {
                1.0
            };
            mirror * sign * own
        }
    }
}

/// Returns the point of the unit circle at an angle.
fn point(angle: f64) -> (f32, f32) {
    (angle.cos() as f32, angle.sin() as f32)
}

/// Multiplies two complex numbers.
#[inline(always)]
fn times(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

/// Splits samples into 32 subbands.
pub(crate) struct Analysis {
    /// Every other factor of the window.
    window: Vec<f32>,
    /// What numbers are turned by before the transform.
    before: Vec<(f32, f32)>,
    /// What subbands are turned by after the transform.
    after: Vec<(f32, f32)>,
    /// The transform.
    transform: Fourier,
}

impl Analysis {
    /// How many samples of before are needed.
    pub const PAST: usize = 288;

    /// Prepares the filter bank.
    pub fn new() -> Self {
        Self {
            window: (0..320).map(|at| window(2 * at) * 2.0 * FULL).collect(),
            before: (0..32).map(|n| point(PI * n as f64 / 64.0)).collect(),
            after: (0..32)
                .map(|k| point(-PI * (k as f64 + 0.5) / 128.0))
                .collect(),
            transform: Fourier::new(32),
        }
    }

    /// Splits 32 samples that follow `PAST` earlier ones.
    pub fn run(&mut self, samples: &[f32], re: &mut Row, im: &mut Row) {
        let samples = &samples[..320];
        let mut sums = [0.0; 64];
        let windows = self.window.as_chunks::<64>().0;
        for (samples, window) in samples.rchunks_exact(64).zip(windows) {
            for ((sum, sample), factor) in sums.iter_mut().zip(samples.iter().rev()).zip(window) {
                *sum += sample * factor;
            }
        }
        let (mut a, mut b) = ([0.0; 32], [0.0; 32]);
        for n in 0..32 {
            (a[n], b[n]) = times((sums[n], sums[n + 32]), self.before[n]);
        }
        self.transform.run(&mut b, &mut a);
        for k in 0..32 {
            let bin = if k % 2 == 0 {
                (a[k / 2], b[k / 2])
            } else {
                (a[(63 - k) / 2], -b[(63 - k) / 2])
            };
            (re[k], im[k]) = times(bin, self.after[k]);
        }
    }
}

/// Joins subbands to samples: 64 of them, or 32 for half the rate.
pub(crate) struct Synthesis {
    /// How many subbands it joins.
    bands: usize,
    /// The window.
    window: Vec<f32>,
    /// What subbands are turned by before the transform.
    before: Vec<(f32, f32)>,
    /// What numbers are turned by after the transform.
    after: Vec<(f32, f32)>,
    /// The transform.
    transform: Fourier,
}

/// What a channel needs of the subbands before.
#[derive(Clone)]
pub(crate) struct Joined {
    /// The transformed subbands, the last ones first.
    list: Vec<f32>,
    /// Where they start.
    start: usize,
}

impl Synthesis {
    /// Prepares the filter bank for 64 or 32 subbands.
    pub fn new(bands: usize) -> Self {
        let step = 64 / bands;
        let delay = 2.0 * bands as f64 - if bands == 64 { 0.5 } else { 0.25 };
        let part = |k: usize| PI * (k as f64 + 0.5) / bands as f64;
        Self {
            bands,
            window: (0..10 * bands)
                .map(|at| window(at * step) / 64.0 / FULL)
                .collect(),
            before: (0..bands).map(|k| point(-part(k) * delay)).collect(),
            after: (0..bands)
                .map(|n| point(PI * n as f64 / (2 * bands) as f64))
                .collect(),
            transform: Fourier::new(bands),
        }
    }

    /// Returns what a channel starts with.
    pub fn silence(&self) -> Joined {
        Joined {
            list: vec![0.0; 40 * self.bands],
            start: 20 * self.bands,
        }
    }

    /// Returns how many subbands it joins.
    pub fn size(&self) -> usize {
        self.bands
    }

    /// Joins the subbands of a frame to samples.
    pub fn run_all(&mut self, past: &mut Joined, subbands: &Subbands, samples: &mut [f32]) {
        let rows = subbands.re.iter().zip(&subbands.im);
        for (samples, (re, im)) in samples.chunks_exact_mut(self.bands).zip(rows) {
            self.run(past, re, im, samples);
        }
    }

    /// Joins the subbands at a time to as many samples.
    pub fn run(&mut self, past: &mut Joined, re: &Row, im: &Row, samples: &mut [f32]) {
        let bands = self.bands;
        if past.start == 0 {
            past.list.copy_within(..18 * bands, 22 * bands);
            past.start = 22 * bands;
        }
        past.start -= 2 * bands;
        let (mut a, mut b) = ([0.0; 64], [0.0; 64]);
        let (a, b) = (&mut a[..bands], &mut b[..bands]);
        for j in 0..bands {
            let k = if j < bands / 2 {
                2 * j
            } else {
                2 * bands - 1 - 2 * j
            };
            let turned = times((re[k], im[k]), self.before[k]);
            (a[j], b[j]) = if j < bands / 2 {
                turned
            } else {
                (turned.0, -turned.1)
            };
        }
        self.transform.run(b, a);
        let list = &mut past.list[past.start..];
        for n in 0..bands {
            let value = times((a[n], b[n]), self.after[n]);
            (list[n], list[n + bands]) = (value.0, -value.1);
        }
        let samples = &mut samples[..bands];
        samples.fill(0.0);
        for (part, window) in self.window.chunks_exact(2 * bands).enumerate() {
            let (near, far) = window.split_at(bands);
            let list = &list[4 * part * bands..][..4 * bands];
            let (first, last) = (&list[..bands], &list[3 * bands..]);
            for at in 0..bands {
                samples[at] += first[at] * near[at] + last[at] * far[at];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Samples come back from subbands with the delay of the filter bank, at
    /// twice the rate and at the same.
    #[test]
    fn round_trip() {
        let wave = |at: f64| (at * 0.11).sin() as f32 * 0.5;
        let input: Vec<f32> = (0..2048).map(|at| wave(f64::from(at))).collect();
        let mut analysis = Analysis::new();
        for bands in [32, 64] {
            let mut synthesis = Synthesis::new(bands);
            let mut past = synthesis.silence();
            let mut output = Vec::new();
            for samples in input.windows(320).step_by(32) {
                let (mut re, mut im) = ([0.0; 64], [0.0; 64]);
                analysis.run(samples, &mut re, &mut im);
                let mut part = vec![0.0; bands];
                synthesis.run(&mut past, &re, &im, &mut part);
                output.extend(part);
            }
            let step = 32.0 / bands as f64;
            let error = |delay: f64| {
                let range = output.iter().enumerate().skip(bands * 12);
                let errors =
                    range.map(|(at, sample)| (sample - wave(at as f64 * step + delay)).abs());
                errors.fold(0.0, f32::max)
            };
            let best = (0..2560)
                .map(|at| f64::from(at) * 0.125)
                .min_by(|&a, &b| error(a).total_cmp(&error(b)));
            let best = best.unwrap_or_default();
            assert!(error(best) < 2e-3, "{bands}: {best} {}", error(best));
        }
    }
}
