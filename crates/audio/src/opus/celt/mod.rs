//! The transform layer, section 4.3 of RFC 6716. Samples are in the range of 16
//! bits until they leave.

mod allocation;
mod analyse;
mod bands;
mod comb;
mod conceal;
pub mod encode;
mod energy;
mod pulses;
pub mod seek;
mod tables;

use super::imdct::Imdct;
use super::range::{Code, Range};
use allocation::{Allocation, Shape, Wishes};
use bands::{Frame, Masks};
use comb::Comb;
use energy::{Energies, SILENT};
use tables::{EDGES, MEANS, RESOLUTION, SPREAD};

/// How many bands there are.
const BANDS: usize = 21;

/// The most samples of a frame.
const LONGEST: usize = 960;

/// The most coefficients of a band.
const WIDEST: usize = 176;

/// How many samples neighboring frames share, which is also the shortest frame.
const OVERLAP: usize = 120;

/// How many past samples are kept.
const PAST: usize = 2048;

/// How much of each sample goes into the next one.
const EMPHASIS: f32 = 0.850_006_1;

/// The bands a frame has.
pub type Bands = std::ops::Range<usize>;

/// The next number of the generator of the transform layer.
fn random(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    *seed
}

/// Gives values the energy of the square of `gain`.
fn normalize(values: &mut [f32], gain: f32) {
    let energy: f32 = values.iter().map(|x| x * x).sum();
    let scale = gain / (energy + 1e-15).sqrt();
    for value in values {
        *value *= scale;
    }
}

/// Returns the first half of the window over the samples that frames share.
pub fn window() -> [f32; OVERLAP] {
    use std::f64::consts::FRAC_PI_2;
    std::array::from_fn(|n| {
        let sin = (FRAC_PI_2 * (n as f64 + 0.5) / OVERLAP as f64).sin();
        (FRAC_PI_2 * sin * sin).sin() as f32
    })
}

/// How the resolution of bands changes, as it is coded.
#[derive(Clone, Copy, Debug, Default)]
struct Resolution {
    /// Which of two ways each band has.
    flags: [bool; BANDS],
    /// Which of two pairs of ways there are.
    choice: bool,
}

/// Returns how much a way to change the resolution of a band changes it: more in
/// time if negative.
fn change_of(size: usize, transient: bool, choice: bool, flag: bool) -> i32 {
    let place = 4 * usize::from(transient) + 2 * usize::from(choice) + usize::from(flag);
    RESOLUTION[size][place].into()
}

/// Codes how the resolution of each band changes.
fn changes(
    range: &mut impl Code,
    shape: Shape,
    transient: bool,
    wanted: &Resolution,
) -> [i32; BANDS] {
    let mut total = range.total();
    let mut cost = if transient { 2 } else { 4 };
    let choice = shape.size > 0 && range.used() + cost < total;
    total -= i32::from(choice);
    let (mut flag, mut any) = (false, false);
    let mut flags = [false; BANDS];
    let bands = shape.start..shape.end;
    for (value, wanted) in flags[bands.clone()].iter_mut().zip(&wanted.flags[bands]) {
        if range.used() + cost <= total {
            flag ^= range.flag(cost as u32, flag != *wanted);
            any |= flag;
        }
        *value = flag;
        cost = if transient { 4 } else { 5 };
    }
    let at = |choice: bool, flag: bool| change_of(shape.size, transient, choice, flag);
    let choice = choice && at(false, any) != at(true, any) && range.flag(1, wanted.choice);
    flags.map(|flag| at(choice, flag))
}

/// What is kept of each output channel.
#[derive(Clone, Debug)]
struct Track {
    /// The past samples, then what the last frame adds to the next one.
    samples: [f32; PAST + OVERLAP],
    /// What is left of the last sample.
    emphasis: f32,
    /// The filter that extends the sound when frames are lost.
    filter: [f32; conceal::ORDER],
}

