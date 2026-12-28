//! Nodes that play a wave again and again.

use super::bus::QUANTUM;
use super::schedule::Schedule;
use super::spectrum::Spectrum;
use super::{Env, Io, Param, Unit};
use std::f32::consts::PI;
use std::sync::Arc;

/// How many tables there are for an octave.
const TABLES_PER_OCTAVE: f32 = 3.0;
/// The width of the pitches of a table, in cents.
const CENTS_PER_TABLE: f32 = 1200.0 / TABLES_PER_OCTAVE;

/// The waves that have names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// A pure tone.
    Sine,
    /// One of two values.
    Square,
    /// A value that grows and falls at once.
    Sawtooth,
    /// A value that grows and shrinks.
    Triangle,
}

/// A wave as tables for all pitches, without what is too high to be heard.
pub struct Wave {
    /// Samples in a second.
    rate: f32,
    /// The number of samples of a table.
    size: usize,
    /// The highest pitch at which all partials can be heard.
    lowest: f32,
    /// The tables, for higher and higher pitches.
    tables: Vec<Vec<f32>>,
}

/// Returns how many samples the tables have.
fn table_size(rate: f32) -> usize {
    if rate <= 24_000.0 {
        2048
    } else if rate <= 88_200.0 {
        4096
    } else {
        16_384
    }
}

impl Wave {
    /// Makes a wave of the parts of its partials; the first of each is ignored.
    pub fn new(rate: f32, real: &[f32], imag: &[f32], is_raw: bool) -> Wave {
        let size = table_size(rate);
        let most = size / 2;
        let count = (0.5 + TABLES_PER_OCTAVE * (size as f32).log2()) as usize;
        let spectrum = Spectrum::new(size);
        let mut scale = 1.0;
        let mut tables: Vec<Vec<f32>> = Vec::with_capacity(count);
        let mut before = usize::MAX;
        for table in 0..count {
            let cut = (-(table as f32) * CENTS_PER_TABLE / 1200.0).exp2();
            let partials = ((cut * most as f32) as usize).min(real.len().saturating_sub(1));
            let mut re = vec![0.0; most + 1];
            let mut im = vec![0.0; most + 1];
            let partials = partials.min(most - 1);
            if partials == before
                && let Some(last) = tables.last()
            {
                let last = last.clone();
                tables.push(last);
                continue;
            }
            before = partials;
            for at in 1..=partials {
                (re[at], im[at]) = (f64::from(real[at]), -f64::from(imag[at]));
            }
            let mut samples = vec![0.0; size];
            spectrum.inverse(&mut re, &mut im, &mut samples);
            if table == 0 && !is_raw {
                let top = samples.iter().fold(0f32, |top, own| top.max(own.abs()));
                if top > 0.0 {
                    scale = 1.0 / top;
                }
            }
            samples.iter_mut().for_each(|sample| *sample *= scale);
            tables.push(samples);
        }
        Wave {
            rate,
            size,
            lowest: rate / 2.0 / most as f32,
            tables,
        }
    }

    /// Makes a wave that has a name.
    pub fn named(rate: f32, form: Form) -> Wave {
        let count = table_size(rate) / 2;
        let part = |at: usize| {
            let odd = at % 2 == 1;
            let own = 2.0 / (at as f32 * PI);
            match form {
                _ if at == 0 => 0.0,
                Form::Sine => f32::from(u8::from(at == 1)),
                Form::Square if odd => 2.0 * own,
                Form::Sawtooth => own * if odd { 1.0 } else { -1.0 },
                Form::Triangle if odd => {
                    let sign = if (at - 1) / 2 % 2 == 1 { -1.0 } else { 1.0 };
                    2.0 * own * own * sign
                }
                _ => 0.0,
            }
        };
        let imag: Vec<f32> = (0..count).map(part).collect();
        Wave::new(rate, &vec![0.0; count], &imag, false)
    }

    /// Returns the tables for a pitch and how much there is of the second.
    fn tables_for(&self, frequency: f32) -> (&[f32], &[f32], f32) {
        let frequency = frequency.abs();
        let ratio = if frequency > 0.0 {
            frequency / self.lowest
        } else {
            0.5
        };
        let last = self.tables.len() - 1;
        let pitch = (1.0 + ratio.log2() * 1200.0 / CENTS_PER_TABLE).clamp(0.0, last as f32);
        let first = pitch as usize;
        let second = (first + 1).min(last);
        let part = pitch - first as f32;
        (&self.tables[first], &self.tables[second], part)
    }

