//! Files of which parts may be missing, and how numbers are read from them.

use std::collections::VecDeque;
use std::ops::{Deref, Range};
use std::sync::Arc;

use crate::{Broken, Piece};

/// Why reading cannot go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// These bytes of the file are not there yet.
    Needs(Range<u64>),
    /// The file ends here.
    End,
    /// The file is broken.
    Broken(Broken),
}

impl From<Broken> for Stop {
    /// Stops for broken data.
    fn from(broken: Broken) -> Stop {
        Stop::Broken(broken)
    }
}

/// Bytes of a file that are read as a slice.
#[derive(Clone, Debug)]
pub struct Bytes(pub Piece);

impl Deref for Bytes {
    type Target = [u8];

    /// Returns the bytes.
    fn deref(&self) -> &[u8] {
        &self.0.0[self.0.1.clone()]
    }
}

/// A part of a file that is there.
struct Part {
    /// Where it starts in the file.
    start: u64,
    /// Its bytes.
    bytes: Piece,
}

impl Part {
    /// Returns where it ends in the file.
    fn end(&self) -> u64 {
        self.start + self.bytes.1.len() as u64
    }
}

/// A file of which parts may be missing.
#[derive(Default)]
pub struct File {
    /// The parts that are there, in order and without overlaps.
    parts: VecDeque<Part>,
    /// How long the whole file is, if that is known.
    pub length: Option<u64>,
}

impl File {
    /// Starts with a file of which nothing is there.
    pub fn new(length: Option<u64>) -> File {
        File {
            parts: VecDeque::new(),
            length,
        }
    }

    /// Adds bytes that lie at a place of the file. What is there already is
    /// kept.
    pub fn add(&mut self, at: u64, bytes: Arc<[u8]>) {
        let whole = at..at.saturating_add(bytes.len() as u64);
        let mut from = whole.start;
        let mut index = self.parts.partition_point(|part| part.end() <= from);
        while from < whole.end {
            let next = self.parts.get(index).map(|part| (part.start, part.end()));
            let until = next.map_or(whole.end, |next| next.0.min(whole.end));
            if from < until {
                let part = Part {
                    start: from,
                    bytes: (bytes.clone(), (from - at) as usize..(until - at) as usize),
                };
                index += usize::from(self.insert(index, part));
            }
            let Some((_, end)) = next else {
                break;
            };
            from = end.max(until);
            index += 1;
        }
    }

    /// Puts a part at an index, or adds it to the one before if both are small.
    /// Returns whether there is one more part now.
    fn insert(&mut self, index: usize, part: Part) -> bool {
        const SMALL: usize = 4096;
        let last = index
            .checked_sub(1)
            .and_then(|last| self.parts.get_mut(last));
        match last {
            Some(last)
                if last.end() == part.start
                    && last.bytes.1.len() < SMALL
                    && part.bytes.1.len() < SMALL =>
            {
                let own = &last.bytes.0[last.bytes.1.clone()];
                let more = &part.bytes.0[part.bytes.1.clone()];
                let size = own.len() + more.len();
                last.bytes = (own.iter().chain(more).copied().collect(), 0..size);
                false
            }
            _ => {
                self.parts.insert(index, part);
                true
            }
        }
    }

    /// Returns where the bytes that follow a place without a gap end.
    pub fn end_from(&self, at: u64) -> u64 {
        let index = self.parts.partition_point(|part| part.end() <= at);
        let mut end = at;
        for part in self.parts.range(index..) {
            if part.start > end {
                break;
            }
            end = part.end();
        }
        end
    }

    /// Makes sure that bytes are there.
    ///
    /// # Errors
    ///
    /// Fails when they are not there yet or lie behind the end of the file.
    pub fn check(&self, range: Range<u64>) -> Result<(), Stop> {
        if self.length.is_some_and(|length| range.end > length) {
            return Err(Stop::End);
        }
        let end = self.end_from(range.start);
        match end >= range.end {
            true => Ok(()),
            false => Err(Stop::Needs(end..range.end)),
        }
    }

    /// Reads bytes. They are copied only if they came in several parts.
    ///
    /// # Errors
    ///
    /// Fails when they are not there yet or lie behind the end of the file.
    pub fn read(&self, at: u64, size: u64) -> Result<Bytes, Stop> {
        let end = at.checked_add(size).ok_or(Stop::End)?;
        self.check(at..end)?;
        let index = self.parts.partition_point(|part| part.end() <= at);
        let Some(first) = self.parts.get(index).filter(|_| size > 0) else {
            return Ok(Bytes((Arc::from([]), 0..0)));
        };
        if end <= first.end() {
            let start = first.bytes.1.start + (at - first.start) as usize;
            return Ok(Bytes((first.bytes.0.clone(), start..start + size as usize)));
        }
        let mut joined = Vec::with_capacity(size as usize);
        for part in self.parts.range(index..) {
            let from = at.max(part.start).min(part.end()) - part.start;
            let until = end.min(part.end()).saturating_sub(part.start);
            if from >= until {
                break;
            }
            let own = &part.bytes.0[part.bytes.1.clone()];
            joined.extend_from_slice(&own[from as usize..until as usize]);
        }
        let size = joined.len();
        Ok(Bytes((joined.into(), 0..size)))
    }

