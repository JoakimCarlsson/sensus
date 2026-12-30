//! What the speech layer plays in place of lost frames: the last sound goes on
//! and fades, with noise like that of the background. It is computed with whole
//! numbers, as libopus does it.

use super::fixed::{self, times};
use super::lsf::{self, Filter, MOST};
use super::symbols::{Kind, Pitch};
use super::{Channel, LONGEST, PAST};

/// How many samples of the last excitation noise is taken from.
const NOISE: usize = 128;

/// The next number of the generator of the speech layer.
fn random(seed: &mut u32) -> usize {
    *seed = seed.wrapping_mul(196_314_165).wrapping_add(907_633_515);
    *seed as usize
}

/// Multiplies numbers of 16 bits, of which more is left out.
fn short(a: i32, b: i32) -> i32 {
    i32::from(a as i16) * i32::from(b as i16)
}

/// Returns the lag in samples for one in 1/256 of them.
fn whole(lag: i32) -> usize {
    (((lag >> 7) + 1) >> 1) as usize
}

/// What is known of the last frame.
#[derive(Clone, Debug)]
pub struct Memory {
    /// Its excitation before gains, in 1/16384.
    excitation: [i32; LONGEST],
    /// How long it was.
    length: usize,
    /// How long its subframes were.
    subframe: usize,
    /// The gains of its last two subframes, in 1/65536.
    gains: [i32; 2],
    /// Its last filter.
    filter: Filter,
    /// How much of the last period goes on, in 1/16384.
    voice: i32,
    /// How long the period is, in 1/256 samples.
    lag: i32,
    /// How much of the past its pitch filter took, in 1/16384.
    scale: i32,
    /// How loud the noise is, in 1/16384.
    noise: i32,
    /// The state of the random numbers.
    seed: u32,
    /// How loud the last replaced frame was, as [`fixed::energy`] tells it, if
    /// the last one was replaced.
    replaced: Option<(i32, i32)>,
}

impl Memory {
    /// Starts with silence at `rate` thousand samples a second.
    pub fn new(rate: usize) -> Self {
        Memory {
            excitation: [0; LONGEST],
            length: 10 * rate,
            subframe: 5 * rate,
            gains: [65536; 2],
            filter: [0; MOST],
            voice: 0,
            lag: (10 * rate as i32) << 8,
            scale: 0,
            noise: 0,
            seed: 0,
            replaced: None,
        }
    }

    /// Learns from a frame that arrived.
    pub fn learn(
        &mut self,
        kind: Kind,
        pitch: &Pitch,
        excitation: &[i32; LONGEST],
        gains: &[i32],
        filter: &Filter,
        subframe: usize,
    ) {
        const VOICES: (i32, i32) = (11469, 15565);
        let count = gains.len();
        self.subframe = subframe;
        self.length = subframe * count;
        self.excitation[..self.length].copy_from_slice(&excitation[..self.length]);
        self.gains = [gains[count - 2], gains[count - 1]];
        self.filter = *filter;
        self.scale = pitch.scale;
        self.voice = 0;
        if kind != Kind::Voiced {
            self.lag = (18 * subframe as i32 / 5) << 8;
            return;
        }
        let last = pitch.lags[count - 1];
        for (back, n) in (0..count).rev().enumerate() {
            if back * subframe >= last {
                break;
            }
            let gain = pitch.taps[n].iter().sum::<i32>();
            if gain > self.voice {
                self.voice = gain;
                self.lag = (pitch.lags[n] as i32) << 8;
            }
        }
        if self.voice < VOICES.0 {
            let scale = (VOICES.0 << 10) / self.voice.max(1);
            self.voice = short(self.voice, scale) >> 10;
        } else if self.voice > VOICES.1 {
            let scale = (VOICES.1 << 14) / self.voice;
            self.voice = short(self.voice, scale) >> 14;
        }
    }

