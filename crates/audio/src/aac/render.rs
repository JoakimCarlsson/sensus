//! Spectral band replication: makes the high subbands of one channel.

use super::qmf::{Analysis, Joined, Row, Subbands, Synthesis};
use super::replica::{Detail, Header, Layout};
use super::tables::NOISE;
use std::ops::Range;

/// How many subband samples of the frame before are kept.
const KEPT: usize = 8;
/// How far the output lags behind the kept samples.
const LAG: usize = 2;
/// The most subband samples that envelopes may reach.
const REACH: usize = 38;
/// How many gains of before smooth the current one.
const SMOOTH: usize = 4;
/// A silent row.
const SILENT: Row = [0.0; 64];

/// The filter banks, which all channels share.
pub(crate) struct Banks {
    /// Splits the samples of the core.
    pub analysis: Analysis,
    /// Joins the subbands.
    pub synthesis: Synthesis,
    /// The joined subbands of a frame before they are samples.
    pub mixed: Subbands,
}

impl Banks {
    /// Prepares the filter banks, for the rate of the core if `halved`.
    pub fn new(halved: bool) -> Self {
        Self {
            analysis: Analysis::new(),
            synthesis: Synthesis::new(if halved { 32 } else { 64 }),
            mixed: Subbands::new(REACH),
        }
    }
}

/// How the prediction of a subband from its last two samples goes.
#[derive(Clone, Copy, Default)]
struct Tonal {
    /// The factor of the last sample.
    near: (f32, f32),
    /// The factor of the one before.
    far: (f32, f32),
}

/// What an envelope does to each subband.
struct Shape {
    /// What the copied subbands are multiplied by.
    gains: Row,
    /// How much noise is added.
    noise: Row,
    /// The size of a sine that is added.
    sines: Row,
}

/// The high subbands of a channel.
pub(crate) struct Voice {
    /// The last samples of the core, followed by those of the frame.
    samples: Vec<f32>,
    /// The subbands of the core.
    low: Subbands,
    /// The subbands that are made up.
    high: Subbands,
    /// The gains over time, after those of before.
    gains: Vec<Row>,
    /// The noise over time, after that of before.
    noise: Vec<Row>,
    /// How tonal bands of noise were made, as sent and in effect.
    tones: ([u8; 5], [f32; 5]),
    /// Which subbands had a sine at the end of the frame before.
    sines: [bool; 64],
    /// The place in the list of noise.
    place: usize,
    /// The place in the turn of sines.
    turn: usize,
    /// The subbands that were made up in the frame before.
    range: Range<usize>,
    /// How far the frame before reached.
    end: usize,
    /// Whether a sound started all of a sudden at the end of the frame before.
    attack: bool,
    /// What the synthesis needs of the frames before.
    pub joined: Joined,
}

impl Voice {
    /// Starts with silence, for frames of a number of samples.
    pub fn new(lines: usize, banks: &Banks) -> Self {
        Self {
            samples: vec![0.0; Analysis::PAST + lines],
            low: Subbands::new(KEPT + lines / 32),
            high: Subbands::new(REACH),
            gains: vec![SILENT; SMOOTH + REACH],
            noise: vec![SILENT; SMOOTH + REACH],
            tones: ([0; 5], [0.0; 5]),
            sines: [false; 64],
            place: 0,
            turn: 0,
            range: 32..32,
            end: lines / 64,
            attack: false,
            joined: banks.synthesis.silence(),
        }
    }

    /// Returns how many subband samples a frame has.
    pub fn times(&self) -> usize {
        self.low.re.len() - KEPT
    }

    /// Returns the subbands above which all are silent.
    pub fn top(&self) -> usize {
        self.range.end
    }

    /// Writes the lowest subbands behind the end of a frame, which are already
    /// known, to the rows after it.
    pub fn look_ahead(&self, mixed: &mut Subbands) {
        let times = self.times();
        for time in times..times + KEPT - LAG {
            mixed.re[time][..5].copy_from_slice(&self.low.re[time + LAG][..5]);
            mixed.im[time][..5].copy_from_slice(&self.low.im[time + LAG][..5]);
        }
    }

