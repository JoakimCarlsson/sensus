//! Encodes sound of any rate that comes in pieces of any length.

use super::RATE;
use super::encode::{Encoder, Settings};
use crate::resample::Resampler;

/// An encoded packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The bytes.
    pub data: Vec<u8>,
    /// How many samples at 48 kHz came before it since the start or the last
    /// [`Pieces::finish`].
    pub start: u64,
    /// How many of its samples at 48 kHz are only there to fill it up.
    pub excess: u32,
}

/// Encodes the sound of one track.
pub struct Pieces {
    /// How sound is encoded.
    settings: Settings,
    /// Encodes what has the right rate and length.
    encoder: Encoder,
    /// Changes the rate, if it is another one.
    resampler: Option<Resampler>,
    /// The samples of each channel that do not fill a packet yet.
    waiting: Vec<Vec<f32>>,
    /// How many samples of each channel went into packets.
    start: u64,
}

impl Pieces {
    /// Starts to encode.
    ///
    /// # Panics
    ///
    /// Panics when the rate of the settings is 0.
    pub fn new(settings: Settings) -> Pieces {
        let (rate, channels) = (settings.rate, settings.channels);
        Pieces {
            settings,
            encoder: Encoder::new(settings),
            resampler: (rate != RATE).then(|| Resampler::new(rate, RATE, channels)),
            waiting: vec![Vec::new(); channels],
            start: 0,
        }
    }

    /// Takes samples of each channel, as many of each, and adds the packets they
    /// fill.
    ///
    /// # Panics
    ///
    /// Panics when there are fewer channels than the settings say.
    pub fn push(&mut self, channels: &[impl AsRef<[f32]>], out: &mut Vec<Packet>) {
        match &mut self.resampler {
            Some(resampler) => resampler.push(channels, &mut self.waiting),
            None => {
                for (waiting, own) in self.waiting.iter_mut().zip(channels) {
                    waiting.extend_from_slice(own.as_ref());
                }
            }
        }
        self.run(out);
    }

    /// Adds the packets with what is left, after which a decoder has all samples
    /// though it lags behind.
    pub fn finish(&mut self, out: &mut Vec<Packet>) {
        if let Some(resampler) = &mut self.resampler {
            resampler.finish(&mut self.waiting);
        }
        let left = self.waiting[0].len();
        if self.start + left as u64 > 0 {
            let whole = left + self.settings.skip();
            let filled = whole.next_multiple_of(self.settings.samples);
            for waiting in &mut self.waiting {
                waiting.resize(filled, 0.0);
            }
            let before = out.len();
            self.run(out);
            if let Some(last) = out[before..].last_mut() {
                last.excess = (filled - whole) as u32;
            }
        }
        self.start = 0;
    }

    /// Encodes all packets that are full.
    fn run(&mut self, out: &mut Vec<Packet>) {
        let size = self.settings.samples;
        let count = self.waiting[0].len() / size;
        for n in 0..count {
            let part = n * size..(n + 1) * size;
            let input: Vec<&[f32]> = self.waiting.iter().map(|own| &own[part.clone()]).collect();
            if let Some(data) = self.encoder.encode(&input) {
                out.push(Packet {
                    data,
                    start: self.start,
                    excess: 0,
                });
            }
            self.start += size as u64;
        }
        for waiting in &mut self.waiting {
            waiting.drain(..count * size);
        }
    }
}
