//! Changes how many samples there are in a second.
//!
//! Samples are weighed with a sine cardinal under a Kaiser window. Nothing below
//! nine tenths of the highest frequency that both rates can hold is changed, and
//! what is above that frequency is lowered by 100 dB.

use crate::Sound;
use std::f64::consts::PI;

/// How many zeros of the sine cardinal are used on each side.
const ZEROS: f64 = 64.0;

/// The shape of the window, for 100 dB.
const SHAPE: f64 = 10.06;

/// Where the filter is half way down, as a part of the highest frequency.
const CUT: f64 = 0.95;

/// How many places between two zeros of the sine cardinal have weights of their
/// own; between them weights are blended.
const PLACES: f64 = 1024.0;

/// The most samples that are used on each side. Only rates more than 512 times
/// lower need more, which are not used for sound.
const LONGEST: f64 = 32768.0;

/// How many products are summed at once.
const LANES: usize = 8;

/// Returns how many samples there are after a change of the rate, as the
/// `decodeAudioData` of browsers has it. Rates must not be 0.
pub fn length(count: usize, from: u32, to: u32) -> usize {
    (count as f64 / (f64::from(from) / f64::from(to))) as usize
}

/// Changes the rate of a sound, of which neither may be 0. The first samples stay
/// at the same time.
pub fn resample(sound: &Sound, rate: u32) -> Sound {
    if sound.rate == rate {
        return sound.clone();
    }
    let mut channels = Vec::with_capacity(sound.channels.len());
    let room = length(sound.len(), sound.rate, rate);
    channels.resize_with(sound.channels.len(), || Vec::with_capacity(room));
    let mut resampler = Resampler::new(sound.rate, rate, channels.len());
    resampler.push(&sound.channels, &mut channels);
    resampler.finish(&mut channels);
    Sound { rate, channels }
}

/// Returns the greatest number that divides both.
fn divisor(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { divisor(b, a % b) }
}

/// Returns the modified Bessel function of the first kind of order 0 at twice the
/// root of `square`.
fn bessel(square: f64) -> f64 {
    let (mut sum, mut term, mut at) = (1.0, 1.0, 1.0);
    while term > sum * 1e-12 {
        term *= square / (at * at);
        sum += term;
        at += 1.0;
    }
    sum
}

/// Changes the rate of channels that come in pieces. How the pieces are cut
/// changes nothing.
pub struct Resampler {
    /// The rate of the input.
    from: u32,
    /// The rate of the output.
    to: u32,
    /// The rates without their common divisor: samples of the input that go by
    /// in `parts` samples of the output.
    step: u64,
    /// How many places between two samples of the input the output can be at.
    parts: u64,
    /// The weights of the samples around each place, one place after the other.
    weights: Vec<f32>,
    /// How many weights a place has.
    size: usize,
    /// How many places there are from a sample of the input to the next.
    places: u64,
    /// The samples of each channel that are still needed.
    past: Vec<Vec<f32>>,
    /// Where the samples start in `past` that the next output needs.
    start: usize,
    /// Where the next output is behind a sample of the input, in `parts`.
    part: u64,
    /// How many samples came in.
    read: usize,
    /// How many samples went out.
    written: usize,
}

