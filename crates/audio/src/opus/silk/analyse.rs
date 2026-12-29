//! Finds the pitch, the filters and the loudness of speech before it is written.
//! None of this is laid down by the standard.

use super::lsf::{self, Filter, MOST};
use super::symbols::{Codes, contours, cost};
use super::tables::*;
use super::{LONGEST, SUBFRAMES};
use crate::opus::celt::seek::{predict, product};

/// The samples before a frame that are needed to analyse it.
pub const HISTORY: usize = 400;

/// The most samples after a frame that are looked at.
pub const AHEAD: usize = 80;

/// The samples that whitening leaves out at the start.
const WARM: usize = MOST;

/// The coefficients of a filter.
pub type Taps = [f32; MOST];

/// How the noise of a subframe is given the shape of the sound.
#[derive(Clone, Copy, Debug, Default)]
pub struct Shaping {
    /// What of the last white noise is added.
    pub white: Taps,
    /// What of the last shaped noise is added.
    pub shaped: Taps,
    /// How loud the sound is once its shape is taken out.
    pub level: f32,
}

/// Samples to analyse: [`HISTORY`] old ones, the frame, and some that follow.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    /// All samples, as loud as numbers of 16 bits.
    pub samples: &'a [f32],
    /// The thousands of samples in a second.
    pub rate: usize,
    /// How many subframes of 5 ms the frame has.
    pub subframes: usize,
}

impl Input<'_> {
    /// Returns the samples of a subframe.
    fn width(&self) -> usize {
        5 * self.rate
    }

    /// Returns how many coefficients filters have.
    fn order(&self) -> usize {
        if self.rate == 16 { 16 } else { 10 }
    }
}

/// Returns a window that rises over the first `up` samples and falls over the
/// last `down`, at a sample of `length`.
fn window(n: usize, up: usize, down: usize, length: usize) -> f32 {
    let part = |n: usize, whole: usize| {
        let angle = (n as f32 + 0.5) / whole as f32 * std::f32::consts::FRAC_PI_2;
        angle.sin()
    };
    if n < up {
        part(n, up)
    } else if n >= length - down {
        part(length - 1 - n, down)
    } else {
        1.0
    }
}

/// Finds the filter that predicts windowed samples and what it leaves of the
/// energy of each one. `floor` is noise that is added to keep it tame.
fn fit(samples: &[f32], up: usize, down: usize, order: usize, floor: f32) -> (Taps, f32) {
    let mut own = [0.0; HISTORY + LONGEST + AHEAD];
    let own = &mut own[..samples.len()];
    for (n, (own, x)) in own.iter_mut().zip(samples).enumerate() {
        *own = x * window(n, up, down, samples.len());
    }
    let mut alike = [0.0; MOST + 1];
    for (lag, alike) in alike.iter_mut().enumerate().take(order + 1) {
        *alike = product(&own[lag..], &own[..own.len() - lag]);
    }
    alike[0] = alike[0] * (1.0 + floor) + 1.0;
    let mut taps = [0.0; MOST];
    let left = predict(&alike[..=order], &mut taps[..order]);
    (taps, (left.max(0.0) / own.len() as f32).sqrt())
}

/// Multiplies each coefficient with a higher power of a number.
fn expand(taps: &Taps, chirp: f32) -> Taps {
    let mut power = 1.0;
    taps.map(|tap| {
        power *= chirp;
        tap * power
    })
}

/// Adds a zero to a filter, which takes away from low sounds.
fn tilt(taps: &Taps, zero: f32) -> Taps {
    std::array::from_fn(|n| taps[n] - zero * if n == 0 { 1.0 } else { taps[n - 1] })
}

