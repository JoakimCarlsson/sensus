//! Decodes Vorbis, from the Vorbis I specification.

mod bits;
mod book;
mod floor;
mod residue;

use crate::opus::imdct::Imdct;
use crate::pcm::{arrange, prepare};
use crate::{Broken, Decode, Sound};
use bits::{Bits, width};
use book::{Book, MOST_VALUES};
use floor::Floor;
use residue::{Residue, Scratch};
use std::f64::consts::PI;

/// Values of a spectrum beyond this are damage.
const LOUDEST: f32 = 1e9;

/// Why headers cannot be used.
const BROKEN: Broken = Broken("broken Vorbis header");

/// How the channels of a packet are put together.
struct Mapping {
    /// Pairs of channels stored as size and angle.
    pairs: Vec<(usize, usize)>,
    /// The part each channel belongs to.
    parts: Vec<usize>,
    /// The floor and the residue of each part.
    kinds: Vec<(usize, usize)>,
}

impl Mapping {
    /// Reads a mapping, section 4.2.4, for a number of floors and residues.
    /// Gives nothing if it is broken.
    fn new(bits: &mut Bits, channels: usize, floors: usize, residues: usize) -> Option<Self> {
        if bits.read(16)? != 0 {
            return None;
        }
        let count = if bits.flag()? { bits.index(4)? + 1 } else { 1 };
        let mut pairs = Vec::new();
        if bits.flag()? {
            let size = width(channels - 1);
            for _ in 0..bits.read(8)? + 1 {
                let pair = (bits.index(size)?, bits.index(size)?);
                if pair.0 == pair.1 || pair.0.max(pair.1) >= channels {
                    return None;
                }
                pairs.push(pair);
            }
        }
        if bits.read(2)? != 0 {
            return None;
        }
        let mut parts = vec![0; channels];
        if count > 1 {
            for part in &mut parts {
                *part = bits.index(4)?;
            }
        }
        let mut kinds = Vec::new();
        for _ in 0..count {
            bits.read(8)?;
            kinds.push((bits.index(8)?, bits.index(8)?));
        }
        let valid = parts.iter().all(|&part| part < count)
            && kinds
                .iter()
                .all(|kind| kind.0 < floors && kind.1 < residues);
        valid.then_some(Mapping {
            pairs,
            parts,
            kinds,
        })
    }
}

/// A kind of packet.
struct Mode {
    /// Whether it has the longer block.
    long: bool,
    /// Its mapping.
    mapping: usize,
}

/// What the headers say.
struct Setup {
    /// How many samples there are in a second.
    rate: u32,
    /// How many channels there are.
    channels: usize,
    /// How many values the spectrums of short and long blocks have.
    sizes: [usize; 2],
    /// The codebooks.
    books: Vec<Book>,
    /// The floors.
    floors: Vec<Floor>,
    /// The residues.
    residues: Vec<Residue>,
    /// The mappings.
    mappings: Vec<Mapping>,
    /// The modes.
    modes: Vec<Mode>,
}

/// Splits three packets with their lengths in front, as Matroska has them.
fn split(setup: &[u8]) -> Option<[&[u8]; 3]> {
    let (&2, mut rest) = setup.split_first()? else {
        return None;
    };
    let mut lengths = [0; 2];
    for length in &mut lengths {
        loop {
            let (&byte, after) = rest.split_first()?;
            rest = after;
            *length += usize::from(byte);
            if byte < 255 {
                break;
            }
        }
    }
    let (first, rest) = rest.split_at_checked(lengths[0])?;
    let (second, third) = rest.split_at_checked(lengths[1])?;
    Some([first, second, third])
}

impl Setup {
    /// Reads the first header, section 4.2.2, and the third, section 4.2.4.
    ///
    /// # Errors
    ///
    /// Fails when one is broken.
    fn new(first: &[u8], third: &[u8]) -> Result<Self, Broken> {
        let first = first.strip_prefix(b"\x01vorbis").ok_or(BROKEN)?;
        let third = third.strip_prefix(b"\x05vorbis").ok_or(BROKEN)?;
        let first: &[u8; 23] = first.first_chunk().ok_or(BROKEN)?;
        let rate = u32::from_le_bytes([first[5], first[6], first[7], first[8]]);
        let channels = usize::from(first[4]);
        let (short, long) = (first[21] & 15, first[21] >> 4);
        let valid = first[..4] == [0; 4] && channels > 0 && rate > 0 && first[22] & 1 == 1;
        if !valid || short < 6 || short > long || long > 13 {
            return Err(BROKEN);
        }
        let mut setup = Setup {
            rate,
            channels,
            sizes: [1 << (short - 1), 1 << (long - 1)],
            books: Vec::new(),
            floors: Vec::new(),
            residues: Vec::new(),
            mappings: Vec::new(),
            modes: Vec::new(),
        };
        let bits = &mut Bits::new(third);
        let mut room = MOST_VALUES;
        for _ in 0..bits.read(8).ok_or(BROKEN)? + 1 {
            setup.books.push(Book::new(bits, &mut room)?);
        }
        setup.rest(bits).ok_or(BROKEN)?;
        Ok(setup)
    }