/// The decoder of the transform layer.
pub struct Transform {
    /// The output channels.
    tracks: Vec<Track>,
    /// The energies of the last frame.
    energies: Energies,
    /// The energies of the last frames that were not transient.
    last: [Energies; 2],
    /// The energy of the background.
    background: Energies,
    /// The state of the random numbers.
    seed: u32,
    /// The pitch filters of the last frame and the one before.
    combs: [Comb; 2],
    /// How long the last frames were lost, in the shortest frames.
    lost: usize,
    /// Whether fewer than two frames in a row came since the last lost ones.
    is_unsure: bool,
    /// Whether the samples after the last ones just go on, not made for the
    /// next frame yet.
    is_open: bool,
    /// The pitch lag that lost frames are made with.
    lag: usize,
    /// The window over shared samples.
    window: [f32; OVERLAP],
    /// The transforms for frames of 2.5 to 20 ms.
    transforms: [Imdct; 4],
    /// The coefficients of each channel.
    values: Box<[[f32; LONGEST]; 2]>,
}

impl Transform {
    /// Starts with silence for one or two output channels.
    pub fn new(outputs: usize) -> Self {
        let track = Track {
            samples: [0.0; PAST + OVERLAP],
            emphasis: 0.0,
            filter: [0.0; conceal::ORDER],
        };
        Transform {
            tracks: vec![track; outputs],
            energies: [[0.0; BANDS]; 2],
            last: [[[SILENT; BANDS]; 2]; 2],
            background: [[0.0; BANDS]; 2],
            seed: 0,
            combs: Default::default(),
            lost: 0,
            is_unsure: true,
            is_open: false,
            lag: 0,
            window: window(),
            transforms: std::array::from_fn(|size| Imdct::new(OVERLAP << size, 1.0)),
            values: Box::new([[0.0; LONGEST]; 2]),
        }
    }

    /// Forgets what came before.
    pub fn reset(&mut self) {
        for track in &mut self.tracks {
            track.samples = [0.0; PAST + OVERLAP];
            track.emphasis = 0.0;
        }
        self.energies = [[0.0; BANDS]; 2];
        self.last = [[[SILENT; BANDS]; 2]; 2];
        self.background = [[0.0; BANDS]; 2];
        self.seed = 0;
        self.combs = Default::default();
        self.lost = 0;
        self.is_unsure = true;
        self.is_open = false;
    }

    /// Decodes a frame of `samples` samples with `channels` coded channels and
    /// adds its samples to `out`.
    pub fn decode(
        &mut self,
        range: &mut Range,
        bands: Bands,
        channels: usize,
        samples: usize,
        out: &mut [Vec<f32>; 2],
    ) {
        let shape = Shape {
            start: bands.start,
            end: bands.end,
            channels,
            size: (samples / OVERLAP).ilog2() as usize,
        };
        self.is_unsure &= self.lost > 0;
        if channels == 1 {
            let [first, second] = &mut self.energies;
            for (first, second) in first.iter_mut().zip(second) {
                *first = first.max(*second);
            }
        }
        let total = range.total();
        let silent = range.used() >= total || range.used() == 1 && range.flag(15, false);
        if silent {
            range.exhaust();
        }
        let mut comb = Comb::default();
        if bands.start == 0 && range.used() + 16 <= total && range.flag(1, false) {
            comb = Comb::code(range, 0, 0, 0);
        }
        let transient = shape.size > 0 && range.used() + 3 <= total && range.flag(3, false);
        let alone = range.used() + 3 <= total && range.flag(3, false);
        if !alone {
            self.calm(bands.clone(), shape.size);
        }
        let energies = &mut self.energies;
        let none = &[[0.0; BANDS]; 2];
        energy::coarse(
            range,
            energies,
            bands.clone(),
            channels,
            shape.size,
            alone,
            none,
        );
        let changes = changes(range, shape, transient, &Resolution::default());
        let spread = if range.used() + 4 <= total {
            range.symbol(&SPREAD, 5, 0)
        } else {
            2
        };
        let (allocation, reserved) = Allocation::code(range, shape, transient, &Wishes::default());
        energy::fine(
            range,
            energies,
            bands.clone(),
            channels,
            &allocation.fine,
            none,
        );
        let frame = Frame {
            shape,
            allocation: &allocation,
            changes: &changes,
            transient,
            spread,
            bits: total * allocation::BIT - reserved,
            energies: none,
        };
        let masks = bands::code(range, frame, &mut self.seed, &mut self.values);
        let fill = reserved > 0 && range.bits(1, 0) == 1;
        let (fine, late) = (&allocation.fine, &allocation.late);
        energy::finish(range, energies, bands.clone(), channels, fine, late, none);
        if fill {
            self.fill_gaps(frame, &masks);
        }
        if silent {
            for values in self.values.iter_mut() {
                values.fill(0.0);
            }
            for energies in &mut self.energies[..channels] {
                energies.fill(SILENT);
            }
        } else {
            let energies = self.energies;
            self.scale(shape, &energies);
        }
        self.close();
        self.synthesize(channels, shape.size, transient);
        self.combine(comb, samples);
        if channels == 1 {
            self.energies[1] = self.energies[0];
        }
        self.remember(shape, transient);
        self.seed = range.state();
        self.emit(samples, out);
        self.lost = 0;
    }

