//! Plays sound faster or slower without changing how high it sounds: short
//! pieces are taken from where the speed says, moved a little so that they fit
//! to the one before, and blended.

use crate::Sound;

/// How many seconds the pieces last that are blended into each other.
const HOP: f64 = 0.012;
/// How many seconds pieces are moved at most.
const SEARCH: f64 = 0.008;

/// Changes the speed of sound that comes in parts.
pub struct Stretch {
    /// Samples in a second.
    rate: u32,
    /// How much faster it is played.
    speed: f64,
    /// The sound that is still needed, for each channel.
    input: Vec<Vec<f32>>,
    /// Where the next piece is taken from.
    place: f64,
    /// What follows the last piece, which the next one is blended with.
    tail: Vec<Vec<f32>>,
}

impl Stretch {
    /// Makes one for sound of a rate.
    pub fn new(rate: u32, speed: f64) -> Stretch {
        Stretch {
            rate,
            speed: speed.clamp(0.0625, 16.0),
            input: Vec::new(),
            place: 0.0,
            tail: Vec::new(),
        }
    }

    /// Sets how much faster it is played from now on.
    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(0.0625, 16.0);
    }

    /// Takes sound and returns what can be played of it. It must always have
    /// the same number of channels.
    pub fn push(&mut self, sound: &Sound) -> Sound {
        let count = sound.channels.len();
        self.input.resize_with(count, Vec::new);
        for (own, more) in self.input.iter_mut().zip(&sound.channels) {
            own.extend_from_slice(more);
        }
        let hop = ((HOP * f64::from(self.rate)) as usize).max(8);
        let search = (SEARCH * f64::from(self.rate)) as usize;
        let mut out = vec![Vec::new(); count];
        let length = self.input.first().map_or(0, Vec::len);
        while self.place as usize + search + 2 * hop <= length {
            let near = self.place as usize;
            let at = match self.tail.is_empty() {
                true => near,
                false => self.fitting(near, search, hop),
            };
            for (channel, own) in self.input.iter().enumerate() {
                let piece = &own[at..at + hop];
                match self.tail.get(channel) {
                    Some(tail) => out[channel].extend(tail.iter().zip(piece).enumerate().map(
                        |(index, (old, new))| {
                            let share = (index as f32 + 0.5) / hop as f32;
                            old + (new - old) * share
                        },
                    )),
                    None => out[channel].extend_from_slice(piece),
                }
            }
            let tails = self.input.iter();
            self.tail = tails
                .map(|own| own[at + hop..at + 2 * hop].to_vec())
                .collect();
            self.place += hop as f64 * self.speed;
        }
        let done = (self.place as usize).saturating_sub(search).min(length);
        self.input
            .iter_mut()
            .for_each(|own| drop(own.drain(..done)));
        self.place -= done as f64;
        Sound {
            rate: self.rate,
            channels: out,
        }
    }

    /// Returns how many samples wait to be played, at the speed of the input.
    pub fn waiting(&self) -> f64 {
        let length = self.input.first().map_or(0, Vec::len);
        (length as f64 - self.place).max(0.0)
    }

    /// Finds the piece near a place that is most like what followed the last
    /// one: roughly first, then exactly.
    fn fitting(&self, near: usize, search: usize, hop: usize) -> usize {
        let likeness = |at: usize, step: usize| {
            let (mut both, mut own) = (0.0f32, 1e-6f32);
            for (input, tail) in self.input.iter().zip(&self.tail) {
                let piece = input[at..at + hop].iter().step_by(step);
                for (new, old) in piece.zip(tail.iter().step_by(step)) {
                    both += new * old;
                    own += new * new;
                }
            }
            both / own.sqrt()
        };
        let best = |places: &mut dyn Iterator<Item = usize>, step: usize| {
            places
                .map(|at| (likeness(at, step), at))
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(near, |found| found.1)
        };
        let first = near.saturating_sub(search);
        let rough = best(&mut (first..near + search).step_by(8), 4);
        best(
            &mut (rough.saturating_sub(8).max(first)..(rough + 8).min(near + search)),
            2,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts how often a wave goes up through zero.
    fn waves(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|own| own[0] < 0.0 && own[1] >= 0.0)
            .count()
    }

    #[test]
    fn the_pitch_stays() {
        let wave = |at: usize| (at as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 0.5;
        for speed in [0.5, 0.8, 1.5, 2.0, 4.0] {
            let mut stretch = Stretch::new(48000, speed);
            let mut made = Vec::new();
            for part in 0..200 {
                let samples = (part * 480..(part + 1) * 480).map(wave).collect();
                let sound = Sound {
                    rate: 48000,
                    channels: vec![samples],
                };
                made.extend(stretch.push(&sound).channels.remove(0));
            }
            let seconds = made.len() as f64 / 48000.0;
            let used = 2.0 - stretch.waiting() / 48000.0;
            assert!((seconds - used / speed).abs() < 0.02, "{speed} {seconds}");
            let pitch = waves(&made) as f64 / seconds;
            assert!((pitch - 440.0).abs() < 6.0, "{speed} {pitch}");
            let step = made.windows(2).map(|own| (own[1] - own[0]).abs());
            assert!(step.fold(0.0, f32::max) < 0.05, "{speed}");
        }
    }
}
