//! Filters with two poles and two zeros.

use super::{Env, Io, Unit};
use std::f64::consts::PI;

/// Values closer to zero than this count as zero, so that echoes end.
const NOTHING: f64 = 1e-30;
/// The longest a filter is heard after its input ends, in seconds.
const LONGEST_TAIL: f64 = 30.0;

/// What a filter does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs)]
pub enum Kind {
    #[default]
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

/// The numbers a filter computes with: those for the input and those for the
/// output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Factors {
    /// The factors of the last inputs.
    b: [f64; 3],
    /// The factors of the outputs before.
    a: [f64; 2],
}

impl Factors {
    /// Returns those that only scale.
    fn scale(by: f64) -> Factors {
        Factors {
            b: [by, 0.0, 0.0],
            a: [0.0; 2],
        }
    }

    /// Divides all by the first factor of the output.
    fn over(b: [f64; 3], a: [f64; 3]) -> Factors {
        Factors {
            b: b.map(|own| own / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
        }
    }

    /// Returns those of a kind of filter. The frequency is a part of the
    /// highest one; the gain is in decibels.
    pub fn new(kind: Kind, frequency: f64, q: f64, gain: f64) -> Factors {
        let frequency = if frequency.is_nan() {
            1.0
        } else {
            frequency.clamp(0.0, 1.0)
        };
        let loud = 10f64.powf(gain / 40.0);
        let (is_low, is_high) = (frequency <= 0.0, frequency >= 1.0);
        if is_low || is_high {
            return Factors::scale(match kind {
                Kind::Lowpass | Kind::Highpass => {
                    f64::from(u8::from(is_high == (kind == Kind::Lowpass)))
                }
                Kind::Bandpass => 0.0,
                Kind::Lowshelf if is_high => loud * loud,
                Kind::Highshelf if is_low => loud * loud,
                _ => 1.0,
            });
        }
        let (sin, cos) = (PI * frequency).sin_cos();
        match kind {
            Kind::Lowpass | Kind::Highpass => {
                let alpha = sin / (2.0 * 10f64.powf(q / 20.0));
                let sign = if kind == Kind::Lowpass { -1.0 } else { 1.0 };
                let side = (1.0 + sign * cos) / 2.0;
                Factors::over(
                    [side, -sign * 2.0 * side, side],
                    [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
                )
            }
            Kind::Bandpass | Kind::Notch | Kind::Allpass | Kind::Peaking if q <= 0.0 => {
                Factors::scale(match kind {
                    Kind::Bandpass => 1.0,
                    Kind::Notch => 0.0,
                    Kind::Allpass => -1.0,
                    _ => loud * loud,
                })
            }
            Kind::Bandpass | Kind::Notch | Kind::Allpass | Kind::Peaking => {
                let alpha = sin / (2.0 * q);
                let around = -2.0 * cos;
                let plain = [1.0 + alpha, around, 1.0 - alpha];
                match kind {
                    Kind::Bandpass => Factors::over([alpha, 0.0, -alpha], plain),
                    Kind::Notch => Factors::over([1.0, around, 1.0], plain),
                    Kind::Allpass => Factors::over([1.0 - alpha, around, 1.0 + alpha], plain),
                    _ => Factors::over(
                        [1.0 + alpha * loud, around, 1.0 - alpha * loud],
                        [1.0 + alpha / loud, around, 1.0 - alpha / loud],
                    ),
                }
            }
            Kind::Lowshelf | Kind::Highshelf => {
                let sign = if kind == Kind::Lowshelf { 1.0 } else { -1.0 };
                let slope = 2.0 * (0.5 * sin * std::f64::consts::SQRT_2) * loud.sqrt();
                let (more, less) = (loud + 1.0, loud - 1.0);
                Factors::over(
                    [
                        loud * (more - sign * less * cos + slope),
                        sign * 2.0 * loud * (less - sign * more * cos),
                        loud * (more - sign * less * cos - slope),
                    ],
                    [
                        more + sign * less * cos + slope,
                        -sign * 2.0 * (less + sign * more * cos),
                        more + sign * less * cos - slope,
                    ],
                )
            }
        }
    }

    /// Returns how loud and how much later a frequency comes out, which is a
    /// part of the highest one.
    pub fn response(&self, frequency: f64) -> (f32, f32) {
        if !(0.0..=1.0).contains(&frequency) {
            return (f32::NAN, f32::NAN);
        }
        let (sin, cos) = (-PI * frequency).sin_cos();
        let one = |first: f64, second: f64, third: f64| {
            let (re, im) = (second + third * cos, third * sin);
            (first + re * cos - im * sin, re * sin + im * cos)
        };
        let (top, low) = (
            one(self.b[0], self.b[1], self.b[2]),
            one(1.0, self.a[0], self.a[1]),
        );
        let size = low.0 * low.0 + low.1 * low.1;
        let re = (top.0 * low.0 + top.1 * low.1) / size;
        let im = (top.1 * low.0 - top.0 * low.1) / size;
        (re.hypot(im) as f32, im.atan2(re) as f32)
    }

    /// Returns after how many samples nothing can be heard anymore.
    fn tail(&self) -> f64 {
        let [a, b] = self.a;
        let root = a * a - 4.0 * b;
        let far = if root >= 0.0 {
            (a.abs() + root.sqrt()) / 2.0
        } else {
            b.abs().sqrt()
        };
        if far >= 1.0 {
            f64::INFINITY
        } else if far < 1e-6 {
            2.0
        } else {
            2.0 + 1e-6f64.ln() / far.ln()
        }
    }
}

/// The last samples of a channel.
#[derive(Clone, Copy, Default)]
struct Past {
    /// The inputs.
    x: [f64; 2],
    /// The outputs.
    y: [f64; 2],
}

/// Returns zero for numbers too small to matter.
#[inline]
pub fn settle(number: f64) -> f64 {
    if number.abs() < NOTHING || !number.is_finite() {
        0.0
    } else {
        number
    }
}

/// Lets only some frequencies through.
#[derive(Default)]
pub struct Biquad {
    /// What it does.
    pub kind: Kind,
    /// The last samples of each channel.
    past: Vec<Past>,
    /// How long it is heard after its input ends, in seconds.
    tail: f64,
    /// The numbers and what they were computed of.
    known: Option<([f32; 4], Kind, Factors)>,
    /// Room for the numbers for each sample, or for all at once.
    factors: Vec<Factors>,
}

impl Biquad {
    /// Returns the numbers for values of the parameters frequency, detune, Q and
    /// gain.
    pub fn factors(kind: Kind, values: [f32; 4], rate: f64) -> Factors {
        let [frequency, detune, q, gain] = values.map(f64::from);
        let mut part = frequency / (rate / 2.0);
        if detune != 0.0 {
            part *= (detune / 1200.0).exp2();
        }
        Factors::new(kind, part, q, gain)
    }
}

impl Unit for Biquad {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let count = input.count();
        let varies = io.params.iter().any(|param| param.varying().is_some());
        let mut factors = std::mem::take(&mut self.factors);
        factors.clear();
        let values = |at: usize| {
            let own = [&io.params[0], &io.params[1], &io.params[2], &io.params[3]];
            own.map(|param| param.at(at))
        };
        if varies {
            let own = (0..env.size).map(|at| Biquad::factors(self.kind, values(at), env.rate));
            factors.extend(own);
        } else {
            let values = values(0);
            let own = match self.known {
                Some((known, kind, factors)) if known == values && kind == self.kind => factors,
                _ => Biquad::factors(self.kind, values, env.rate),
            };
            self.known = Some((values, self.kind, own));
            factors.push(own);
        }
        self.tail = (factors[factors.len() - 1].tail() / env.rate).min(LONGEST_TAIL);
        self.past.resize(count, Past::default());
        let is_still = |past: &Past| past.x == [0.0; 2] && past.y == [0.0; 2];
        if input.is_silent() && self.past.iter().all(is_still) {
            bus.clear(count);
            self.factors = factors;
            return true;
        }
        let blocks = bus.open(count).iter_mut().zip(input.channels());
        for ((to, from), past) in blocks.zip(&mut self.past) {
            filter(to, from, past, &factors);
        }
        self.factors = factors;
        true
    }

    fn tail(&self) -> f64 {
        self.tail
    }
}

/// Filters a channel with numbers for each sample, or the same for all.
fn filter(to: &mut [f32], from: &[f32], past: &mut Past, factors: &[Factors]) {
    let varies = factors.len() > 1;
    let Past {
        x: [mut x1, mut x2],
        y: [mut y1, mut y2],
    } = *past;
    for (at, (to, from)) in to.iter_mut().zip(from).enumerate() {
        let Factors { b, a } = &factors[if varies { at } else { 0 }];
        let x = f64::from(*from);
        let y = b[0] * x + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
        *to = y as f32;
        (x2, x1, y2, y1) = (x1, x, y1, y);
    }
    past.x = [settle(x1), settle(x2)];
    past.y = [settle(y1), settle(y2)];
}
