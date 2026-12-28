//! Reads and writes containers of sound and moving pictures: MP4, WebM, Ogg, WAVE, FLAC,
//! MP3, ADTS and MPEG transport streams, whole or piece by piece, and finds the
//! decoders for them.
//!
//! - [`Movie`] reads a file for a media element, also while it still grows.
//! - [`Parser`] reads the byte streams of Media Source.
//! - [`Kind`] tells which MIME types can be played.
//! - [`playlist`] reads the lists of HTTP Live Streaming, and [`decrypt`] what
//!   they name if it is encrypted.
//! - [`write`] makes files of packets.

mod cipher;
mod codec;
mod file;
mod flac;
mod movie;
mod mp4;
mod mpeg;
mod ogg;
mod open;
mod parser;
pub mod playlist;
mod scan;
mod size;
mod transport;
mod types;
mod wave;
mod webm;
pub mod write;

use std::ops::Range;
use std::sync::Arc;

pub use cipher::decrypt;
pub use codec::adts;
pub use movie::{Movie, Next, Place, Reach};
pub use open::{MOST_SAMPLES, open_audio, open_video, sound, trim};
pub use parser::{Event, Parser};
pub use types::{Answer, Kind, codec_of};

/// Why a file cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

/// Bytes that are shared: the bytes and which of them are meant.
pub type Piece = (Arc<[u8]>, Range<usize>);

/// How a track is compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// AV1.
    Av1,
    /// VP9.
    Vp9,
    /// VP8.
    Vp8,
    /// H.264.
    H264,
    /// AAC.
    Aac,
    /// MP3.
    Mp3,
    /// Opus.
    Opus,
    /// Vorbis.
    Vorbis,
    /// FLAC.
    Flac,
    /// Samples as they are.
    Pcm(Sample),
}

/// How samples that are not compressed are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// Whole numbers without a sign of 8 bits.
    U8,
    /// Whole numbers of 16 bits, lowest byte first.
    I16,
    /// Whole numbers of 24 bits, lowest byte first.
    I24,
    /// Whole numbers of 32 bits, lowest byte first.
    I32,
    /// Fractions of 32 bits, lowest byte first.
    F32,
    /// Fractions of 64 bits, lowest byte first.
    F64,
    /// A-law.
    ALaw,
    /// mu-law.
    MuLaw,
}

/// What a track holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Content {
    /// Moving pictures.
    Video {
        /// The width at which they are shown, after they are turned.
        width: u32,
        /// The height at which they are shown, after they are turned.
        height: u32,
        /// By how many quarters they are turned to the right.
        turns: u8,
        /// What the container says about their colours, which goes before what
        /// the pictures say themselves as far as it is known.
        meaning: video::Meaning,
    },
    /// Sound.
    Audio {
        /// Samples in a second.
        rate: u32,
        /// How many channels there are.
        channels: u16,
    },
}

/// A track of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// Its number in the file.
    pub id: u32,
    /// How it is compressed.
    pub codec: Codec,
    /// What the decoder has to know first, as the container keeps it: the
    /// content of `avcC`, `av1C`, `esds` down to the AudioSpecificConfig,
    /// `OpusHead`, the headers of Vorbis in Xiph lacing, or STREAMINFO.
    pub setup: Vec<u8>,
    /// What it holds.
    pub content: Content,
    /// Its language, or nothing.
    pub language: String,
    /// Its name, or nothing.
    pub label: String,
    /// Whether it is one of those to play when nobody chooses.
    pub is_default: bool,
    /// How long the sound is that the decoder needs before the first that is
    /// heard, in samples. [`Packet::cut`] already leaves it out.
    pub skip: u32,
    /// How long before a place the decoder has to begin after a jump to it, in
    /// microseconds.
    pub warmup: i64,
}

impl Track {
    /// Returns the width and height of its pictures as they are compressed, if
    /// its setup says it.
    pub fn coded_size(&self) -> Option<(u32, u32)> {
        size::of_setup(self.codec, &self.setup)
    }
}

/// A compressed piece of a track. Times are in microseconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The number of its track.
    pub track: u32,
    /// The file and where the piece lies in it.
    pub data: Piece,
    /// When it is shown or heard. Sound before the start has times below 0 and
    /// is cut away.
    pub time: i64,
    /// When it has to be decoded.
    pub order: i64,
    /// How long it lasts without what is cut from its end, or 0 if nobody
    /// knows. [`Parser`] does not take off what is cut.
    pub duration: i64,
    /// Whether it can be decoded without others.
    pub is_key: bool,
    /// Whether it is decoded only because others need it, and never shown or
    /// heard itself.
    pub is_hidden: bool,
    /// How many samples of its sound are not heard at the start and at the end.
    pub cut: (u32, u32),
    /// A picture of how opaque the picture is, compressed in the same way.
    pub alpha: Option<Piece>,
    /// What takes the place of [`Track::setup`] from here on: a new decoder is
    /// needed.
    pub setup: Option<Arc<[u8]>>,
}

impl Packet {
    /// Returns the compressed bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.data.0[self.data.1.clone()]
    }

    /// Returns the width and height of the picture as it is compressed, if it
    /// is one of a track that says so here.
    pub fn picture_size(&self, track: &Track) -> Option<(u32, u32)> {
        match &self.setup {
            Some(setup) => size::of_setup(track.codec, setup),
            None if track.codec == Codec::H264 && track.setup.is_empty() => {
                self.is_key.then(|| size::of_units(self.bytes()))?
            }
            None => size::of_key(track.codec, self.bytes()),
        }
    }
}
