//! Nodes whose samples come from elsewhere: from programs, or from sound that
//! is played.

use super::bus::Bus;
use super::{Env, Io, News, Outcome, Unit};
use crate::Sound;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Lets a program compute long pieces outside of the clock.
pub struct Script {
    /// The number of samples of a piece.
    size: usize,
    /// The place in the piece.
    place: usize,
    /// Which of two pieces is played.
    which: usize,
    /// The number of channels that come in and go out.
    counts: (usize, usize),
    /// What came in.
    input: Vec<Vec<f32>>,
    /// What the program computed for both pieces.
    output: [Vec<Vec<f32>>; 2],
}

impl Script {
    /// Makes one for pieces of a size, which is a multiple of a quantum.
    pub fn new(size: usize, inputs: usize, outputs: usize) -> Script {
        Script {
            size,
            place: 0,
            which: 0,
            counts: (inputs, outputs),
            input: Vec::new(),
            output: Default::default(),
        }
    }

    /// Takes what the program computed for a piece.
    pub fn answer(&mut self, which: usize, output: Vec<Vec<f32>>) {
        self.output[which & 1] = output;
    }
}

impl Unit for Script {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let (count, out_count) = self.counts;
        if self.place == 0 {
            self.input = vec![vec![0.0; self.size]; count];
        }
        let part = self.place..self.place + env.size;
        for (at, own) in self.input.iter_mut().enumerate() {
            if let Some(block) = io.inputs[0].channels().get(at) {
                own[part.clone()].copy_from_slice(block);
            }
        }
        let output = &self.output[self.which];
        let bus = &mut io.outputs[0].bus;
        bus.clear(out_count.max(1));
        if !output.is_empty() {
            for (block, own) in bus.open(out_count.max(1)).iter_mut().zip(output) {
                if let Some(own) = own.get(part.clone()) {
                    block.copy_from_slice(own);
                }
            }
        }
        self.place += env.size;
        if self.place >= self.size {
            self.place = 0;
            let time = (env.frame + self.size as u64) as f64 / env.rate;
            let input = std::mem::take(&mut self.input);
            self.output[self.which].clear();
            env.news
                .push(News::Script(env.node, self.which, time, input));
            self.which ^= 1;
        }
        true
    }

    fn is_source(&self) -> bool {
        true
    }

    fn is_drawn(&self) -> bool {
        true
    }
}

/// Lets a processor of a program compute each quantum.
pub struct Worklet {
    /// The number of channels of each output, or none if they follow the input.
    counts: Vec<usize>,
    /// Whether the processor wants to go on without input.
    is_alive: bool,
    /// Whether the processor failed.
    is_broken: bool,
}

impl Worklet {
    /// Makes one whose outputs have some channels each, or as many as the input
    /// if there are none given.
    pub fn new(counts: Vec<usize>) -> Worklet {
        Worklet {
            counts,
            is_alive: true,
            is_broken: false,
        }
    }

    /// Notes that there will never be a processor.
    pub fn fail(&mut self) {
        (self.is_alive, self.is_broken) = (false, true);
    }
}

impl Unit for Worklet {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let follows = self.counts.is_empty() && io.inputs.len() == 1 && io.outputs.len() == 1;
        for (at, output) in io.outputs.iter_mut().enumerate() {
            let count = match self.counts.get(at) {
                Some(count) => *count,
                None if follows => io.inputs[0].count(),
                None => 1,
            };
            output.bus.clear(count);
        }
        let has_input = io.inputs.iter().any(|input| input.is_active);
        if self.is_broken || !(self.is_alive || has_input) {
            return false;
        }
        let was_alive = self.is_alive;
        match env.host.process(env.node, io.inputs, io.outputs, io.params) {
            Outcome::Missing => return false,
            Outcome::Alive => self.is_alive = true,
            Outcome::Idle => self.is_alive = false,
            Outcome::Failed => {
                self.is_broken = true;
                for output in io.outputs.iter_mut() {
                    let count = output.bus.count();
                    output.bus.clear(count);
                }
            }
        }
        if self.is_broken || (was_alive && !self.is_alive && !has_input) {
            self.is_alive = false;
            env.news.push(News::Finished(env.node));
        }
        true
    }

    fn is_source(&self) -> bool {
        true
    }

    fn is_busy(&self) -> bool {
        self.is_alive
    }

    fn is_drawn(&self) -> bool {
        true
    }
}

/// What a [`Queue`] holds.
#[derive(Default)]
struct Held {
    /// The sounds, of any rate and number of channels.
    sounds: VecDeque<Sound>,
    /// The place in the first one, in its samples.
    place: f64,
    /// How loud it is played.
    volume: f32,
    /// How many seconds after it came the first sound is to be heard.
    ahead: f64,
}

impl Held {
    /// Returns the seconds that are left.
    fn seconds(&self) -> f64 {
        let whole = self
            .sounds
            .iter()
            .map(|own| own.len() as f64 / f64::from(own.rate));
        let begun = self
            .sounds
            .front()
            .map_or(0.0, |first| self.place / f64::from(first.rate));
        whole.sum::<f64>() - begun
    }
}