    /// Returns a sample at a place of the tables for a pitch.
    fn sample(&self, tables: (&[f32], &[f32], f32), place: f64, step: f32) -> f32 {
        let mask = self.size - 1;
        let first = place as usize;
        let part = (place - first as f64) as f32;
        let read = |table: &[f32]| {
            let table = &table[..=mask];
            let own = |at: usize| table[at & mask];
            if step >= 0.3 {
                let (from, to) = (own(first), own(first + 1));
                from + (to - from) * part
            } else if step >= 0.16 {
                let around = [own(first + mask), own(first), own(first + 1)];
                around[0] * (0.5 * part * (part - 1.0))
                    + around[1] * (1.0 - part * part)
                    + around[2] * (0.5 * part * (part + 1.0))
            } else {
                let square = part * part;
                own(first + mask - 1) * (part * (square - 1.0) * (part - 2.0) / 24.0)
                    + own(first + mask) * (-part * (part - 1.0) * (square - 4.0) / 6.0)
                    + own(first) * ((square - 1.0) * (square - 4.0) / 4.0)
                    + own(first + 1) * (-part * (part + 1.0) * (square - 4.0) / 6.0)
                    + own(first + 2) * (part * (square - 1.0) * (part + 2.0) / 24.0)
            }
        };
        let own = read(tables.0);
        if tables.2 == 0.0 {
            return own;
        }
        own + (read(tables.1) - own) * tables.2
    }
}

/// Plays a wave.
pub struct Oscillator {
    /// When it plays.
    pub schedule: Schedule,
    /// The wave.
    pub wave: Arc<Wave>,
    /// The place in the tables, once it began.
    place: Option<f64>,
}

impl Oscillator {
    /// Makes one that plays a wave.
    pub fn new(wave: Arc<Wave>) -> Oscillator {
        Oscillator {
            schedule: Schedule::default(),
            wave,
            place: None,
        }
    }
}

impl Unit for Oscillator {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let bus = &mut io.outputs[0].bus;
        let Some(window) = self.schedule.window(env) else {
            bus.clear(1);
            return false;
        };
        let (frequency, detune) = (&io.params[0], &io.params[1]);
        let limit = self.wave.rate / 2.0;
        let pitch = |at: usize| {
            let detune = detune.at(at);
            let own = frequency.at(at);
            let own = if detune == 0.0 {
                own
            } else {
                own * (detune / 1200.0).exp2()
            };
            if own.is_nan() {
                0.0
            } else {
                own.clamp(-limit, limit)
            }
        };
        let wave = &self.wave;
        let scale = wave.size as f64 / env.rate;
        let size = wave.size as f64;
        let first = pitch(window.from);
        let mut place = self.place.unwrap_or_else(|| {
            let begin = self.schedule.start.unwrap_or(0.0) * env.rate;
            let late = (env.frame + window.from as u64) as f64 - begin;
            if late > 1.0 / 1024.0 && late < 1.0 {
                (late * f64::from(first) * scale).rem_euclid(size)
            } else {
                0.0
            }
        });
        let is_steady = frequency.varying().is_none() && detune.varying().is_none();
        if window
            != (super::schedule::Window {
                from: 0,
                to: QUANTUM,
            })
        {
            bus.clear(1);
        }
        let out = &mut bus.open(1)[0][window.from..window.to];
        let steady = wave.tables_for(first);
        for (at, out) in out.iter_mut().enumerate() {
            let (pitch, tables) = if is_steady {
                (first, steady)
            } else {
                let pitch = pitch(window.from + at);
                (pitch, wave.tables_for(pitch))
            };
            let step = f64::from(pitch) * scale;
            *out = wave.sample(tables, place, step.abs() as f32);
            place += step;
            if !(0.0..size).contains(&place) {
                place = place.rem_euclid(size);
                if place >= size {
                    place = 0.0;
                }
            }
        }
        self.place = Some(place);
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
