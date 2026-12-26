//! Decompression of Zstandard data, RFC 8878.

use crate::{Error, copy_match};

/// The first bytes of a frame.
const MAGIC: u32 = 0xfd2f_b528;
/// The largest block.
const BLOCK: usize = 128 * 1024;

/// Smallest literal lengths by code from 16.
const LITERAL_BASES: [u32; 20] = [
    16, 18, 20, 22, 24, 28, 32, 40, 48, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768,
    65536,
];
/// Extra bits of literal lengths by code from 16.
const LITERAL_BITS: [u8; 20] = [
    1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];
/// Smallest match lengths by code from 32.
const MATCH_BASES: [u32; 21] = [
    35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027, 2051, 4099, 8195, 16387,
    32771, 65539,
];
/// Extra bits of match lengths by code from 32.
const MATCH_BITS: [u8; 21] = [
    1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];
/// Usual distribution of literal length codes.
const LITERAL_USUAL: [i16; 36] = [
    4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1,
    -1, -1, -1, -1,
];
/// Usual distribution of match length codes.
const MATCH_USUAL: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];
/// Usual distribution of offset codes.
const OFFSET_USUAL: [i16; 29] = [
    1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1,
];

/// Reads little-endian numbers from the start of a slice.
fn number(data: &mut &[u8], bytes: usize) -> Result<u64, Error> {
    let (head, tail) = data.split_at_checked(bytes).ok_or(Error::Truncated)?;
    *data = tail;
    Ok(head
        .iter()
        .rev()
        .fold(0, |value, byte| value << 8 | u64::from(*byte)))
}

/// Takes bytes from the start of a slice.
fn take<'a>(data: &mut &'a [u8], count: usize) -> Result<&'a [u8], Error> {
    let (head, tail) = data.split_at_checked(count).ok_or(Error::Truncated)?;
    *data = tail;
    Ok(head)
}

/// Reads bits backwards from the end of some bytes.
struct Backward<'a> {
    /// The bytes.
    data: &'a [u8],
    /// Bits not read yet; negative once more were read than there are.
    left: isize,
}

impl<'a> Backward<'a> {
    /// Starts below the highest set bit of the last byte.
    fn new(data: &'a [u8]) -> Result<Self, Error> {
        let last = *data.last().ok_or(Error::Truncated)?;
        if last == 0 {
            return Err(Error::Invalid);
        }
        Ok(Backward {
            data,
            left: data.len() as isize * 8 - last.leading_zeros() as isize - 1,
        })
    }

    /// Returns bits without taking them, with zeros below the first byte.
    #[inline(always)]
    fn peek(&self, count: u32) -> u64 {
        let end = self.left;
        let start = end - count as isize;
        if start < 0 {
            if end <= 0 {
                return 0;
            }
            let mut value = 0;
            for bit in 0..end as usize {
                value |= u64::from(self.data[bit / 8] >> (bit % 8) & 1) << bit;
            }
            return value << -start;
        }
        let byte = start as usize / 8;
        let mut word = [0; 8];
        let count_bytes = (self.data.len() - byte).min(8);
        word[..count_bytes].copy_from_slice(&self.data[byte..byte + count_bytes]);
        u64::from_le_bytes(word) >> (start as usize % 8) & ((1 << count) - 1)
    }

    /// Takes up to 56 bits.
    #[inline(always)]
    fn take(&mut self, count: u32) -> u64 {
        let value = self.peek(count);
        self.left -= count as isize;
        value
    }
}

/// A cell of a table for finite state entropy.
#[derive(Clone, Copy, Default)]
struct Cell {
    /// The symbol of the state.
    symbol: u8,
    /// Bits to read for the next state.
    bits: u8,
    /// What to add to them.
    base: u16,
}

/// A table for finite state entropy.
#[derive(Clone)]
struct Fse {
    /// A cell for each state.
    cells: Vec<Cell>,
    /// Bits of a state.
    log: u32,
}