impl Resampler {
    /// Prepares to change a rate.
    ///
    /// # Panics
    ///
    /// Panics when a rate is 0.
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        assert!(from > 0 && to > 0);
        let common = divisor(from, to);
        let parts = u64::from(to / common);
        let slower = (f64::from(from) / f64::from(to)).max(1.0);
        let half = (ZEROS * slower).min(LONGEST).ceil() as usize;
        let half = half.next_multiple_of(LANES / 2);
        let places = parts.min((PLACES / slower).ceil() as u64);
        let mut resampler = Self {
            from,
            to,
            step: u64::from(from / common),
            parts,
            weights: Vec::new(),
            size: 2 * half,
            places,
            past: vec![Vec::new(); channels],
            start: 0,
            part: 0,
            read: 0,
            written: 0,
        };
        resampler.weigh(CUT / slower);
        resampler.reset();
        resampler
    }

    /// Computes the weights for a filter that ends at a part of the highest
    /// frequency of the input.
    fn weigh(&mut self, cut: f64) {
        let half = self.size as f64 / 2.0;
        self.weights
            .reserve_exact(self.size * (self.places as usize + 1));
        let mut row = vec![0.0; self.size];
        for place in 0..=self.places {
            let middle = half - 1.0 + place as f64 / self.places as f64;
            for (at, weight) in row.iter_mut().enumerate() {
                let time = at as f64 - middle;
                let angle = PI * cut * time;
                let wave = if angle == 0.0 {
                    1.0
                } else {
                    angle.sin() / angle
                };
                let inside = (1.0 - (time / half).powi(2)).max(0.0);
                *weight = wave * bessel(inside * (SHAPE / 2.0).powi(2));
            }
            let sum: f64 = row.iter().sum();
            self.weights
                .extend(row.iter().map(|weight| (weight / sum) as f32));
        }
    }

    /// Starts again, as before a jump.
    pub fn reset(&mut self) {
        for past in &mut self.past {
            past.clear();
            past.resize(self.size / 2 - 1, 0.0);
        }
        self.start = 0;
        self.part = 0;
        self.read = 0;
        self.written = 0;
    }

    /// Takes the next samples of each channel, as many of each, and adds those to
    /// `out` that no later sample can change.
    ///
    /// # Panics
    ///
    /// Panics when there are fewer channels than were prepared for, or not as many
    /// samples of each.
    pub fn push<T: AsRef<[f32]>>(&mut self, input: &[T], out: &mut [Vec<f32>]) {
        if self.past.is_empty() {
            return;
        }
        let count = input[0].as_ref().len();
        let input = &input[..self.past.len()];
        self.read += count;
        for (past, input) in self.past.iter_mut().zip(input) {
            assert!(input.as_ref().len() == count);
            past.extend_from_slice(input.as_ref());
        }
        self.run(usize::MAX, out);
    }

    /// Adds the samples to `out` that are left at the end, so that there are as
    /// many as [`length`] says, and starts again.
    ///
    /// # Panics
    ///
    /// Panics when `out` has fewer channels than were prepared for.
    pub fn finish(&mut self, out: &mut [Vec<f32>]) {
        let left = length(self.read, self.from, self.to).saturating_sub(self.written);
        for past in &mut self.past {
            past.resize(past.len() + self.size, 0.0);
        }
        self.run(left, out);
        self.reset();
    }

    /// Adds up to `most` samples to `out`, as far as there is input for them.
    fn run(&mut self, most: usize, out: &mut [Vec<f32>]) {
        let (first, start) = (self.part, self.start);
        let mut count = 0;
        for (past, out) in self.past.iter().zip(&mut out[..self.past.len()]) {
            (self.part, self.start, count) = (first, start, 0);
            while count < most
                && let Some(samples) = past.get(self.start..self.start + self.size)
            {
                out.push(self.blend(samples));
                count += 1;
                self.part += self.step;
                self.start += (self.part / self.parts) as usize;
                self.part %= self.parts;
            }
        }
        self.written += count;
        let done = self.start.min(self.past.first().map_or(0, Vec::len));
        for past in &mut self.past {
            past.drain(..done);
        }
        self.start -= done;
    }

    /// Returns the sample of the output that lies among those of the input.
    fn blend(&self, samples: &[f32]) -> f32 {
        let place = self.part * self.places;
        let row = (place / self.parts) as usize * self.size;
        let rest = place % self.parts;
        let value = sum(samples, &self.weights[row..row + self.size]);
        if rest == 0 {
            return value;
        }
        let next = sum(samples, &self.weights[row + self.size..row + 2 * self.size]);
        value + (next - value) * (rest as f64 / self.parts as f64) as f32
    }
}

/// Returns the sum of the products of samples and weights.
fn sum(samples: &[f32], weights: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        return unsafe { sum_wide(samples, weights) };
    }
    sum_any(samples, weights)
}

/// Sums products with the wide registers of AVX2, to the same bits.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn sum_wide(samples: &[f32], weights: &[f32]) -> f32 {
    sum_any(samples, weights)
}

