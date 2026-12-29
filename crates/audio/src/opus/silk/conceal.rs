//! What the speech layer plays in place of lost frames: the last sound goes on
//! and fades, with noise like that of the background.

use super::lsf::{self, Filter, MOST};
use super::symbols::{Kind, Pitch};
use super::{Channel, LONGEST, PAST};

/// How many samples of the last excitation noise is taken from.
const NOISE: usize = 128;

/// Turns the coefficients of a filter around, so that the last one goes with
/// the last sample.
fn taps(filter: &Filter) -> [f32; MOST] {
    std::array::from_fn(|n| f32::from(filter[MOST - 1 - n]) / 4096.0)
}

/// Predicts the sample after the `MOST` samples given.
fn predict(taps: &[f32; MOST], samples: &[f32]) -> f32 {
    taps.iter().zip(samples).map(|(tap, x)| tap * x).sum()
}

/// The next number of the generator of the speech layer.
fn random(seed: &mut u32) -> usize {
    *seed = seed.wrapping_mul(196_314_165).wrapping_add(907_633_515);
    *seed as usize
}

/// Returns the sum of the squares.
fn energy(samples: &[f32]) -> f32 {
    samples.iter().map(|x| x * x).sum()
}

/// What is known of the last frame.
#[derive(Clone, Debug)]
pub struct Memory {
    /// Its excitation before gains.
    excitation: [f32; LONGEST],
    /// How long it was.
    length: usize,
    /// How long its subframes were.
    subframe: usize,
    /// The gains of its last two subframes.
    gains: [f32; 2],
    /// Its last filter.
    filter: Filter,
    /// How much of the last period goes on.
    voice: f32,
    /// How long the period is.
    lag: f32,
    /// How much of the past its pitch filter took.
    scale: f32,
    /// How loud the noise is.
    noise: f32,
    /// The state of the random numbers.
    seed: u32,
    /// How loud the last replaced frame was, if the last one was replaced.
    replaced: Option<f32>,
}

impl Memory {
    /// Starts with silence at `rate` thousand samples a second.
    pub fn new(rate: usize) -> Self {
        Memory {
            excitation: [0.0; LONGEST],
            length: 10 * rate,
            subframe: 5 * rate,
            gains: [1.0; 2],
            filter: [0; MOST],
            voice: 0.0,
            lag: 10.0 * rate as f32,
            scale: 0.0,
            noise: 0.0,
            seed: 0,
            replaced: None,
        }
    }

    /// Learns from a frame that arrived.
    pub fn learn(
        &mut self,
        kind: Kind,
        pitch: &Pitch,
        excitation: &[f32; LONGEST],
        gains: &[f32],
        filter: &Filter,
        subframe: usize,
    ) {
        let count = gains.len();
        self.excitation = *excitation;
        self.subframe = subframe;
        self.length = subframe * count;
        self.gains = [gains[count - 2], gains[count - 1]];
        self.filter = *filter;
        self.scale = pitch.scale as f32 / 16384.0;
        if kind == Kind::Voiced {
            self.voice = 0.0;
            let last = pitch.lags[count - 1];
            for (back, n) in (0..count).rev().enumerate() {
                if back * subframe >= last {
                    break;
                }
                let gain = pitch.taps[n].iter().sum::<i32>() as f32 / 16384.0;
                if gain > self.voice {
                    self.voice = gain;
                    self.lag = pitch.lags[n] as f32;
                }
            }
            self.voice = self.voice.clamp(0.7, 0.95);
        } else {
            self.voice = 0.0;
            self.lag = 3.6 * subframe as f32;
        }
    }

    /// Finds the noise in the quieter one of the last two subframes.
    fn noise(&self) -> [f32; NOISE] {
        let end = self.length;
        let level = |back: usize, gain: f32| {
            let start = end - back * self.subframe;
            energy(&self.excitation[start..start + self.subframe]) * gain * gain
        };
        let end = if level(2, self.gains[0]) < level(1, self.gains[1]) {
            end - self.subframe
        } else {
            end
        };
        let start = end.saturating_sub(NOISE);
        let mut noise = [0.0; NOISE];
        noise.copy_from_slice(&self.excitation[start..start + NOISE]);
        noise
    }
}

/// The noise of the background.
#[derive(Clone, Debug)]
pub struct Background {
    /// Its frequencies.
    frequencies: [i32; MOST],
    /// Its excitation, the latest first.
    excitation: [f32; LONGEST],
    /// How loud it is.
    gain: f32,
    /// The last samples made.
    past: [f32; MOST],
    /// The state of the random numbers.
    seed: u32,
}

impl Background {
    /// Starts with silence for filters of `order` coefficients.
    pub fn new(order: usize) -> Self {
        let step = 32767 / (order as i32 + 1);
        Background {
            frequencies: std::array::from_fn(|n| step * (n as i32 + 1)),
            excitation: [0.0; LONGEST],
            gain: 0.0,
            past: [0.0; MOST],
            seed: 3_176_576,
        }
    }