impl Fse {
    /// Spreads symbols by their distribution.
    fn new(counts: &[i16], log: u32) -> Result<Self, Error> {
        let size = 1usize << log;
        let mut cells = vec![Cell::default(); size];
        let mut high = size;
        for (symbol, count) in counts.iter().enumerate() {
            if *count == -1 {
                high = high.checked_sub(1).ok_or(Error::Invalid)?;
                cells[high].symbol = symbol as u8;
            }
        }
        let step = (size >> 1) + (size >> 3) + 3;
        let mut at = 0;
        for (symbol, count) in counts.iter().enumerate() {
            for _ in 0..(*count).max(0) {
                cells[at].symbol = symbol as u8;
                loop {
                    at = (at + step) & (size - 1);
                    if at < high {
                        break;
                    }
                }
            }
        }
        if at != 0 {
            return Err(Error::Invalid);
        }
        let mut next: Vec<u32> = counts
            .iter()
            .map(|count| count.unsigned_abs().into())
            .collect();
        for cell in &mut cells {
            let state = &mut next[usize::from(cell.symbol)];
            if *state == 0 {
                return Err(Error::Invalid);
            }
            let bits = log - state.ilog2();
            cell.bits = bits as u8;
            cell.base = ((*state << bits) - size as u32) as u16;
            *state += 1;
        }
        Ok(Fse { cells, log })
    }

    /// Creates a table that always gives one symbol.
    fn single(symbol: u8) -> Self {
        Fse {
            cells: vec![Cell {
                symbol,
                bits: 0,
                base: 0,
            }],
            log: 0,
        }
    }

    /// Reads a distribution and spreads it.
    fn read(data: &mut &[u8], longest: u32, symbols: usize) -> Result<Self, Error> {
        let bytes = *data;
        let mut at = 0usize;
        let mut bits = |count: u32, keep: u32| -> Result<u32, Error> {
            let mut value = 0;
            for bit in 0..count as usize {
                let byte = bytes.get((at + bit) / 8).copied().unwrap_or(0);
                value |= u32::from(byte >> ((at + bit) % 8) & 1) << bit;
            }
            at = at + count as usize - keep as usize;
            if at > bytes.len() * 8 {
                return Err(Error::Truncated);
            }
            Ok(value)
        };
        let log = bits(4, 0)? + 5;
        if log > longest {
            return Err(Error::Invalid);
        }
        let mut left = (1i32 << log) + 1;
        let mut counts = Vec::new();
        while left > 1 && counts.len() < symbols {
            let width = 32 - (left as u32).leading_zeros();
            let value = bits(width, 0)?;
            let half = 1u32 << (width - 1);
            let spare = (1u32 << width) - 1 - left as u32;
            let low = value & (half - 1);
            let value = if low < spare {
                let _ = bits(0, 1);
                low
            } else if value >= half {
                value - spare
            } else {
                value
            };
            let count = value as i32 - 1;
            left -= count.abs();
            counts.push(count as i16);
            if count == 0 {
                loop {
                    let zeros = bits(2, 0)?;
                    counts.extend((0..zeros).map(|_| 0));
                    if zeros != 3 {
                        break;
                    }
                }
            }
        }
        if left != 1 || counts.len() > symbols {
            return Err(Error::Invalid);
        }
        take(data, at.div_ceil(8))?;
        Fse::new(&counts, log)
    }

    /// Reads the first state.
    fn start(&self, reader: &mut Backward) -> usize {
        reader.take(self.log) as usize
    }

    /// Moves to the next state.
    #[inline(always)]
    fn advance(&self, state: &mut usize, reader: &mut Backward) {
        let cell = self.cells[*state];
        *state = usize::from(cell.base) + reader.take(cell.bits.into()) as usize;
    }
}

