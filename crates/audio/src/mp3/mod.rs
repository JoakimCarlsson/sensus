//! MPEG audio, layers I to III of ISO/IEC 11172-3 and 13818-3, with the lower
//! rates that go by the name of MPEG 2.5.

mod bank;
mod lines;
mod plain;
mod tables;

use crate::{Broken, Decode, Sound};
use bank::{Bank, Slot};
use lines::Granules;

/// What the start of a frame says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The layer, from 1 to 3.
    pub layer: u32,
    /// Samples in a second.
    pub rate: u32,
    /// How many channels there are.
    pub channels: usize,
    /// How many samples of each channel the frame holds.
    pub samples: usize,
    /// Thousands of bits in a second, or 0 when the format is free.
    pub speed: u32,
    /// How many bytes the frame has, header included, or 0 when the format is
    /// free, for which there is [`free_length`].
    pub length: usize,
    /// The place of the rate among 44.1, 48 and 32 kHz, their halves and their
    /// quarters.
    place: usize,
    /// Whether a sum for checking follows the header.
    checked: bool,
    /// Whether the frame is a slot longer than others.
    padded: bool,
    /// What the two channels have in common, if they are coded jointly.
    joint: Option<u8>,
}

impl Header {
    /// Reads the first four bytes of a frame. There is nothing when they are
    /// not a header.
    pub fn read(data: &[u8]) -> Option<Self> {
        /// The speeds of the layers at full rates, then of layer I and of the
        /// others at lower rates.
        const SPEEDS: [[u16; 15]; 5] = [
            [
                0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
            ],
            [
                0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
            ],
            [
                0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ],
            [
                0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
            ],
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
        ];
        let &[sync, kind, speed, mode] = data.first_chunk()?;
        let half = match kind >> 3 & 3 {
            0 => 2,
            2 => 1,
            3 => 0,
            _ => return None,
        };
        let layer = 4 - u32::from(kind >> 1 & 3);
        let place = usize::from(speed >> 2 & 3);
        if sync != 0xff || kind < 0xe0 || layer == 4 || place == 3 {
            return None;
        }
        let rate = [44100, 48000, 32000][place] >> half;
        let row = match (half, layer) {
            (0, _) => layer as usize - 1,
            (_, 1) => 3,
            _ => 4,
        };
        let padded = speed & 2 != 0;
        let speed = u32::from(*SPEEDS[row].get(usize::from(speed >> 4))?);
        let (samples, slot) = match layer {
            1 => (384, 4),
            3 if half > 0 => (576, 1),
            _ => (1152, 1),
        };
        let slots = samples / 8 / slot * speed * 1000 / rate + u32::from(padded);
        Some(Self {
            layer,
            rate,
            channels: if mode >> 6 == 3 { 1 } else { 2 },
            samples: samples as usize,
            speed,
            length: if speed == 0 {
                0
            } else {
                (slots * slot) as usize
            },
            place: place + 3 * half,
            checked: kind & 1 == 0,
            padded,
            joint: (mode >> 6 == 1).then_some(mode >> 4 & 3),
        })
    }

    /// Reports whether the rate is one of the lower ones, of which layer III
    /// has shorter frames.
    fn low(&self) -> bool {
        self.place >= 3
    }

    /// Returns how many bytes padding adds.
    fn padding(&self) -> usize {
        match (self.padded, self.layer) {
            (false, _) => 0,
            (true, 1) => 4,
            (true, _) => 1,
        }
    }

    /// Reports whether another frame can be of the same stream of free format.
    fn like(&self, other: &Self) -> bool {
        other.speed == 0
            && (self.layer, self.place, self.channels) == (other.layer, other.place, other.channels)
    }
}

/// Finds how long the frame of free format is that `data` starts with, by
/// looking for the two that follow. There is nothing when `data` has none, as at
/// the end of a file, where frames are as long as those before.
pub fn free_length(data: &[u8]) -> Option<usize> {
    /// No frame is longer.
    const LONGEST: usize = 8192;
    let first = Header::read(data)?;
    let next = |at: usize| Header::read(data.get(at..)?).filter(|header| first.like(header));
    (24..data.len().min(LONGEST)).find(|&length| {
        next(length).is_some_and(|second| {
            let after = 2 * length - first.padding() + second.padding();
            after + 4 > data.len() || next(after).is_some()
        })
    })
}

