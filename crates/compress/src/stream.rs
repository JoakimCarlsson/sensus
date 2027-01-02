//! Decompression of data that comes in parts.

use crate::bits::Reader;
use crate::checksum::adler32_from;
use crate::huffman::Decoder;
use crate::inflate::{fixed_codes, read_codes, read_match};
use crate::{Error, copy_match, crc32};

/// How far back a copy may reach.
const WINDOW: usize = 1 << 15;
/// About how many bytes are given at once.
const PIECE: usize = 1 << 16;

/// Flag of a gzip header with a checksum of its own.
const HAS_SUM: u8 = 2;
/// Flag of a gzip header with extra data.
const HAS_EXTRA: u8 = 4;
/// Flag of a gzip header with the name of a file.
const HAS_NAME: u8 = 8;
/// Flag of a gzip header with a comment.
const HAS_COMMENT: u8 = 16;

/// What is around deflate data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrapper {
    /// A gzip header and a CRC-32.
    Gzip,
    /// A zlib header and an Adler-32.
    Zlib,
    /// Nothing.
    Raw,
}

impl Wrapper {
    /// Returns the checksum of no data.
    pub(crate) fn first_sum(self) -> u32 {
        u32::from(self == Wrapper::Zlib)
    }

    /// Goes on with a checksum.
    pub(crate) fn sum(self, before: u32, data: &[u8]) -> u32 {
        match self {
            Wrapper::Gzip => crc32(before, data),
            Wrapper::Zlib => adler32_from(before, data),
            Wrapper::Raw => 0,
        }
    }
}

/// What comes next in the input.
enum Stage {
    /// The header.
    Header,
    /// Parts of a gzip header, by the flags of those that are left.
    Parts(u8),
    /// Bytes of a gzip header nobody needs, and the flags of what follows.
    Skip(usize, u8),
    /// The start of a block.
    Block,
    /// Bytes that are not compressed.
    Stored(usize),
    /// Symbols, with the codes of literals and distances.
    Symbols(Box<(Decoder, Decoder)>),
    /// The checksum.
    Trailer,
    /// Nothing.
    End,
}

/// Decompresses deflate data that comes in parts.
pub struct Unpacker {
    /// What is around the data.
    wrapper: Wrapper,
    /// Input that is still needed.
    input: Vec<u8>,
    /// How many bits of it were read.
    used: usize,
    /// What copies may reach back to, and what was not given yet.
    out: Vec<u8>,
    /// How much of that was given.
    given: usize,
    /// How much of that is in the checksum.
    summed: usize,
    /// What comes next.
    stage: Stage,
    /// Whether the current block is the last.
    is_last: bool,
    /// The checksum.
    sum: u32,
    /// How many bytes there were, without the highest bits.
    total: u32,
    /// Why it cannot go on.
    failure: Option<Error>,
}

impl Unpacker {
    /// Begins before the first byte.
    pub fn new(wrapper: Wrapper) -> Unpacker {
        Unpacker {
            wrapper,
            input: Vec::new(),
            used: 0,
            out: Vec::new(),
            given: 0,
            summed: 0,
            stage: Stage::Header,
            is_last: false,
            sum: wrapper.first_sum(),
            total: 0,
            failure: None,
        }
    }

    /// Adds input.
    pub fn feed(&mut self, part: &[u8]) {
        self.input.drain(..self.used / 8);
        self.used %= 8;
        self.input.extend_from_slice(part);
    }

    /// Returns the next bytes, or nothing if there are none before more input
    /// comes.
    ///
    /// # Errors
    ///
    /// Fails once everything before the broken place was returned.
    pub fn next_piece(&mut self) -> Result<Option<Vec<u8>>, Error> {
        if self.failure.is_none() {
            let input = std::mem::take(&mut self.input);
            let mut reader = Reader::at_bit(&input, self.used);
            self.failure = self.advance(&mut reader).err();
            self.used = reader.bit_position();
            self.input = input;
        }
        if self.out.len() == self.given {
            return match self.failure {
                Some(failure) => Err(failure),
                None => Ok(None),
            };
        }
        self.sum_up();
        let piece = self.out[self.given..].to_vec();
        self.out.drain(..self.out.len().saturating_sub(WINDOW));
        self.given = self.out.len();
        self.summed = self.given;
        Ok(Some(piece))
    }

    /// Ends the input.
    ///
    /// # Errors
    ///
    /// Fails if it was broken or something is missing.
    pub fn finish(&self) -> Result<(), Error> {
        match (self.failure, &self.stage) {
            (Some(failure), _) => Err(failure),
            (None, Stage::End) => Ok(()),
            _ => Err(Error::Truncated),
        }
    }

    /// Takes steps until there is enough to give or the input ends.
    fn advance(&mut self, reader: &mut Reader) -> Result<(), Error> {
        while self.out.len() - self.given < PIECE {
            let before = *reader;
            match self.step(reader) {
                Ok(true) => {}
                Ok(false) => break,
                Err(Error::Truncated) => {
                    *reader = before;
                    break;
                }
                Err(other) => return Err(other),
            }
        }
        Ok(())
    }