/// Finds the shape that the noise of each subframe gets.
pub fn shaping(input: Input) -> [Shaping; SUBFRAMES] {
    let width = input.width();
    std::array::from_fn(|n| {
        if n >= input.subframes {
            return Shaping::default();
        }
        let start = HISTORY + n * width - width;
        let end = (start + 3 * width).min(input.samples.len());
        let samples = &input.samples[start..end];
        let down = (end - start).saturating_sub(2 * width).max(width / 4);
        let (taps, level) = fit(samples, width, down, input.order(), 1e-4);
        Shaping {
            white: tilt(&expand(&taps, 0.45).map(|tap| -tap), 0.15),
            shaped: expand(&taps, 0.89),
            level: level.max(0.3).powf(0.9),
        }
    })
}

/// The pitch of a frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Voice {
    /// The lag above the least one.
    pub lag: i32,
    /// How lags of subframes differ from that.
    pub contour: usize,
    /// The lag of each subframe.
    pub lags: [usize; SUBFRAMES],
    /// How much periods are alike, up to 1.
    pub strength: f32,
}

/// Sound without its spectrum, so that its pitch stands out.
pub struct Whitened {
    /// The samples, of which the first ones are left out.
    samples: [f32; HISTORY + LONGEST],
}

/// Takes the spectrum out of samples.
pub fn whiten(input: Input) -> Whitened {
    let end = HISTORY + input.subframes * input.width();
    let from = HISTORY - 2 * input.width();
    let samples = &input.samples[from..];
    let up = input.width();
    let (taps, _) = fit(samples, up, up, input.order(), 1e-3);
    let mut out = [0.0; HISTORY + LONGEST];
    let taps: Taps = std::array::from_fn(|n| taps[MOST - 1 - n]);
    for at in WARM..end {
        out[at] = input.samples[at] - product(&input.samples[at - MOST..at], &taps);
    }
    Whitened { samples: out }
}

/// Looks for the pitch of a frame. `last` is the lag of the frame before, if it
/// had a pitch.
pub fn pitch(input: Input, whitened: &Whitened, last: Option<usize>) -> Voice {
    const LAGS: usize = 16 * 16;
    let (rate, width) = (input.rate, input.width());
    let least = 2 * rate;
    let count = 16 * rate;
    let samples = &whitened.samples;
    let mut alike = [[0.0f32; LAGS + 1]; SUBFRAMES];
    let mut past = [[0.0f32; LAGS + 1]; SUBFRAMES];
    let mut own = 1.0;
    for n in 0..input.subframes {
        let start = HISTORY + n * width;
        let now = &samples[start..start + width];
        own += product(now, now);
        let mut energy = 0.0;
        for lag in 0..=count {
            let from = start - least - lag;
            let before = &samples[from..from + width];
            if lag == 0 {
                energy = product(before, before);
            } else {
                let gone = samples[from + width];
                energy = (energy + before[0] * before[0] - gone * gone).max(0.0);
            }
            alike[n][lag] = product(now, before);
            past[n][lag] = energy;
        }
    }
    let place = |lag: usize, offset: i8| lag.saturating_add_signed(offset.into()).min(count);
    let strength = |lag: usize, contour: &[i8]| {
        let (mut sum, mut energy) = (0.0, 1.0);
        for (n, &offset) in contour.iter().enumerate() {
            let at = place(lag, offset);
            sum += alike[n][at];
            energy += past[n][at];
        }
        sum / (own * energy).sqrt()
    };
    let bias = |lag: usize| {
        let whole = (lag + least) as f32;
        let mut bias = -0.04 * (whole / least as f32).log2();
        if let Some(last) = last {
            let away = (whole / last as f32).log2();
            bias += 0.08 / (1.0 + 60.0 * away * away);
        }
        bias
    };
    let flat = contours(rate, input.subframes, 0);
    let mut scores = [0.0; LAGS];
    for (lag, score) in scores.iter_mut().enumerate().take(count) {
        *score = strength(lag, flat) + bias(lag);
    }
    let kinds = match (rate == 8, input.subframes == SUBFRAMES) {
        (true, false) => 3,
        (true, true) => 11,
        (false, false) => 12,
        (false, true) => 34,
    };
    let mut best = (f32::MIN, 0, 0);
    for _ in 0..6 {
        let better = |a: &usize, b: &usize| scores[*a].total_cmp(&scores[*b]);
        let top = (0..count).max_by(better).unwrap_or(0);
        for lag in top.saturating_sub(2)..(top + 3).min(count) {
            for kind in 0..kinds {
                let own = strength(lag, contours(rate, input.subframes, kind));
                let own = own + bias(lag) - if kind == 0 { 0.0 } else { 0.01 };
                if own > best.0 {
                    best = (own, lag, kind);
                }
            }
        }
        scores[top.saturating_sub(4)..(top + 5).min(count)].fill(f32::MIN);
    }
    let (_, lag, contour) = best;
    let offsets = contours(rate, input.subframes, contour);
    let mut lags = [0; SUBFRAMES];
    for (own, &offset) in lags.iter_mut().zip(offsets) {
        *own = place(lag, offset) + least;
    }
    Voice {
        lag: lag as i32,
        contour,
        lags,
        strength: strength(lag, offsets),
    }
}

