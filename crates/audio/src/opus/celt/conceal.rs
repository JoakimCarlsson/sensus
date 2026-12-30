//! What the transform layer plays in place of lost frames: the last period over
//! and over, and noise when many are lost.

use super::allocation::Shape;
use super::tables::EDGES;
use super::{BANDS, Bands, LONGEST, OVERLAP, PAST, Transform, comb, normalize, random};

/// How many coefficients the filter has that extends the sound.
pub const ORDER: usize = 24;

/// How many of the past samples are looked at.
const SEEN: usize = 1024;

/// The longest and the shortest period that are looked for.
const PERIODS: std::ops::RangeInclusive<usize> = 100..=720;

/// How long a loss is filled with the last period, in the shortest frames.
const REPEATED: usize = 40;

/// The longest loss that is told from longer ones, in the shortest frames.
const LONGEST_LOSS: usize = 10_000;

/// Returns the sum of the products.
fn correlate(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0.0; 8];
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in a.iter().zip(b) {
        for ((sum, a), b) in sums.iter_mut().zip(a).zip(b) {
            *sum += a * b;
        }
    }
    let rest: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
    sums.iter().sum::<f32>() + rest
}

/// Returns how much the last `length` samples are like those `lag` before them,
/// and the same in relation to the energy of those.
fn likeness(samples: &[f32], lag: usize, length: usize) -> (f32, f32) {
    let start = samples.len() - length;
    let before = &samples[start - lag..][..length];
    let sum = correlate(&samples[start..], before).max(0.0);
    (sum, sum * sum / (correlate(before, before) + 1.0))
}

/// Finds the period of the sum of the channels: roughly in every fourth sample,
/// then in every second one around the two best places, and at last between
/// those.
fn period(sum: &[f32; PAST]) -> usize {
    let (least, most) = (*PERIODS.start(), *PERIODS.end());
    let half = flatten(sum);
    let quarter: [f32; PAST / 4] = std::array::from_fn(|n| half[2 * n]);
    let (mut best, mut second) = ((0, 0.0), (0, 0.0));
    for lag in (least / 4 + 1..=most / 4).rev() {
        let score = likeness(&quarter, lag, (PAST - most) / 4).1;
        if score > best.1 {
            (best, second) = ((lag, score), best);
        } else if score > second.1 {
            second = (lag, score);
        }
    }
    let near = |lag: usize| lag.abs_diff(2 * best.0) <= 2 || lag.abs_diff(2 * second.0) <= 2;
    let score = |lag: usize| match lag {
        lag if near(lag) => likeness(&half, lag, (PAST - most) / 2),
        _ => (0.0, 0.0),
    };
    let lags = least / 2 + 1..=most / 2;
    let (lag, (middle, _)) = lags
        .clone()
        .rev()
        .map(|lag| (lag, score(lag)))
        .reduce(|best, next| if next.1.1 > best.1.1 { next } else { best })
        .unwrap_or_default();
    if !lags.contains(&(lag - 1)) || !lags.contains(&(lag + 1)) {
        return 2 * lag;
    }
    let (longer, shorter) = (score(lag + 1).0, score(lag - 1).0);
    if shorter - longer > 0.7 * (middle - longer) {
        2 * lag + 1
    } else if longer - shorter > 0.7 * (middle - shorter) {
        2 * lag - 1
    } else {
        2 * lag
    }
}

/// Halves the rate of samples and makes all their tones about equally loud, so
/// that their period stands out.
fn flatten(samples: &[f32; PAST]) -> [f32; PAST / 2] {
    let half: [f32; PAST / 2] = std::array::from_fn(|n| {
        let before = if n == 0 { 0.0 } else { samples[2 * n - 1] };
        0.5 * samples[2 * n] + 0.25 * (before + samples[2 * n + 1])
    });
    let mut filter = predictor::<4>(&half);
    let mut factor = 1.0;
    for value in &mut filter {
        factor *= 0.9;
        *value *= factor;
    }
    let mut last = 0.0;
    std::array::from_fn(|n| {
        let novel = half[n] - expect(&filter, &half[n.saturating_sub(4)..n]);
        novel + 0.8 * std::mem::replace(&mut last, novel)
    })
}