    /// Finds the noise in the quieter one of two subframes: the last ones that a
    /// frame of `count` subframes has.
    fn noise(&self, count: usize) -> [i32; NOISE] {
        let level = |back: usize, gain: i32| {
            let start = (count - back) * self.subframe;
            let mut samples = [0; LONGEST / 4];
            let own = &self.excitation[start..start + self.subframe];
            for (sample, value) in samples.iter_mut().zip(own) {
                *sample = (times(*value, gain >> 6) >> 8).clamp(-32768, 32767) as i16;
            }
            fixed::energy(&samples[..self.subframe])
        };
        let (before, last) = (level(2, self.gains[0]), level(1, self.gains[1]));
        let end = if before.0 >> last.1 < last.0 >> before.1 {
            self.length - self.subframe
        } else {
            self.length
        };
        let start = end.saturating_sub(NOISE);
        let mut noise = [0; NOISE];
        noise.copy_from_slice(&self.excitation[start..start + NOISE]);
        noise
    }
}

/// The noise of the background.
#[derive(Clone, Debug)]
pub struct Background {
    /// Its frequencies.
    frequencies: [i32; MOST],
    /// Its excitation in 1/16384, the latest first.
    excitation: [i32; LONGEST],
    /// How loud it is, in 1/65536.
    gain: i32,
    /// The last samples made, in 1/16384 before the gain.
    past: [i32; MOST],
    /// The state of the random numbers.
    seed: u32,
}

impl Background {
    /// Starts with silence for filters of `order` coefficients.
    pub fn new(order: usize) -> Self {
        let step = 32767 / (order as i32 + 1);
        Background {
            frequencies: std::array::from_fn(|n| step * (n as i32 + 1)),
            excitation: [0; LONGEST],
            gain: 0,
            past: [0; MOST],
            seed: 3_176_576,
        }
    }

    /// Learns from a frame without voice.
    pub fn learn(
        &mut self,
        excitation: &[i32; LONGEST],
        gains: &[i32],
        frequencies: &[i32; MOST],
        subframe: usize,
    ) {
        for (slow, now) in self.frequencies.iter_mut().zip(frequencies) {
            *slow += times(now - *slow, 16348);
        }
        let loudest = (0..gains.len())
            .reduce(|a, b| if gains[b] > gains[a] { b } else { a })
            .unwrap_or(0);
        self.excitation
            .copy_within(..(gains.len() - 1) * subframe, subframe);
        self.excitation[..subframe].copy_from_slice(&excitation[loudest * subframe..][..subframe]);
        for gain in gains {
            self.gain += times(gain - self.gain, 4634);
            if times(self.gain, 46396) > *gain {
                self.gain = *gain;
            }
        }
    }

    /// Forgets the last samples made, as nothing was lost.
    pub fn rest(&mut self) {
        self.past = [0; MOST];
    }

    /// Returns how loud the noise of a replaced frame has to be, in 1/65536, if
    /// its own noise was made with the gain `own`, in 1/16384.
    fn lack(&self, own: i32) -> i32 {
        let rest = |all: i32, own: i32| all.wrapping_sub(own.wrapping_shl(5));
        if own >= 1 << 21 || self.gain > 1 << 23 {
            let (own, all) = (own >> 16, self.gain >> 16);
            fixed::root(rest(all * all, own * own)) << 16
        } else {
            fixed::root(rest(times(self.gain, self.gain), times(own, own))) << 8
        }
    }

