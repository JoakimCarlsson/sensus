//! Playing sound through a system that takes it in pieces and tells when each
//! was played.

use crate::sink::{Silent, Sink};
use std::collections::VecDeque;

/// How many pieces are with the system at most.
pub const PIECES: usize = 8;
/// How many pieces there are in a second.
const PARTS: u32 = 100;

/// What plays pieces of sound.
pub trait Device: Send {
    /// Reports whether a piece was played or never given.
    fn is_free(&self, piece: usize) -> bool;

    /// Plays samples after those before, with those of all channels beside each
    /// other. The piece is free, and there are never more samples than it was
    /// made for. Returns whether the system took them.
    fn play(&mut self, piece: usize, samples: &[f32]) -> bool;
}

/// Returns how many samples of each channel are in a piece at a rate.
pub fn length(rate: u32) -> usize {
    (rate / PARTS).max(1) as usize
}

/// Plays sound through a device. Once that fails it goes on without being heard.
pub struct Speaker<D> {
    /// Samples in a second.
    rate: u32,
    /// The number of channels.
    channels: usize,
    /// The device, while it works.
    device: Option<D>,
    /// The samples of all channels that the device did not get yet.
    waiting: VecDeque<f32>,
    /// How many samples of each channel each piece has.
    given: [usize; PIECES],
    /// The piece that is filled next.
    next: usize,
    /// The clock that is followed without a device.
    silent: Silent,
}

impl<D: Device> Speaker<D> {
    /// Makes one for a device.
    pub fn new(rate: u32, channels: usize, device: D) -> Speaker<D> {
        Speaker {
            rate,
            channels,
            device: Some(device),
            waiting: VecDeque::new(),
            given: [0; PIECES],
            next: 0,
            silent: Silent::new(rate, channels),
        }
    }

    /// Gives the device what it has room for.
    fn follow(&mut self) {
        let Some(device) = &mut self.device else {
            return;
        };
        while !self.waiting.is_empty() && device.is_free(self.next) {
            let most = length(self.rate) * self.channels;
            let count = most.min(self.waiting.len());
            let samples: Vec<f32> = self.waiting.drain(..count).collect();
            if !device.play(self.next, &samples) {
                self.device = None;
                return;
            }
            self.given[self.next] = count / self.channels;
            self.next = (self.next + 1) % PIECES;
        }
    }
}

impl<D: Device> Sink for Speaker<D> {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn write(&mut self, channels: &[&[f32]]) {
        if self.device.is_none() {
            return self.silent.write(channels);
        }
        for at in 0..channels.first().map_or(0, |own| own.len()) {
            for channel in 0..self.channels {
                let sample = channels.get(channel).and_then(|own| own.get(at));
                self.waiting.push_back(sample.copied().unwrap_or(0.0));
            }
        }
        self.follow();
    }

    fn buffered(&mut self) -> usize {
        self.follow();
        let Some(device) = &self.device else {
            return self.silent.buffered();
        };
        let playing = (0..PIECES).filter(|piece| !device.is_free(*piece));
        let playing: usize = playing.map(|piece| self.given[piece]).sum();
        playing + self.waiting.len() / self.channels
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A device that keeps what it gets, and which of its pieces are free.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<(Vec<f32>, [bool; PIECES])>>);

    impl Device for Fake {
        fn is_free(&self, piece: usize) -> bool {
            !self.0.lock().unwrap().1[piece]
        }

        fn play(&mut self, piece: usize, samples: &[f32]) -> bool {
            let mut own = self.0.lock().unwrap();
            own.0.extend(samples);
            own.1[piece] = true;
            own.0.len() < 5000
        }
    }

    /// Samples come in order, wait while no piece is free, and are counted.
    #[test]
    fn plays_in_order() {
        let fake = Fake::default();
        let mut speaker = Speaker::new(1000, 2, fake.clone());
        let left: Vec<f32> = (0..100).map(|at| at as f32).collect();
        speaker.write(&[&left, &left]);
        assert_eq!(speaker.buffered(), 100);
        assert_eq!(fake.0.lock().unwrap().0.len(), PIECES * 10 * 2);
        fake.0.lock().unwrap().1 = [false; PIECES];
        assert_eq!(speaker.buffered(), 100 - PIECES * 10);
        let all = fake.0.lock().unwrap().0.clone();
        let wanted: Vec<f32> = left.iter().flat_map(|own| [*own, *own]).collect();
        assert_eq!(all, wanted);
    }

    /// A device that fails leaves a clock behind.
    #[test]
    fn goes_on_without_a_device() {
        let mut speaker = Speaker::new(1_000_000, 1, Fake::default());
        speaker.write(&[&[0.5; 10_000]]);
        assert!(speaker.device.is_none());
        speaker.write(&[&[0.5; 1_000_000]]);
        assert!(speaker.buffered() > 0);
    }
}