    /// Splits the samples of a frame and adds high subbands, or none if there is
    /// nothing said about them.
    pub fn run(
        &mut self,
        samples: &[f32],
        banks: &mut Banks,
        detail: Option<(&Detail, &Layout, &Header, bool)>,
    ) {
        let times = self.times();
        let range = match detail {
            Some((_, layout, _, _)) => layout.fine[0]..layout.fine[0] + layout.width(),
            None => 32..32,
        };
        self.split(samples, &mut banks.analysis, range.start);
        let carried = (2 * self.end).saturating_sub(times);
        self.high.re.copy_within(times..times + carried, 0);
        self.high.im.copy_within(times..times + carried, 0);
        self.mix(&mut banks.mixed, 0..carried, &self.range);
        if let Some((detail, layout, header, fresh)) = detail {
            self.copy(detail, layout);
            self.adjust(detail, layout, header, fresh);
        } else {
            self.end = times / 2;
            self.sines = [false; 64];
            self.attack = false;
        }
        self.mix(&mut banks.mixed, carried..times, &range);
        self.range = range;
    }

    /// Puts low and high subbands together, of which the latter are in a range.
    fn mix(&self, mixed: &mut Subbands, times: Range<usize>, range: &Range<usize>) {
        for time in times {
            for (to, low, high) in [
                (&mut mixed.re, &self.low.re, &self.high.re),
                (&mut mixed.im, &self.low.im, &self.high.im),
            ] {
                let to = &mut to[time];
                *to = SILENT;
                to[..range.start].copy_from_slice(&low[time + LAG][..range.start]);
                to[range.clone()].copy_from_slice(&high[time][range.clone()]);
            }
        }
    }

    /// Splits the samples of the core and keeps the subbands below `limit`.
    fn split(&mut self, samples: &[f32], analysis: &mut Analysis, limit: usize) {
        let times = self.times();
        self.samples.copy_within(samples.len().., 0);
        self.samples[Analysis::PAST..].copy_from_slice(samples);
        self.low.re.copy_within(times.., 0);
        self.low.im.copy_within(times.., 0);
        for (time, samples) in self.samples.windows(320).step_by(32).enumerate() {
            let (re, im) = (&mut self.low.re[KEPT + time], &mut self.low.im[KEPT + time]);
            analysis.run(samples, re, im);
            re[limit..].fill(0.0);
            im[limit..].fill(0.0);
        }
    }

    /// Works out how to predict the subbands of the core.
    fn predict(&self, limit: usize) -> [Tonal; 32] {
        let mut near = [[0.0f64; 32]; 2];
        let mut far = [[0.0f64; 32]; 2];
        let mut between = [[0.0f64; 32]; 2];
        let mut power = [[0.0f64; 32]; 2];
        let rows = self.low.re.windows(3).zip(self.low.im.windows(3));
        for (re, im) in rows {
            for k in 0..32 {
                let [c, b, a] = [0, 1, 2].map(|at| (f64::from(re[at][k]), f64::from(im[at][k])));
                near[0][k] += a.0 * b.0 + a.1 * b.1;
                near[1][k] += a.1 * b.0 - a.0 * b.1;
                far[0][k] += a.0 * c.0 + a.1 * c.1;
                far[1][k] += a.1 * c.0 - a.0 * c.1;
                between[0][k] += b.0 * c.0 + b.1 * c.1;
                between[1][k] += b.1 * c.0 - b.0 * c.1;
                power[0][k] += b.0 * b.0 + b.1 * b.1;
                power[1][k] += c.0 * c.0 + c.1 * c.1;
            }
        }
        let mut list = [Tonal::default(); 32];
        for (k, tonal) in list.iter_mut().enumerate().take(limit) {
            let [p01, p02, p12] = [&near, &far, &between].map(|sum| (sum[0][k], sum[1][k]));
            let (p11, p22) = (power[0][k], power[1][k]);
            let cross = p12.0 * p12.0 + p12.1 * p12.1;
            let whole = p22 * p11 - cross / (1.0 + 1e-6);
            let mut second = (0.0, 0.0);
            if whole != 0.0 {
                second.0 = (p01.0 * p12.0 - p01.1 * p12.1 - p02.0 * p11) / whole;
                second.1 = (p01.0 * p12.1 + p01.1 * p12.0 - p02.1 * p11) / whole;
            }
            let mut first = (0.0, 0.0);
            if p11 != 0.0 {
                first.0 = -(p01.0 + second.0 * p12.0 + second.1 * p12.1) / p11;
                first.1 = -(p01.1 + second.1 * p12.0 - second.0 * p12.1) / p11;
            }
            let small = |(re, im): (f64, f64)| re * re + im * im < 16.0;
            if small(first) && small(second) {
                tonal.near = (first.0 as f32, first.1 as f32);
                tonal.far = (second.0 as f32, second.1 as f32);
            }
        }
        list
    }