    /// Adds noise to a replaced frame, as much as it lacks if its own noise was
    /// made with the gain `own`, in 1/16384.
    fn add(&mut self, order: usize, own: i32, samples: &mut [i16]) {
        let gain = self.lack(own);
        let taps = fixed::turn(&lsf::filter(&self.frequencies[..order]));
        let mut mask = 255;
        while mask > samples.len() {
            mask >>= 1;
        }
        let length = samples.len();
        let (mut residual, mut noise) = ([0; LONGEST], [0; LONGEST]);
        for value in &mut residual[..length] {
            *value = self.excitation[(random(&mut self.seed) >> 24) & mask];
        }
        let mut made = [0; MOST + LONGEST];
        made[..MOST].copy_from_slice(&self.past);
        let noise = &mut noise[..length];
        fixed::shape(&taps, order, gain, &residual[..length], &mut made, noise);
        for (sample, noise) in samples.iter_mut().zip(noise) {
            *sample = sample.saturating_add(*noise);
        }
        self.past.copy_from_slice(&made[length..length + MOST]);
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
        let subframe = 5 * self.rate;
        let noise = memory.noise(length / subframe);
        let voice_fade = if first { 32440 } else { 31130 };
        let mut noise_fade = match (voiced, first) {
            (true, true) => 31130,
            (true, false) => 26214,
            (false, true) => 32440,
            (false, false) => 29491,
        };
        lsf::soften(&mut memory.filter[..self.order], 64881);
        if first {
            memory.noise = 1 << 14;
            if voiced {
                memory.noise = ((1 << 14) - memory.voice).max(3277) * memory.scale >> 14;
            } else {
                let inverse = lsf::inverse_gain(&memory.filter[..self.order]).unwrap_or(0) as i32;
                let scale = inverse.clamp(1 << 22, 1 << 27) << 3;
                noise_fade = times(scale, noise_fade) >> 14;
            }
        }
        let taps = fixed::turn(&memory.filter);
        let most = (18 * self.rate as i32) << 8;
        let gain = memory.gains[1];
        let unit = (fixed::inverse(gain) >> 1).min(i32::MAX >> 1);
        let mut residual = [0i32; PAST + LONGEST];
        for at in PAST - whole(memory.lag) - 2..PAST {
            let rest = fixed::whiten(&taps, &self.signal[at - MOST..=at]);
            residual[at] = times(unit, rest);
        }
        for start in (PAST..PAST + length).step_by(subframe) {
            let lag = whole(memory.lag);
            for n in start..start + subframe {
                let noise = noise[(random(&mut memory.seed) >> 25) & (NOISE - 1)];
                let voice = times(residual[n - lag], memory.voice).wrapping_add(2);
                let value = voice.wrapping_add(times(noise, memory.noise));
                residual[n] = value.wrapping_shl(2);
            }
            memory.voice = (memory.voice * voice_fade) >> 15;
            memory.noise = (memory.noise * noise_fade) >> 15;
            memory.lag = (memory.lag + times(memory.lag, 655)).min(most);
        }
        self.lag = whole(memory.lag);
        let mut shaped = [0; MOST + LONGEST];
        shaped[..MOST].copy_from_slice(&self.tail);
        let residual = &residual[PAST..PAST + length];
        let signal = &mut self.signal[PAST..PAST + length];
        fixed::shape(&taps, self.order, gain, residual, &mut shaped, signal);
        self.tail.copy_from_slice(&shaped[length..length + MOST]);
        self.lost += 1;
    }

    /// Blends the last frame with the ones before it if some were lost, and adds
    /// the noise of the background to it if it was.
    pub(super) fn blend(&mut self, samples: &mut [i16]) {
        if self.lost > 0 {
            let own = times(self.memory.noise, self.memory.gains[1]);
            self.background.add(self.order, own, samples);
            self.memory.replaced = Some(fixed::energy(samples));
            return;
        }
        self.background.rest();
        let Some((mut before, places)) = self.memory.replaced.take() else {
            return;
        };
        let (mut now, own_places) = fixed::energy(samples);
        before >>= (own_places - places).max(0);
        now >>= (places - own_places).max(0);
        if now <= before {
            return;
        }
        let free = before.leading_zeros().cast_signed() - 1;
        let part = (before << free) / (now >> (24 - free).max(0)).max(1);
        let mut gain = fixed::root(part) << 4;
        let step = (((1 << 16) - gain) / samples.len() as i32) << 2;
        for sample in samples {
            *sample = times(gain, (*sample).into()) as i16;
            gain += step;
            if gain > 1 << 16 {
                break;
            }
        }
    }
}
