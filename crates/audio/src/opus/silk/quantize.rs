//! Chooses the pulses of a frame so that the noise they make has the shape of the
//! sound and few of them are needed.

use super::analyse::{HISTORY, Shaping, Taps};
use super::lsf::MOST;
use super::symbols::{Kind, OFFSETS, next_seed};
use super::{LONGEST, PAST, SUBFRAMES};
use crate::opus::celt::seek::product;

/// The most ways that are followed at once.
pub const WAYS: usize = 4;

/// The most samples until a choice is final.
const LATEST: usize = 28;

/// The most pulses at one sample.
const LOUDEST: f32 = 900.0;

/// What a frame is to become.
#[derive(Clone, Copy, Debug)]
pub struct Plan<'a> {
    /// The samples as they should sound.
    pub samples: &'a [f32],
    /// How many samples a subframe has.
    pub width: usize,
    /// Its kind and offset as they are coded.
    pub number: usize,
    /// The gain of each subframe.
    pub gains: [f32; SUBFRAMES],
    /// The filters of both halves, the last coefficient first.
    pub filters: [Taps; 2],
    /// Whether both filters are the same.
    pub is_steady: bool,
    /// The pitch lag of each subframe.
    pub lags: [usize; SUBFRAMES],
    /// The pitch filter of each subframe.
    pub taps: [[f32; 5]; SUBFRAMES],
    /// How much of what came before the frame the pitch filter uses.
    pub scale: f32,
    /// The shape of the noise in each subframe.
    pub shaping: &'a [Shaping; SUBFRAMES],
    /// How much of the noise repeats with the pitch.
    pub repeats: f32,
    /// What a pulse costs beside the square of the error.
    pub price: f32,
    /// How many ways are followed, up to [`WAYS`].
    pub ways: usize,
}

/// The noise of the last samples, which that of the next ones goes on from.
#[derive(Clone, Debug)]
pub struct Noise {
    /// The noise with the shape of the sound.
    shaped: [f32; HISTORY],
    /// The same before it got that shape.
    white: Taps,
}

impl Default for Noise {
    fn default() -> Self {
        Noise {
            shaped: [0.0; HISTORY],
            white: [0.0; MOST],
        }
    }
}

/// One way to code the samples so far.
#[derive(Clone, Debug)]
struct Way {
    /// What it costs.
    cost: f32,
    /// The next random number.
    seed: u32,
    /// The number it started with.
    start: usize,
    /// The sound, with the last samples of the frame before.
    sound: [f32; MOST + LONGEST],
    /// The shaped noise, with that of the frame before.
    shaped: [f32; MOST + LONGEST],
    /// The noise before it was shaped, with that of the frame before.
    white: [f32; MOST + LONGEST],
    /// The sound without its spectrum.
    voice: [f32; LONGEST],
    /// The pulses.
    pulses: [i16; LONGEST],
}

/// A choice for the next sample.
#[derive(Clone, Copy, Debug, Default)]
struct Choice {
    /// What the way costs with it.
    cost: f32,
    /// The pulse.
    pulse: i16,
    /// The excitation it stands for.
    excitation: f32,
    /// What the filters expect of the sound.
    expected: f32,
    /// What the shape of the noise adds.
    noise: f32,
}

/// Follows several ways to code a frame.
#[derive(Debug)]
pub struct Quantizer {
    /// The ways.
    ways: Box<[Way; WAYS]>,
}

/// What comes of a frame.
#[derive(Debug)]
pub struct Result {
    /// Where random numbers start.
    pub seed: usize,
    /// The pulses.
    pub pulses: [i16; LONGEST],
    /// The noise.
    pub noise: Noise,
}

/// Returns the sum of samples that are each multiplied with a coefficient.
#[inline(always)]
fn weigh(samples: &Taps, taps: &Taps) -> f32 {
    let mut sums = [0.0f32; 4];
    for (samples, taps) in samples
        .as_chunks::<4>()
        .0
        .iter()
        .zip(taps.as_chunks::<4>().0)
    {
        for (sum, (sample, tap)) in sums.iter_mut().zip(samples.iter().zip(taps)) {
            *sum += sample * tap;
        }
    }
    (sums[0] + sums[1]) + (sums[2] + sums[3])
}

/// The final choices for the samples so far.
struct Final {
    /// The sound without its spectrum, with past samples before it.
    voice: [f32; PAST + LONGEST],
    /// The shaped noise, with that of past samples before it.
    shaped: [f32; HISTORY + LONGEST],
    /// The pulses.
    pulses: [i16; LONGEST],
    /// How many samples are final.
    count: usize,
}

impl Quantizer {
    /// Gets ready to follow ways.
    pub fn new() -> Self {
        let way = Way {
            cost: 0.0,
            seed: 0,
            start: 0,
            sound: [0.0; MOST + LONGEST],
            shaped: [0.0; MOST + LONGEST],
            white: [0.0; MOST + LONGEST],
            voice: [0.0; LONGEST],
            pulses: [0; LONGEST],
        };
        Quantizer {
            ways: Box::new(std::array::from_fn(|_| way.clone())),
        }
    }