/// A table for the prefix code of literals.
#[derive(Clone)]
struct Huffman {
    /// Symbol and length by the next bits.
    cells: Vec<(u8, u8)>,
    /// Bits used as index.
    log: u32,
}

impl Huffman {
    /// Reads the description of a code.
    fn read(data: &mut &[u8]) -> Result<Self, Error> {
        let header = usize::from(take(data, 1)?[0]);
        let mut weights = Vec::new();
        if header >= 128 {
            let count = header - 127;
            let bytes = take(data, count.div_ceil(2))?;
            for at in 0..count {
                let byte = bytes[at / 2];
                weights.push(if at % 2 == 0 { byte >> 4 } else { byte & 15 });
            }
        } else {
            let mut bytes = take(data, header)?;
            let table = Fse::read(&mut bytes, 6, 256)?;
            let mut reader = Backward::new(bytes)?;
            let mut states = [table.start(&mut reader), table.start(&mut reader)];
            let mut turn = 0;
            loop {
                if weights.len() > 254 {
                    return Err(Error::Invalid);
                }
                weights.push(table.cells[states[turn]].symbol);
                table.advance(&mut states[turn], &mut reader);
                if reader.left < 0 {
                    weights.push(table.cells[states[1 - turn]].symbol);
                    break;
                }
                turn = 1 - turn;
            }
        }
        Huffman::new(weights)
    }

    /// Builds the code from weights, the last of which is implied.
    fn new(mut weights: Vec<u8>) -> Result<Self, Error> {
        if weights.iter().any(|weight| *weight > 11) {
            return Err(Error::Invalid);
        }
        let sum: u32 = weights
            .iter()
            .filter(|weight| **weight > 0)
            .map(|weight| 1u32 << (weight - 1))
            .sum();
        if sum == 0 {
            return Err(Error::Invalid);
        }
        let log = sum.ilog2() + 1;
        let left = (1 << log) - sum;
        if !left.is_power_of_two() || log > 11 {
            return Err(Error::Invalid);
        }
        weights.push(left.ilog2() as u8 + 1);
        let mut cells = Vec::with_capacity(1 << log);
        for wanted in 1..=log as u8 {
            for (symbol, weight) in weights.iter().enumerate() {
                if *weight == wanted {
                    let cell = (symbol as u8, log as u8 + 1 - weight);
                    cells.resize(cells.len() + (1 << (weight - 1)), cell);
                }
            }
        }
        Ok(Huffman { cells, log })
    }

    /// Decodes `count` symbols.
    fn decode(&self, data: &[u8], count: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        let mut reader = Backward::new(data)?;
        for _ in 0..count {
            let (symbol, bits) = self.cells[reader.peek(self.log) as usize];
            reader.left -= isize::from(bits);
            out.push(symbol);
        }
        if reader.left == 0 {
            Ok(())
        } else {
            Err(Error::Invalid)
        }
    }
}

/// What blocks of a frame take over from earlier ones.
struct Frame {
    /// The last code for literals.
    huffman: Option<Huffman>,
    /// The last tables for literal lengths, offsets and match lengths.
    tables: [Option<Fse>; 3],
    /// The last three offsets, the latest first.
    recent: [usize; 3],
}

/// Decompresses Zstandard data, which may have several frames.
///
/// # Errors
///
/// Fails when the data is broken or the result larger than `limit`.
pub fn decompress(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    let mut data = data;
    let mut out = Vec::with_capacity(data.len().saturating_mul(4).min(limit));
    while !data.is_empty() {
        let magic = number(&mut data, 4)? as u32;
        if magic & 0xffff_fff0 == 0x184d_2a50 {
            let length = number(&mut data, 4)? as usize;
            take(&mut data, length)?;
        } else if magic == MAGIC {
            frame(&mut data, &mut out, limit)?;
        } else {
            return Err(Error::Invalid);
        }
    }
    Ok(out)
}

