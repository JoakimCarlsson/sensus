//! Nodes that hold sound back.

use super::{Env, Io, Unit};

/// Values closer to zero than this count as zero, so that echoes end.
const NOTHING: f32 = 1e-30;

/// Plays its input later.
pub struct Delay {
    /// The longest delay in seconds.
    longest: f64,
    /// The last samples of each channel, in circles.
    past: Vec<Vec<f32>>,
    /// Where the next sample is stored.
    place: usize,
    /// The size of the circles.
    size: usize,
    /// Until when channels are heard that the input does not have anymore.
    wide: u64,
}

impl Delay {
    /// Makes one that can hold back sound for some seconds, for quanta of a size.
    pub fn new(longest: f64, rate: f64, quantum: usize) -> Delay {
        let size = (longest * rate).ceil() as usize + quantum + 1;
        Delay {
            longest,
            past: Vec::new(),
            place: 0,
            wide: 0,
            size,
        }
    }
}

impl Unit for Delay {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let mut count = input.count();
        if count < self.past.len() && env.frame < self.wide {
            count = self.past.len();
        } else {
            self.wide = env.frame + self.size as u64;
        }
        let size = self.size;
        if self.past.len() < count {
            let fresh = |at: usize| match self.past.first() {
                Some(first) if at == 1 => first.clone(),
                _ => vec![0.0; size],
            };
            let more: Vec<Vec<f32>> = (self.past.len()..count).map(fresh).collect();
            self.past.extend(more);
        }
        self.past.truncate(count);
        let time = &io.params[0];
        let limit = self.longest * env.rate;
        let frames = |time: f32| (f64::from(time) * env.rate).clamp(0.0, limit);
        let (place, quantum) = (self.place, env.size);
        let steady = frames(time.first());
        let is_whole = time.varying().is_none() && steady.fract() == 0.0;
        for (at, (past, to)) in self.past.iter_mut().zip(bus.open(count)).enumerate() {
            let from = match input.channels().get(at) {
                None if input.count() == 1 && count == 2 => Some(input.channel(0)),
                from => from,
            };
            let head = (size - place).min(quantum);
            if let Some(from) = from {
                past[place..place + head].copy_from_slice(&from[..head]);
                past[..quantum - head].copy_from_slice(&from[head..]);
            } else {
                past[place..place + head].fill(0.0);
                past[..quantum - head].fill(0.0);
            }
            for at in place..place + quantum {
                let own = &mut past[if at < size { at } else { at - size }];
                *own = if own.abs() < NOTHING { 0.0 } else { *own };
            }
            if is_whole {
                let start = (place + size - steady as usize) % size;
                let head = (size - start).min(quantum);
                to[..head].copy_from_slice(&past[start..start + head]);
                to[head..].copy_from_slice(&past[..quantum - head]);
                continue;
            }
            for (sample, to) in to.iter_mut().enumerate() {
                let own = match time.varying() {
                    Some(times) => frames(times[sample]),
                    None => steady,
                };
                let mut read = (place + sample + size) as f64 - own;
                if read >= size as f64 {
                    read -= size as f64;
                }
                let first = read as usize;
                let part = (read - first as f64) as f32;
                let first = if first >= size { first - size } else { first };
                let second = if first + 1 == size { 0 } else { first + 1 };
                *to = past[first] + (past[second] - past[first]) * part;
            }
        }
        self.place = (place + quantum) % size;
        true
    }

    fn tail(&self) -> f64 {
        self.longest
    }
}