/// Finds the filter that predicts samples from those before them.
fn predictor<const N: usize>(samples: &[f32]) -> [f32; N] {
    let likeness = |lag: usize| {
        let drop = 0.008 * lag as f32;
        let sum = correlate(&samples[..samples.len() - lag], &samples[lag..]);
        sum * (1.0 - drop * drop)
    };
    let mut filter = [0.0; N];
    let energy = 1.0001 * likeness(0);
    if energy <= 0.0 {
        return filter;
    }
    let likeness: [f32; N] = std::array::from_fn(|n| likeness(n + 1));
    let mut error = energy;
    for n in 0..N {
        let known: f32 = (0..n).map(|k| filter[k] * likeness[n - 1 - k]).sum();
        let reflection = (likeness[n] - known) / error;
        let last = filter;
        filter[n] = reflection;
        for k in 0..n {
            filter[k] = last[k] - reflection * last[n - 1 - k];
        }
        error *= 1.0 - reflection * reflection;
        if error < 0.001 * energy {
            break;
        }
    }
    filter
}

/// Fades both ends of samples.
fn soften(samples: &mut [f32; SEEN], window: &[f32; OVERLAP]) {
    for (n, factor) in window.iter().enumerate() {
        samples[n] *= factor;
        samples[SEEN - 1 - n] *= factor;
    }
}

/// Predicts the sample after the ones given.
fn expect(filter: &[f32], before: &[f32]) -> f32 {
    before.iter().rev().zip(filter).map(|(a, b)| a * b).sum()
}

impl Transform {
    /// Makes `samples` samples in place of a lost frame, for which the last one
    /// had `bands`.
    pub fn conceal(&mut self, bands: Bands, samples: usize, out: &mut [Vec<f32>; 2]) {
        if self.lost >= REPEATED || bands.start != 0 || self.is_unsure {
            self.noise(bands, samples);
        } else {
            self.repeat(samples);
        }
        self.emit(samples, out);
        self.lost = (self.lost + samples / OVERLAP).min(LONGEST_LOSS);
    }

    /// Makes the energies of the last frame, which the next one is told from,
    /// safe to go on with if frames of `size` were lost before it: they go on
    /// to fall if they did so, and are the least of the last ones otherwise.
    pub fn calm(&mut self, bands: Bands, size: usize) {
        if self.lost == 0 {
            return;
        }
        let missing = (self.lost >> size).min(10) as f32;
        let safety = [1.5, 0.5, 0.0, 0.0][size];
        for (channel, energies) in self.energies.iter_mut().enumerate() {
            for band in bands.clone() {
                let (now, last) = (energies[band], self.last[0][channel][band]);
                let before = self.last[1][channel][band];
                let next = if now < last.max(before) {
                    let slope = (last - now).max(0.5 * (before - now));
                    (now - ((1.0 + missing) * slope).max(0.0)).max(-20.0)
                } else {
                    now.min(last).min(before)
                };
                energies[band] = next - safety;
            }
        }
    }

    /// Makes noise with the energies of the background or of the last frame.
    fn noise(&mut self, bands: Bands, samples: usize) {
        let shape = Shape {
            start: bands.start,
            end: bands.end,
            channels: self.tracks.len(),
            size: (samples / OVERLAP).ilog2() as usize,
        };
        self.close();
        let decay = if self.lost == 0 { 1.5 } else { 0.5 };
        let kept = self.energies.iter_mut().zip(&self.background);
        for (energies, background) in kept.take(shape.channels) {
            for band in bands.clone() {
                energies[band] = background[band].max(energies[band] - decay);
            }
        }
        let energies = self.energies;
        for values in &mut self.values[..shape.channels] {
            for band in bands.start..bands.end.min(BANDS) {
                let start = EDGES[band] << shape.size;
                let values = &mut values[start..start + shape.width(band)];
                for value in values.iter_mut() {
                    *value = (random(&mut self.seed).cast_signed() >> 20) as f32;
                }
                normalize(values, 1.0);
            }
        }
        self.scale(shape, &energies);
        self.synthesize(shape.channels, shape.size, false);
        self.is_unsure = true;
    }

