//! Decodes sound: AAC, MP3, Opus, Vorbis, FLAC and plain samples.

pub mod aac;
pub mod flac;
pub mod fourier;
pub mod graph;
pub mod mp3;
pub mod opus;
#[cfg(target_os = "linux")]
#[path = "pulse.rs"]
pub mod output;
#[cfg(target_os = "macos")]
#[path = "queue.rs"]
pub mod output;
#[cfg(windows)]
#[path = "wave.rs"]
pub mod output;
pub mod pcm;
#[cfg(not(target_os = "linux"))]
mod pieces;
pub mod resample;
pub mod sink;
pub mod stretch;
pub mod vorbis;

/// Why data cannot be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

/// Sound, with a list of samples from -1 to 1 for each channel. Channels are
/// in the order of WAVE files: left, right, center, low, back left, back right,
/// side left, side right, as far as there are any.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sound {
    /// Samples in a second.
    pub rate: u32,
    /// The samples of each channel, all of the same length.
    pub channels: Vec<Vec<f32>>,
}

impl Sound {
    /// Returns how many samples each channel has.
    pub fn len(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    /// Reports whether there are no samples.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Decodes the packets of one track.
pub trait Decode: Send {
    /// Decodes a packet and adds its samples to `out`, whose rate and channels
    /// are set if it is empty. Samples that only warm the decoder up are not
    /// added when the packets themselves say so; what containers say about the
    /// start and the end is left to the caller.
    ///
    /// # Errors
    ///
    /// Fails when the packet is broken. The next one can be decoded all the
    /// same.
    fn decode(&mut self, data: &[u8], out: &mut Sound) -> Result<(), Broken>;

    /// Forgets what came before, as before a jump.
    fn reset(&mut self);
}
