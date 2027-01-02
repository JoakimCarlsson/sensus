//! Decompression of deflate data.

use crate::bits::Reader;
use crate::huffman::Decoder;
use crate::{Error, copy_match};

/// Shortest length of each length symbol from 257.
pub(crate) const LENGTHS: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
/// Extra bits of each length symbol from 257.
pub(crate) const LENGTH_BITS: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
/// Shortest distance of each distance symbol.
pub(crate) const DISTANCES: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
/// Order in which the lengths of the code for code lengths are stored.
pub(crate) const ORDER: [u8; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Returns the number of extra bits of a distance symbol.
pub(crate) fn distance_bits(symbol: usize) -> u32 {
    (symbol as u32 / 2).saturating_sub(1)
}

/// Decompresses raw deflate data. Returns the result and the number of bytes
/// read.
///
/// # Errors
///
/// Fails when the data is broken or the result larger than `limit`.
pub fn inflate(data: &[u8], limit: usize) -> Result<(Vec<u8>, usize), Error> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(3).min(limit));
    let read = inflate_onto(data, &mut out, limit)?;
    Ok((out, read))
}

/// Decompresses raw deflate data behind what is there, up to where it is broken.
/// Returns the number of bytes read.
///
/// # Errors
///
/// Fails when the data is broken or the result larger than `limit`.
pub(crate) fn inflate_onto(data: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<usize, Error> {
    let mut reader = Reader::new(data);
    loop {
        let last = reader.take(1)? == 1;
        match reader.take(2)? {
            0 => stored(&mut reader, out, limit)?,
            1 => {
                let (literals, distances) = fixed_codes()?;
                block(&mut reader, out, &literals, &distances, limit)?;
            }
            2 => {
                let (literals, distances) = read_codes(&mut reader)?;
                block(&mut reader, out, &literals, &distances, limit)?;
            }
            _ => return Err(Error::Invalid),
        }
        if last {
            reader.align();
            return Ok(reader.position());
        }
    }
}

/// Returns the codes of literals and distances that need no description.
///
/// # Errors
///
/// Never fails, as the codes are complete.
pub(crate) fn fixed_codes() -> Result<(Decoder, Decoder), Error> {
    let mut lengths = [8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    Ok((
        Decoder::new(&lengths, false)?,
        Decoder::new(&[5; 32], false)?,
    ))
}

/// Reads the rest of a copy after its first symbol. Returns its length and
/// distance.
///
/// # Errors
///
/// Fails at the end of the input and for symbols that mean nothing.
#[inline(always)]
pub(crate) fn read_match(
    reader: &mut Reader,
    symbol: u16,
    distances: &Decoder,
) -> Result<(usize, usize), Error> {
    let index = usize::from(symbol) - 257;
    let bits = u32::from(*LENGTH_BITS.get(index).ok_or(Error::Invalid)?);
    let length = usize::from(LENGTHS[index]) + reader.take(bits)? as usize;
    let symbol = usize::from(distances.read(reader)?);
    let start = *DISTANCES.get(symbol).ok_or(Error::Invalid)?;
    let distance = usize::from(start) + reader.take(distance_bits(symbol))? as usize;
    Ok((length, distance))
}

/// Copies a block that is not compressed.
fn stored(reader: &mut Reader, out: &mut Vec<u8>, limit: usize) -> Result<(), Error> {
    reader.align();
    let length = reader.take(16)?;
    if reader.take(16)? != length ^ 0xffff {
        return Err(Error::Invalid);
    }
    let (bytes, is_whole) = reader.most_bytes(length as usize);
    if out.len() + bytes.len() > limit {
        return Err(Error::TooLarge);
    }
    out.extend_from_slice(bytes);
    if is_whole {
        Ok(())
    } else {
        Err(Error::Truncated)
    }
}

/// Reads the codes of a block.
pub(crate) fn read_codes(reader: &mut Reader) -> Result<(Decoder, Decoder), Error> {
    let literals = reader.take(5)? as usize + 257;
    let distances = reader.take(5)? as usize + 1;
    let count = reader.take(4)? as usize + 4;
    if literals > 286 {
        return Err(Error::Invalid);
    }
    let mut lengths = [0; 19];
    for symbol in &ORDER[..count] {
        lengths[usize::from(*symbol)] = reader.take(3)? as u8;
    }
    let decoder = Decoder::new(&lengths, true)?;
    let mut lengths = [0; 320];
    let total = literals + distances;
    let mut at = 0;
    while at < total {
        reader.refill();
        let symbol = decoder.read(reader)?;
        let (value, count) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 if at == 0 => return Err(Error::Invalid),
            16 => (lengths[at - 1], reader.take(2)? + 3),
            17 => (0, reader.take(3)? + 3),
            _ => (0, reader.take(7)? + 11),
        };
        let end = at + count as usize;
        if end > total {
            return Err(Error::Invalid);
        }
        lengths[at..end].fill(value);
        at = end;
    }
    Ok((
        Decoder::new(&lengths[..literals], true)?,
        Decoder::new(&lengths[literals..total], true)?,
    ))
}

/// Decompresses the contents of a block.
fn block(
    reader: &mut Reader,
    out: &mut Vec<u8>,
    literals: &Decoder,
    distances: &Decoder,
    limit: usize,
) -> Result<(), Error> {
    loop {
        reader.refill();
        let mut symbol = literals.read(reader)?;
        if symbol < 256 {
            out.push(symbol as u8);
            symbol = literals.read(reader)?;
            if symbol < 256 {
                out.push(symbol as u8);
                if out.len() > limit {
                    return Err(Error::TooLarge);
                }
                continue;
            }
            reader.refill();
        }
        if symbol == 256 {
            return if out.len() > limit {
                Err(Error::TooLarge)
            } else {
                Ok(())
            };
        }
        let (length, distance) = read_match(reader, symbol, distances)?;
        copy_match(out, distance, length, limit)?;
    }
}