/// Chooses the filters that predict each period from the last one, and writes
/// them to `codes`. Returns how much of the energy they take out, in bits.
pub fn periods(input: Input, whitened: &Whitened, voice: &Voice, codes: &mut Codes) -> f32 {
    let width = input.width();
    let mut choices = [(0.0f32, [0usize; SUBFRAMES]); 3];
    for (book, choice) in choices.iter_mut().enumerate() {
        choice.0 = cost(&PERIODICITY, book);
    }
    let mut unfiltered = 0.0;
    for n in 0..input.subframes {
        let start = HISTORY + n * width;
        let now = &whitened.samples[start..start + width];
        let past = |tap: usize| &whitened.samples[start + 2 - voice.lags[n] - tap..][..width];
        let energy = product(now, now) + width as f32;
        let to_now: [f32; 5] = std::array::from_fn(|a| product(now, past(a)));
        let mut within = [[0.0; 5]; 5];
        for a in 0..5 {
            for b in 0..=a {
                within[a][b] = product(past(a), past(b));
                within[b][a] = within[a][b];
            }
        }
        unfiltered += energy.log2() * width as f32 / 2.0;
        for (book, choice) in choices.iter_mut().enumerate() {
            let mut best = (f32::MAX, 0);
            for (number, taps) in FILTERS[book].iter().enumerate() {
                let taps = taps.map(|tap| f32::from(tap) / 128.0);
                let mut left = energy;
                for a in 0..5 {
                    left += taps[a] * (product(&within[a], &taps) - 2.0 * to_now[a]);
                }
                let bits = left.max(0.01 * energy).log2() * width as f32 / 2.0;
                let own = bits + cost(FILTER[book], number);
                if own < best.0 {
                    best = (own, number);
                }
            }
            choice.0 += best.0;
            choice.1[n] = best.1;
        }
    }
    let better = |a: &usize, b: &usize| choices[*a].0.total_cmp(&choices[*b].0);
    codes.book = (0..3).min_by(better).unwrap_or(0);
    codes.filters = choices[codes.book].1;
    codes.lag = voice.lag;
    codes.contour = voice.contour;
    unfiltered - choices[codes.book].0
}

/// The parts of a signal that a filter is to predict, one for each subframe, with
/// the samples that come before each.
struct Parts {
    /// The samples.
    samples: [[f32; MOST + LONGEST / SUBFRAMES]; SUBFRAMES],
    /// How many samples each has.
    length: usize,
    /// How many of them come before.
    order: usize,
}

impl Parts {
    /// Cuts the samples of a frame to parts, without what is known from the last
    /// periods, and brings all to the same loudness.
    fn new(input: Input, shaping: &[Shaping], voice: Option<(&Voice, &Codes)>) -> Self {
        let (order, width) = (input.order(), input.width());
        let mut samples = [[0.0; MOST + LONGEST / SUBFRAMES]; SUBFRAMES];
        for (n, own) in samples.iter_mut().enumerate().take(input.subframes) {
            let start = HISTORY + n * width - order;
            own[..order + width].copy_from_slice(&input.samples[start..][..order + width]);
            if let Some((voice, codes)) = voice {
                let taps = FILTERS[codes.book][codes.filters[n]];
                for (tap, &weight) in taps.iter().enumerate() {
                    let from = &input.samples[start + 2 - voice.lags[n] - tap..];
                    for (own, x) in own[..order + width].iter_mut().zip(from) {
                        *own -= f32::from(weight) / 128.0 * x;
                    }
                }
            }
            let scale = 1.0 / shaping[n].level;
            own.iter_mut().for_each(|x| *x *= scale);
        }
        Parts {
            samples,
            length: order + width,
            order,
        }
    }