    /// Learns from a frame without voice.
    pub fn learn(
        &mut self,
        excitation: &[f32; LONGEST],
        gains: &[f32],
        frequencies: &[i32; MOST],
        subframe: usize,
    ) {
        for (slow, now) in self.frequencies.iter_mut().zip(frequencies) {
            *slow += ((now - *slow) * 16348) >> 16;
        }
        let loudest = (0..gains.len())
            .reduce(|a, b| if gains[b] > gains[a] { b } else { a })
            .unwrap_or(0);
        self.excitation
            .copy_within(..(gains.len() - 1) * subframe, subframe);
        self.excitation[..subframe].copy_from_slice(&excitation[loudest * subframe..][..subframe]);
        for gain in gains {
            self.gain += (gain - self.gain) * (4634.0 / 65536.0);
        }
    }

    /// Forgets the last samples made, as nothing was lost.
    pub fn rest(&mut self) {
        self.past = [0.0; MOST];
    }

    /// Adds noise to a replaced frame, as much as it lacks if its own noise was
    /// made with the gain `own`.
    fn add(&mut self, order: usize, own: f32, samples: &mut [f32]) {
        let gain = (self.gain * self.gain - 2.0 * own * own).max(0.0).sqrt();
        let filter = taps(&lsf::filter(&self.frequencies[..order]));
        let mut mask = 255;
        while mask > samples.len() {
            mask >>= 1;
        }
        let mut made = [0.0; MOST + LONGEST];
        made[..MOST].copy_from_slice(&self.past);
        for (n, sample) in samples.iter_mut().enumerate() {
            let place = (random(&mut self.seed) >> 24) & mask;
            let noise = self.excitation[place] * gain + predict(&filter, &made[n..n + MOST]);
            made[MOST + n] = noise;
            *sample = (*sample + noise).clamp(-1.0, 1.0);
        }
        self.past
            .copy_from_slice(&made[samples.len()..samples.len() + MOST]);
    }
}

impl Channel {
    /// Makes a frame of `length` samples in place of a lost one.
    pub(super) fn conceal(&mut self, length: usize) {
        let memory = &mut self.memory;
        let first = self.lost == 0;
        let voiced = self.kind == Kind::Voiced;
        if self.fresh {
            memory.filter = [0; MOST];
        }
        let noise = memory.noise();
        let gain = memory.gains[1];
        let voice_fade = if first { 0.99 } else { 0.95 };
        let mut noise_fade = match (voiced, first) {
            (true, true) => 0.95,
            (true, false) => 0.8,
            (false, true) => 0.99,
            (false, false) => 0.9,
        };
        lsf::soften(&mut memory.filter[..self.order], 64881);
        if first {
            memory.noise = 1.0;
            if voiced {
                memory.noise = (1.0 - memory.voice).max(0.2) * memory.scale;
            } else {
                let inverse = lsf::inverse_gain(&memory.filter[..self.order]).unwrap_or(0);
                noise_fade *= (inverse as f32 / (1 << 27) as f32).clamp(1.0 / 32.0, 1.0);
            }
        }
        let filter = taps(&memory.filter);
        let most = 18.0 * self.rate as f32;
        let mut residual = [0.0; PAST + LONGEST];
        let lag = (memory.lag + 0.5) as usize;
        let past: [f32; PAST] = std::array::from_fn(|n| f32::from(self.signal[n]) / 32768.0);
        for n in PAST - lag - 2..PAST {
            let expected = predict(&filter, &past[n - MOST..n]);
            residual[n] = (past[n] - expected).clamp(-1.0, 1.0);
        }
        let subframe = 5 * self.rate;
        for start in (PAST..PAST + length).step_by(subframe) {
            let lag = (memory.lag + 0.5) as usize;
            for n in start..start + subframe {
                let noise = noise[(random(&mut memory.seed) >> 25) & (NOISE - 1)];
                residual[n] = noise * memory.noise * gain + residual[n - lag] * memory.voice;
            }
            memory.voice *= voice_fade;
            memory.noise *= noise_fade;
            memory.lag = (memory.lag * 1.01).min(most);
        }
        self.lag = (memory.lag + 0.5) as usize;
        let unit = self.level as f32 / (1u64 << 45) as f32;
        let mut shaped = [0.0; MOST + LONGEST];
        for (shaped, &tail) in shaped.iter_mut().zip(&self.tail) {
            *shaped = tail as f32 * unit;
        }
        for (n, value) in residual[PAST..PAST + length].iter().enumerate() {
            let sample = value + predict(&filter, &shaped[n..n + MOST]);
            shaped[n + MOST] = sample;
            self.signal[PAST + n] = (sample * 32768.0).round_ties_even() as i16;
        }
        for (tail, &shaped) in self.tail.iter_mut().zip(&shaped[length..]) {
            *tail = (shaped / unit) as i32;
        }
        self.lost += 1;
    }

    /// Blends the last frame with the ones before it if some were lost, and adds
    /// the noise of the background to it if it was.
    pub(super) fn blend(&mut self, samples: &mut [f32]) {
        if self.lost > 0 {
            self.memory.replaced = Some(energy(samples));
            let own = self.memory.noise * self.memory.gains[1];
            self.background.add(self.order, own, samples);
            return;
        }
        self.background.rest();
        let Some(before) = self.memory.replaced.take() else {
            return;
        };
        let now = energy(samples);
        if now > before {
            let mut gain = (before / now).sqrt();
            let step = (1.0 - gain) / samples.len() as f32 * 4.0;
            for sample in samples {
                *sample *= gain;
                gain += step;
                if gain > 1.0 {
                    break;
                }
            }
        }
    }
}
