//! What a packet says about itself and the frames in it, section 3 of RFC 6716.

use crate::Broken;

/// The most bytes of a frame.
const LARGEST: usize = 1275;

/// The most samples of a packet at 48 kHz.
pub const LONGEST: usize = 5760;

/// Which layers code a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Only the speech layer.
    Speech,
    /// The speech layer with the transform layer above 8 kHz.
    Hybrid,
    /// Only the transform layer.
    Transform,
}

/// What the first byte of a packet says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// The layers in use.
    pub mode: Mode,
    /// The thousands of samples in a second the speech layer runs at.
    pub speech_rate: usize,
    /// How many bands the transform layer has.
    pub bands: usize,
    /// The samples of a frame at 48 kHz.
    pub samples: usize,
    /// How many channels are coded.
    pub channels: usize,
}

impl Config {
    /// Returns the first byte of a packet with one frame.
    fn byte(&self) -> u8 {
        let number = match self.mode {
            Mode::Speech => {
                (self.speech_rate - 8)
                    + (self.samples / 480).ilog2() as usize
                    + usize::from(self.samples == 2880)
            }
            Mode::Hybrid => 12 + 2 * usize::from(self.bands == 21) + self.samples / 960,
            Mode::Transform => {
                let bandwidth = match self.bands {
                    13 => 0,
                    17 => 1,
                    19 => 2,
                    _ => 3,
                };
                16 + 4 * bandwidth + (self.samples / 120).ilog2() as usize
            }
        };
        (number << 3 | (self.channels - 1) << 2) as u8
    }

    /// Reads the first byte of a packet.
    fn new(byte: u8) -> Self {
        let number = usize::from(byte >> 3);
        let (mode, speech_rate, bands, samples) = match number {
            0..12 => (
                Mode::Speech,
                [8, 12, 16][number / 4],
                [13, 17, 17][number / 4],
                [480, 960, 1920, 2880][number % 4],
            ),
            12..16 => (
                Mode::Hybrid,
                16,
                [19, 21][(number - 12) / 2],
                480 << (number % 2),
            ),
            _ => (
                Mode::Transform,
                16,
                [13, 17, 19, 21][(number - 16) / 4],
                120 << (number % 4),
            ),
        };
        Config {
            mode,
            speech_rate,
            bands,
            samples,
            channels: usize::from(byte >> 2 & 1) + 1,
        }
    }
}

/// Puts frames of one kind into a packet.
pub fn pack(config: Config, frames: &[Vec<u8>]) -> Vec<u8> {
    let is_even = frames.windows(2).all(|pair| pair[0].len() == pair[1].len());
    let size = frames.iter().map(|frame| frame.len() + 2).sum::<usize>() + 2;
    let mut packet = Vec::with_capacity(size);
    let kind = match (frames.len(), is_even) {
        (1, _) => 0,
        (2, true) => 1,
        (2, false) => 2,
        _ => 3,
    };
    packet.push(config.byte() | kind);
    if kind == 3 {
        packet.push(frames.len() as u8 | if is_even { 0 } else { 0x80 });
    }
    if !is_even {
        for frame in &frames[..frames.len() - 1] {
            match frame.len() {
                size @ ..252 => packet.push(size as u8),
                size => {
                    let first = 252 + size % 4;
                    packet.extend([first as u8, ((size - first) / 4) as u8]);
                }
            }
        }
    }
    packet.extend(frames.iter().flatten());
    packet
}

/// Makes a packet as long as asked with bytes that say nothing.
pub fn pad(packet: &mut Vec<u8>, bytes: usize) {
    let Some(missing) = bytes.checked_sub(packet.len()).filter(|&more| more > 0) else {
        return;
    };
    let kind = packet[0] & 3;
    let start = match kind {
        3 => 2,
        _ => {
            let count = [1, 2, 0x82][usize::from(kind)];
            packet[0] |= 3;
            packet.insert(1, count);
            2
        }
    };
    let missing = missing - usize::from(kind != 3);
    if missing == 0 {
        return;
    }
    packet[1] |= 0x40;
    let sizes = (missing - 1) / 255;
    let rest = (missing - 1 - sizes * 255) as u8;
    let sizes = std::iter::repeat_n(255, sizes).chain([rest]);
    packet.splice(start..start, sizes);
    packet.resize(bytes, 0);
}

