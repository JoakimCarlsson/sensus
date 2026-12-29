//! Doubles the rate of an element with spectral band replication, and makes two
//! channels of one with parametric stereo.

use super::bits::Bits;
use super::qmf::{Joined, Subbands};
use super::render::{Banks, Voice};
use super::replica::Replica;
use super::widen::Widener;

/// The second channel that is made of the first.
struct Wide {
    /// What makes it.
    widener: Widener,
    /// Its subbands.
    subbands: Subbands,
    /// What its synthesis needs of the frames before.
    joined: Joined,
}

/// What an element needs beside the core.
pub(crate) struct Upper {
    /// What the stream says about high subbands.
    replica: Replica,
    /// The high subbands of each channel of the core.
    voices: Vec<Voice>,
    /// The second channel, if it is made.
    wide: Option<Wide>,
    /// The samples of each channel of a frame.
    pub outputs: Vec<Vec<f32>>,
}

impl Upper {
    /// Starts an element of a number of channels, for a rate and a number of
    /// lines of the core.
    pub fn new(rate: u32, lines: usize, count: usize, widened: bool, banks: &Banks) -> Self {
        let wide = widened.then(|| Wide {
            widener: Widener::new(),
            subbands: Subbands::new(lines / 32),
            joined: banks.synthesis.silence(),
        });
        let outputs = count + usize::from(widened);
        Self {
            replica: Replica::new(2 * rate, lines / 64),
            voices: (0..count).map(|_| Voice::new(lines, banks)).collect(),
            wide,
            outputs: vec![vec![0.0; lines / 32 * banks.synthesis.size()]; outputs],
        }
    }

    /// Forgets what was said about the last frame.
    pub fn start(&mut self) {
        self.replica.active = false;
    }

    /// Reads what a frame says, from behind its kind on. Errors are not
    /// reported, as the core can be heard without it.
    pub fn read(&mut self, bits: &mut Bits, checked: bool, end: usize) {
        let pair = self.voices.len() == 2;
        let widened = self.replica.read(bits, pair, checked);
        if bits.at() > end {
            self.replica.forget();
            return;
        }
        if let (Ok(true), Some(wide)) = (widened, &mut self.wide) {
            let times = self.voices[0].times();
            wide.widener.read(bits, times, end);
        }
    }

    /// Turns the samples of the core of a channel into those of the output.
    pub fn run(&mut self, channel: usize, samples: &[f32], banks: &mut Banks) {
        let voice = &mut self.voices[channel];
        let times = voice.times();
        voice.run(samples, banks, self.replica.detail(channel));
        let Banks {
            synthesis, mixed, ..
        } = banks;
        if let Some(wide) = &mut self.wide {
            voice.look_ahead(mixed);
            wide.widener
                .run(mixed, &mut wide.subbands, times, voice.top());
            synthesis.run_all(&mut wide.joined, &wide.subbands, &mut self.outputs[1]);
        }
        synthesis.run_all(&mut voice.joined, mixed, &mut self.outputs[channel]);
    }
}
