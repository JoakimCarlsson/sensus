//! Nodes that play their input as it would sound in a room.
//!
//! The answer of the room is cut into parts. Early ones are short, so that
//! nothing is late, and later ones longer, so that there are few of them. Each
//! part is multiplied with the spectrum of the input as long before as the part
//! is late.

use super::buffer::Clip;
use super::bus::Bus;
use super::spectrum::Spectrum;
use super::{Env, Io, Unit};
use crate::fourier::Real;
use std::collections::VecDeque;

/// How many times as large the parts of a stage are as those of the one before.
const GROWTH: usize = 8;
/// Parts are not larger than this unless a quantum is.
const LARGEST: usize = 16_384;
/// What makes an answer about as loud as its input.
const CALIBRATION: f32 = 0.001_25;
/// The rate at which that holds.
const CALIBRATION_RATE: f32 = 44_100.0;
/// The least power an answer is taken to have.
const LEAST_POWER: f32 = 0.000_125;

/// The real and imaginary parts of the lines of a spectrum.
type Lines = (Vec<f32>, Vec<f32>);

/// The same while they are computed.
type Fine = (Vec<f64>, Vec<f64>);

/// Makes room for a number of lines.
fn room<T: Copy + Default>(count: usize) -> (Vec<T>, Vec<T>) {
    (vec![T::default(); count], vec![T::default(); count])
}

/// Rounds lines to keep them.
fn round(to: &mut Lines, from: &Fine) {
    for (to, from) in [(&mut to.0, &from.0), (&mut to.1, &from.1)] {
        for (to, from) in to.iter_mut().zip(from) {
            *to = *from as f32;
        }
    }
}

/// Parts of the same size.
struct Stage {
    /// The number of samples of a part.
    size: usize,
    /// How many samples after the input the first part is heard.
    late: usize,
    /// The transform of what comes in, which is precise as errors in it add up
    /// over all parts.
    spectrum: Spectrum,
    /// The transform back.
    back: Real,
    /// The spectra of the parts.
    parts: Vec<Lines>,
    /// The spectra of the input, the newest first.
    past: VecDeque<Lines>,
    /// The last input, as much as the transform takes.
    input: Vec<f32>,
    /// How much of the newest block is there.
    filled: usize,
    /// Room for the spectrum of what comes out.
    sum: Lines,
    /// Room for lines while they are computed.
    fine: Fine,
    /// Room for its samples.
    samples: Vec<f32>,
}

/// Sums up lines of two spectra multiplied with each other.
fn multiply(sum: &mut Lines, one: &Lines, other: &Lines) {
    let sums = sum.0.iter_mut().zip(&mut sum.1);
    let ones = one.0.iter().zip(&one.1);
    let others = other.0.iter().zip(&other.1);
    for (((re, im), (a, b)), (c, d)) in sums.zip(ones).zip(others) {
        *re += a * c - b * d;
        *im += a * d + b * c;
    }
}

impl Stage {
    /// Takes a quantum of input. Adds what it leads to to the output that is
    /// still to be played, which begins with this quantum.
    fn feed(&mut self, input: &[f32], out: &mut Ring) {
        let first = self.input.len() - self.size;
        let at = first + self.filled;
        self.input[at..at + input.len()].copy_from_slice(input);
        self.filled += input.len();
        if self.filled < self.size {
            return;
        }
        self.filled = 0;
        let count = self.sum.0.len();
        let mut lines = if self.past.len() >= self.parts.len() {
            self.past.pop_back().unwrap_or_default()
        } else {
            room(count)
        };
        let sum = &mut self.sum;
        let fine = &mut self.fine;
        self.spectrum.forward(&self.input, &mut fine.0, &mut fine.1);
        round(&mut lines, fine);
        self.input.copy_within(self.size.., 0);
        self.past.push_front(lines);
        sum.0.fill(0.0);
        sum.1.fill(0.0);
        for (part, past) in self.parts.iter().zip(&self.past) {
            multiply(sum, part, past);
        }
        self.back.inverse(&sum.0, &sum.1, &mut self.samples);
        let late = self.late + input.len() - self.size;
        out.add(late, &self.samples[first..]);
    }
}

/// Samples that are to be played, in a circle.
struct Ring {
    /// The samples.
    samples: Vec<f32>,
    /// The next one.
    place: usize,
}

impl Ring {
    /// Adds samples from a distance on.
    fn add(&mut self, late: usize, more: &[f32]) {
        let size = self.samples.len();
        let start = (self.place + late) % size;
        let head = (size - start).min(more.len());
        let (first, second) = more.split_at(head);
        for (own, more) in self.samples[start..].iter_mut().zip(first) {
            *own += more;
        }
        for (own, more) in self.samples.iter_mut().zip(second) {
            *own += more;
        }
    }

    /// Adds the next quantum to others and forgets it.
    fn play(&mut self, out: &mut [f32]) {
        let size = out.len();
        let own = &mut self.samples[self.place..self.place + size];
        for (out, own) in out.iter_mut().zip(own) {
            *out += std::mem::take(own);
        }
        self.place = (self.place + size) % self.samples.len();
    }
}

/// One channel that answers to one channel of input.
struct Line {
    /// The parts by size.
    stages: Vec<Stage>,
    /// What is still to be played.
    ring: Ring,
}