    /// Returns the cheapest of the first `count` ways.
    fn best(&self, count: usize) -> usize {
        let better = |a: &usize, b: &usize| self.ways[*a].cost.total_cmp(&self.ways[*b].cost);
        (0..count).min_by(better).unwrap_or(0)
    }

    /// Makes the choices of the cheapest way final up to a sample, and gives up
    /// ways that chose otherwise.
    fn settle(&mut self, count: usize, until: usize, done: &mut Final) {
        let best = self.best(count);
        let range = done.count..until;
        let own = &self.ways[best];
        done.voice[PAST..][range.clone()].copy_from_slice(&own.voice[range.clone()]);
        done.shaped[HISTORY..][range.clone()].copy_from_slice(&own.shaped[MOST..][range.clone()]);
        done.pulses[range.clone()].copy_from_slice(&own.pulses[range]);
        let mark = |way: &Way| {
            let at = until - 1;
            (way.start, way.pulses[at], way.sound[MOST + at].to_bits())
        };
        let kept = mark(own);
        for way in &mut self.ways[..count] {
            if mark(way) != kept {
                way.cost = f32::MAX / 4.0;
            }
        }
        done.count = until;
    }

    /// Lets all ways go on from the cheapest one.
    fn join(&mut self, count: usize) {
        let best = self.best(count);
        for (n, way) in self.ways[..count].iter_mut().enumerate() {
            if n != best {
                way.cost = f32::MAX / 4.0;
            }
        }
    }

    /// Copies what is not final of one way to another.
    fn copy(&mut self, from: usize, to: usize, at: usize, first: usize) {
        let [from, to] = self
            .ways
            .get_disjoint_mut([from, to])
            .expect("two different ways");
        let start = first.min(at);
        let wide = at.min(start + MOST)..at + MOST;
        to.cost = from.cost;
        to.seed = from.seed;
        to.start = from.start;
        to.sound[wide.clone()].copy_from_slice(&from.sound[wide.clone()]);
        to.shaped[wide.clone()].copy_from_slice(&from.shaped[wide.clone()]);
        to.white[wide.clone()].copy_from_slice(&from.white[wide]);
        to.voice[start..at].copy_from_slice(&from.voice[start..at]);
        to.pulses[start..at].copy_from_slice(&from.pulses[start..at]);
    }

    /// Chooses the pulses of a frame. `tail` are the last samples of the sound
    /// before it, `signal` as many as the pitch filter needs.
    pub fn run(
        &mut self,
        plan: &Plan,
        tail: &[f32; MOST],
        signal: &[i16],
        noise: &Noise,
    ) -> Result {
        let length = plan.samples.len();
        let voiced = plan.number / 2 == Kind::Voiced as usize;
        let count = plan.ways.clamp(1, WAYS);
        for (n, way) in self.ways[..count].iter_mut().enumerate() {
            way.cost = n as f32 * 1e-3;
            way.seed = n as u32;
            way.start = n;
            way.sound[..MOST].copy_from_slice(tail);
            way.shaped[..MOST].copy_from_slice(&noise.shaped[HISTORY - MOST..]);
            way.white[..MOST].copy_from_slice(&noise.white);
        }
        let mut done = Final {
            voice: [0.0; PAST + LONGEST],
            shaped: [0.0; HISTORY + LONGEST],
            pulses: [0; LONGEST],
            count: 0,
        };
        done.shaped[..HISTORY].copy_from_slice(&noise.shaped);
        let shortest = plan.lags[..length / plan.width].iter().min();
        let delay = match shortest {
            Some(&lag) if voiced => (lag - 3).min(LATEST),
            _ => LATEST,
        };
        for n in 0..length / plan.width {
            let start = n * plan.width;
            let filter = &plan.filters[n / 2];
            if voiced && (n == 0 || n == 2 && !plan.is_steady) {
                if n == 2 {
                    self.settle(count, start, &mut done);
                    self.join(count);
                }
                let mut past = [0.0; PAST + LONGEST];
                for (past, sample) in past.iter_mut().zip(signal) {
                    *past = f32::from(*sample);
                }
                let best = self.best(count);
                for (past, x) in past[PAST..PAST + start]
                    .iter_mut()
                    .zip(&self.ways[best].sound[MOST..])
                {
                    *past = x.round().clamp(-32768.0, 32767.0);
                }
                let scale = if n == 0 { plan.scale } else { 1.0 };
                for at in PAST + start - plan.lags[n] - 2..PAST + start {
                    let expected = product(&past[at - MOST..at], filter);
                    done.voice[at] = scale * (past[at] - expected);
                }
            }
            self.subframe(plan, n, voiced, count, delay, &mut done);
        }
        self.settle(count, length, &mut done);
        let best = &self.ways[self.best(count)];
        let mut last = Noise::default();
        last.shaped
            .copy_from_slice(&done.shaped[length..][..HISTORY]);
        last.white.copy_from_slice(&best.white[length..][..MOST]);
        Result {
            seed: best.start,
            pulses: done.pulses,
            noise: last,
        }
    }

