//! Filters with any poles and zeros.

use super::biquad::settle;
use super::{Env, Io, Unit};
use std::f64::consts::PI;

/// The most factors of a kind.
pub const MOST_FACTORS: usize = 20;

/// The last inputs and outputs of a channel, the newest first.
#[derive(Clone, Copy, Default)]
struct Past {
    /// The inputs.
    x: [f64; MOST_FACTORS],
    /// The outputs.
    y: [f64; MOST_FACTORS],
}

/// Computes each output from inputs and outputs before.
pub struct Iir {
    /// The factors of the inputs.
    forward: Vec<f64>,
    /// The factors of the outputs; the first is 1.
    back: Vec<f64>,
    /// The past of each channel.
    past: Vec<Past>,
    /// How long it is heard after its input ends, in seconds.
    tail: f64,
}

impl Iir {
    /// Makes a filter of factors, of which the first for outputs is not zero.
    pub fn new(forward: &[f64], back: &[f64], rate: f64) -> Iir {
        let first = back[0];
        let mut made = Iir {
            forward: forward.iter().map(|own| own / first).collect(),
            back: back.iter().map(|own| own / first).collect(),
            past: Vec::new(),
            tail: 0.0,
        };
        made.tail = made.measure(rate);
        made
    }

    /// Finds how long a single sample can be heard, in seconds.
    fn measure(&self, rate: f64) -> f64 {
        const LONGEST: f64 = 30.0;
        let most = (rate * LONGEST).min(2_000_000.0) as usize;
        let mut past = Past::default();
        let mut loud = 0;
        let mut top = 0f64;
        for at in 0..most {
            let out = self.step(&mut past, f64::from(u8::from(at == 0)));
            top = top.max(out.abs());
            if out.abs() > top * 1e-6 {
                loud = at;
            }
            if at > loud + 4096 {
                break;
            }
        }
        if loud + 4097 >= most {
            return LONGEST;
        }
        (loud + self.forward.len().max(self.back.len())) as f64 / rate
    }

    /// Computes an output.
    #[inline]
    fn step(&self, past: &mut Past, x: f64) -> f64 {
        let mut y = self.forward[0] * x;
        for (factor, x) in self.forward[1..].iter().zip(&past.x) {
            y += factor * x;
        }
        for (factor, y_before) in self.back[1..].iter().zip(&past.y) {
            y -= factor * y_before;
        }
        let count = self.forward.len().max(self.back.len()) - 1;
        if count > 0 {
            past.x.copy_within(..count - 1, 1);
            past.y.copy_within(..count - 1, 1);
            (past.x[0], past.y[0]) = (x, y);
        }
        y
    }

    /// Returns how loud and how much later a frequency comes out, which is a
    /// part of the highest one.
    pub fn response(&self, frequency: f64) -> (f32, f32) {
        if !(0.0..=1.0).contains(&frequency) {
            return (f32::NAN, f32::NAN);
        }
        let (sin, cos) = (-PI * frequency).sin_cos();
        let sum = |factors: &[f64]| {
            factors.iter().rev().fold((0.0, 0.0), |(re, im), own| {
                (re * cos - im * sin + own, re * sin + im * cos)
            })
        };
        let (top, low) = (sum(&self.forward), sum(&self.back));
        let size = low.0 * low.0 + low.1 * low.1;
        let re = (top.0 * low.0 + top.1 * low.1) / size;
        let im = (top.1 * low.0 - top.0 * low.1) / size;
        (re.hypot(im) as f32, im.atan2(re) as f32)
    }
}

impl Unit for Iir {
    fn process(&mut self, io: Io<'_>, _: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let count = input.count();
        let mut all = std::mem::take(&mut self.past);
        all.resize(count, Past::default());
        let is_still = |past: &Past| past.x.iter().chain(&past.y).all(|own| *own == 0.0);
        if input.is_silent() && all.iter().all(is_still) {
            bus.clear(count);
        } else {
            let blocks = bus.open(count).iter_mut().zip(input.channels());
            for ((to, from), past) in blocks.zip(&mut all) {
                for (to, from) in to.iter_mut().zip(from) {
                    *to = self.step(past, f64::from(*from)) as f32;
                }
                past.x = past.x.map(settle);
                past.y = past.y.map(settle);
            }
        }
        self.past = all;
        true
    }

    fn tail(&self) -> f64 {
        self.tail
    }
}
