//! Brings sound at 48 kHz to the rates of the speech layer.

use super::analyse::HISTORY;
use crate::opus::celt::seek::product;

/// How many samples at 48 kHz on each side a result is made of.
pub const REACH: usize = 48;

/// The filter for one rate.
#[derive(Clone, Debug)]
pub struct Downsampler {
    /// The thousands of samples in a second that come out.
    rate: usize,
    /// The samples that the next frame has before it, if they are known.
    known: Option<[f32; HISTORY]>,
    /// The weights of the sample in the middle and those after it.
    taps: [f32; REACH + 1],
    /// The same the other way round.
    turned: [f32; REACH + 1],
}

impl Downsampler {
    /// Makes the filter for a rate.
    pub fn new(rate: usize) -> Self {
        let step = 48 / rate;
        let edge = 0.985 / step as f64;
        let mut taps = [0.0; REACH + 1];
        for (n, tap) in taps.iter_mut().enumerate() {
            let x = n as f64;
            let angle = std::f64::consts::PI * x;
            let sinc = if n == 0 {
                edge
            } else {
                (angle * edge).sin() / angle
            };
            let part = std::f64::consts::PI * x / (REACH + 1) as f64;
            let window = 0.42 + 0.5 * part.cos() + 0.08 * (2.0 * part).cos();
            *tap = (sinc * window * 32768.0) as f32;
        }
        Downsampler {
            rate,
            known: None,
            turned: std::array::from_fn(|n| taps[REACH - n]),
            taps,
        }
    }

    /// Returns how many samples at 48 kHz one that comes out stands for.
    pub fn step(&self) -> usize {
        48 / self.rate
    }

    /// Forgets the last samples, after some were left out.
    pub fn clear(&mut self) {
        self.known = None;
    }

    /// Fills `out` with samples, as loud as numbers of 16 bits, of which the one
    /// after [`HISTORY`] others is at `start`. The next frame begins `count`
    /// samples later.
    pub fn run(&mut self, samples: &[f32], start: usize, count: usize, out: &mut [f32]) {
        let first = start - HISTORY * self.step();
        let mut made = 0;
        if let Some(known) = &self.known {
            out[..HISTORY].copy_from_slice(known);
            made = HISTORY;
        }
        for (n, out) in out.iter_mut().enumerate().skip(made) {
            let at = first + n * self.step();
            let after = &samples[at..=at + REACH];
            let before = &samples[at - REACH..=at];
            *out = product(after, &self.taps) + product(before, &self.turned)
                - samples[at] * self.taps[0];
        }
        self.known = out[count..].first_chunk().copied();
    }
}