/// Decompresses a frame after its first four bytes.
fn frame(data: &mut &[u8], out: &mut Vec<u8>, limit: usize) -> Result<(), Error> {
    let header = take(data, 1)?[0];
    let single = header & 0x20 != 0;
    if !single {
        take(data, 1)?;
    }
    let dictionary = number(data, [0, 1, 2, 4][usize::from(header & 3)])?;
    if dictionary != 0 {
        return Err(Error::Invalid);
    }
    let size_bytes = match header >> 6 {
        0 => usize::from(single),
        bits => 1 << bits,
    };
    number(data, size_bytes)?;
    let mut state = Frame {
        huffman: None,
        tables: [None, None, None],
        recent: [1, 4, 8],
    };
    loop {
        let header = number(data, 3)? as usize;
        let size = header >> 3;
        match header >> 1 & 3 {
            0 => {
                let bytes = take(data, size)?;
                if out.len() + size > limit {
                    return Err(Error::TooLarge);
                }
                out.extend_from_slice(bytes);
            }
            1 => {
                let byte = take(data, 1)?[0];
                if out.len() + size > limit {
                    return Err(Error::TooLarge);
                }
                out.resize(out.len() + size, byte);
            }
            2 => state.block(take(data, size)?, out, limit)?,
            _ => return Err(Error::Invalid),
        }
        if header & 1 == 1 {
            break;
        }
    }
    if header & 4 != 0 {
        take(data, 4)?;
    }
    Ok(())
}