impl Line {
    /// Cuts an answer into parts for quanta of a size. The parts of a stage are
    /// as late as it takes to fill them with input.
    fn new(answer: &[f32], scale: f32, quantum: usize) -> Line {
        let mut stages: Vec<Stage> = Vec::new();
        let (mut start, mut size) = (0, quantum);
        while start < answer.len() {
            let rest = &answer[start..];
            let most = match stages.len() {
                _ if size * GROWTH > LARGEST => usize::MAX,
                0 => GROWTH,
                _ => GROWTH - 1,
            };
            let whole = (size * 2).next_power_of_two().max(4);
            let spectrum = Spectrum::new(whole);
            let count = whole / 2 + 1;
            let own = scale / whole as f32;
            let parts = rest.chunks(size).take(most).map(|part| {
                let mut samples = vec![0.0; whole];
                for (sample, part) in samples.iter_mut().zip(part) {
                    *sample = part * own;
                }
                let (mut lines, mut fine) = (room(count), room(count));
                spectrum.forward(&samples, &mut fine.0, &mut fine.1);
                round(&mut lines, &fine);
                lines
            });
            let parts: Vec<Lines> = parts.collect();
            let late = start;
            start += parts.len() * size;
            stages.push(Stage {
                size,
                late,
                spectrum,
                back: Real::new(whole),
                parts,
                past: VecDeque::new(),
                input: vec![0.0; whole],
                filled: 0,
                sum: room(count),
                fine: room(count),
                samples: vec![0.0; whole],
            });
            size *= GROWTH;
        }
        let longest = stages.iter().map(|stage| stage.late + stage.size).max();
        let size = longest.unwrap_or(0) + 2 * quantum;
        Line {
            stages,
            ring: Ring {
                samples: vec![0.0; size.next_multiple_of(quantum)],
                place: 0,
            },
        }
    }

    /// Forgets all that came in.
    fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.past.clear();
            stage.input.fill(0.0);
            stage.filled = 0;
        }
        self.ring.samples.fill(0.0);
    }

    /// Adds the answer to a quantum of input to an output.
    fn run(&mut self, input: &[f32], out: &mut [f32]) {
        for stage in &mut self.stages {
            stage.feed(input, &mut self.ring);
        }
        self.ring.play(out);
    }
}

/// Returns what an answer is multiplied with to be about as loud as the input.
fn loudness(clip: &Clip) -> f32 {
    let count = clip.channels.len();
    let power: f32 = (0..count)
        .map(|at| clip.channel(at).iter().map(|own| own * own).sum::<f32>())
        .sum();
    let power = (power / (count * clip.length) as f32).sqrt();
    let power = if power.is_finite() {
        power.max(LEAST_POWER)
    } else {
        LEAST_POWER
    };
    let mut scale = CALIBRATION / power * (CALIBRATION_RATE / clip.rate as f32);
    if count == 4 {
        scale *= 0.5;
    }
    scale
}

/// Plays its input as it would sound in a room.
#[derive(Default)]
pub struct Convolver {
    /// The answers of the room: those to the left and to the right input, for
    /// the left and the right output each. Fewer are used for several.
    lines: Vec<Line>,
    /// The length of the answers in seconds.
    length: f64,
    /// Until when anything that came in may be heard.
    until: u64,
    /// Whether anything came in since all was forgotten.
    is_used: bool,
    /// Whether there is a single answer.
    is_mono: bool,
}

impl Convolver {
    /// Takes the answers of a room for quanta of a size, and makes them about as
    /// loud as the input if wanted.
    pub fn set(&mut self, clip: Option<&Clip>, is_normal: bool, quantum: usize) {
        self.lines.clear();
        self.length = 0.0;
        let Some(clip) = clip.filter(|clip| clip.is_whole()) else {
            return;
        };
        let scale = if is_normal { loudness(clip) } else { 1.0 };
        let count = clip.channels.len();
        let line = |at: usize| Line::new(clip.channel(at), scale, quantum);
        self.lines = match count {
            1 => vec![line(0), line(0)],
            2 => vec![line(0), line(1)],
            _ => (0..4).map(line).collect(),
        };
        self.length = clip.duration();
        self.is_mono = count == 1;
    }
}

impl Unit for Convolver {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let count = if self.is_mono && input.count() == 1 {
            1
        } else {
            2
        };
        if self.lines.is_empty() {
            bus.clear(1);
            return true;
        }
        if !input.is_silent() {
            let tail = (self.length * env.rate) as u64 + 2 * env.size as u64;
            self.until = env.frame + tail;
            self.is_used = true;
        }
        if env.frame >= self.until {
            if std::mem::take(&mut self.is_used) {
                self.lines.iter_mut().for_each(Line::reset);
            }
            bus.clear(count);
            return true;
        }
        self.play(input, bus, count);
        true
    }

    fn tail(&self) -> f64 {
        self.length
    }
}

impl Convolver {
    /// Computes the answer to a quantum of input.
    fn play(&mut self, input: &Bus, bus: &mut Bus, count: usize) {
        let out = bus.open(count);
        out.iter_mut().for_each(|own| own.fill(0.0));
        let (left, right) = (input.channel(0), input.channel(1));
        if let [first, second, third, fourth] = &mut self.lines[..] {
            first.run(left, &mut out[0]);
            second.run(left, &mut out[1]);
            third.run(right, &mut out[0]);
            fourth.run(right, &mut out[1]);
            return;
        }
        for ((line, out), input) in self.lines.iter_mut().zip(out).zip([left, right]) {
            line.run(input, out);
        }
    }
}
