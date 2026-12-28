//! Nodes that play their input as it would sound in a room.
//!
//! The answer of the room is cut into parts. Early ones are short, so that
//! nothing is late, and later ones longer, so that there are few of them. Each
//! part is multiplied with the spectrum of the input as long before as the part
//! is late.

use super::buffer::Clip;
use super::bus::{Bus, QUANTUM};
use super::spectrum::Spectrum;
use super::{Env, Io, Unit};
use std::collections::VecDeque;

/// The sizes of the parts and how many of each there are at most.
const STAGES: [(usize, usize); 3] = [(QUANTUM, 8), (1024, 7), (8192, usize::MAX)];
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
    /// The transform.
    spectrum: Spectrum,
    /// The spectra of the parts.
    parts: Vec<Lines>,
    /// The spectra of the input, the newest first.
    past: VecDeque<Lines>,
    /// The last two blocks of input.
    input: Vec<f32>,
    /// How much of the second is there.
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
    fn feed(&mut self, input: &[f32; QUANTUM], out: &mut Ring) {
        let at = self.size + self.filled;
        self.input[at..at + QUANTUM].copy_from_slice(input);
        self.filled += QUANTUM;
        if self.filled < self.size {
            return;
        }
        self.filled = 0;
        let count = self.spectrum.lines();
        let mut lines = if self.past.len() >= self.parts.len() {
            self.past.pop_back().unwrap_or_default()
        } else {
            (vec![0.0; count], vec![0.0; count])
        };
        let (sum, fine) = (&mut self.sum, &mut self.fine);
        self.spectrum.forward(&self.input, &mut fine.0, &mut fine.1);
        round(&mut lines, fine);
        self.input.copy_within(self.size.., 0);
        self.past.push_front(lines);
        sum.0.fill(0.0);
        sum.1.fill(0.0);
        for (part, past) in self.parts.iter().zip(&self.past) {
            multiply(sum, part, past);
        }
        for (to, from) in [(&mut fine.0, &sum.0), (&mut fine.1, &sum.1)] {
            for (to, from) in to.iter_mut().zip(from) {
                *to = f64::from(*from);
            }
        }
        self.spectrum
            .inverse(&mut fine.0, &mut fine.1, &mut self.samples);
        let late = self.late + QUANTUM - self.size;
        out.add(late, &self.samples[self.size..]);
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
    fn play(&mut self, out: &mut [f32; QUANTUM]) {
        let own = &mut self.samples[self.place..self.place + QUANTUM];
        for (out, own) in out.iter_mut().zip(own) {
            *out += std::mem::take(own);
        }
        self.place = (self.place + QUANTUM) % self.samples.len();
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
    /// Cuts an answer into parts.
    fn new(answer: &[f32], scale: f32) -> Line {
        let mut stages = Vec::new();
        let mut start = 0;
        for (size, most) in STAGES {
            let rest = answer.get(start..).unwrap_or_default();
            if rest.is_empty() {
                break;
            }
            let spectrum = Spectrum::new(size * 2);
            let count = spectrum.lines();
            let own = scale / size as f32;
            let parts = rest.chunks(size).take(most).map(|part| {
                let mut samples = vec![0.0; size * 2];
                for (sample, part) in samples.iter_mut().zip(part) {
                    *sample = part * own;
                }
                let mut fine = (vec![0.0; count], vec![0.0; count]);
                spectrum.forward(&samples, &mut fine.0, &mut fine.1);
                let mut lines = (vec![0.0; count], vec![0.0; count]);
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
                parts,
                past: VecDeque::new(),
                input: vec![0.0; size * 2],
                filled: 0,
                sum: (vec![0.0; count], vec![0.0; count]),
                fine: (vec![0.0; count], vec![0.0; count]),
                samples: vec![0.0; size * 2],
            });
        }
        let longest = stages.iter().map(|stage| stage.late + stage.size).max();
        let size = longest.unwrap_or(0) + 2 * QUANTUM;
        Line {
            stages,
            ring: Ring {
                samples: vec![0.0; size.next_multiple_of(QUANTUM)],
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
    fn run(&mut self, input: &[f32; QUANTUM], out: &mut [f32; QUANTUM]) {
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
    /// Takes the answers of a room, and makes them about as loud as the input if
    /// wanted.
    pub fn set(&mut self, clip: Option<&Clip>, is_normal: bool) {
        self.lines.clear();
        self.length = 0.0;
        let Some(clip) = clip.filter(|clip| clip.is_whole()) else {
            return;
        };
        let scale = if is_normal { loudness(clip) } else { 1.0 };
        let count = clip.channels.len();
        let line = |at: usize| Line::new(clip.channel(at), scale);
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
            let tail = (self.length * env.rate) as u64 + 2 * QUANTUM as u64;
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
        out.fill([0.0; QUANTUM]);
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
