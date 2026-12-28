//! Nodes that only scale, sort or make up samples.

use super::bus::{Block, QUANTUM};
use super::schedule::Schedule;
use super::{Env, Io, Param, Unit};
use std::f64::consts::FRAC_PI_2;

/// Multiplies with a parameter.
pub struct Gain;

impl Unit for Gain {
    fn process(&mut self, io: Io<'_>, _: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let gain = &io.params[0];
        let varying = gain.varying();
        if input.is_silent() || varying.is_none() && gain.first() == 0.0 {
            bus.clear(input.count());
            return true;
        }
        let blocks = bus.open(input.count()).iter_mut().zip(input.channels());
        for (to, from) in blocks {
            match varying {
                Some(gains) => {
                    for ((to, from), gain) in to.iter_mut().zip(from).zip(gains) {
                        *to = from * gain;
                    }
                }
                None => {
                    let gain = gain.first();
                    for (to, from) in to.iter_mut().zip(from) {
                        *to = from * gain;
                    }
                }
            }
        }
        true
    }
}

/// Plays a parameter.
#[derive(Default)]
pub struct Constant {
    /// When it plays.
    pub schedule: Schedule,
}

impl Unit for Constant {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let bus = &mut io.outputs[0].bus;
        bus.clear(1);
        let is_playing = self.schedule.is_playing();
        let Some(window) = self.schedule.window(env) else {
            return is_playing && self.schedule.is_playing();
        };
        let to = &mut bus.open(1)[0][window.from..window.to];
        match io.params[0].varying() {
            Some(values) => to.copy_from_slice(&values[window.from..window.to]),
            None => to.fill(io.params[0].first()),
        }
        true
    }

    fn is_source(&self) -> bool {
        true
    }

    fn is_busy(&self) -> bool {
        self.schedule.is_playing()
    }

    fn idle(&mut self, env: &Env<'_>, _: &[Param]) -> bool {
        self.schedule.expire(env)
    }
}

/// Hands each channel to an output of its own.
pub struct Splitter;

impl Unit for Splitter {
    fn process(&mut self, io: Io<'_>, _: &mut Env<'_>) -> bool {
        let input = io.inputs[0];
        for (at, output) in io.outputs.iter_mut().enumerate() {
            match input.channels().get(at) {
                Some(block) if !input.is_silent() => output.bus.open(1)[0] = *block,
                _ => output.bus.clear(1),
            }
        }
        true
    }
}

/// Makes channels of its inputs.
pub struct Merger;

impl Unit for Merger {
    fn process(&mut self, io: Io<'_>, _: &mut Env<'_>) -> bool {
        let bus = &mut io.outputs[0].bus;
        if io.inputs.iter().all(|input| input.is_silent()) {
            bus.clear(io.inputs.len());
            return true;
        }
        let blocks = bus.open(io.inputs.len()).iter_mut();
        for (to, input) in blocks.zip(io.inputs) {
            *to = *input.channel(0);
        }
        true
    }
}

/// How loud a sound is on both sides, for a place from 0, which is left, to 1.
pub fn sides(place: f64) -> (f64, f64) {
    let (right, left) = (place * FRAC_PI_2).sin_cos();
    (left, right)
}

/// Moves a sample of two channels to a side. `pan` goes from -1 to 1 and the
/// gains belong to it.
#[inline]
pub fn shift(left: f32, right: f32, pan: f64, gains: (f64, f64)) -> (f32, f32) {
    let (left, right) = (f64::from(left), f64::from(right));
    let (left, right) = if pan <= 0.0 {
        (left + right * gains.0, right * gains.1)
    } else {
        (left * gains.0, right + left * gains.1)
    };
    (left as f32, right as f32)
}

/// Returns the two channels one channel makes with the gains of a place.
#[inline]
pub fn spread(sample: f32, gains: (f64, f64)) -> (f32, f32) {
    let sample = f64::from(sample);
    ((sample * gains.0) as f32, (sample * gains.1) as f32)
}

/// Returns the place [`sides`] is asked for to move two channels.
pub fn place_of(pan: f64) -> f64 {
    if pan <= 0.0 { pan + 1.0 } else { pan }
}

/// Moves sound to a side.
pub struct StereoPanner;

impl Unit for StereoPanner {
    fn process(&mut self, io: Io<'_>, _: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        if input.is_silent() {
            bus.clear(2);
            return true;
        }
        let pan = &io.params[0];
        let is_mono = input.count() == 1;
        let place = |pan: f64| {
            if is_mono {
                (pan + 1.0) * 0.5
            } else {
                place_of(pan)
            }
        };
        let own = |pan: f32| (f64::from(pan), sides(place(pan.into())));
        let steady = own(pan.first());
        let (left, right): (&Block, &Block) = (input.channel(0), input.channel(1));
        let [to_left, to_right] = bus.open(2) else {
            return true;
        };
        for at in 0..QUANTUM {
            let (pan, gains) = match pan.varying() {
                Some(values) => own(values[at]),
                None => steady,
            };
            (to_left[at], to_right[at]) = if is_mono {
                spread(left[at], gains)
            } else {
                shift(left[at], right[at], pan, gains)
            };
        }
        true
    }
}
