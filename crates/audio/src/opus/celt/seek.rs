//! Finds the pitch that the comb filter of the transform layer takes out of
//! sound before it is coded.

use super::LONGEST;

/// The longest period that is looked for.
pub const LONGEST_PERIOD: usize = 1022;

/// The shortest period that is looked for.
const SHORTEST_PERIOD: usize = 32;

/// The samples at half the rate that are looked at.
const HALF: usize = (LONGEST_PERIOD + 2 + LONGEST) / 2;

/// A pitch filter as it is coded.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pitch {
    /// The period in samples.
    pub period: usize,
    /// How much of a period comes back in the next one, less than 1.
    pub gain: f32,
}

/// Returns the sum of the products of two lists.
pub fn product(a: &[f32], b: &[f32]) -> f32 {
    let (a, a_rest) = a.as_chunks::<16>();
    let (b, b_rest) = b.as_chunks::<16>();
    let mut sums = [0.0f32; 16];
    for (a, b) in a.iter().zip(b) {
        for (sum, (a, b)) in sums.iter_mut().zip(a.iter().zip(b)) {
            *sum += a * b;
        }
    }
    let rest: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
    sums.iter().sum::<f32>() + rest
}

/// Finds a filter that predicts samples from the last ones, given how alike
/// samples are at each distance from 0 on; `filter` gets one coefficient less.
/// Returns what is left of the energy.
pub fn predict(alike: &[f32], filter: &mut [f32]) -> f32 {
    filter.fill(0.0);
    let mut left = alike[0];
    for order in 0..filter.len() {
        if left <= alike[0] * 1e-6 {
            break;
        }
        let known: f32 = (0..order).map(|n| filter[n] * alike[order - n]).sum();
        let reflection = (alike[order + 1] - known) / left;
        filter[order] = reflection;
        for n in 0..order.div_ceil(2) {
            let (a, b) = (filter[n], filter[order - 1 - n]);
            filter[n] = a - reflection * b;
            filter[order - 1 - n] = b - reflection * a;
        }
        left *= 1.0 - reflection * reflection;
    }
    left
}

/// Halves the rate of some samples and evens out their spectrum, so that only
/// the pitch stands out.
fn flatten<'a>(channels: impl Iterator<Item = &'a [f32]>, out: &mut [f32]) {
    out.fill(0.0);
    for samples in channels {
        for (n, out) in out.iter_mut().enumerate().skip(1) {
            *out += 0.25 * samples[2 * n - 1] + 0.5 * samples[2 * n] + 0.25 * samples[2 * n + 1];
        }
    }
    let mut alike: [f32; 5] = std::array::from_fn(|n| product(&out[n..], &out[..out.len() - n]));
    alike[0] *= 1.0001;
    let mut filter = [0.0; 4];
    predict(&alike, &mut filter);
    let mut power = 1.0;
    for tap in &mut filter {
        power *= 0.9;
        *tap *= power;
    }
    let mut past = [0.0; 4];
    let mut last = 0.0;
    for out in out {
        let own = *out;
        let expected: f32 = past.iter().zip(&filter).map(|(a, b)| a * b).sum();
        past = [own, past[0], past[1], past[2]];
        let rest = own - expected;
        *out = rest + 0.8 * last;
        last = rest;
    }
}

/// Finds the pitch of the last `samples` samples of each channel, which start
/// with [`LONGEST_PERIOD`] and two more that came before. `last` is the pitch of
/// the frame before, which is likely to go on.
pub fn pitch<'a>(channels: impl Iterator<Item = &'a [f32]>, samples: usize, last: Pitch) -> Pitch {
    let mut half = [0.0; HALF];
    let half = &mut half[..(LONGEST_PERIOD + 2 + samples) / 2];
    flatten(channels, half);
    let start = LONGEST_PERIOD / 2 + 1;
    let now = &half[start..];
    let own_energy = product(now, now);
    if own_energy < 1.0 {
        return Pitch::default();
    }
    let most = LONGEST_PERIOD / 2;
    let mut energies = [0.0; LONGEST_PERIOD / 2 + 1];
    let mut alike = [0.0; LONGEST_PERIOD / 2 + 1];
    let least = SHORTEST_PERIOD / 2;
    let past = &half[start - least..][..now.len()];
    let mut energy = product(past, past);
    for lag in least..=most {
        let past = &half[start - lag..][..now.len()];
        if lag > least {
            let gone = half[start - lag + now.len()];
            energy = (energy + past[0] * past[0] - gone * gone).max(0.0);
        }
        energies[lag] = energy;
        alike[lag] = product(now, past);
    }
    let strength = |lag: usize| alike[lag] / (own_energy * energies[lag] + 1.0).sqrt();
    let mut best = least;
    for lag in least..=most {
        if strength(lag) > strength(best) {
            best = lag;
        }
    }
    let mut gain = strength(best);
    if gain <= 0.0 {
        return Pitch::default();
    }
    let whole = best;
    let most_gain = gain;
    for part in 2..=15 {
        let lag = (2 * whole + part) / (2 * part);
        if lag < least + 1 {
            break;
        }
        let near = (lag - 1..=lag + 1).max_by(|&a, &b| strength(a).total_cmp(&strength(b)));
        let lag = near.unwrap_or(lag);
        let goes_on = lag.abs_diff(last.period / 2) <= 1;
        let bonus = if goes_on { last.gain * 0.5 } else { 0.0 };
        let wanted = if lag < 3 * least {
            (0.85 * most_gain - bonus).max(0.4)
        } else {
            (0.7 * most_gain - bonus).max(0.3)
        };
        if strength(lag) > wanted {
            (best, gain) = (lag, strength(lag));
        }
    }
    let mut period = 2 * best;
    if best > least && best < most {
        let (below, above) = (alike[best - 1], alike[best + 1]);
        let middle = alike[best];
        if above - below > 0.7 * (middle - below) {
            period += 1;
        } else if below - above > 0.7 * (middle - above) {
            period -= 1;
        }
    }
    let prediction = alike[best] / (energies[best] + 1.0);
    Pitch {
        period: period.clamp(SHORTEST_PERIOD, LONGEST_PERIOD),
        gain: gain.min(prediction).clamp(0.0, 0.99),
    }
}