/// Sound on its way from whoever plays it, such as a media element, to a node.
/// The sounds may differ in rate and channels; they are played one after the
/// other at the rate of the node, and there is silence when none is left.
#[derive(Clone)]
pub struct Queue(Arc<Mutex<Held>>);

impl Default for Queue {
    fn default() -> Self {
        Queue(Arc::new(Mutex::new(Held {
            volume: 1.0,
            ..Held::default()
        })))
    }
}

impl Queue {
    /// Returns what is held.
    fn lock(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a sound behind the others.
    pub fn push(&self, sound: Sound) {
        if sound.rate > 0 && !sound.is_empty() {
            self.lock().sounds.push_back(sound);
        }
    }

    /// Returns how many hold on to it.
    pub fn users(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// Returns how many seconds of sound wait.
    pub fn seconds(&self) -> f64 {
        self.lock().seconds()
    }

    /// Forgets all that waits, as after a jump.
    pub fn clear(&self) {
        let mut held = self.lock();
        held.sounds.clear();
        held.place = 0.0;
    }

    /// Takes all that waits as whole sounds, as loud as they are to be played.
    pub fn drain(&self) -> Vec<Sound> {
        let mut held = self.lock();
        held.place = 0.0;
        let volume = held.volume;
        let mut sounds: Vec<Sound> = held.sounds.drain(..).collect();
        for sample in sounds
            .iter_mut()
            .flat_map(|own| own.channels.iter_mut().flatten())
        {
            *sample *= volume;
        }
        sounds
    }

    /// Sets how loud it is played: 0 for not at all, 1 for as it is.
    pub fn set_volume(&self, volume: f32) {
        self.lock().volume = volume;
    }

    /// Takes all sounds that wait, as loud as they are played, with how many
    /// seconds after it came the first one is to be heard.
    pub fn take(&self) -> (Vec<Sound>, f64) {
        let mut held = self.lock();
        let volume = held.volume;
        let mut sounds: Vec<Sound> = held.sounds.drain(..).collect();
        if volume != 1.0 {
            let samples = sounds.iter_mut().flat_map(|own| &mut own.channels);
            samples.flatten().for_each(|own| *own *= volume);
        }
        (sounds, held.ahead)
    }

    /// Plays the next quantum at a rate.
    pub fn play(&self, bus: &mut Bus, rate: f64) {
        let mut held = self.lock();
        let Held {
            sounds,
            place,
            volume,
            ..
        } = &mut *held;
        let Some(count) = sounds.front().map(|first| first.channels.len()) else {
            return bus.clear(1);
        };
        bus.clear(count);
        let size = bus.size();
        let out = bus.open(count);
        for at in 0..size {
            let Some(first) = sounds.front() else { return };
            let before = *place as usize;
            let part = (*place - before as f64) as f32;
            let next = sounds.get(1).filter(|next| next.channels.len() == count);
            for (channel, out) in out.iter_mut().enumerate() {
                let Some(samples) = first.channels.get(channel) else {
                    continue;
                };
                let from = samples.get(before).copied().unwrap_or(0.0);
                let to = samples
                    .get(before + 1)
                    .or_else(|| next?.channels[channel].first())
                    .copied()
                    .unwrap_or(from);
                out[at] = (from + (to - from) * part) * *volume;
            }
            *place += f64::from(first.rate) / rate;
            while let Some(first) = sounds.front()
                && *place >= first.len() as f64
            {
                *place -= first.len() as f64;
                let rate = f64::from(first.rate);
                sounds.pop_front();
                match sounds.front() {
                    Some(next) => *place *= f64::from(next.rate) / rate,
                    None => *place = 0.0,
                }
            }
        }
    }
}

/// Plays what is in a queue.
pub struct Stream(pub Queue);

impl Unit for Stream {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        self.0.play(&mut io.outputs[0].bus, env.rate);
        true
    }

    fn is_source(&self) -> bool {
        true
    }
}

/// The most seconds of sound that wait for somebody who does not take them.
const MOST_WAITING: f64 = 0.5;

/// Hands a sound to all queues that somebody still plays and that are not full. It
/// is to be heard after some seconds.
pub fn hand(queues: &Mutex<Vec<Queue>>, sound: &Sound, ahead: f64) {
    let mut queues = queues.lock().unwrap_or_else(PoisonError::into_inner);
    queues.retain(|queue| queue.users() > 1);
    for queue in &*queues {
        let waiting = queue.seconds();
        if waiting < MOST_WAITING {
            if waiting == 0.0 {
                queue.lock().ahead = ahead;
            }
            queue.push(sound.clone());
        }
    }
}

/// Hands its input to queues.
#[derive(Default)]
pub struct Tap {
    /// The queues.
    pub queues: Arc<Mutex<Vec<Queue>>>,
}

impl Unit for Tap {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let channels = io.inputs[0].channels().iter();
        let sound = Sound {
            rate: env.rate as u32,
            channels: channels.map(|own| own.to_vec()).collect(),
        };
        hand(&self.queues, &sound, 0.0);
        true
    }

    fn tail(&self) -> f64 {
        f64::INFINITY
    }

    fn is_drawn(&self) -> bool {
        true
    }
}