    /// Reads what comes after the codebooks. Gives nothing if it is broken.
    fn rest(&mut self, bits: &mut Bits) -> Option<()> {
        for _ in 0..bits.read(6)? + 1 {
            if bits.read(16)? != 0 {
                return None;
            }
        }
        for _ in 0..bits.read(6)? + 1 {
            let floor = Floor::new(bits, &self.books, self.sizes)?;
            self.floors.push(floor);
        }
        for _ in 0..bits.read(6)? + 1 {
            self.residues.push(Residue::new(bits, &self.books)?);
        }
        for _ in 0..bits.read(6)? + 1 {
            let (floors, residues) = (self.floors.len(), self.residues.len());
            let mapping = Mapping::new(bits, self.channels, floors, residues)?;
            self.mappings.push(mapping);
        }
        for _ in 0..bits.read(6)? + 1 {
            let long = bits.flag()?;
            let kinds = bits.read(32)?;
            let mapping = bits.index(8)?;
            if kinds != 0 || mapping >= self.mappings.len() {
                return None;
            }
            self.modes.push(Mode { long, mapping });
        }
        bits.flag()?.then_some(())
    }

    /// Reads the start of a packet and returns its mode.
    ///
    /// # Errors
    ///
    /// Fails when it is not one with sound.
    fn mode(&self, bits: &mut Bits) -> Result<&Mode, Broken> {
        if bits.flag() != Some(false) {
            return Err(Broken("Vorbis packet without sound"));
        }
        bits.index(width(self.modes.len() - 1))
            .and_then(|mode| self.modes.get(mode))
            .ok_or(Broken("Vorbis packet of an unknown mode"))
    }
}

/// Decodes the packets of one track. The first packet gives no samples, and
/// neither does the first after a reset.
pub struct Decoder {
    /// What the headers say.
    setup: Setup,
    /// The place in the packets of each output channel.
    order: Vec<usize>,
    /// The transforms for both sizes of blocks.
    transforms: [Imdct; 2],
    /// The rising halves of the windows for both sizes.
    windows: [Vec<f32>; 2],
    /// The first half of the last transform of each channel, which holds all of
    /// the block that is still to come. Empty at the start.
    last: Vec<Vec<f32>>,
    /// The spectrums of all channels, one after the other.
    spectrums: Vec<f32>,
    /// The floors of all channels, one after the other.
    curves: Vec<f32>,
    /// Where a transform goes.
    block: Vec<f32>,
    /// Where residues work.
    scratch: Scratch,
}

/// Returns the rising half of a window, section 4.3.1.
fn window(size: usize) -> Vec<f32> {
    let rise = |n: usize| (PI * (n as f64 + 0.5) / (2 * size) as f64).sin();
    (0..size)
        .map(|n| (PI / 2.0 * rise(n).powi(2)).sin() as f32)
        .collect()
}

/// Brings a pair of channels back from size and angle, section 4.3.5.
fn uncouple(size: &mut [f32], angle: &mut [f32]) {
    for (size, angle) in size.iter_mut().zip(angle) {
        let (m, a) = (*size, *angle);
        let other = if (m > 0.0) == (a > 0.0) { m - a } else { m + a };
        (*size, *angle) = if a > 0.0 { (m, other) } else { (other, m) };
    }
}

/// Adds the sound between the middles of two blocks to `out`, from the first
/// half of the transform of the one before and the second half of the one now.
fn overlap(before: &[f32], now: &[f32], window: &[f32], out: &mut Vec<f32>) {
    let middle = before.len();
    let start = out.len();
    out.resize(start + middle + now.len(), 0.0);
    let (left, right) = out[start..].split_at_mut(middle);
    let shared = window.len() / 2;
    let (rise, fall) = window.split_at(shared);
    let sides = left.iter_mut().rev().zip(right.iter_mut());
    let blocks = before.iter().zip(now.iter().rev());
    let windows = rise.iter().rev().zip(fall);
    for (((left, right), (a, b)), (low, high)) in sides.zip(blocks).zip(windows) {
        *left = b * low - a * high;
        *right = -(a * low + b * high);
    }
    for (left, a) in left.iter_mut().rev().zip(before).skip(shared) {
        *left = -a;
    }
    for (right, b) in right.iter_mut().zip(now.iter().rev()).skip(shared) {
        *right = -b;
    }
}