    /// Takes one step. Returns whether there may be another. One that fails
    /// because the input ends changes nothing, and can be taken again.
    fn step(&mut self, reader: &mut Reader) -> Result<bool, Error> {
        let next = match &mut self.stage {
            Stage::Header => header(self.wrapper, reader)?,
            Stage::Parts(flags) => part(*flags, reader)?,
            Stage::Skip(0, flags) => Stage::Parts(*flags),
            Stage::Skip(left, _) => {
                *left -= some_bytes(reader, *left)?.len();
                return Ok(true);
            }
            Stage::Block => {
                let is_last = reader.take(1)? == 1;
                let next = block(reader)?;
                self.is_last = is_last;
                next
            }
            Stage::Stored(0) => after_block(self.is_last),
            Stage::Stored(left) => {
                let bytes = some_bytes(reader, *left)?;
                self.out.extend_from_slice(bytes);
                *left -= bytes.len();
                return Ok(true);
            }
            Stage::Symbols(codes) => {
                let full = self.given + PIECE;
                if !symbols(reader, &mut self.out, codes, full)? {
                    return Ok(true);
                }
                after_block(self.is_last)
            }
            Stage::Trailer => {
                self.sum_up();
                self.check(reader)?;
                Stage::End
            }
            Stage::End if reader.is_over() => return Ok(false),
            Stage::End => return Err(Error::Invalid),
        };
        self.stage = next;
        Ok(true)
    }

    /// Brings the checksum up to date.
    fn sum_up(&mut self) {
        let new = &self.out[self.summed..];
        self.sum = self.wrapper.sum(self.sum, new);
        self.total = self.total.wrapping_add(new.len() as u32);
        self.summed = self.out.len();
    }

    /// Compares the checksum with the one behind the data.
    fn check(&self, reader: &mut Reader) -> Result<(), Error> {
        reader.align();
        let is_right = match self.wrapper {
            Wrapper::Gzip => {
                let (sum, total) = (reader.take(32)?, reader.take(32)?);
                sum == self.sum && total == self.total
            }
            Wrapper::Zlib => reader.take(32)?.swap_bytes() == self.sum,
            Wrapper::Raw => true,
        };
        if is_right {
            Ok(())
        } else {
            Err(Error::Invalid)
        }
    }
}

/// Reads a header, or its start if more of it follows.
fn header(wrapper: Wrapper, reader: &mut Reader) -> Result<Stage, Error> {
    match wrapper {
        Wrapper::Raw => Ok(Stage::Block),
        Wrapper::Zlib => {
            let (first, second) = (reader.take(8)?, reader.take(8)?);
            let is_valid = first & 15 == 8
                && first >> 4 <= 7
                && (first << 8 | second).is_multiple_of(31)
                && second & 32 == 0;
            if is_valid {
                Ok(Stage::Block)
            } else {
                Err(Error::Invalid)
            }
        }
        Wrapper::Gzip => {
            for wanted in [0x1f, 0x8b, 8] {
                if reader.take(8)? != wanted {
                    return Err(Error::Invalid);
                }
            }
            let flags = reader.take(8)? as u8;
            if flags & 0xe0 != 0 {
                return Err(Error::Invalid);
            }
            Ok(Stage::Skip(6, flags))
        }
    }
}

/// Reads some of the next part of a gzip header, given the flags of those that
/// are left.
fn part(flags: u8, reader: &mut Reader) -> Result<Stage, Error> {
    if flags & HAS_EXTRA != 0 {
        let size = reader.take(16)? as usize;
        return Ok(Stage::Skip(size, flags & !HAS_EXTRA));
    }
    for text in [HAS_NAME, HAS_COMMENT] {
        if flags & text != 0 {
            let is_over = reader.take(8)? == 0;
            return Ok(Stage::Parts(if is_over { flags & !text } else { flags }));
        }
    }
    if flags & HAS_SUM != 0 {
        reader.take(16)?;
    }
    Ok(Stage::Block)
}

/// Reads the start of a block behind the bit that says whether it is the last.
fn block(reader: &mut Reader) -> Result<Stage, Error> {
    match reader.take(2)? {
        0 => {
            reader.align();
            let length = reader.take(16)?;
            if reader.take(16)? != length ^ 0xffff {
                return Err(Error::Invalid);
            }
            Ok(Stage::Stored(length as usize))
        }
        1 => Ok(Stage::Symbols(Box::new(fixed_codes()?))),
        2 => Ok(Stage::Symbols(Box::new(read_codes(reader)?))),
        _ => Err(Error::Invalid),
    }
}

/// Returns what comes behind a block.
fn after_block(is_last: bool) -> Stage {
    if is_last {
        Stage::Trailer
    } else {
        Stage::Block
    }
}

/// Takes up to `most` whole bytes, at least one.
///
/// # Errors
///
/// Fails at the end of the input.
fn some_bytes<'a>(reader: &mut Reader<'a>, most: usize) -> Result<&'a [u8], Error> {
    let (bytes, _) = reader.most_bytes(most);
    if bytes.is_empty() {
        Err(Error::Truncated)
    } else {
        Ok(bytes)
    }
}

/// Decompresses symbols until a block ends, `out` has `full` bytes or the input
/// ends. Returns whether the block ended.
///
/// # Errors
///
/// Fails when the data is broken, or the input ends before a single symbol.
fn symbols(
    reader: &mut Reader,
    out: &mut Vec<u8>,
    codes: &(Decoder, Decoder),
    full: usize,
) -> Result<bool, Error> {
    let start = out.len();
    while out.len() < full {
        let before = *reader;
        match symbol(reader, out, codes) {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(Error::Truncated) if out.len() > start => {
                *reader = before;
                return Ok(false);
            }
            Err(other) => return Err(other),
        }
    }
    Ok(false)
}

/// Decompresses a literal or a copy. Returns whether it was the end of the block
/// instead.
#[inline(always)]
fn symbol(
    reader: &mut Reader,
    out: &mut Vec<u8>,
    (literals, distances): &(Decoder, Decoder),
) -> Result<bool, Error> {
    reader.refill();
    let symbol = literals.read(reader)?;
    if symbol < 256 {
        out.push(symbol as u8);
        return Ok(false);
    }
    if symbol == 256 {
        return Ok(true);
    }
    let (length, distance) = read_match(reader, symbol, distances)?;
    copy_match(out, distance, length, usize::MAX)?;
    Ok(false)
}
