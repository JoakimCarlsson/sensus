//! Where sound goes in the end.

use std::sync::Arc;
use std::time::Instant;

/// Something that plays sound. What is written is played in order at the pace of
/// a clock; whoever writes keeps some samples waiting in it.
pub trait Sink: Send {
    /// Returns how many samples it plays in a second.
    fn rate(&self) -> u32;

    /// Returns how many channels it takes.
    fn channels(&self) -> usize;

    /// Takes samples to be played after those before: for each channel a list
    /// of the same length. Channels that are missing are silent.
    fn write(&mut self, channels: &[&[f32]]);

    /// Returns how many samples of each channel were not played yet.
    fn buffered(&mut self) -> usize;
}

/// Makes a sink for a rate and a number of channels, which it must take.
pub type MakeSink = Arc<dyn Fn(u32, usize) -> Box<dyn Sink> + Send + Sync>;

/// Plays nothing, but takes as long as if it did.
pub struct Silent {
    /// Samples in a second.
    rate: u32,
    /// The number of channels.
    channels: usize,
    /// When the first sample was written after there were none left.
    since: Option<Instant>,
    /// How many were written since then.
    written: u64,
}

impl Silent {
    /// Makes one for a rate and a number of channels.
    pub fn new(rate: u32, channels: usize) -> Silent {
        Silent {
            rate,
            channels,
            since: None,
            written: 0,
        }
    }
}

impl Sink for Silent {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn write(&mut self, channels: &[&[f32]]) {
        self.since.get_or_insert_with(Instant::now);
        self.written += channels.first().map_or(0, |own| own.len() as u64);
    }

    fn buffered(&mut self) -> usize {
        let Some(since) = self.since else { return 0 };
        let played = since.elapsed().as_secs_f64() * f64::from(self.rate);
        let left = self.written.saturating_sub(played as u64);
        if left == 0 {
            (self.since, self.written) = (None, 0);
        }
        left as usize
    }
}
