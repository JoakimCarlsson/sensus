//! Nodes that play samples somebody computed before.

use super::schedule::Schedule;
use super::{Env, Io, Param, Unit};
use std::sync::Arc;

/// The fastest a buffer is played.
const FASTEST: f64 = 1024.0;

/// Memory that holds samples.
pub trait Samples: Send + Sync {
    /// Returns the samples.
    fn samples(&self) -> &[f32];
}

impl Samples for Vec<f32> {
    fn samples(&self) -> &[f32] {
        self
    }
}

/// Channels of samples that others may hold as well.
#[derive(Clone)]
pub struct Clip {
    /// Samples in a second.
    pub rate: f64,
    /// How many samples each channel has.
    pub length: usize,
    /// The channels.
    pub channels: Vec<Arc<dyn Samples>>,
}

impl Clip {
    /// Returns the samples of a channel, or none if its memory is too small.
    pub fn channel(&self, at: usize) -> &[f32] {
        self.channels[at]
            .samples()
            .get(..self.length)
            .unwrap_or_default()
    }

    /// Reports whether no memory was taken away.
    pub fn is_whole(&self) -> bool {
        (0..self.channels.len()).all(|at| !self.channel(at).is_empty())
    }

    /// Returns the length in seconds.
    pub fn duration(&self) -> f64 {
        self.length as f64 / self.rate
    }
}

/// Plays a clip.
#[derive(Default)]
pub struct Player {
    /// When it plays.
    pub schedule: Schedule,
    /// What it plays.
    pub clip: Option<Clip>,
    /// Whether it plays a part again and again.
    pub is_looping: bool,
    /// Where that part begins, in seconds.
    pub loop_start: f64,
    /// Where it ends.
    pub loop_end: f64,
    /// Where to begin, in seconds of the clip.
    offset: f64,
    /// How much of the clip to play, in seconds of it.
    duration: Option<f64>,
    /// The place in the clip in samples, once it began.
    place: Option<f64>,
    /// How many samples of the clip were passed.
    passed: f64,
    /// Whether it is inside of the part that is played again.
    is_inside: bool,
    /// Room for where the samples of a quantum come from.
    picks: Vec<Pick>,
}

/// Where a sample comes from: two samples of the clip and how much of the
/// second there is.
#[derive(Clone, Copy, Default)]
struct Pick {
    /// The place of the first sample.
    first: u32,
    /// The place of the second.
    second: u32,
    /// How much there is of the second.
    part: f64,
    /// How much there is of both together.
    scale: f32,
}

impl Player {
    /// Sets what it plays.
    pub fn play(&mut self, clip: Clip) {
        self.clip = Some(clip);
    }

    /// Lets it play at a time, from a place of the clip on, for some time of the
    /// clip.
    pub fn start(&mut self, time: f64, offset: f64, duration: Option<f64>) {
        self.schedule.start = Some(time);
        (self.offset, self.duration) = (offset, duration);
    }

    /// Returns the part that is played again, in samples of the clip.
    fn part(&self, clip: &Clip) -> Option<(f64, f64)> {
        if !self.is_looping {
            return None;
        }
        let length = clip.length as f64;
        let (start, end) = (self.loop_start, self.loop_end);
        if start >= 0.0 && end > 0.0 && start < end {
            let (start, end) = (start * clip.rate, (end * clip.rate).min(length));
            if start < end {
                return Some((start, end));
            }
        }
        Some((0.0, length))
    }

    /// Returns how many samples of the clip pass with each sample.
    fn speed(clip: &Clip, params: &[Param], rate: f64) -> f64 {
        let own = f64::from(params[0].first()) * (f64::from(params[1].first()) / 1200.0).exp2();
        let speed = own * clip.rate / rate;
        if speed.is_nan() {
            1.0
        } else {
            speed.clamp(-FASTEST, FASTEST)
        }
    }
}