    /// Plays the last period again and lets it fade.
    fn repeat(&mut self, samples: usize) {
        let first = self.lost == 0;
        if first {
            let mut sum = [0.0; PAST];
            for track in &self.tracks {
                for (sum, sample) in sum.iter_mut().zip(&track.samples) {
                    *sum += sample;
                }
            }
            self.lag = period(&sum);
        }
        let lag = self.lag;
        let fade = if first { 1.0 } else { 0.8 };
        for track in &mut self.tracks {
            if first {
                let mut seen = [0.0; SEEN];
                seen.copy_from_slice(&track.samples[PAST - SEEN..PAST]);
                soften(&mut seen, &self.window);
                track.filter = predictor(&seen);
            }
            let filter = &track.filter;
            let mut novel = [0.0; SEEN];
            for (n, novel) in novel.iter_mut().enumerate() {
                let at = PAST - SEEN + n;
                let sample = track.samples[at];
                *novel = sample - expect(filter, &track.samples[at - ORDER..at]);
            }
            let window = lag.min(SEEN / 2);
            let energy = |end: usize| -> f32 {
                1.0 + novel[end - window..end].iter().map(|x| x * x).sum::<f32>()
            };
            let decay = (energy(SEEN) / energy(SEEN - window)).min(1.0).sqrt();
            let length = samples + OVERLAP;
            let mut made = [0.0; ORDER + LONGEST + OVERLAP];
            made[..ORDER].copy_from_slice(&track.samples[PAST - ORDER..PAST]);
            let mut level = fade * decay;
            let (mut model, mut result) = (0.0, 0.0);
            for n in 0..length {
                if n > 0 && n % lag == 0 {
                    level *= decay;
                }
                let sample =
                    level * novel[SEEN - lag + n % lag] + expect(filter, &made[n..n + ORDER]);
                made[ORDER + n] = sample;
                let before = track.samples[PAST - lag + n % lag];
                model += before * before;
                result += sample * sample;
            }
            let made = &mut made[ORDER..ORDER + length];
            let sane = result.is_finite() && model > 0.2 * result;
            let ratio = if !sane {
                0.0
            } else if model < result {
                ((model + 1.0) / (result + 1.0)).sqrt()
            } else {
                1.0
            };
            for sample in made.iter_mut() {
                *sample = if sane { *sample } else { 0.0 };
            }
            let steps = self.window.iter().copied().chain(std::iter::repeat(1.0));
            for (sample, step) in made.iter_mut().zip(steps) {
                *sample *= 1.0 - step * (1.0 - ratio);
            }
            track.samples.copy_within(samples.., 0);
            track.samples[PAST - samples..].copy_from_slice(made);
        }
        self.is_open = true;
    }

    /// Turns the end of a replaced frame into what a coded one leaves for the
    /// next, if the last frame was replaced by its last period.
    pub fn close(&mut self) {
        if !std::mem::take(&mut self.is_open) {
            return;
        }
        let comb = self.combs[0];
        for track in &mut self.tracks {
            let mut shared = [0.0; OVERLAP];
            comb::invert(&track.samples, PAST, comb, &mut shared);
            for n in 0..OVERLAP {
                let mirrored = OVERLAP - 1 - n;
                let folded = self.window[n] * shared[mirrored] + self.window[mirrored] * shared[n];
                track.samples[PAST + n] = self.window[mirrored] * folded;
            }
        }
    }
}
