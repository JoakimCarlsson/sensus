//! Makes loud parts less loud, with the curves and times browsers agree on.

use super::bus::QUANTUM;
use super::{Env, Io, Unit};
use std::f32::consts::FRAC_PI_2;

/// How far the sound lags behind what decides about it, in seconds.
const AHEAD: f32 = 0.006;
/// The most samples it can lag behind.
const MOST_AHEAD: usize = 1024;
/// How many samples share the way to a new gain.
const PART: usize = 32;
/// How fast the detector lets go, in seconds.
const DETECTOR_RELEASE: f32 = 0.0025;

/// Returns the factor decibels stand for.
fn factor(decibels: f32) -> f32 {
    10f32.powf(0.05 * decibels)
}

/// Returns the decibels of a factor.
fn decibels(factor: f32) -> f32 {
    20.0 * factor.log10()
}

/// The curve from how loud the input is to how loud the output is.
#[derive(Clone, Copy)]
struct Curve {
    /// Where it begins to bend.
    threshold: f32,
    /// How much it bends.
    bend: f32,
    /// Where it stops to bend, and its decibels.
    knee: (f32, f32),
    /// The decibels of the output there.
    top: f32,
    /// The slope behind it.
    slope: f32,
}

impl Curve {
    /// Finds the curve for parameters.
    fn new(threshold: f32, knee: f32, ratio: f32) -> Curve {
        let mut curve = Curve {
            threshold: factor(threshold),
            bend: 5.0,
            knee: (factor(threshold + knee), threshold + knee),
            top: 0.0,
            slope: 1.0 / ratio,
        };
        let (mut least, mut most) = (0.1f32, 10_000f32);
        for _ in 0..15 {
            if curve.steepness(curve.knee.0) < curve.slope {
                most = curve.bend;
            } else {
                least = curve.bend;
            }
            curve.bend = (least * most).sqrt();
        }
        curve.top = decibels(curve.bent(curve.knee.0));
        curve
    }

    /// Returns the output for an input that is not behind the knee.
    fn bent(&self, input: f32) -> f32 {
        if input < self.threshold {
            return input;
        }
        self.threshold + (1.0 - (-self.bend * (input - self.threshold)).exp()) / self.bend
    }

    /// Returns how many decibels the output grows with one of the input.
    fn steepness(&self, input: f32) -> f32 {
        if input < self.threshold {
            return 1.0;
        }
        let next = input * 1.001;
        let grown = decibels(self.bent(next)) - decibels(self.bent(input));
        grown / (decibels(next) - decibels(input))
    }

    /// Returns the output for any input.
    fn at(&self, input: f32) -> f32 {
        if input < self.knee.0 {
            self.bent(input)
        } else {
            factor(self.top + self.slope * (decibels(input) - self.knee.1))
        }
    }
}

/// Makes loud parts less loud.
pub struct Compressor {
    /// The input that was not played yet, for each channel.
    past: Vec<[f32; MOST_AHEAD]>,
    /// Where the next sample is stored.
    place: usize,
    /// The smoothed gain the curve asks for.
    wanted: f32,
    /// The gain now, before it is bent to be smooth.
    gain: f32,
    /// How far the gain was from where it goes, at most, in decibels.
    farthest: Option<f32>,
    /// The curve and what it was made of.
    curve: Option<([f32; 3], Curve)>,
    /// The gain programs are shown, in decibels.
    pub reduction: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Compressor {
            past: Vec::new(),
            place: 0,
            wanted: 0.0,
            gain: 1.0,
            farthest: None,
            curve: None,
            reduction: 0.0,
        }
    }
}