/// The frames of a packet.
#[derive(Clone, Debug)]
pub struct Packet<'a> {
    /// What all frames have in common.
    pub config: Config,
    /// The frames; an empty one was not sent.
    frames: [&'a [u8]; 48],
    /// How many frames there are.
    count: usize,
}

/// Takes the length of a frame off the front.
///
/// # Errors
///
/// Fails when the length is cut off or larger than what follows it.
fn length(data: &mut &[u8]) -> Result<usize, Broken> {
    let (length, rest) = match *data {
        [first, ..] if *first < 252 => (usize::from(*first), 1),
        [first, second, ..] => (usize::from(*first) + 4 * usize::from(*second), 2),
        _ => return Err(Broken("Opus packet ends in a length")),
    };
    *data = &data[rest..];
    if length > data.len() {
        return Err(Broken("Opus frame is longer than its packet"));
    }
    Ok(length)
}

impl<'a> Packet<'a> {
    /// Reads a packet from the front of `data`. All of it is the packet, unless
    /// the packet tells its own length, as all but the last of several streams
    /// do.
    ///
    /// # Errors
    ///
    /// Fails when the packet breaks one of the rules of the format.
    pub fn take(data: &mut &'a [u8], tells_length: bool) -> Result<Self, Broken> {
        let (&first, mut rest) = data.split_first().ok_or(Broken("empty Opus packet"))?;
        let config = Config::new(first);
        let mut sizes = [0; 48];
        let mut padding = 0;
        let mut varies = false;
        let count = match first & 3 {
            0 => 1,
            1 => 2,
            2 => {
                varies = true;
                2
            }
            _ => {
                let (&byte, after) = rest
                    .split_first()
                    .ok_or(Broken("Opus packet without a count"))?;
                rest = after;
                varies = byte & 0x80 != 0;
                if byte & 0x40 != 0 {
                    loop {
                        let (&byte, after) = rest
                            .split_first()
                            .ok_or(Broken("Opus packet ends in its padding"))?;
                        rest = after;
                        padding += usize::from(byte.min(254));
                        if byte < 255 {
                            break;
                        }
                    }
                }
                usize::from(byte & 0x3f)
            }
        };
        if count == 0 || count * config.samples > LONGEST {
            return Err(Broken("Opus packet with a wrong number of frames"));
        }
        let end = rest
            .len()
            .checked_sub(padding)
            .ok_or(Broken("Opus padding is longer than its packet"))?;
        let mut rest = &rest[..end];
        if varies {
            for size in &mut sizes[..count - 1] {
                *size = length(&mut rest)?;
            }
        }
        if tells_length {
            let last = length(&mut rest)?;
            if varies {
                sizes[count - 1] = last;
            } else {
                sizes[..count].fill(last);
            }
        } else if varies {
            let known = sizes[..count - 1].iter().sum();
            sizes[count - 1] = rest
                .len()
                .checked_sub(known)
                .ok_or(Broken("Opus frame is longer than its packet"))?;
        } else {
            if rest.len() % count != 0 {
                return Err(Broken("Opus frames of the same size do not fill it"));
            }
            sizes[..count].fill(rest.len() / count);
        }
        let mut frames = [&[][..]; 48];
        for (frame, size) in frames.iter_mut().zip(&sizes[..count]) {
            if *size > LARGEST {
                return Err(Broken("Opus frame is too long"));
            }
            (*frame, rest) = rest
                .split_at_checked(*size)
                .ok_or(Broken("Opus frame is longer than its packet"))?;
        }
        let used = data.len() - padding - rest.len();
        *data = if tells_length {
            &data[used + padding..]
        } else {
            &[]
        };
        Ok(Packet {
            config,
            frames,
            count,
        })
    }

    /// Returns the frames.
    pub fn frames(&self) -> &[&'a [u8]] {
        &self.frames[..self.count]
    }

    /// Returns how many samples at 48 kHz the packet has.
    pub fn samples(&self) -> usize {
        self.count * self.config.samples
    }
}