    /// Finds the filter that predicts some of the parts best.
    fn burg(&self, parts: std::ops::Range<usize>) -> Taps {
        let mut forward = self.samples;
        let mut backward = self.samples;
        let mut taps = [0.0f32; MOST];
        let mut left = 1.0f32;
        for order in 0..self.order {
            let (mut cross, mut energy) = (0.0, 1e-3);
            for n in parts.clone() {
                let ahead = &forward[n][order + 1..self.length];
                let behind = &backward[n][order..self.length - 1];
                cross += product(ahead, behind);
                energy += product(ahead, ahead) + product(behind, behind);
            }
            let reflection = 2.0 * cross / (energy * 1.00002);
            if left * (1.0 - reflection * reflection) < 2e-4 {
                break;
            }
            left *= 1.0 - reflection * reflection;
            taps[order] = reflection;
            for n in 0..order.div_ceil(2) {
                let (a, b) = (taps[n], taps[order - 1 - n]);
                taps[n] = a - reflection * b;
                taps[order - 1 - n] = b - reflection * a;
            }
            for n in parts.clone() {
                for at in (order + 1..self.length).rev() {
                    let (ahead, behind) = (forward[n][at], backward[n][at - 1]);
                    forward[n][at] = ahead - reflection * behind;
                    backward[n][at] = behind - reflection * ahead;
                }
            }
        }
        taps
    }

    /// Returns the energy that a filter leaves of some of the parts.
    fn left(&self, parts: std::ops::Range<usize>, filter: &Filter) -> f32 {
        let order = self.order;
        let mut taps = [0.0; MOST];
        for (tap, own) in taps[..order].iter_mut().rev().zip(filter) {
            *tap = f32::from(*own) / 4096.0;
        }
        let mut energy = 0.0;
        for samples in &self.samples[parts] {
            for at in order..self.length {
                let past = &samples[at - order..at];
                let expected: f32 = past.iter().zip(&taps).map(|(a, b)| a * b).sum();
                energy += (samples[at] - expected) * (samples[at] - expected);
            }
        }
        energy
    }
}

/// Returns a polynomial of cosines at the angle whose cosine is `x`.
fn cosines(poly: &[f32], x: f32) -> f32 {
    let (mut one, mut two) = (0.0, 0.0);
    let last = poly.len() - 1;
    for own in &poly[..last] {
        (one, two) = (2.0 * x * one - two + own, one);
    }
    x * one - two + 0.5 * poly[last]
}

/// Finds the line spectral frequencies of a filter, in 1/32768 of the band, or
/// nothing if there are not enough.
fn frequencies(taps: &[f32]) -> Option<[i32; MOST]> {
    const STEPS: usize = 256;
    let order = taps.len();
    let half = order / 2;
    let mut polys = [[1.0f32; MOST / 2 + 1]; 2];
    for n in 0..half {
        let (low, high) = (-taps[n], -taps[order - 1 - n]);
        polys[0][n + 1] = low + high - polys[0][n];
        polys[1][n + 1] = low - high + polys[1][n];
    }
    let mut out = [0; MOST];
    let mut found = 0;
    let angle = |step: f32| (step * std::f32::consts::PI / STEPS as f32).cos();
    let mut last = cosines(&polys[0][..=half], 1.0);
    let mut step = 1;
    let mut from = 0.0;
    while step <= STEPS && found < order {
        let poly = &polys[found % 2][..=half];
        let own = cosines(poly, angle(step as f32));
        if (last < 0.0) == (own < 0.0) {
            (last, from) = (own, step as f32);
            step += 1;
            continue;
        }
        let (mut low, mut high) = (from, step as f32);
        for _ in 0..7 {
            let middle = 0.5 * (low + high);
            if (cosines(poly, angle(middle)) < 0.0) == (last < 0.0) {
                low = middle;
            } else {
                high = middle;
            }
        }
        from = 0.5 * (low + high);
        out[found] = (from * 32768.0 / STEPS as f32) as i32;
        found += 1;
        last = cosines(&polys[found % 2][..=half], angle(from));
    }
    (found == order).then_some(out)
}