/// Sums products with the registers there are.
#[inline(always)]
fn sum_any(samples: &[f32], weights: &[f32]) -> f32 {
    let mut sums = [0.0; LANES];
    let weights = weights.as_chunks::<LANES>().0;
    for (samples, weights) in samples.as_chunks::<LANES>().0.iter().zip(weights) {
        for lane in 0..LANES {
            sums[lane] += samples[lane] * weights[lane];
        }
    }
    sums.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a wave of so many turns in a second.
    fn wave(rate: u32, turns: f64, count: usize) -> Sound {
        let sample = |at| (2.0 * PI * turns * at as f64 / f64::from(rate)).sin() as f32;
        Sound {
            rate,
            channels: vec![(0..count).map(sample).collect()],
        }
    }

    /// Returns how much is left of a wave that is above the lower rate, or else
    /// the error of one that is below, in decibels.
    fn error(from: u32, to: u32, turns: f64) -> f64 {
        let count = from as usize / 2;
        let out = resample(&wave(from, turns, count), to);
        let high = turns > f64::from(from.min(to)) / 2.0;
        let right = wave(to, if high { 0.0 } else { turns }, out.len());
        let edge = out.len() / 5;
        let middle = edge..out.len() - edge;
        let pairs = out.channels[0][middle.clone()]
            .iter()
            .zip(&right.channels[0][middle.clone()]);
        let power: f64 = pairs.map(|(a, b)| f64::from(a - b).powi(2)).sum();
        10.0 * (2.0 * power / middle.len() as f64 + 1e-20).log10()
    }

    /// Waves that fit in stay, and others vanish.
    #[test]
    fn waves() {
        for (from, to) in [
            (44100, 48000),
            (48000, 44100),
            (48000, 8000),
            (8000, 48000),
            (96000, 44100),
            (44100, 44101),
            (44099, 16000),
        ] {
            let limit = f64::from(from.min(to)) / 2.0;
            for part in [0.05, 0.5, 0.89] {
                let error = error(from, to, limit * part);
                assert!(error < -95.0, "{from} {to} {part}: {error}");
            }
            for part in [1.005, 1.2, 1.7]
                .into_iter()
                .filter(|part| limit * part < f64::from(from) / 2.0)
            {
                let error = error(from, to, limit * part);
                assert!(error < -95.0, "{from} {to} {part}: {error}");
            }
        }
    }

    /// There are as many samples as Chrome gives.
    #[test]
    fn lengths() {
        for (from, to, count, right) in [
            (44100, 48000, 441, 480),
            (48000, 44100, 48000, 44099),
            (48000, 8000, 7, 1),
            (11025, 48000, 1003, 4366),
            (96000, 44100, 48000, 22049),
            (44100, 22050, 1, 0),
        ] {
            assert_eq!(length(count, from, to), right);
            assert_eq!(resample(&wave(from, 100.0, count), to).len(), right);
        }
    }

    /// Pieces give what the whole gives.
    #[test]
    fn pieces() {
        for (from, to) in [
            (44100, 48000),
            (48000, 11025),
            (8000, 44101),
            (400_000, 3000),
        ] {
            let sound = wave(from, 440.0, 20000);
            let whole = resample(&sound, to);
            let mut resampler = Resampler::new(from, to, 1);
            for _ in 0..2 {
                let mut out = [Vec::new()];
                let mut rest = &sound.channels[0][..];
                let mut size = 1;
                while !rest.is_empty() {
                    let (piece, more) = rest.split_at(size.min(rest.len()));
                    resampler.push(&[piece], &mut out);
                    rest = more;
                    size = size * 5 % 1009;
                }
                resampler.finish(&mut out);
                assert_eq!(out[0], whole.channels[0]);
            }
        }
    }

    /// A constant stays what it is.
    #[test]
    fn constant() {
        let sound = Sound {
            rate: 44100,
            channels: vec![vec![0.5; 2000], vec![-0.25; 2000]],
        };
        let out = resample(&sound, 48000);
        assert_eq!((out.rate, out.channels.len()), (48000, 2));
        for (channel, value) in out.channels.iter().zip([0.5, -0.25]) {
            assert!(
                channel[200..1900]
                    .iter()
                    .all(|sample| (sample - value).abs() < 1e-6)
            );
        }
    }

    /// Any rates are fine.
    #[test]
    fn extremes() {
        for (from, to) in [
            (1, 1),
            (1, 3000),
            (4_000_000_000, 8000),
            (u32::MAX, 1),
            (3, 7),
        ] {
            let out = resample(&wave(from, 0.1, 500), to);
            assert!(
                out.channels
                    .iter()
                    .flatten()
                    .all(|sample| sample.is_finite())
            );
        }
    }
}
