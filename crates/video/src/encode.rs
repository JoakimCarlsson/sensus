//! What encoders of moving pictures share.

pub(crate) mod forward;
pub(crate) mod measure;
pub(crate) mod picture;
pub(crate) mod rate;
pub(crate) mod search;

use crate::{Broken, Frame, av1, h264, vp8, vp9};
use std::sync::Arc;

/// A format pictures can be encoded to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// AV1, as units of time without a delimiter.
    Av1,
    /// H.264, as units with their length in four bytes in front.
    H264,
    /// VP8.
    Vp8,
    /// VP9.
    Vp9,
}

/// How the number of bits is chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    /// About so many bits a second, over all pictures.
    Even(u64),
    /// About so many bits a second, more for pictures that need them.
    Varied(u64),
    /// The quantizer of each picture is given, in the numbers of the format.
    Quantizer,
}

/// What an encoder is told before the first picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// How many pictures a second there are, about; 0 if their times tell.
    pub frames: f64,
    /// How the number of bits is chosen.
    pub rate: Rate,
    /// The profile, in the numbers of the format.
    pub profile: u8,
    /// The level, in the numbers of the format; 0 to choose one.
    pub level: u8,
    /// The bits of a sample.
    pub depth: u8,
    /// How many layers of time there are, from 1 to 3.
    pub layers: u8,
    /// Whether each picture is to be done soon rather than well.
    pub is_live: bool,
}

/// What one picture is told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Order {
    /// Whether it has to be a key frame.
    pub is_key: bool,
    /// The quantizer, for [`Rate::Quantizer`].
    pub quantizer: Option<u8>,
}

/// An encoded picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The bytes.
    pub data: Vec<u8>,
    /// When it is shown, in microseconds.
    pub time: i64,
    /// Whether decoding can start with it.
    pub is_key: bool,
    /// The layer of time it belongs to.
    pub layer: u8,
}

/// Encodes pictures of one size.
pub trait Encode: Send {
    /// Encodes a picture and adds the packets that are ready.
    ///
    /// # Errors
    ///
    /// Fails when the picture does not have the size, depth or layout the
    /// encoder was made for.
    fn encode(&mut self, frame: &Frame, order: Order, out: &mut Vec<Packet>) -> Result<(), Broken>;

    /// Adds the packets that still wait for others.
    fn flush(&mut self, out: &mut Vec<Packet>);

    /// Returns what a decoder has to know before the first packet, as files
    /// keep it (`avcC`, `av1C`, `vpcC`); empty if there is nothing.
    fn setup(&self) -> Vec<u8>;

    /// Changes how the number of bits is chosen and how many pictures a second
    /// there are, from the next picture on. All else in the settings must be as
    /// it was.
    fn retune(&mut self, settings: &Settings);

    /// Returns the last picture as a decoder shows it, if there was one.
    fn made(&self) -> Option<Arc<Frame>>;
}

/// Returns on how many threads a picture of so many pixels is encoded.
pub(crate) fn threads(pixels: usize) -> usize {
    let most = std::thread::available_parallelism().map_or(1, usize::from);
    most.min(4).min(1 + pixels / 60_000)
}

/// Makes an encoder, or nothing if there is none for these settings.
pub fn encoder(kind: Kind, settings: &Settings) -> Option<Box<dyn Encode>> {
    match kind {
        Kind::Vp8 => Some(Box::new(vp8::Encoder::new(settings)?)),
        Kind::H264 => Some(Box::new(h264::Encoder::new(settings)?)),
        Kind::Vp9 => vp9::encoder(settings),
        Kind::Av1 => Some(Box::new(av1::Encoder::new(settings)?)),
    }
}
