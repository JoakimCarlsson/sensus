//! The filter that brings back the pitch the encoder took out, section 4.3.7.1
//! of RFC 6716.

use super::OVERLAP;
use super::tables::TAPS;
use crate::opus::range::Code;

/// The shortest period.
const SHORTEST: usize = 15;

/// The factors for the sample one period ago and the ones one and two samples
/// from it, by shape.
const SHAPES: [[f32; 3]; 3] = [
    [0.306_640_62, 0.217_041_02, 0.129_638_67],
    [0.463_867_2, 0.268_066_4, 0.0],
    [0.799_804_7, 0.100_097_656, 0.0],
];

/// A pitch filter.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Comb {
    /// The period in samples.
    pub period: usize,
    /// The factors for the sample a period ago and the ones around it.
    pub taps: [f32; 3],
}

impl Comb {
    /// Makes a filter with a gain in 3/32, less one, and one of three shapes.
    pub fn new(period: usize, gain: u32, shape: usize) -> Self {
        let gain = 0.09375 * (gain + 1) as f32;
        Comb {
            period,
            taps: SHAPES[shape].map(|tap| tap * gain),
        }
    }

    /// Codes a filter, given its period, gain and shape as [`Comb::new`] has
    /// them.
    pub fn code(range: &mut impl Code, period: usize, gain: u32, shape: usize) -> Self {
        let own = period as u32 + 1;
        let octave = range.uniform(6, own.ilog2().max(4) - 4);
        let rest = own.wrapping_sub(16 << octave);
        let period = (16 << octave) + range.bits(4 + octave, rest) - 1;
        let gain = range.bits(3, gain);
        let shape = if range.used() + 2 <= range.total() {
            range.symbol(&TAPS, 2, shape)
        } else {
            0
        };
        Comb::new(period as usize, gain, shape)
    }

    /// Returns what the filter adds after `samples`, which end two samples after
    /// one period ago.
    #[inline(always)]
    fn echo(&self, samples: &[f32]) -> f32 {
        let [middle, near, far] = self.taps;
        middle * samples[2] + near * (samples[1] + samples[3]) + far * (samples[0] + samples[4])
    }

    /// Returns the period, which is long enough to not reach the present.
    fn reach(&self) -> usize {
        self.period.max(SHORTEST)
    }
}

/// Filters the samples from `start`, over the first of which `from` changes to
/// `to`.
pub fn run(samples: &mut [f32], start: usize, from: Comb, to: Comb, window: &[f32; OVERLAP]) {
    if from.taps == [0.0; 3] && to.taps == [0.0; 3] || start >= samples.len() {
        return;
    }
    let change = if from == to { 0 } else { OVERLAP };
    for (n, at) in (start..start + change).enumerate() {
        let part = window[n] * window[n];
        let (old, new) = (at - from.reach() - 2, at - to.reach() - 2);
        let echo = (1.0 - part) * from.echo(&samples[old..old + 5])
            + part * to.echo(&samples[new..new + 5]);
        samples[at] += echo;
    }
    if to.taps == [0.0; 3] {
        return;
    }
    let mut at = start + change;
    while at < samples.len() {
        let (past, now) = samples.split_at_mut(at);
        let past = &past[at - to.reach() - 2..];
        for (sample, past) in now.iter_mut().zip(past.windows(5)) {
            *sample += to.echo(past);
        }
        at += past.len() - 4;
    }
}

/// Takes the filter's echo out of the samples from `start` and writes them to
/// `out`. Over the first ones `from` changes to `to`.
pub fn remove(
    samples: &[f32],
    start: usize,
    from: Comb,
    to: Comb,
    window: &[f32; OVERLAP],
    out: &mut [f32],
) {
    invert(samples, start, to, out);
    if from == to {
        return;
    }
    for (n, (out, window)) in out.iter_mut().zip(window).enumerate() {
        let (at, part) = (start + n, window * window);
        let old = &samples[at - from.reach() - 2..];
        let new = &samples[at - to.reach() - 2..];
        *out = samples[at] - (1.0 - part) * from.echo(old) - part * to.echo(new);
    }
}

/// Undoes the filter for the samples from `start` to the end, and writes them to
/// `out`.
pub fn invert(samples: &[f32], start: usize, comb: Comb, out: &mut [f32]) {
    let past = &samples[start - comb.reach() - 2..];
    for ((out, sample), past) in out.iter_mut().zip(&samples[start..]).zip(past.windows(5)) {
        *out = sample - comb.echo(past);
    }
}
