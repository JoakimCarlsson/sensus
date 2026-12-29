//! Turns spectral lines into samples, with windows that overlap.

use super::stream::{Bands, Echo, Info, Sequence, Stream};
use crate::fourier::Mdct;
use std::f64::consts::PI;

/// Keeps a sample that a broken stream made too large, or not a number, out of
/// all that follows.
fn tame(sample: f32) -> f32 {
    /// Far more than any sound has.
    const MOST: f32 = 1e6;
    if sample.is_nan() {
        return 0.0;
    }
    sample.clamp(-MOST, MOST)
}

/// What the samples of a channel need of the frames before.
pub(crate) struct Past {
    /// The second half of the last frame, which the next is added to.
    pub overlap: Vec<f32>,
    /// Whether the last window was of the Kaiser-Bessel kind.
    kaiser: bool,
    /// The samples of the last two frames, for prediction from the past, once
    /// that is used.
    heard: Vec<f32>,
}

impl Past {
    /// Starts with silence.
    pub fn new(lines: usize) -> Self {
        Self {
            overlap: vec![0.0; lines],
            kaiser: false,
            heard: Vec::new(),
        }
    }

    /// Keeps samples for prediction from the past.
    pub fn hear(&mut self, samples: &[f32]) {
        self.heard.resize(2 * samples.len(), 0.0);
        self.heard.copy_within(samples.len().., 0);
        self.heard[samples.len()..].copy_from_slice(samples);
    }
}

/// The filter bank for one length of frames.
pub(crate) struct Bank {
    /// The transform of long windows.
    long: Mdct,
    /// The transform of short windows.
    short: Mdct,
    /// The rising halves of long windows: a sine and Kaiser-Bessel.
    long_windows: [Vec<f32>; 2],
    /// The rising halves of short windows.
    short_windows: [Vec<f32>; 2],
    /// Room for the samples of a frame before they are overlapped.
    room: Vec<f32>,
}

/// Returns the rising half of a sine window.
fn sine(size: usize) -> Vec<f32> {
    let angle = |at: usize| (at as f64 + 0.5) * PI / (2 * size) as f64;
    (0..size).map(|at| angle(at).sin() as f32).collect()
}

/// Returns the rising half of a Kaiser-Bessel window.
fn kaiser(size: usize, alpha: f64) -> Vec<f32> {
    let bessel = |x: f64| {
        let (mut sum, mut part, mut k) = (1.0, 1.0, 1.0);
        while part > sum * 1e-18 {
            part *= (x / 2.0 / k) * (x / 2.0 / k);
            sum += part;
            k += 1.0;
        }
        sum
    };
    let half = size as f64 / 2.0;
    let weight = |at: usize| {
        let place = (at as f64 - half) / half;
        bessel(PI * alpha * (1.0 - place * place).max(0.0).sqrt())
    };
    let total: f64 = (0..=size).map(weight).sum();
    let mut sum = 0.0;
    let mut next = |at| {
        sum += weight(at);
        (sum / total).sqrt() as f32
    };
    (0..size).map(&mut next).collect()
}

impl Bank {
    /// Prepares the filter bank for frames of a number of lines.
    pub fn new(lines: usize) -> Self {
        Self {
            long: Mdct::new(lines),
            short: Mdct::new(lines / 8),
            long_windows: [sine(lines), kaiser(lines, 4.0)],
            short_windows: [sine(lines / 8), kaiser(lines / 8, 6.0)],
            room: vec![0.0; 2 * lines],
        }
    }

    /// Multiplies the two halves of a long window into samples.
    fn shape(&mut self, info: &Info, before: bool) {
        let lines = self.room.len() / 2;
        let short = lines / 8;
        let flat = (lines - short) / 2;
        let (rise, fall) = self.room.split_at_mut(lines);
        let starts = match info.sequence {
            Sequence::Stop => {
                rise[..flat].fill(0.0);
                let window = &self.short_windows[usize::from(before)];
                (&mut rise[flat..flat + short], window)
            }
            _ => (rise, &self.long_windows[usize::from(before)]),
        };
        for (sample, factor) in starts.0.iter_mut().zip(starts.1) {
            *sample *= factor;
        }
        let ends = match info.sequence {
            Sequence::Start => {
                fall[flat + short..].fill(0.0);
                let window = &self.short_windows[usize::from(info.kaiser)];
                (&mut fall[flat..flat + short], window)
            }
            _ => (fall, &self.long_windows[usize::from(info.kaiser)]),
        };
        for (sample, factor) in ends.0.iter_mut().zip(ends.1.iter().rev()) {
            *sample *= factor;
        }
    }

    /// Turns the lines of a frame into samples.
    pub fn run(&mut self, stream: &Stream, past: &mut Past, samples: &mut [f32]) {
        let info = &stream.info;
        let lines = stream.lines.len();
        if info.sequence == Sequence::Short {
            let short = lines / 8;
            let flat = (lines - short) / 2;
            let mut window = &self.short_windows[usize::from(past.kaiser)];
            let fall = &self.short_windows[usize::from(info.kaiser)];
            self.room.fill(0.0);
            let mut part = [0.0; 256];
            let part = &mut part[..2 * short];
            for (at, lines) in stream.lines.chunks_exact(short).enumerate() {
                self.short.inverse(lines, part);
                let factors = window.iter().chain(fall.iter().rev());
                let to = &mut self.room[flat + at * short..];
                for ((to, from), factor) in to.iter_mut().zip(&*part).zip(factors) {
                    *to += from * factor;
                }
                window = fall;
            }
        } else {
            self.long.inverse(&stream.lines, &mut self.room);
            self.shape(info, past.kaiser);
        }
        let (now, later) = self.room.split_at(lines);
        for ((sample, now), before) in samples.iter_mut().zip(now).zip(&past.overlap) {
            *sample = tame(now + before);
        }
        for (to, &from) in past.overlap.iter_mut().zip(later) {
            *to = tame(from);
        }
        past.kaiser = info.kaiser;
    }

    /// Adds to the lines of a frame what is predicted from the past.
    pub fn predict(&mut self, stream: &mut Stream, bands: &Bands, past: &Past, echo: &Echo) {
        let lines = bands.lines;
        if stream.info.sequence == Sequence::Short || past.heard.is_empty() {
            return;
        }
        for (at, sample) in self.room.iter_mut().enumerate() {
            let place = (2 * lines + at).checked_sub(echo.lag);
            let heard = place.and_then(|place| match past.heard.get(place) {
                None => past.overlap.get(place - 2 * lines),
                heard => heard,
            });
            *sample = heard.map_or(0.0, |heard| heard * echo.gain);
        }
        self.shape(&stream.info, past.kaiser);
        let mut guess = vec![0.0; lines];
        self.long.forward(&self.room, &mut guess);
        let scale = 2.0 / lines as f32;
        guess.iter_mut().for_each(|line| *line *= scale);
        for filter in &stream.filters {
            filter.undo(&mut guess, bands, &stream.info);
        }
        for band in 0..stream.info.bands {
            let noisy = stream.books[band] == super::stream::NOISE;
            if echo.used >> band & 1 == 1 && !noisy {
                let place = usize::from(bands.long[band])..usize::from(bands.long[band + 1]);
                for (line, guess) in stream.lines[place.clone()].iter_mut().zip(&guess[place]) {
                    *line += guess;
                }
            }
        }
    }
}