impl Unit for Player {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let bus = &mut io.outputs[0].bus;
        let is_playing = self.schedule.is_playing();
        let window = self.schedule.window(env);
        let Some(clip) = self.clip.as_ref().filter(|clip| clip.length > 0) else {
            if self.clip.is_none() && is_playing {
                self.schedule.finish(env);
            }
            bus.clear(1);
            return is_playing;
        };
        let Some(window) = window else {
            bus.clear(1);
            return false;
        };
        let speed = Player::speed(clip, io.params, env.rate);
        let length = clip.length as f64;
        let part = self.part(clip);
        let mut place = match self.place {
            Some(place) => place,
            None => {
                let offset = (self.offset * clip.rate).clamp(0.0, length);
                let offset = match part {
                    Some((_, end)) if speed >= 0.0 => offset.min(end),
                    Some((start, _)) => offset.max(start),
                    None => offset,
                };
                let begin = self.schedule.start.unwrap_or(0.0) * env.rate;
                let late = (env.frame + window.from as u64) as f64 - begin;
                if late > 1.0 / 1024.0 && late < 1.0 {
                    self.passed = late * speed.abs();
                    offset + late * speed
                } else {
                    offset
                }
            }
        };
        let most = self.duration.map(|duration| duration * clip.rate);
        let mut picks = std::mem::take(&mut self.picks);
        picks.clear();
        picks.resize(env.size, Pick::default());
        let mut is_plain = true;
        let mut is_over = false;
        let mut to = window.to;
        for (at, pick) in picks
            .iter_mut()
            .enumerate()
            .take(window.to)
            .skip(window.from)
        {
            if let Some((start, end)) = part {
                self.is_inside |= if speed >= 0.0 {
                    place >= start
                } else {
                    place < end
                };
                if self.is_inside && !(start..end).contains(&place) {
                    place = start + (place - start).rem_euclid(end - start);
                    if place >= end {
                        place = start;
                    }
                }
            }
            let is_out = if speed >= 0.0 {
                place >= length
            } else {
                place < 0.0
            };
            if is_out || most.is_some_and(|most| self.passed >= most - 1e-6) {
                (is_over, to) = (true, at);
                break;
            }
            if (0.0..length).contains(&place) {
                let first = place as u32;
                let mut part_of = place - f64::from(first);
                let mut second = first + 1;
                if let Some((start, end)) = part
                    && f64::from(second) >= end
                    && self.is_inside
                {
                    second = start as u32;
                } else if second as usize >= clip.length {
                    second = if first > 0 { first - 1 } else { first };
                    part_of = -part_of;
                }
                is_plain &= part_of == 0.0;
                *pick = Pick {
                    first,
                    second,
                    part: part_of,
                    scale: 1.0,
                };
            } else {
                is_plain = false;
            }
            place += speed;
            self.passed += speed.abs();
        }
        self.place = Some(place);
        if to == window.from {
            bus.clear(clip.channels.len());
        } else {
            let is_run = is_plain && {
                let own = &picks[window.from..to];
                own.windows(2)
                    .all(|pair| pair[1].first == pair[0].first + 1)
            };
            let is_whole = window.from == 0 && to == env.size;
            let blocks = bus.open(clip.channels.len()).iter_mut();
            for (channel, block) in blocks.enumerate() {
                let samples = clip.channel(channel);
                if !is_whole || samples.is_empty() {
                    block.fill(0.0);
                }
                if samples.is_empty() {
                    continue;
                }
                let out = &mut block[window.from..to];
                if is_run {
                    let first = picks[window.from].first as usize;
                    out.copy_from_slice(&samples[first..first + out.len()]);
                    continue;
                }
                for (out, pick) in out.iter_mut().zip(&picks[window.from..to]) {
                    let from = samples[pick.first as usize];
                    let to = samples[pick.second as usize];
                    let value = if pick.part == 0.0 {
                        from
                    } else {
                        let (from, to) = (f64::from(from), f64::from(to));
                        (from + (to - from) * pick.part) as f32
                    };
                    *out = value * pick.scale;
                }
            }
        }
        self.picks = picks;
        if is_over {
            self.schedule.finish(env);
        }
        true
    }

    fn is_source(&self) -> bool {
        true
    }

    fn is_busy(&self) -> bool {
        self.schedule.is_playing()
    }

    fn idle(&mut self, env: &Env<'_>, params: &[Param]) -> bool {
        if self.schedule.expire(env) {
            return true;
        }
        let (Some(clip), Some(start), false) = (&self.clip, self.schedule.start, self.is_looping)
        else {
            return false;
        };
        let speed = f64::from(params[0].value()).abs();
        let mut length = (clip.duration() - self.offset).max(0.0);
        if let Some(duration) = self.duration {
            length = length.min(duration);
        }
        let is_due = speed > 0.0 && env.frame as f64 / env.rate > start + length / speed;
        if !is_due || !self.schedule.is_playing() {
            return false;
        }
        self.schedule.close();
        true
    }
}