/// Returns for how many samples a release takes, for how much the sound is
/// compressed: 0 stands for much and 3 for little.
fn release_samples(release: f32, place: f32) -> f32 {
    let zones = [0.09, 0.16, 0.42, 0.98].map(|zone| release * zone);
    let mix = |factors: [f64; 4]| {
        let parts = factors.iter().zip(zones);
        parts.map(|(own, zone)| own * f64::from(zone)).sum::<f64>() as f32
    };
    let factors = [
        mix([
            0.999_999_999_999_999_8,
            1.843_221_968_432_392_3e-16,
            -1.937_339_435_167_642_3e-16,
            8.824_516_011_816_245e-18,
        ]),
        mix([
            -1.578_832_035_284_588_8,
            2.330_583_703_207_428_6,
            -0.914_119_420_484_042_9,
            0.162_367_752_561_203_2,
        ]),
        mix([
            0.533_414_286_910_642_4,
            -1.272_736_789_213_631,
            0.925_885_604_220_751_2,
            -0.186_563_101_917_762_26,
        ]),
        mix([
            0.087_834_631_382_072_34,
            -0.169_416_296_792_562_2,
            0.085_880_579_515_952_72,
            -0.004_298_914_105_462_83,
        ]),
        mix([
            -0.042_416_883_008_123_074,
            0.111_569_382_798_760_2,
            -0.097_646_763_252_658_72,
            0.028_494_263_462_021_576,
        ]),
    ];
    factors.iter().rev().fold(0.0, |sum, own| sum * place + own)
}

impl Unit for Compressor {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let count = 2;
        self.past.resize(count, [0.0; MOST_AHEAD]);
        let own = |at: usize| io.params[at].first();
        let shape = [own(0), own(1), own(2)];
        let (attack, release) = (own(3), own(4));
        let rate = env.rate as f32;
        let curve = match self.curve {
            Some((known, curve)) if known == shape => curve,
            _ => Curve::new(shape[0], shape[1], shape[2]),
        };
        self.curve = Some((shape, curve));
        let makeup = (1.0 / curve.at(1.0)).powf(0.6);
        let attack = attack.max(0.001) * rate;
        let release = release * rate;
        let ahead = ((AHEAD * rate) as usize).min(MOST_AHEAD - 1);
        let detector = DETECTOR_RELEASE * rate;
        let meter = 1.0 - (-1.0 / (rate * 0.325)).exp();
        let out = bus.open(count);
        for part in (0..QUANTUM).step_by(PART) {
            if !self.wanted.is_finite() {
                self.wanted = 1.0;
            }
            let wanted = self.wanted.clamp(-1.0, 1.0).asin() / FRAC_PI_2;
            let is_releasing = wanted > self.gain;
            let far = decibels(self.gain / wanted);
            let step = if is_releasing {
                self.farthest = None;
                let far = if far.is_finite() { far } else { -1.0 };
                let place = 0.25 * (far.clamp(-12.0, 0.0) + 12.0);
                factor(5.0 / release_samples(release, place))
            } else {
                let far = if far.is_finite() { far } else { 1.0 };
                let farthest = self.farthest.map_or(far, |before| before.max(far));
                self.farthest = Some(farthest);
                let part = 0.25 / farthest.max(0.5);
                1.0 - part.powf(1.0 / attack)
            };
            for at in part..part + PART {
                let mut loud = 0f32;
                for (channel, past) in self.past.iter_mut().enumerate() {
                    let sample = input.channel(channel)[at];
                    past[self.place] = sample;
                    loud = loud.max(sample.abs());
                }
                let less = if loud <= 0.0001 {
                    1.0
                } else {
                    curve.at(loud) / loud
                };
                let speed = if less > self.wanted {
                    factor((-decibels(less)).max(2.0) / detector) - 1.0
                } else {
                    1.0
                };
                self.wanted = (self.wanted + (less - self.wanted) * speed).min(1.0);
                if !self.wanted.is_finite() {
                    self.wanted = 1.0;
                }
                if step < 1.0 {
                    self.gain += (wanted - self.gain) * step;
                } else {
                    self.gain = (self.gain * step).min(1.0);
                }
                if !self.gain.is_finite() {
                    self.gain = 1.0;
                }
                let bent = (FRAC_PI_2 * self.gain).sin();
                let shown = decibels(bent).max(-1000.0);
                if shown < self.reduction {
                    self.reduction = shown;
                } else {
                    self.reduction += (shown - self.reduction) * meter;
                }
                let read = (self.place + MOST_AHEAD - ahead) % MOST_AHEAD;
                for (past, out) in self.past.iter().zip(&mut *out) {
                    let sample = past[read] * makeup * bent;
                    out[at] = if sample.is_finite() { sample } else { 0.0 };
                }
                self.place = (self.place + 1) % MOST_AHEAD;
            }
        }
        true
    }

    fn tail(&self) -> f64 {
        f64::from(AHEAD) + 0.02
    }
}