    /// Puts noise into short blocks that got no pulses, section 4.3.5.
    fn fill_gaps(&mut self, frame: Frame, masks: &Masks) {
        let shape = frame.shape;
        let blocks = 1 << shape.size;
        for band in shape.start..shape.end {
            let width = shape.width(band);
            let depth = (1 + frame.allocation.shape[band]) / width as i32;
            let most = 0.5 * (-0.125 * depth as f32).exp2();
            for channel in 0..shape.channels {
                let past = |energies: &Energies| {
                    if shape.channels == 1 {
                        energies[0][band].max(energies[1][band])
                    } else {
                        energies[channel][band]
                    }
                };
                let least = past(&self.last[0]).min(past(&self.last[1]));
                let rise = (self.energies[channel][band] - least).max(0.0);
                let mut level = 2.0 * (-rise).exp2();
                if shape.size == 3 {
                    level *= std::f32::consts::SQRT_2;
                }
                let level = level.min(most) / (width as f32).sqrt();
                let start = EDGES[band] << shape.size;
                let values = &mut self.values[channel][start..start + width];
                let mask = masks[band][channel];
                for block in (0..blocks).filter(|block| mask >> block & 1 == 0) {
                    for value in values[block..].iter_mut().step_by(blocks) {
                        let up = random(&mut self.seed) & 0x8000 != 0;
                        *value = if up { level } else { -level };
                    }
                }
                if mask.trailing_ones() < blocks as u32 {
                    normalize(values, 1.0);
                }
            }
        }
    }

    /// Gives bands their energy and clears all others.
    fn scale(&mut self, shape: Shape, energies: &Energies) {
        for (values, energies) in self.values.iter_mut().zip(energies).take(shape.channels) {
            values[..EDGES[shape.start] << shape.size].fill(0.0);
            values[EDGES[shape.end] << shape.size..].fill(0.0);
            for band in shape.start..shape.end {
                let mean = f32::from(MEANS[band]) / 16.0;
                let gain = (energies[band] + mean).min(32.0).exp2();
                let start = EDGES[band] << shape.size;
                for value in &mut values[start..start + shape.width(band)] {
                    *value *= gain;
                }
            }
        }
    }

