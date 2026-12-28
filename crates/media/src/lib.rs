//! Reads containers of sound and moving pictures: MP4, WebM, Ogg, WAVE, FLAC,
//! MP3 and ADTS, whole or piece by piece, and finds the decoders for them.

use std::sync::Arc;

/// Why a file cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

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
    /// MPEG audio of any layer.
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
    Alaw,
    /// mu-law.
    Mulaw,
}

/// What a track holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Content {
    /// Moving pictures.
    Video {
        /// The width at which they are shown.
        width: u32,
        /// The height at which they are shown.
        height: u32,
        /// By how many quarters they are turned to the right.
        turns: u8,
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
    /// How long the sound is that the decoder needs before the first that is
    /// heard, in samples.
    pub skip: u32,
}

/// A compressed piece of a track. Times are in microseconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The number of its track.
    pub track: u32,
    /// The file and where the piece lies in it.
    pub data: (Arc<[u8]>, std::ops::Range<usize>),
    /// When it is shown or heard.
    pub time: i64,
    /// When it has to be decoded.
    pub order: i64,
    /// How long it lasts, or 0 if nobody knows.
    pub duration: i64,
    /// Whether it can be decoded without others.
    pub is_key: bool,
}