/// Decodes the frames of MPEG audio, each of which is a packet from its header
/// on.
///
/// Sums for checking are not looked at, as in browsers. The first samples of a
/// stream only warm the filters up; how many there are is for the container to
/// say.
pub struct Decoder {
    /// The filter bank of each channel.
    banks: [Bank; 2],
    /// What layer III keeps between frames.
    granules: Granules,
    /// The subbands of each channel of a frame.
    slots: [Vec<Slot>; 2],
    /// The samples of a channel.
    samples: Vec<f32>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// Starts to decode.
    pub fn new() -> Self {
        Self {
            banks: [Bank::new(), Bank::new()],
            granules: Granules::new(),
            slots: [Vec::new(), Vec::new()],
            samples: Vec::new(),
        }
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], out: &mut Sound) -> Result<(), Broken> {
        let header = Header::read(data).ok_or(Broken("no header of a frame"))?;
        let body = &data[4..];
        let body = match header.length {
            0 => body,
            length => &body[..body.len().min(length - 4)],
        };
        let body = body.get(2 * usize::from(header.checked)..);
        let body = body.ok_or(Broken("frame cut short"))?;
        for slots in &mut self.slots {
            slots.clear();
            slots.resize(header.samples / 32, [0.0; 32]);
        }
        match header.layer {
            1 => plain::read_first(body, &header, &mut self.slots),
            2 => plain::read_second(body, &header, &mut self.slots),
            _ => self.granules.read(body, &header, &mut self.slots)?,
        }
        if out.is_empty() {
            out.rate = header.rate;
            out.channels = vec![Vec::new(); header.channels];
        }
        for (at, (bank, slots)) in self.banks.iter_mut().zip(&self.slots).enumerate() {
            if at < header.channels {
                self.samples.clear();
                bank.run(slots, &mut self.samples);
            }
            if let Some(channel) = out.channels.get_mut(at) {
                channel.extend_from_slice(&self.samples);
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        *self = Self::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Headers say what the standard says.
    #[test]
    fn headers() {
        let header = Header::read(&[0xff, 0xfb, 0x92, 0x40]).unwrap();
        assert_eq!((header.layer, header.rate, header.channels), (3, 44100, 2));
        assert_eq!(
            (header.samples, header.speed, header.length),
            (1152, 128, 418)
        );
        let header = Header::read(&[0xff, 0xe3, 0x18, 0xc0]).unwrap();
        assert_eq!((header.rate, header.channels), (8000, 1));
        assert_eq!((header.samples, header.length), (576, 72));
        let header = Header::read(&[0xff, 0xff, 0x10, 0x00]).unwrap();
        assert_eq!((header.layer, header.samples, header.length), (1, 384, 32));
        assert!(Header::read(&[0xff, 0xfb, 0xf0, 0x00]).is_none());
        assert!(Header::read(&[0xff, 0xfb, 0x9c, 0x00]).is_none());
        assert!(Header::read(&[0xff, 0xf9, 0x90, 0x00]).is_none());
        assert!(Header::read(&[0xff, 0xfb, 0x90]).is_none());
    }

    /// Frames of free format are measured by those that follow.
    #[test]
    fn free() {
        let mut data = Vec::new();
        for padding in [0, 1, 0] {
            data.extend([0xff, 0xfb, padding << 1, 0]);
            data.resize(data.len() + 96 + usize::from(padding), 0);
        }
        assert_eq!(free_length(&data), Some(100));
        assert_eq!(free_length(&data[100..]), Some(101));
        assert_eq!(free_length(&data[201..]), None);
    }

    /// Frames without any sound give silence, and broken ones are refused.
    #[test]
    fn silence() {
        let mut decoder = Decoder::new();
        let mut sound = Sound::default();
        let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
        frame.resize(417, 0);
        decoder.decode(&frame, &mut sound).unwrap();
        assert_eq!(
            (sound.rate, sound.channels.len(), sound.len()),
            (44100, 2, 1152)
        );
        assert!(sound.channels.iter().flatten().all(|&sample| sample == 0.0));
        assert!(decoder.decode(&frame[..20], &mut sound).is_err());
        assert!(decoder.decode(&frame[1..], &mut sound).is_err());
        assert_eq!(sound.len(), 1152);
    }
}