    /// Moves the past on and turns the coefficients of `channels` channels into
    /// the samples after it.
    fn synthesize(&mut self, channels: usize, size: usize, transient: bool) {
        let samples = OVERLAP << size;
        if self.tracks.len() < channels {
            let [first, second] = &mut *self.values;
            for (first, second) in first.iter_mut().zip(second) {
                *first = 0.5 * (*first + *second);
            }
        }
        let (blocks, length) = if transient {
            (1 << size, OVERLAP)
        } else {
            (1, samples)
        };
        let transform = &mut self.transforms[if transient { 0 } else { size }];
        for track in &mut self.tracks {
            track.samples.copy_within(samples.., 0);
        }
        for block in 0..blocks {
            let mut waves = [[0.0; LONGEST]; 2];
            let coded = channels.min(self.tracks.len());
            for (values, wave) in self.values.iter().zip(&mut waves).take(coded) {
                transform.run(&values[block..], blocks, &mut wave[..length]);
            }
            let start = PAST - samples + block * OVERLAP;
            for (n, track) in self.tracks.iter_mut().enumerate() {
                let wave = &waves[n.min(coded - 1)][..length];
                overlap(&mut track.samples[start..], wave, &self.window);
            }
        }
    }

    /// Runs the pitch filter over the samples of a frame, which changes to
    /// `comb`.
    fn combine(&mut self, comb: Comb, samples: usize) {
        let [last, before] = self.combs;
        for track in &mut self.tracks {
            let start = PAST - samples;
            let (first, window) = (start + OVERLAP, &self.window);
            comb::run(&mut track.samples[..first], start, before, last, window);
            comb::run(&mut track.samples[..PAST], first, last, comb, window);
        }
        self.combs = if samples == OVERLAP {
            [comb, last]
        } else {
            [comb, comb]
        };
    }

    /// Keeps energies for the frames that follow. The background may rise by
    /// 2.4 dB a second, also for the time that was lost.
    fn remember(&mut self, shape: Shape, transient: bool) {
        let rise = (self.lost + (1 << shape.size)).min(160) as f32 * 0.001;
        for channel in 0..2 {
            for band in 0..BANDS {
                let energy = &mut self.energies[channel][band];
                let [last, before] = &mut self.last;
                let (last, before) = (&mut last[channel][band], &mut before[channel][band]);
                if transient {
                    *last = last.min(*energy);
                } else {
                    *before = *last;
                    *last = *energy;
                }
                let background = &mut self.background[channel][band];
                *background = (*background + rise).min(*energy);
                if !(shape.start..shape.end).contains(&band) {
                    *energy = 0.0;
                    *last = SILENT;
                    *before = SILENT;
                }
            }
        }
    }

    /// Adds the last samples to `out`.
    fn emit(&mut self, samples: usize, out: &mut [Vec<f32>; 2]) {
        for (track, out) in self.tracks.iter_mut().zip(out) {
            let mut rest = track.emphasis;
            out.extend(track.samples[PAST - samples..PAST].iter().map(|sample| {
                let whole = sample + rest;
                rest = EMPHASIS * whole;
                whole / 32768.0
            }));
            track.emphasis = if rest.abs() < 1e-15 { 0.0 } else { rest };
        }
    }
}

/// Adds a transformed block to samples, of which the first are shared with the
/// block before.
fn overlap(samples: &mut [f32], wave: &[f32], window: &[f32; OVERLAP]) {
    const HALF: usize = OVERLAP / 2;
    let length = wave.len();
    let (shared, rest) = samples[..length + OVERLAP].split_at_mut(OVERLAP);
    let (middle, after) = rest.split_at_mut(length - OVERLAP);
    let head = wave[length - HALF..]
        .iter()
        .copied()
        .chain(wave[length - HALF..].iter().rev().map(|x| -x));
    for ((sample, value), window) in shared.iter_mut().zip(head).zip(window) {
        *sample += value * window;
    }
    let backwards = wave[HALF..length - HALF].iter().rev();
    for (sample, value) in middle.iter_mut().zip(backwards) {
        *sample = -value;
    }
    let tail = wave[..HALF].iter().rev().chain(&wave[..HALF]);
    for ((sample, value), window) in after.iter_mut().zip(tail).zip(window.iter().rev()) {
        *sample = -value * window;
    }
}
