//! Nodes that let programs look at sound.

use super::bus::{Bus, Meaning};
use super::spectrum::Spectrum;
use super::{Env, Io, Unit};

/// How many samples are kept.
const KEPT: usize = 32_768;
/// The lowest number of samples in a second.
const LOWEST_RATE: f64 = 3000.0;

/// Keeps the last samples and finds the frequencies in them.
pub struct Analyser {
    /// The last samples, in a circle.
    samples: Vec<f32>,
    /// Where the next one goes.
    place: usize,
    /// How many samples are looked at.
    size: usize,
    /// How much of the last look is kept, from 0 to 1.
    pub smoothing: f64,
    /// How loud each line was, smoothed.
    levels: Vec<f32>,
    /// The transform for the size.
    spectrum: Option<Spectrum>,
    /// The frame of the last look.
    looked: Option<u64>,
    /// All channels in one.
    sum: Bus,
}

impl Default for Analyser {
    fn default() -> Self {
        Analyser {
            samples: Vec::new(),
            place: 0,
            size: 2048,
            smoothing: 0.8,
            levels: vec![0.0; 1024],
            spectrum: None,
            looked: None,
            sum: Bus::default(),
        }
    }
}

impl Analyser {
    /// Sets how many samples are looked at, a power of two.
    pub fn set_size(&mut self, size: usize) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.levels = vec![0.0; size / 2];
        self.spectrum = None;
        self.looked = None;
    }

    /// Copies the last samples.
    pub fn read(&self, out: &mut [f32]) {
        let start = self.place + KEPT - self.size;
        for (at, out) in out.iter_mut().take(self.size).enumerate() {
            let place = (start + at) % KEPT;
            *out = self.samples.get(place).copied().unwrap_or(0.0);
        }
    }

    /// Returns how loud each line is, smoothed. Looks only once at a frame.
    pub fn levels(&mut self, frame: u64) -> &[f32] {
        if self.looked == Some(frame) {
            return &self.levels;
        }
        self.looked = Some(frame);
        let size = self.size;
        let mut samples = vec![0.0; size];
        self.read(&mut samples);
        for (at, sample) in samples.iter_mut().enumerate() {
            let place = std::f64::consts::TAU * at as f64 / size as f64;
            let window = 0.42 - 0.5 * place.cos() + 0.08 * (2.0 * place).cos();
            *sample *= window as f32;
        }
        let spectrum = self.spectrum.get_or_insert_with(|| Spectrum::new(size));
        let count = spectrum.lines();
        let (mut re, mut im) = (vec![0.0; count], vec![0.0; count]);
        spectrum.forward(&samples, &mut re, &mut im);
        let keep = self.smoothing.clamp(0.0, 1.0);
        for ((level, re), im) in self.levels.iter_mut().zip(re).zip(im) {
            let own = re.hypot(im) / size as f64;
            let new = keep * f64::from(*level) + (1.0 - keep) * own;
            *level = if new.is_finite() { new as f32 } else { 0.0 };
        }
        &self.levels
    }
}

impl Unit for Analyser {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let input = io.inputs[0];
        if self.samples.is_empty() {
            self.samples = vec![0.0; KEPT];
            self.sum = Bus::new(1, env.size);
        }
        self.sum.clear(1);
        if input.count() == 1 {
            self.sum.copy(input);
        } else {
            self.sum.mix(input, Meaning::Speakers);
        }
        let new = self.sum.channel(0);
        let new = &new[new.len().saturating_sub(KEPT)..];
        let (first, second) = new.split_at(new.len().min(KEPT - self.place));
        self.samples[self.place..self.place + first.len()].copy_from_slice(first);
        self.samples[..second.len()].copy_from_slice(second);
        self.place = (self.place + new.len()) % KEPT;
        if let Some(output) = io.outputs.first_mut() {
            output.bus.copy(input);
        }
        true
    }

    fn tail(&self) -> f64 {
        KEPT as f64 / LOWEST_RATE
    }

    fn is_drawn(&self) -> bool {
        true
    }
}
