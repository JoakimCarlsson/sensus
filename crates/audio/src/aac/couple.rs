//! Channels that are not heard themselves but added to others.

use super::bank::{Bank, Past};
use super::bits::Bits;
use super::config::Config;
use super::stream::{BANDS, Bands, SCALES, Stream, ZERO};
use super::tools::Predictors;
use crate::Broken;

/// Where a coupled channel is added.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// To the lines, before noise is shaped.
    Early,
    /// To the lines, after noise is shaped.
    Late,
    /// To the samples.
    Samples,
}

/// A channel that is added to others.
pub(crate) struct Coupling {
    /// Its number.
    pub tag: u8,
    /// Whether it was there in this frame.
    pub used: bool,
    /// Where it is added.
    stage: Stage,
    /// What its frame holds.
    stream: Stream,
    /// What it needs of the frames before.
    past: Past,
    /// The predictors, for the main profile.
    predictors: Option<Predictors>,
    /// Its samples.
    samples: Vec<f32>,
    /// The channels it is added to: whether they are of a pair, the number of
    /// the element, the channel in it, and the entry in `gains`.
    targets: Vec<(bool, u8, usize, usize)>,
    /// How much of each band of each group is added.
    gains: Vec<[f32; BANDS]>,
}

impl Coupling {
    /// Makes room for a channel.
    pub fn new(tag: u8, config: &Config) -> Self {
        Self {
            tag,
            used: false,
            stage: Stage::Early,
            stream: Stream::new(config.lines),
            past: Past::new(config.lines),
            predictors: config.main.then(Predictors::new),
            samples: vec![0.0; config.lines],
            targets: Vec::new(),
            gains: Vec::new(),
        }
    }

    /// Reads it, from behind its number on.
    pub fn read(
        &mut self,
        bits: &mut Bits,
        bands: &Bands,
        main: bool,
        noise: &mut u32,
    ) -> Result<(), Broken> {
        let alone = bits.flag();
        self.targets.clear();
        let mut lists = 0;
        for _ in 0..=bits.take(3) {
            let pair = bits.flag();
            let tag = bits.take(4) as u8;
            let (left, right) = if pair {
                (bits.flag(), bits.flag())
            } else {
                (true, false)
            };
            if left == right {
                self.targets.push((pair, tag, 0, lists));
                lists += usize::from(left);
                self.targets.push((pair, tag, 1, lists));
            } else {
                self.targets.push((pair, tag, usize::from(right), lists));
            }
            lists += 1;
        }
        let late = bits.flag();
        self.stage = match (alone, late) {
            (true, _) => Stage::Samples,
            (false, false) => Stage::Early,
            (false, true) => Stage::Late,
        };
        let signed = bits.flag();
        let step = f32::exp2(0.125 * (1 << bits.take(2)) as f32);
        self.stream.read(bits, bands, main, None, noise)?;
        if let Some(predictors) = &mut self.predictors {
            predictors.run(&mut self.stream, bands);
        }
        self.gains.clear();
        self.gains.push([1.0; BANDS]);
        let groups = self.stream.info.groups.iter().filter(|&&count| count > 0);
        let count = groups.count() * self.stream.info.bands;
        for _ in 1..lists {
            let gain = |change: i32| match signed {
                true => (1 - 2 * (change & 1)) as f32 * step.powi(-(change >> 1)),
                false => step.powi(-change),
            };
            let mut gains = [1.0; BANDS];
            if alone || bits.flag() {
                gains.fill(gain(SCALES.read(bits) as i32 - 60));
            } else {
                let mut sum = 0;
                for (to, &book) in gains.iter_mut().zip(&self.stream.books[..count]) {
                    if book != ZERO {
                        sum += SCALES.read(bits) as i32 - 60;
                        *to = gain(sum.clamp(-400, 400));
                    }
                }
            }
            self.gains.push(gains);
        }
        self.used = !bits.over();
        Ok(())
    }

    /// Prepares the channel to be added.
    pub fn run(&mut self, bank: &mut Bank, bands: &Bands) {
        for filter in &self.stream.filters {
            filter.run(&mut self.stream.lines, bands, &self.stream.info);
        }
        if self.stage == Stage::Samples {
            bank.run(&self.stream, &mut self.past, &mut self.samples);
        }
    }

    /// Returns how much of each band is added to a channel, once for each time
    /// it is: one of a pair or not, in the element with a number, at a place in
    /// it.
    pub fn gains(
        &self,
        (pair, tag, channel): (bool, Option<u8>, usize),
    ) -> impl Iterator<Item = &[f32; BANDS]> {
        let mine = self
            .targets
            .iter()
            .filter(move |target| (target.0, Some(target.1), target.2) == (pair, tag, channel));
        mine.map(|target| &self.gains[target.3])
    }

    /// Reports whether it is added before noise is shaped.
    pub fn early(&self) -> bool {
        self.stage == Stage::Early
    }

    /// Reports whether it is added to lines after noise is shaped.
    pub fn late(&self) -> bool {
        self.stage == Stage::Late
    }

    /// Adds it to the lines of a channel.
    pub fn add_lines(&self, to: &mut Stream, bands: &Bands, gains: &[f32; BANDS]) {
        self.stream.info.each(bands, |place, lines| {
            if self.stream.books[place] != ZERO {
                let from = &self.stream.lines[lines.clone()];
                for (to, from) in to.lines[lines].iter_mut().zip(from) {
                    *to += from * gains[place];
                }
            }
        });
    }

    /// Adds it to the samples of a channel, if it is one for that.
    pub fn add_samples(&self, to: &mut [f32], gains: &[f32; BANDS]) {
        if self.stage == Stage::Samples {
            for (to, from) in to.iter_mut().zip(&self.samples) {
                *to += from * gains[0];
            }
        }
    }
}