impl Frame {
    /// Decompresses a block.
    fn block(&mut self, data: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<(), Error> {
        let mut data = data;
        let literals = self.literals(&mut data)?;
        self.sequences(data, &literals, out, limit)
    }

    /// Reads the literals of a block.
    fn literals(&mut self, data: &mut &[u8]) -> Result<Vec<u8>, Error> {
        let first = *data.first().ok_or(Error::Truncated)?;
        let kind = first & 3;
        let format = first >> 2 & 3;
        if kind < 2 {
            let (bytes, shift) = match format {
                0 | 2 => (1, 3),
                1 => (2, 4),
                _ => (3, 4),
            };
            let size = (number(data, bytes)? >> shift) as usize;
            if size > BLOCK {
                return Err(Error::Invalid);
            }
            return if kind == 0 {
                take(data, size).map(<[u8]>::to_vec)
            } else {
                Ok(vec![take(data, 1)?[0]; size])
            };
        }
        let (bytes, width) = match format {
            0 | 1 => (3, 10),
            2 => (4, 14),
            _ => (5, 18),
        };
        let header = number(data, bytes)? >> 4;
        let mask = (1 << width) - 1;
        let size = (header & mask) as usize;
        if size > BLOCK {
            return Err(Error::Invalid);
        }
        let mut stream = take(data, (header >> width & mask) as usize)?;
        if kind == 2 {
            self.huffman = Some(Huffman::read(&mut stream)?);
        }
        let huffman = self.huffman.as_ref().ok_or(Error::Invalid)?;
        let mut out = Vec::with_capacity(size);
        if format == 0 {
            huffman.decode(stream, size, &mut out)?;
            return Ok(out);
        }
        let mut lengths = [0; 3];
        for length in &mut lengths {
            *length = number(&mut stream, 2)? as usize;
        }
        let part = size.div_ceil(4);
        for length in lengths {
            huffman.decode(take(&mut stream, length)?, part, &mut out)?;
        }
        let rest = size.checked_sub(3 * part).ok_or(Error::Invalid)?;
        huffman.decode(stream, rest, &mut out)?;
        Ok(out)
    }

    /// Reads a table as its mode says.
    fn table(&mut self, data: &mut &[u8], mode: u8, which: usize) -> Result<(), Error> {
        let (usual, usual_log, longest): (&[i16], _, _) = match which {
            0 => (&LITERAL_USUAL, 6, 9),
            1 => (&OFFSET_USUAL, 5, 8),
            _ => (&MATCH_USUAL, 6, 9),
        };
        let symbols = [36, 32, 53][which];
        let table = match mode {
            0 => Fse::new(usual, usual_log)?,
            1 => Fse::single(take(data, 1)?[0]),
            2 => Fse::read(data, longest, symbols)?,
            _ if self.tables[which].is_some() => return Ok(()),
            _ => return Err(Error::Invalid),
        };
        self.tables[which] = Some(table);
        Ok(())
    }

    /// Runs the sequences of a block.
    fn sequences(
        &mut self,
        data: &[u8],
        literals: &[u8],
        out: &mut Vec<u8>,
        limit: usize,
    ) -> Result<(), Error> {
        let mut data = data;
        let mut literals = literals;
        let count = match take(&mut data, 1)?[0] {
            255 => number(&mut data, 2)? as usize + 0x7f00,
            first @ 128.. => (usize::from(first) - 128) << 8 | number(&mut data, 1)? as usize,
            first => usize::from(first),
        };
        if count > 0 {
            let modes = take(&mut data, 1)?[0];
            self.table(&mut data, modes >> 6, 0)?;
            self.table(&mut data, modes >> 4 & 3, 1)?;
            self.table(&mut data, modes >> 2 & 3, 2)?;
            let [Some(lengths), Some(offsets), Some(matches)] = &self.tables else {
                return Err(Error::Invalid);
            };
            let mut reader = Backward::new(data)?;
            let mut length_state = lengths.start(&mut reader);
            let mut offset_state = offsets.start(&mut reader);
            let mut match_state = matches.start(&mut reader);
            for index in 0..count {
                let code = u32::from(offsets.cells[offset_state].symbol);
                if code > 31 {
                    return Err(Error::Invalid);
                }
                let offset = (1usize << code) + reader.take(code) as usize;
                let code = usize::from(matches.cells[match_state].symbol);
                let matched = match code.checked_sub(32) {
                    None => code + 3,
                    Some(at) => {
                        let bits = *MATCH_BITS.get(at).ok_or(Error::Invalid)?;
                        MATCH_BASES[at] as usize + reader.take(bits.into()) as usize
                    }
                };
                let code = usize::from(lengths.cells[length_state].symbol);
                let length = match code.checked_sub(16) {
                    None => code,
                    Some(at) => {
                        let bits = *LITERAL_BITS.get(at).ok_or(Error::Invalid)?;
                        LITERAL_BASES[at] as usize + reader.take(bits.into()) as usize
                    }
                };
                let distance = resolve(&mut self.recent, offset, length)?;
                if out.len() + length > limit {
                    return Err(Error::TooLarge);
                }
                out.extend_from_slice(take(&mut literals, length)?);
                copy_match(out, distance, matched, limit)?;
                if index + 1 < count {
                    lengths.advance(&mut length_state, &mut reader);
                    matches.advance(&mut match_state, &mut reader);
                    offsets.advance(&mut offset_state, &mut reader);
                }
            }
            if reader.left != 0 {
                return Err(Error::Invalid);
            }
        }
        if out.len() + literals.len() > limit {
            return Err(Error::TooLarge);
        }
        out.extend_from_slice(literals);
        Ok(())
    }
}

/// Turns an offset value into a distance and updates the recent ones.
fn resolve(recent: &mut [usize; 3], offset: usize, literals: usize) -> Result<usize, Error> {
    if offset > 3 {
        *recent = [offset - 3, recent[0], recent[1]];
        return Ok(recent[0]);
    }
    let index = offset - usize::from(literals > 0);
    let distance = match index {
        3 => recent[0].checked_sub(1).filter(|distance| *distance > 0),
        index => Some(recent[index]),
    }
    .ok_or(Error::Invalid)?;
    match index {
        0 => {}
        1 => recent.swap(0, 1),
        _ => *recent = [distance, recent[0], recent[1]],
    }
    Ok(distance)
}
