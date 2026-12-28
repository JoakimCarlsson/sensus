//! Nodes that replace each value with one of a curve.

use super::bus::{Block, QUANTUM};
use super::{Env, Io, Unit};
use std::f64::consts::PI;
use std::sync::Arc;

/// How many samples count for one between two others.
const TAPS: usize = 128;

/// Returns a window of Blackman at a place from 0 to 1.
fn window(place: f64) -> f64 {
    const ALPHA: f64 = 0.16;
    let (first, third) = ((1.0 - ALPHA) / 2.0, ALPHA / 2.0);
    first - 0.5 * (2.0 * PI * place).cos() + third * (4.0 * PI * place).cos()
}

/// Returns the factors for a value in the middle between two samples.
fn between(taps: usize) -> Vec<f32> {
    let factor = |at: usize| {
        let place = at as f64 - (taps / 2) as f64 + 0.5;
        let angle = PI * place;
        (angle.sin() / angle * window((at as f64 + 0.5) / taps as f64)) as f32
    };
    (0..taps).map(factor).collect()
}

/// Adds up the samples before each one, weighted. `past` holds one less than
/// there are factors before the samples.
fn sum_up(past: &[f32], factors: &[f32], out: &mut [f32]) {
    let first = factors.len() - 1;
    out.fill(0.0);
    for (at, factor) in factors.iter().enumerate() {
        let from = &past[first - at..first - at + out.len()];
        for (out, from) in out.iter_mut().zip(from) {
            *out += from * factor;
        }
    }
}

/// Doubles the number of samples, or halves it again.
#[derive(Clone)]
struct Doubler {
    /// The samples that count for others later on the way up.
    up: Vec<f32>,
    /// The odd samples that count for others later on the way down.
    odd: Vec<f32>,
    /// The even ones.
    even: Vec<f32>,
}

impl Doubler {
    /// Makes one for a number of samples.
    fn new(count: usize) -> Doubler {
        Doubler {
            up: vec![0.0; count + TAPS - 1],
            odd: vec![0.0; count + TAPS],
            even: vec![0.0; count + TAPS / 2],
        }
    }

    /// Doubles samples.
    fn double(&mut self, from: &[f32], factors: &[f32]) -> Vec<f32> {
        let count = from.len();
        self.up.copy_within(count.., 0);
        self.up[TAPS - 1..].copy_from_slice(from);
        let mut middle = vec![0.0; count];
        sum_up(&self.up, factors, &mut middle);
        let whole = &self.up[TAPS - 1 - TAPS / 2..];
        whole
            .iter()
            .zip(&middle)
            .flat_map(|(a, b)| [*a, *b])
            .collect()
    }

    /// Halves samples.
    fn halve(&mut self, from: &[f32], factors: &[f32]) -> Vec<f32> {
        let count = from.len() / 2;
        self.odd.copy_within(count.., 0);
        self.even.copy_within(count.., 0);
        for (at, pair) in from.as_chunks::<2>().0.iter().enumerate() {
            self.even[TAPS / 2 + at] = pair[0];
            self.odd[TAPS + at] = pair[1];
        }
        let mut out = vec![0.0; count];
        sum_up(&self.odd, factors, &mut out);
        for (out, even) in out.iter_mut().zip(&self.even) {
            *out = 0.5 * (*out + even);
        }
        out
    }
}

/// Replaces values with those of a curve.
#[derive(Default)]
pub struct Shaper {
    /// The curve.
    curve: Option<Arc<[f32]>>,
    /// How often the number of samples is doubled meanwhile.
    doublings: usize,
    /// What doubles, for each channel.
    doublers: Vec<Vec<Doubler>>,
    /// The factors for values between others.
    factors: Vec<f32>,
}

impl Shaper {
    /// Sets the curve.
    pub fn set_curve(&mut self, curve: Option<Arc<[f32]>>) {
        self.curve = curve.filter(|curve| !curve.is_empty());
    }

    /// Sets how often the number of samples is doubled.
    pub fn set_doublings(&mut self, doublings: usize) {
        self.doublings = doublings;
        self.doublers.clear();
        if doublings > 0 && self.factors.is_empty() {
            self.factors = between(TAPS);
        }
    }

    /// Reports whether silence stays silent.
    fn keeps_silence(&self) -> bool {
        self.curve
            .as_ref()
            .is_none_or(|curve| look_up(curve, 0.0) == 0.0)
    }
}

/// Returns the value of a curve.
fn look_up(curve: &[f32], sample: f32) -> f32 {
    let last = curve.len() - 1;
    let place = 0.5 * (sample + 1.0) * last as f32;
    if place <= 0.0 || place.is_nan() {
        return curve[0];
    }
    let first = place as usize;
    if first >= last {
        return curve[last];
    }
    let part = place - first as f32;
    (1.0 - part) * curve[first] + part * curve[first + 1]
}

impl Unit for Shaper {
    fn process(&mut self, io: Io<'_>, _: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let count = input.count();
        let Some(curve) = self.curve.clone() else {
            bus.copy(input);
            return true;
        };
        if input.is_silent() && self.doublings == 0 && self.keeps_silence() {
            bus.clear(count);
            return true;
        }
        let shape = |samples: &mut [f32]| {
            for sample in samples {
                *sample = look_up(&curve, *sample);
            }
        };
        let fresh = || {
            let sizes = (0..self.doublings).map(|at| Doubler::new(QUANTUM << at));
            sizes.collect()
        };
        self.doublers.resize_with(count, fresh);
        let blocks = bus.open(count).iter_mut().zip(input.channels());
        for ((to, from), doublers) in blocks.zip(&mut self.doublers) {
            if doublers.is_empty() {
                *to = *from;
                shape(to);
                continue;
            }
            let mut samples = from.to_vec();
            for doubler in doublers.iter_mut() {
                samples = doubler.double(&samples, &self.factors);
            }
            shape(&mut samples);
            for doubler in doublers.iter_mut().rev() {
                samples = doubler.halve(&samples, &self.factors);
            }
            let whole: &Block = samples.as_slice().try_into().unwrap_or(from);
            *to = *whole;
        }
        true
    }

    fn tail(&self) -> f64 {
        if !self.keeps_silence() {
            f64::INFINITY
        } else if self.doublings > 0 {
            0.1
        } else {
            0.0
        }
    }
}