impl Decoder {
    /// Starts to decode a track that is described by its three headers, put
    /// together as Matroska does: the number 2, the lengths of the first two,
    /// each as bytes of 255 and a smaller one, and then the headers.
    ///
    /// # Errors
    ///
    /// Fails when they are broken.
    pub fn new(setup: &[u8]) -> Result<Self, Broken> {
        let [first, _, third] = split(setup).ok_or(BROKEN)?;
        let setup = Setup::new(first, third)?;
        let mut order: Vec<usize> = (0..setup.channels).collect();
        arrange(&mut order);
        Ok(Decoder {
            order,
            transforms: setup.sizes.map(|size| Imdct::new(size, 1.0)),
            windows: setup.sizes.map(window),
            last: vec![Vec::new(); setup.channels],
            spectrums: Vec::new(),
            curves: Vec::new(),
            block: Vec::new(),
            scratch: Scratch::default(),
            setup,
        })
    }

    /// Returns how many samples the block of a packet spans. A packet adds a
    /// quarter of the samples of its own block and a quarter of those of the
    /// block before.
    ///
    /// # Errors
    ///
    /// Fails when the packet has no sound.
    pub fn block(&self, data: &[u8]) -> Result<usize, Broken> {
        let mode = self.setup.mode(&mut Bits::new(data))?;
        Ok(2 * self.setup.sizes[usize::from(mode.long)])
    }

    /// Reads the spectrums of a packet, and returns which channels have sound
    /// and whether the block is long.
    ///
    /// # Errors
    ///
    /// Fails when the packet has no sound.
    fn read(&mut self, data: &[u8]) -> Result<(Vec<bool>, bool), Broken> {
        let setup = &self.setup;
        let bits = &mut Bits::new(data);
        let &Mode { long, mapping } = setup.mode(bits)?;
        if long {
            bits.read(2);
        }
        let size = setup.sizes[usize::from(long)];
        let mapping = &setup.mappings[mapping];
        self.spectrums.clear();
        self.spectrums.resize(size * setup.channels, 0.0);
        self.curves.resize(size * setup.channels, 0.0);
        let curves = self.curves.chunks_exact_mut(size);
        let heard: Vec<bool> = curves
            .zip(&mapping.parts)
            .map(|(curve, &part)| {
                let floor = &setup.floors[mapping.kinds[part].0];
                floor.read(bits, &setup.books, long, curve).is_some()
            })
            .collect();
        let mut stored = heard.clone();
        for &(size, angle) in &mapping.pairs {
            let either = stored[size] || stored[angle];
            stored[size] = either;
            stored[angle] = either;
        }
        for (part, kind) in mapping.kinds.iter().enumerate() {
            let mut spectrums: Vec<(&mut [f32], bool)> = self
                .spectrums
                .chunks_exact_mut(size)
                .enumerate()
                .filter(|(n, _)| mapping.parts[*n] == part)
                .map(|(n, spectrum)| (spectrum, stored[n]))
                .collect();
            setup.residues[kind.1].read(bits, &setup.books, &mut spectrums, &mut self.scratch);
        }
        let mut channels: Vec<&mut [f32]> = self.spectrums.chunks_exact_mut(size).collect();
        for &(size, angle) in mapping.pairs.iter().rev() {
            if let Ok([size, angle]) = channels.get_disjoint_mut([size, angle]) {
                uncouple(size, angle);
            }
        }
        for (value, curve) in self.spectrums.iter_mut().zip(&self.curves) {
            let loud = *value * curve;
            *value = if loud.abs() < LOUDEST { loud } else { 0.0 };
        }
        Ok((heard, long))
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], out: &mut Sound) -> Result<(), Broken> {
        prepare(out, self.setup.rate, self.setup.channels)?;
        let (heard, long) = self.read(data)?;
        let long = usize::from(long);
        let size = self.setup.sizes[long];
        self.block.resize(size, 0.0);
        for (channel, &from) in out.channels.iter_mut().zip(&self.order) {
            if heard[from] {
                let spectrum = &self.spectrums[from * size..][..size];
                self.transforms[long].run(spectrum, 1, &mut self.block);
            } else {
                self.block.fill(0.0);
            }
            let (first, second) = self.block.split_at(size / 2);
            let last = &mut self.last[from];
            if !last.is_empty() {
                let shorter = usize::from(2 * last.len().min(first.len()) == self.setup.sizes[1]);
                overlap(last, second, &self.windows[shorter], channel);
            }
            last.clear();
            last.extend_from_slice(first);
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.last.iter_mut().for_each(Vec::clear);
    }
}