    /// Reads as many bytes as there are before the end of the file, at most
    /// some number.
    ///
    /// # Errors
    ///
    /// Fails when they are not there yet.
    pub fn read_most(&self, at: u64, size: u64) -> Result<Bytes, Stop> {
        let left = self
            .length
            .map_or(size, |length| length.saturating_sub(at).min(size));
        self.read(at, left)
    }

    /// Moves a place forward to the next bytes that look like `mark`.
    ///
    /// # Errors
    ///
    /// Fails when there are none in what is there. The place then is where to
    /// go on.
    pub fn search(&self, at: &mut u64, mark: [u8; 4]) -> Result<(), Stop> {
        const STEP: u64 = 1 << 16;
        loop {
            let size = (self.end_from(*at) - *at).clamp(4, STEP);
            let bytes = self.read(*at, size)?;
            if let Some(place) = bytes.windows(4).position(|own| own == mark) {
                *at += place as u64;
                return Ok(());
            }
            *at += size - 3;
        }
    }

    /// Forgets the parts that lie before a place.
    pub fn drop_before(&mut self, at: u64) {
        while self.parts.front().is_some_and(|part| part.end() <= at) {
            self.parts.pop_front();
        }
    }

    /// Returns where the first part starts.
    pub fn start(&self) -> Option<u64> {
        self.parts.front().map(|part| part.start)
    }

    /// Returns the ranges of bytes that are there, without those that touch.
    pub fn parts(&self) -> Vec<Range<u64>> {
        let mut found: Vec<Range<u64>> = Vec::new();
        for part in &self.parts {
            match found.last_mut() {
                Some(last) if last.end == part.start => last.end = part.end(),
                _ => found.push(part.start..part.end()),
            }
        }
        found
    }
}

/// Reads numbers one after the other.
#[derive(Clone, Copy)]
pub struct Fields<'a>(pub &'a [u8]);

impl<'a> Fields<'a> {
    /// Takes some bytes.
    pub fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        Some(taken)
    }

    /// Takes a number of at most 8 bytes, highest byte first.
    pub fn big(&mut self, size: usize) -> Option<u64> {
        self.take(size).map(big)
    }

    /// Takes a number of at most 8 bytes, lowest byte first.
    pub fn little(&mut self, size: usize) -> Option<u64> {
        self.take(size).map(little)
    }

    /// Takes a byte.
    pub fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|taken| taken[0])
    }

    /// Takes a number of 16 bits, highest byte first.
    pub fn short(&mut self) -> Option<u16> {
        self.big(2).map(|value| value as u16)
    }

    /// Takes a number of 32 bits, highest byte first.
    pub fn long(&mut self) -> Option<u32> {
        self.big(4).map(|value| value as u32)
    }
}

/// Reads a number of at most 8 bytes, highest byte first.
pub fn big(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}

/// Reads a number of at most 8 bytes, lowest byte first.
pub fn little(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}

/// Reads bits, the highest of each byte first.
pub struct Bits<'a> {
    /// The bytes.
    bytes: &'a [u8],
    /// How many bits were read.
    at: usize,
}

impl<'a> Bits<'a> {
    /// Starts at the first bit.
    pub fn new(bytes: &'a [u8]) -> Bits<'a> {
        Bits { bytes, at: 0 }
    }

    /// Takes a number of at most 32 bits.
    pub fn take(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            let byte = self.bytes.get(self.at / 8)?;
            value = value << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(value)
    }

    /// Returns how many bits are left.
    pub fn left(&self) -> usize {
        self.bytes.len() * 8 - self.at
    }
}

/// Multiplies and divides, to the nearest whole number.
pub fn scale(value: i64, by: i64, over: i64) -> i64 {
    if over <= 0 {
        return 0;
    }
    let (over, product) = (i128::from(over), i128::from(value) * i128::from(by));
    let half = over / 2;
    let rounded = match product < 0 {
        true => (product - half) / over,
        false => (product + half) / over,
    };
    rounded.clamp(i128::from(i64::MIN / 4), i128::from(i64::MAX / 4)) as i64
}