    /// Copies low subbands to high ones and makes them less tonal.
    fn copy(&mut self, detail: &Detail, layout: &Layout) {
        let tonals = self.predict(layout.first.min(32));
        let (sent, flat) = &mut self.tones;
        for (at, (sent, flat)) in sent.iter_mut().zip(flat).enumerate() {
            let goal = match (*sent, detail.tones[at]) {
                (1, 0) | (0, 1) => 0.6,
                (_, 0) => 0.0,
                (_, 1) => 0.75,
                (_, 2) => 0.9,
                _ => 0.98,
            };
            let mixed = match goal < *flat {
                true => 0.75 * goal + 0.25 * *flat,
                false => 0.90625 * goal + 0.09375 * *flat,
            };
            *flat = if mixed < 0.015625 { 0.0 } else { mixed };
            *sent = detail.tones[at];
        }
        let times = &detail.grid.times;
        let times = 2 * times[0]..2 * times[times.len() - 1];
        for time in times.clone() {
            self.high.re[time] = SILENT;
            self.high.im[time] = SILENT;
        }
        let mut to = layout.fine[0];
        for &(from, count) in &layout.patches {
            for (from, to) in (from..from + count).zip(to..) {
                let band = layout.noise.iter().rposition(|&start| start <= to);
                let flat = self.tones.1[band.unwrap_or_default().min(4)];
                let Tonal { near, far } = tonals[from];
                let near = (near.0 * flat, near.1 * flat);
                let far = (far.0 * flat * flat, far.1 * flat * flat);
                for time in times.clone() {
                    let sample = |lag: usize| {
                        let time = time + LAG - lag;
                        (self.low.re[time][from], self.low.im[time][from])
                    };
                    let (a, b, c) = (sample(0), sample(1), sample(2));
                    self.high.re[time][to] =
                        a.0 + near.0 * b.0 - near.1 * b.1 + far.0 * c.0 - far.1 * c.1;
                    self.high.im[time][to] =
                        a.1 + near.0 * b.1 + near.1 * b.0 + far.0 * c.1 + far.1 * c.0;
                }
            }
            to += count;
        }
    }

    /// Measures the energy of the copied subbands during an envelope.
    fn measure(&self, times: Range<usize>, bands: &[usize], single: bool) -> Row {
        let mut sums = SILENT;
        let count = times.len() as f32;
        for time in times {
            let parts = self.high.re[time].iter().zip(&self.high.im[time]);
            for (sum, (re, im)) in sums.iter_mut().zip(parts) {
                *sum += re * re + im * im;
            }
        }
        sums.iter_mut().for_each(|sum| *sum /= count);
        if !single {
            for band in bands.windows(2) {
                let sums = &mut sums[band[0]..band[1]];
                let mean = sums.iter().sum::<f32>() / sums.len() as f32;
                sums.fill(mean);
            }
        }
        sums
    }

