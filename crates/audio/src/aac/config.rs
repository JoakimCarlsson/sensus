//! Reads how a stream is set up: its rate, frames and channels.

use super::bits::Bits;
use crate::Broken;

/// The rates that have a number of their own.
const RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

/// The kinds of elements that hold channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// One channel.
    Single,
    /// Two channels.
    Pair,
    /// One channel for low sounds.
    Low,
}

/// An element that holds channels, and where they are heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    /// What it holds.
    pub kind: Kind,
    /// Its number among those of its kind, if elements are told apart by it.
    pub tag: Option<u8>,
    /// The places of its channels in the order of WAVE files.
    pub channels: [u8; 2],
}

impl Place {
    /// Returns how many channels it has.
    pub fn count(&self) -> usize {
        1 + usize::from(self.kind == Kind::Pair)
    }
}

/// How a stream is set up.
#[derive(Clone, Debug)]
pub(crate) struct Config {
    /// Whether it is of the main profile.
    pub main: bool,
    /// Whether frames may be predicted from samples that were heard.
    pub echo: bool,
    /// The rate without spectral band replication.
    pub rate: u32,
    /// How many lines a frame has.
    pub lines: usize,
    /// The elements that hold channels; none if that is not known yet.
    pub places: Vec<Place>,
    /// Whether there is spectral band replication, if that is said.
    pub replicated: Option<bool>,
    /// Whether spectral band replication keeps the rate.
    pub halved: bool,
    /// Whether one channel is made into two, if that is said.
    pub widened: Option<bool>,
}

/// Reads the kind of a stream.
fn read_kind(bits: &mut Bits) -> u32 {
    match bits.take(5) {
        31 => 32 + bits.take(6),
        kind => kind,
    }
}

/// Reads a rate.
fn read_rate(bits: &mut Bits) -> Result<u32, Broken> {
    let rate = match bits.take(4) {
        15 => bits.take(24),
        number => RATES.get(number as usize).copied().unwrap_or_default(),
    };
    if (1..=192_000).contains(&rate) {
        Ok(rate)
    } else {
        Err(Broken("no such rate"))
    }
}

/// Returns the elements that a number stands for.
pub(crate) fn numbered(number: u32) -> Option<Vec<Place>> {
    use Kind::{Low, Pair, Single};
    let list: &[(Kind, [u8; 2])] = match number {
        1 => &[(Single, [2, 0])],
        2 => &[(Pair, [0, 1])],
        3 => &[(Single, [2, 0]), (Pair, [0, 1])],
        4 => &[(Single, [2, 0]), (Pair, [0, 1]), (Single, [8, 0])],
        5 => &[(Single, [2, 0]), (Pair, [0, 1]), (Pair, [4, 5])],
        6 => &[
            (Single, [2, 0]),
            (Pair, [0, 1]),
            (Pair, [4, 5]),
            (Low, [3, 0]),
        ],
        7 | 12 => &[
            (Single, [2, 0]),
            (Pair, [0, 1]),
            (Pair, [9, 10]),
            (Pair, [4, 5]),
            (Low, [3, 0]),
        ],
        11 => &[
            (Single, [2, 0]),
            (Pair, [0, 1]),
            (Pair, [4, 5]),
            (Single, [8, 0]),
            (Low, [3, 0]),
        ],
        14 => &[
            (Single, [2, 0]),
            (Pair, [0, 1]),
            (Pair, [4, 5]),
            (Low, [3, 0]),
            (Pair, [12, 14]),
        ],
        _ => return None,
    };
    let place = |&(kind, channels)| Place {
        kind,
        tag: None,
        channels,
    };
    Some(list.iter().map(place).collect())
}

