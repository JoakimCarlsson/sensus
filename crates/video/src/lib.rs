//! Decodes and encodes moving pictures: AV1, VP9, VP8 and H.264.

/// Computes with the wide instructions of the processor where it has them, and
/// in another way elsewhere: `either!(wide, plain)`.
#[cfg(target_arch = "x86_64")]
macro_rules! either {
    ($wide:expr, $plain:expr) => {
        if crate::vp8::sample::has_wide() {
            $wide
        } else {
            $plain
        }
    };
}

/// Computes without wide instructions, which other processors are not asked for.
#[cfg(not(target_arch = "x86_64"))]
macro_rules! either {
    ($wide:expr, $plain:expr) => {
        $plain
    };
}

pub mod av1;
mod color;
mod crew;
pub mod encode;
pub mod h264;
mod help;
mod light;
pub mod vp8;
pub mod vp9;
mod wide;

pub use light::{Colours, Depths, Shades, finish_deep, nearest_half};
use wide::wide;

use std::sync::{Arc, OnceLock};

/// Returns how many threads could run at once when this was asked first.
pub fn processors() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| std::thread::available_parallelism().map_or(1, usize::from))
}

/// Why data cannot be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

/// How many colour samples there are for those of brightness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Brightness only.
    Gray,
    /// One colour sample for two by two pixels.
    Half,
    /// One colour sample for two pixels in a row.
    HalfWide,
    /// A colour sample for each pixel.
    Full,
}

impl Layout {
    /// Returns by how many bits places in the colour planes are smaller, to
    /// the right and down.
    pub fn shifts(self) -> (u32, u32) {
        match self {
            Layout::Gray | Layout::Half => (1, 1),
            Layout::HalfWide => (1, 0),
            Layout::Full => (0, 0),
        }
    }
}

/// The samples of a plane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Samples {
    /// Samples of 8 bits.
    Bytes(Vec<u8>),
    /// Samples of more bits, in the low ones.
    Words(Vec<u16>),
}

/// Samples in rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    /// The samples. The first is the one of the first pixel that is shown.
    pub samples: Samples,
    /// How many samples lie between the starts of two rows.
    pub stride: usize,
}

/// What samples mean as colours, numbered as in ISO/IEC 23091-2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meaning {
    /// The colours that are mixed; 2 stands for unknown.
    pub primaries: u8,
    /// How light grows with samples; 2 stands for unknown.
    pub transfer: u8,
    /// How brightness and colour are made of red, green and blue; 2 stands
    /// for unknown and 0 for planes that are green, blue and red themselves.
    pub matrix: u8,
    /// Whether samples use all their numbers rather than 16 to 235.
    pub is_full: bool,
}

impl Meaning {
    /// What is known about samples nothing is said about.
    pub const UNKNOWN: Meaning = Meaning {
        primaries: 2,
        transfer: 2,
        matrix: 2,
        is_full: false,
    };
}

/// A decoded picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Pixels in a row that are shown.
    pub width: u32,
    /// Rows that are shown.
    pub height: u32,
    /// The bits of a sample.
    pub depth: u8,
    /// How many colour samples there are.
    pub layout: Layout,
    /// What the samples mean.
    pub meaning: Meaning,
    /// Brightness, blue and red; only the first for [`Layout::Gray`].
    pub planes: Vec<Plane>,
    /// When it is shown, in microseconds.
    pub time: i64,
}

/// Decodes the packets of one track.
pub trait Decode: Send {
    /// Decodes a packet that is shown at `time` and adds the pictures that are
    /// ready to be shown, in the order in which they are shown.
    ///
    /// # Errors
    ///
    /// Fails when the packet is broken. The next key frame can be decoded all
    /// the same.
    fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken>;

    /// Reports whether the last packet was broken though it could be decoded, so
    /// that a part of a picture or all of it is made up.
    fn was_damaged(&self) -> bool {
        false
    }

    /// Lets the decoder begin with up to so many packets before the first of them
    /// is done; without this it is none. Pictures then come out up to that many
    /// packets later, and so do errors: a call of [`Decode::decode`] fails when
    /// the last packet that is no longer behind is broken.
    fn work_ahead(&mut self, packets: usize) {
        let _ = packets;
    }

    /// Waits for the first packet that is behind, if there is one, and adds its
    /// pictures that are ready.
    ///
    /// # Errors
    ///
    /// Fails when the packet is broken.
    fn settle(&mut self, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        let _ = out;
        Ok(())
    }

    /// Returns how many packets were given to the decoder but are not done.
    fn behind(&self) -> usize {
        0
    }

    /// Adds the pictures that still wait for others.
    fn flush(&mut self, out: &mut Vec<Arc<Frame>>);

    /// Forgets all that was decoded, as before a jump to a key frame.
    fn reset(&mut self);
}