    /// Goes on with all ways for a subframe.
    fn subframe(
        &mut self,
        plan: &Plan,
        n: usize,
        voiced: bool,
        count: usize,
        delay: usize,
        done: &mut Final,
    ) {
        let shaping = &plan.shaping[n];
        let turn = |taps: &Taps| -> Taps { std::array::from_fn(|k| taps[MOST - 1 - k]) };
        let (white, shaped) = (turn(&shaping.white), turn(&shaping.shaped));
        let (gain, filter) = (plan.gains[n], &plan.filters[n / 2]);
        let offset = OFFSETS[plan.number] as f32 / 256.0;
        let lag = plan.lags[n];
        for at in n * plan.width..(n + 1) * plan.width {
            let (mut pitch, mut repeated) = (0.0, 0.0);
            if voiced {
                let past = &done.voice[PAST + at - lag - 2..=PAST + at - lag + 2];
                pitch = past
                    .iter()
                    .rev()
                    .zip(&plan.taps[n])
                    .map(|(a, b)| a * b)
                    .sum();
                let past = &done.shaped[HISTORY + at - lag - 1..=HISTORY + at - lag + 1];
                repeated = plan.repeats * (0.25 * (past[0] + past[2]) + 0.5 * past[1]);
            }
            let wanted = plan.samples[at] + repeated;
            let mut choices = [[Choice::default(); 2]; WAYS];
            for (way, choices) in self.ways[..count].iter_mut().zip(&mut choices) {
                let sound = way.sound[at..].first_chunk::<MOST>().expect("a past");
                let shaped_past = way.shaped[at..].first_chunk::<MOST>().expect("a past");
                let white_past = way.white[at..].first_chunk::<MOST>().expect("a past");
                let noise = weigh(shaped_past, &shaped) + weigh(white_past, &white);
                let expected = weigh(sound, filter) + pitch;
                way.seed = next_seed(way.seed);
                let sign = if way.seed >> 31 == 1 { -1.0 } else { 1.0 };
                let target = sign * (wanted + noise - expected) / gain;
                let target = target.clamp(-LOUDEST, LOUDEST);
                let level = |pulse: f32| {
                    let toward = if pulse == 0.0 { 0.0 } else { pulse.signum() };
                    pulse - toward * (20.0 / 256.0) + offset
                };
                let low = (target - offset + 2.0 * LOUDEST) as i32 as f32 - 2.0 * LOUDEST;
                let mut own = [low, low + 1.0].map(|pulse| {
                    let error = level(pulse) - target;
                    Choice {
                        cost: way.cost + error * error + plan.price * pulse.abs(),
                        pulse: pulse as i16,
                        excitation: sign * gain * level(pulse),
                        expected,
                        noise,
                    }
                });
                if own[1].cost < own[0].cost {
                    own.swap(0, 1);
                }
                *choices = own;
            }
            if count > 1 {
                self.replace(&mut choices, count, at, done.count);
            }
            for (way, [choice, _]) in self.ways[..count].iter_mut().zip(&choices) {
                let voice = choice.excitation + pitch;
                let sound = choice.expected + choice.excitation;
                let shaped = sound - wanted;
                way.cost = choice.cost;
                way.pulses[at] = choice.pulse;
                way.voice[at] = voice;
                way.sound[MOST + at] = sound;
                way.shaped[MOST + at] = shaped;
                way.white[MOST + at] = shaped - choice.noise;
                way.seed = way.seed.wrapping_add_signed(choice.pulse.into());
            }
            if at + 1 > done.count + delay {
                self.settle(count, at + 1 - delay, done);
            }
        }
        let least = self.ways[self.best(count)].cost;
        for way in &mut self.ways[..count] {
            way.cost -= least;
        }
    }

    /// Replaces the most expensive way with the second choice of another one if
    /// that is cheaper.
    fn replace(
        &mut self,
        choices: &mut [[Choice; 2]; WAYS],
        count: usize,
        at: usize,
        first: usize,
    ) {
        let better =
            |own: usize, a: usize, b: usize| choices[a][own].cost.total_cmp(&choices[b][own].cost);
        let worst = (0..count).max_by(|&a, &b| better(0, a, b)).unwrap_or(0);
        let second = (0..count).min_by(|&a, &b| better(1, a, b)).unwrap_or(0);
        if worst != second && choices[second][1].cost < choices[worst][0].cost {
            self.copy(second, worst, at, first);
            choices[worst][0] = choices[second][1];
        }
    }
}