/// Finds the frequencies of a filter, and makes it less sharp until it has them.
fn safe_frequencies(taps: &Taps, order: usize) -> [i32; MOST] {
    let mut taps = *taps;
    for _ in 0..12 {
        if let Some(found) = frequencies(&taps[..order]) {
            return found;
        }
        taps = expand(&taps, 0.97);
    }
    std::array::from_fn(|n| ((n + 1) * 32768 / (order + 1)).min(32767) as i32)
}

/// Finds the filters of a frame and writes them to `codes`: those of the frame,
/// and how far the first half is from the last ones, if `last` has any. Returns
/// how much energy is left of each sample once it was brought to the same
/// loudness.
pub fn filters(
    input: Input,
    shaping: &[Shaping],
    voice: Option<&Voice>,
    last: Option<&[i32; MOST]>,
    candidates: usize,
    codes: &mut Codes,
) -> f32 {
    let order = input.order();
    let parts = Parts::new(input, shaping, voice.map(|voice| (voice, &*codes)));
    let whole = 0..input.subframes;
    let voiced = voice.is_some();
    let quantize = |wanted: &[i32; MOST], codes: &mut Codes| {
        let own = lsf::search(&wanted[..order], voiced, candidates);
        (codes.first, codes.second) = own;
        lsf::decode(codes.first, &codes.second[..order])
    };
    codes.between = 4;
    let wanted = safe_frequencies(&parts.burg(whole.clone()), order);
    let samples = (input.subframes * input.width()) as f32;
    let own = quantize(&wanted, codes);
    let mut least = parts.left(whole.clone(), &lsf::filter(&own[..order]));
    let Some(last) = last.filter(|_| input.subframes == SUBFRAMES && candidates > 4) else {
        return least / samples;
    };
    let mut other = codes.clone();
    let wanted = safe_frequencies(&parts.burg(2..4), order);
    let own = quantize(&wanted, &mut other);
    let second = parts.left(2..4, &lsf::filter(&own[..order]));
    for between in 0..4 {
        let mut middle = *last;
        for (middle, now) in middle.iter_mut().zip(&own) {
            *middle += (between * (now - *middle)) >> 2;
        }
        let left = second + parts.left(0..2, &lsf::filter(&middle[..order]));
        if left < 0.97 * least {
            least = left;
            (codes.first, codes.second) = (other.first, other.second);
            codes.between = between;
        }
    }
    least / samples
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A filter comes back from its frequencies.
    #[test]
    fn frequencies_stand_for_filters() {
        let mut seed = 3u32;
        let mut noise = [0.0f32; HISTORY + LONGEST];
        for n in 2..noise.len() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let own = (seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
            noise[n] = own * 900.0 + 1.5 * noise[n - 1] - 0.8 * noise[n - 2];
        }
        for (rate, order) in [(16, 16), (12, 10), (8, 10)] {
            let input = Input {
                samples: &noise,
                rate,
                subframes: 4,
            };
            let level = Shaping {
                level: 1.0,
                ..Shaping::default()
            };
            let parts = Parts::new(input, &[level; 4], None);
            let taps = parts.burg(0..4);
            let found = frequencies(&taps[..order]).expect("frequencies");
            let filter = lsf::filter(&found[..order]);
            for (tap, own) in taps.iter().zip(filter) {
                assert!((tap - f32::from(own) / 4096.0).abs() < 0.02, "{tap} {own}");
            }
        }
    }
}