    /// Works out what an envelope does to each subband. `sudden` tells that a
    /// sound starts with it.
    fn shape(
        &mut self,
        detail: &Detail,
        layout: &Layout,
        header: &Header,
        at: usize,
        sudden: bool,
    ) -> Shape {
        /// What the root of the energy of a band may grow by when limited.
        const LIMITS: [f32; 4] = [0.70795 * 0.70795, 1.0, 1.41254 * 1.41254, 1e20];
        /// The least energy that is told from nothing.
        const LEAST: f32 = 1e-12;
        let grid = &detail.grid;
        let bands = layout.bands(grid.fine[at]);
        let times = 2 * grid.times[at]..2 * grid.times[at + 1];
        let heard = self.measure(times, bands, header.single);
        let mut sines = [false; 64];
        for (band, borders) in layout.fine.windows(2).enumerate() {
            let middle = (borders[0] + borders[1]) / 2;
            let started = grid.attack.is_none_or(|attack| at >= attack);
            sines[middle] = detail.sines >> band & 1 == 1 && (started || self.sines[middle]);
        }
        let later = grid.noise.len() > 2 && grid.times[at] >= grid.noise[1];
        let shares = &detail.shares[usize::from(later)];
        let mut share = SILENT;
        for (borders, &value) in layout.noise.windows(2).zip(shares) {
            share[borders[0]..borders[1]].fill(value);
        }
        let mut wanted = SILENT;
        let mut shape = Shape {
            gains: SILENT,
            noise: SILENT,
            sines: SILENT,
        };
        for (borders, &energy) in bands.windows(2).zip(&detail.energies[at]) {
            let toned = sines[borders[0]..borders[1]].contains(&true);
            for k in borders[0]..borders[1] {
                let rest = energy / (1.0 + share[k]);
                wanted[k] = energy;
                shape.noise[k] = rest * share[k];
                shape.sines[k] = if sines[k] { rest } else { 0.0 };
                let kept = match (toned, sudden) {
                    (true, _) => rest * share[k],
                    (false, true) => energy,
                    (false, false) => rest,
                };
                shape.gains[k] = kept / (1.0 + heard[k]);
            }
        }
        for borders in layout.limits.windows(2) {
            let range = borders[0]..borders[1];
            let total = LEAST + wanted[range.clone()].iter().sum::<f32>();
            let before = LEAST + heard[range.clone()].iter().sum::<f32>();
            let most = (total / before * LIMITS[usize::from(header.limit)]).min(1e10);
            let mut after = LEAST;
            for k in range.clone() {
                if shape.gains[k] > most {
                    shape.noise[k] *= most / shape.gains[k];
                    shape.gains[k] = most;
                }
                after += heard[k] * shape.gains[k] + shape.sines[k];
                if !sudden && shape.sines[k] == 0.0 {
                    after += shape.noise[k];
                }
            }
            let boost = (total / after).min(1.584_893_2 * 1.584_893_2);
            for k in range {
                shape.gains[k] = (shape.gains[k] * boost).sqrt();
                shape.noise[k] = (shape.noise[k] * boost).sqrt();
                shape.sines[k] = (shape.sines[k] * boost).sqrt();
            }
        }
        self.sines = sines;
        shape
    }

    /// Gives the copied subbands their envelopes, noise and sines.
    fn adjust(&mut self, detail: &Detail, layout: &Layout, header: &Header, fresh: bool) {
        /// How much each of the last gains counts, from the current one on.
        const WEIGHTS: [f32; SMOOTH + 1] = [
            0.333_333_33,
            0.301_502_83,
            0.218_169_5,
            0.115_163_83,
            0.031_830_5,
        ];
        let grid = &detail.grid;
        let range = layout.fine[0]..layout.fine[0] + layout.width();
        let begin = 2 * grid.times[0];
        for list in [&mut self.gains, &mut self.noise] {
            list.copy_within(2 * self.end..2 * self.end + SMOOTH, begin);
        }
        if fresh {
            self.place = 0;
        }
        for at in 0..grid.count() {
            let sudden = grid.attack == Some(at) || (at == 0 && self.attack);
            let shape = self.shape(detail, layout, header, at, sudden);
            if fresh && at == 0 {
                self.gains[begin..begin + SMOOTH].fill(shape.gains);
                self.noise[begin..begin + SMOOTH].fill(shape.noise);
            }
            let start = 2 * grid.times[at];
            for time in start..2 * grid.times[at + 1] {
                self.gains[SMOOTH + time] = shape.gains;
                self.noise[SMOOTH + time] = shape.noise;
                let (mut gains, mut noise) = (shape.gains, shape.noise);
                if header.smooth && !sudden && time < start + SMOOTH {
                    (gains, noise) = (SILENT, SILENT);
                    for (back, weight) in WEIGHTS.iter().enumerate() {
                        let (gain, level) = (
                            &self.gains[SMOOTH + time - back],
                            &self.noise[SMOOTH + time - back],
                        );
                        for k in range.clone() {
                            gains[k] += weight * gain[k];
                            noise[k] += weight * level[k];
                        }
                    }
                }
                if sudden {
                    noise = SILENT;
                }
                let sign = [1.0, 0.0, -1.0, 0.0][self.turn];
                let side = [0.0, 1.0, 0.0, -1.0][self.turn];
                let (re, im) = (&mut self.high.re[time], &mut self.high.im[time]);
                for k in range.clone() {
                    self.place = (self.place + 1) % 512;
                    let level = if shape.sines[k] == 0.0 { noise[k] } else { 0.0 };
                    let mirror = if k % 2 == 0 { side } else { -side };
                    re[k] =
                        re[k] * gains[k] + level * NOISE[2 * self.place] + shape.sines[k] * sign;
                    im[k] = im[k] * gains[k]
                        + level * NOISE[2 * self.place + 1]
                        + shape.sines[k] * mirror;
                }
                self.turn = (self.turn + 1) % 4;
            }
        }
        self.attack = grid.attack == Some(grid.count());
        self.end = grid.times[grid.count()];
    }
}