/// Reads a program config element, which lists the elements, and returns them.
pub(crate) fn read_program(bits: &mut Bits) -> Result<Vec<Place>, Broken> {
    bits.skip(4 + 2 + 4);
    let [front, side, back] = [(); 3].map(|()| bits.take(4));
    let (low, data, coupled) = (bits.take(2), bits.take(3), bits.take(4));
    for size in [4, 4, 3] {
        if bits.flag() {
            bits.skip(size);
        }
    }
    let mut places = Vec::new();
    let mut spare = 64;
    for (count, single, near, far) in [
        (front, 2, [6, 7], [0, 1]),
        (side, 64, [9, 10], [9, 10]),
        (back, 8, [9, 10], [4, 5]),
    ] {
        let elements: Vec<(bool, u8)> = (0..count)
            .map(|_| (bits.flag(), bits.take(4) as u8))
            .collect();
        let pairs = elements.iter().filter(|element| element.0).count();
        let mut seen = 0;
        for (pair, tag) in elements {
            seen += usize::from(pair);
            let wanted = match (pair, pairs - seen) {
                (false, _) => [single, 0],
                (true, 0) => far,
                (true, 1) => near,
                _ => [64, 65],
            };
            let taken = |channel: u8| {
                let mut all = places
                    .iter()
                    .flat_map(|place: &Place| &place.channels[..place.count()]);
                all.any(|&other| other == channel)
            };
            let channels = if wanted[0] >= 64 || taken(wanted[0]) {
                spare += 2;
                [spare - 2, spare - 1]
            } else {
                wanted
            };
            places.push(Place {
                kind: if pair { Kind::Pair } else { Kind::Single },
                tag: Some(tag),
                channels,
            });
        }
    }
    for number in 0..low {
        places.push(Place {
            kind: Kind::Low,
            tag: Some(bits.take(4) as u8),
            channels: [[3, 35, 36][number as usize], 0],
        });
    }
    bits.skip(4 * data as usize + 5 * coupled as usize);
    bits.align();
    let comment = bits.take(8) as usize;
    bits.skip(8 * comment);
    if bits.over() || places.is_empty() {
        return Err(Broken("program config element cut off"));
    }
    Ok(places)
}

impl Config {
    /// Reads an AudioSpecificConfig.
    pub fn read(data: &[u8]) -> Result<Self, Broken> {
        let bits = &mut Bits::new(data);
        let mut kind = read_kind(bits);
        let rate = read_rate(bits)?;
        let channels = bits.take(4);
        let mut config = Self {
            main: false,
            echo: false,
            rate,
            lines: 1024,
            places: Vec::new(),
            replicated: None,
            halved: false,
            widened: None,
        };
        if kind == 5 || kind == 29 {
            config.replicated = Some(true);
            config.widened = (kind == 29).then_some(true);
            config.halved = read_rate(bits)? == rate;
            kind = read_kind(bits);
        }
        if !matches!(kind, 1 | 2 | 4) {
            return Err(Broken("kind of AAC that is not played"));
        }
        (config.main, config.echo) = (kind == 1, kind == 4);
        if bits.flag() {
            config.lines = 960;
        }
        if bits.flag() {
            bits.skip(14);
        }
        bits.skip(1);
        if channels > 0 {
            config.places = numbered(channels).ok_or(Broken("no such channels"))?;
        } else if bits.left() > 32 {
            config.places = read_program(bits)?;
        }
        if config.replicated.is_none() {
            config.read_extension(bits)?;
        }
        Ok(config)
    }

    /// Reads what is added behind the end for decoders that know it.
    fn read_extension(&mut self, bits: &mut Bits) -> Result<(), Broken> {
        while bits.left() >= 16 {
            if bits.peek() >> 21 != 0x2b7 {
                bits.skip(1);
                continue;
            }
            bits.skip(11);
            if read_kind(bits) == 5 {
                let replicated = bits.flag();
                self.replicated = Some(replicated);
                if replicated {
                    self.halved = read_rate(bits)? == self.rate;
                    if bits.left() >= 12 && bits.take(11) == 0x548 {
                        self.widened = Some(bits.flag());
                    }
                }
            }
            break;
        }
        Ok(())
    }
}

/// What the header of an ADTS frame tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// An AudioSpecificConfig that says the same.
    pub setup: [u8; 2],
    /// The rate, which spectral band replication may double.
    pub rate: u32,
    /// How many channels there are, or 0 if the first frame lists them.
    pub channels: usize,
    /// How many bytes the header takes, after which the packet starts.
    pub start: usize,
    /// How many bytes the frame takes with its header.
    pub length: usize,
    /// How many blocks of 1024 samples the frame holds.
    pub blocks: usize,
}

impl Header {
    /// Reads the header at the start of an ADTS frame, or returns nothing if
    /// there is none.
    pub fn read(data: &[u8]) -> Option<Self> {
        let data = data.first_chunk::<7>()?;
        let bits = &mut Bits::new(data);
        if bits.take(12) != 0xfff || bits.take(4) & 6 != 0 {
            return None;
        }
        let bare = data[1] & 1 == 1;
        let (kind, number) = (bits.take(2) + 1, bits.take(4));
        let rate = *RATES.get(number as usize)?;
        bits.skip(1);
        let channels = bits.take(3);
        bits.skip(4);
        let length = bits.take(13) as usize;
        bits.skip(11);
        let blocks = bits.take(2) as usize + 1;
        let start = if bare { 7 } else { 9 };
        let setup = (kind << 11 | number << 7 | channels << 3) as u16;
        (length >= start).then_some(Self {
            setup: setup.to_be_bytes(),
            rate,
            channels: [0, 1, 2, 3, 4, 5, 6, 8][channels as usize],
            start,
            length,
            blocks,
        })
    }
}
