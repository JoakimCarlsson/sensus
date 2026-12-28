//! What all formats have in common: they are read from the front to the back
//! and give tracks and the places of packets.

use std::ops::Range;
use std::sync::Arc;

use crate::file::{File, Stop};
use crate::{Packet, Piece, Track};

/// The place of a packet and all that is known about it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// Where it starts in the file.
    pub at: u64,
    /// When it is shown or heard, in microseconds.
    pub time: i64,
    /// When it has to be decoded, in microseconds.
    pub order: i64,
    /// How many bytes it has.
    pub size: u32,
    /// How long it lasts, in microseconds.
    pub duration: u32,
    /// How many samples are not heard at the start and at the end.
    pub cut: (u32, u32),
    /// Whether it can be decoded without others.
    pub is_key: bool,
    /// Whether it is only decoded for others.
    pub is_hidden: bool,
}

impl Entry {
    /// Returns when it ends, in microseconds.
    pub fn end(&self) -> i64 {
        self.time + i64::from(self.duration)
    }
}

/// What few packets have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    /// The parts the packet is made of, if it does not lie in one piece.
    pub parts: Vec<Range<u64>>,
    /// Its bytes, if they do not lie in the file as they are.
    pub bytes: Option<Arc<[u8]>>,
    /// Where the picture of how opaque it is lies.
    pub alpha: Option<Range<u64>>,
}

/// The packets of a track in the order in which they are decoded.
#[derive(Default)]
pub struct List {
    /// The packets.
    pub entries: Vec<Entry>,
    /// What few of them have, by where they start in the file.
    pub extras: Vec<(u64, Extra)>,
    /// What decoders have to know, and from which entry on. Empty if that is
    /// always what the track says.
    pub setups: Vec<(usize, Arc<[u8]>)>,
    /// Bytes that stand before every packet and were left out.
    pub prefix: Vec<u8>,
    /// How many bytes a sample has if its highest byte comes first.
    pub swapped: Option<usize>,
}

impl List {
    /// Returns the setup from some entry on, and the index of that entry.
    pub fn setup(&self, index: usize) -> Option<&(usize, Arc<[u8]>)> {
        let end = self.setups.partition_point(|setup| setup.0 <= index);
        self.setups[..end].last()
    }

    /// Makes the packet of an entry.
    ///
    /// # Errors
    ///
    /// Fails when its bytes are not there.
    pub fn packet(&self, file: &File, index: usize, track: u32) -> Result<Packet, Stop> {
        let entry = &self.entries[index];
        let extra = self
            .extras
            .binary_search_by_key(&entry.at, |extra| extra.0)
            .ok()
            .map(|found| &self.extras[found].1);
        let data = match extra {
            Some(Extra {
                bytes: Some(bytes), ..
            }) => (bytes.clone(), 0..bytes.len()),
            Some(extra) if !extra.parts.is_empty() => join(file, &extra.parts)?,
            _ => file.read(entry.at, u64::from(entry.size))?.0,
        };
        let alpha = match extra.and_then(|extra| extra.alpha.as_ref()) {
            Some(alpha) => Some(file.read(alpha.start, alpha.end - alpha.start)?.0),
            None => None,
        };
        Ok(Packet {
            track,
            data: self.whole(data),
            time: entry.time,
            order: entry.order,
            duration: i64::from(entry.duration),
            is_key: entry.is_key,
            is_hidden: entry.is_hidden,
            cut: entry.cut,
            alpha,
            setup: None,
        })
    }

    /// Adds the bytes that were left out and puts the lowest byte of samples
    /// first.
    fn whole(&self, data: Piece) -> Piece {
        let mut bytes = self.prefix.clone();
        if bytes.is_empty() && self.swapped.is_none() {
            return data;
        }
        bytes.extend_from_slice(&data.0[data.1]);
        for sample in bytes.chunks_exact_mut(self.swapped.unwrap_or(1)) {
            sample.reverse();
        }
        let size = bytes.len();
        (bytes.into(), 0..size)
    }
}

/// Puts parts of a file together.
///
/// # Errors
///
/// Fails when one is not there.
pub fn join(file: &File, parts: &[Range<u64>]) -> Result<Piece, Stop> {
    let mut joined = Vec::new();
    for part in parts {
        joined.extend_from_slice(&file.read(part.start, part.end - part.start)?);
    }
    let size = joined.len();
    Ok((joined.into(), 0..size))
}

/// What a file says before its packets.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// The tracks that can be played.
    pub tracks: Vec<Track>,
    /// How long the whole lasts, in microseconds, if the file says it.
    pub duration: Option<i64>,
}

/// What was found in a file so far.
#[derive(Default)]
pub struct Found {
    /// What stands before the packets.
    pub header: Option<Header>,
    /// The packets of each track of the header.
    pub lists: Vec<List>,
}

impl Found {
    /// Takes the header of the file and makes room for the packets.
    pub fn start(&mut self, header: Header) {
        self.lists = header.tracks.iter().map(|_| List::default()).collect();
        self.header = Some(header);
    }
}

/// Reads a format from the front to the back.
pub trait Scan: Send {
    /// Reads the next thing, whatever it is.
    ///
    /// # Errors
    ///
    /// Fails when bytes are missing, and can be called again with more; at the
    /// end of the file; and when the file is broken.
    fn step(&mut self, file: &File, found: &mut Found) -> Result<(), Stop>;

    /// Returns the place of the file up to which everything was read.
    fn at(&self) -> u64;

    /// Returns the first place of the file that may still be needed for packets
    /// that were not given out.
    fn oldest(&self) -> u64 {
        self.at()
    }

    /// Gives out what was held back, as nothing more comes.
    fn finish(&mut self, _: &File, _: &mut Found) {}

    /// Forgets what is half read, so that something new can start at a place.
    fn reset(&mut self, at: u64);

    /// Reports whether a segment was begun that goes on behind the end of what is
    /// there.
    fn is_inside(&self, end: u64) -> bool {
        self.at() > end
    }

    /// Reports whether a file that does not say how long it is lasts as long as
    /// its packets, rather than for ever.
    fn is_measured(&self) -> bool {
        true
    }

    /// Reads what helps to find the places of [`Scan::jumps`].
    ///
    /// # Errors
    ///
    /// Fails when it is not there yet.
    fn learn(&mut self, _: &File) -> Result<(), Stop> {
        Ok(())
    }

    /// Returns times in microseconds and the places in the file at which
    /// reading can start for them.
    fn jumps(&self) -> &[(i64, u64)] {
        &[]
    }

    /// Makes one that reads on at one of the places of [`Scan::jumps`].
    fn fork(&self, _: u64) -> Option<Box<dyn Scan>> {
        None
    }
}

/// Turns samples into microseconds.
pub fn micros(samples: i64, rate: u32) -> i64 {
    crate::file::scale(samples, 1_000_000, i64::from(rate))
}

/// Takes the part of a wait that falls into a packet of some samples off it.
pub fn take_cut(left: &mut u32, samples: u32) -> u32 {
    let cut = samples.min(*left);
    *left -= cut;
    cut
}

/// Returns a length in microseconds as entries keep it.
pub fn brief(duration: i64) -> u32 {
    duration.clamp(0, i64::from(u32::MAX)) as u32
}
