//! Compression to deflate data, tuned for speed.

use crate::bits::Writer;
use crate::gzip::HEADER;
use crate::huffman::{codes, lengths};
use crate::inflate::{DISTANCES, LENGTH_BITS, LENGTHS, ORDER, distance_bits};
use crate::stream::Wrapper;

/// Farthest a match may reach back.
const WINDOW: usize = 32 * 1024;
/// Bits of the hash of four bytes.
const HASH_BITS: u32 = 15;
/// Longest match.
const LONGEST: usize = 258;
/// Items collected before a block is written.
const BLOCK: usize = 32 * 1024;
/// How much data a [`Packer`] collects before it works on it.
const CHUNK: usize = 64 * 1024;

/// Compresses data as zlib data, with a header and checksum.
pub fn zlib(data: &[u8]) -> Vec<u8> {
    let mut packing = Packing::new(vec![0x78, 0x01]);
    packing.writer.out.reserve(data.len() / 4);
    packing.run(data, 0);
    let mut out = packing.finish();
    out.extend(crate::adler32(data).to_be_bytes());
    out
}

/// Compresses data as raw deflate data.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut packing = Packing::new(Vec::with_capacity(data.len() / 4));
    packing.run(data, 0);
    packing.finish()
}

/// Compresses data that comes in parts.
pub struct Packer {
    /// The data that matches may reach back to, and what is left to do.
    data: Vec<u8>,
    /// What was done.
    packing: Packing,
    /// What goes around the result.
    wrapper: Wrapper,
    /// The checksum.
    sum: u32,
    /// How many bytes there were, without the highest bits.
    total: u32,
}

impl Default for Packer {
    fn default() -> Packer {
        Packer::new(Wrapper::Zlib)
    }
}

impl Packer {
    /// Begins before the first byte.
    pub fn new(wrapper: Wrapper) -> Packer {
        let header = match wrapper {
            Wrapper::Gzip => HEADER.to_vec(),
            Wrapper::Zlib => vec![0x78, 0x01],
            Wrapper::Raw => Vec::new(),
        };
        Packer {
            data: Vec::with_capacity(4 * CHUNK),
            packing: Packing::new(header),
            wrapper,
            sum: wrapper.first_sum(),
            total: 0,
        }
    }

    /// Adds data.
    pub fn write(&mut self, part: &[u8]) {
        self.sum = self.wrapper.sum(self.sum, part);
        self.total = self.total.wrapping_add(part.len() as u32);
        self.data.extend_from_slice(part);
        if self.data.len() - self.packing.at < CHUNK {
            return;
        }
        self.packing.run(&self.data, LONGEST + 4);
        if self.packing.at > 2 * CHUNK {
            let old = self.packing.at - WINDOW;
            self.data.drain(..old);
            self.packing.forget(old);
        }
    }

    /// Returns what is compressed so far, without what was returned before.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.packing.writer.out)
    }

    /// Returns everything compressed that was not taken.
    pub fn finish(mut self) -> Vec<u8> {
        self.packing.run(&self.data, 0);
        let mut out = self.packing.finish();
        match self.wrapper {
            Wrapper::Gzip => {
                out.extend(self.sum.to_le_bytes());
                out.extend(self.total.to_le_bytes());
            }
            Wrapper::Zlib => out.extend(self.sum.to_be_bytes()),
            Wrapper::Raw => {}
        }
        out
    }
}

/// Compression that is under way.
struct Packing {
    /// Takes the result.
    writer: Writer,
    /// One more than where four bytes with a hash were seen last.
    table: Vec<u32>,
    /// Literals and matches that were not written yet.
    items: Vec<u32>,
    /// Where to go on.
    at: usize,
    /// How often nothing was found in a row.
    misses: usize,
}

impl Packing {
    /// Begins behind some bytes.
    fn new(out: Vec<u8>) -> Packing {
        let mut writer = Writer::default();
        writer.out = out;
        Packing {
            writer,
            table: vec![0; 1 << HASH_BITS],
            items: Vec::with_capacity(BLOCK),
            at: 0,
            misses: 0,
        }
    }

    /// Compresses all but the last bytes.
    fn run(&mut self, data: &[u8], left: usize) {
        let mut at = self.at;
        while at + left < data.len() {
            let found = longest_match(data, at, &mut self.table);
            match found {
                Some((distance, length)) => {
                    self.items.push((length as u32) << 16 | distance as u32);
                    let end = at + length;
                    if length < 32 {
                        for inside in (at + 1..end).step_by(2) {
                            remember(data, inside, &mut self.table);
                        }
                    }
                    at = end;
                    self.misses = 0;
                }
                None => {
                    let step = (1 + (self.misses >> 6)).min(data.len() - at);
                    let literals = data[at..at + step].iter();
                    self.items.extend(literals.map(|byte| u32::from(*byte)));
                    at += step;
                    self.misses += 1;
                }
            }
            if self.items.len() >= BLOCK - 1024 {
                write_block(&mut self.writer, &self.items, false);
                self.items.clear();
            }
        }
        self.at = at;
    }

    /// Notes that the first bytes of the data were removed.
    fn forget(&mut self, count: usize) {
        self.at -= count;
        for place in &mut self.table {
            *place = place.saturating_sub(count as u32);
        }
    }

    /// Ends the last block and returns the result.
    fn finish(mut self) -> Vec<u8> {
        write_block(&mut self.writer, &self.items, true);
        self.writer.align();
        self.writer.out
    }
}

/// Returns the hash of the four bytes at an offset.
#[inline(always)]
fn hash(data: &[u8], at: usize) -> Option<(usize, u32)> {
    let bytes = data.get(at..at + 4)?;
    let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let slot = word.wrapping_mul(0x9e37_79b1) >> (32 - HASH_BITS);
    Some((slot as usize, word))
}

/// Notes where the four bytes at an offset occur.
#[inline(always)]
fn remember(data: &[u8], at: usize, table: &mut [u32]) {
    if let Some((slot, _)) = hash(data, at) {
        table[slot] = at as u32 + 1;
    }
}

/// Finds an earlier copy of what stands at `at`. Returns its distance and
/// length.
#[inline(always)]
fn longest_match(data: &[u8], at: usize, table: &mut [u32]) -> Option<(usize, usize)> {
    let (slot, word) = hash(data, at)?;
    let old = std::mem::replace(&mut table[slot], at as u32 + 1);
    let start = (old as usize).checked_sub(1)?;
    let distance = at - start;
    if distance > WINDOW || distance == 0 {
        return None;
    }
    let (_, other) = hash(data, start)?;
    if other != word {
        return None;
    }
    let limit = LONGEST.min(data.len() - at);
    let (first, second) = (&data[start..start + limit], &data[at..at + limit]);
    let mut length = 4;
    while length + 8 <= limit {
        let a = u64::from_le_bytes(first[length..length + 8].try_into().unwrap_or_default());
        let b = u64::from_le_bytes(second[length..length + 8].try_into().unwrap_or_default());
        if a != b {
            return Some((distance, length + ((a ^ b).trailing_zeros() / 8) as usize));
        }
        length += 8;
    }
    while length < limit && first[length] == second[length] {
        length += 1;
    }
    Some((distance, length))
}

/// Returns the symbol of a length, counted from 257.
#[inline(always)]
fn length_symbol(length: usize) -> usize {
    if length == LONGEST {
        return 28;
    }
    if length < 11 {
        return length - 3;
    }
    let value = length - 3;
    let bits = value.ilog2() as usize - 2;
    bits * 4 + (value >> bits)
}

/// Returns the symbol of a distance.
#[inline(always)]
fn distance_symbol(distance: usize) -> usize {
    let value = distance - 1;
    if value < 4 {
        return value;
    }
    let bits = value.ilog2() as usize - 1;
    bits * 2 + (value >> bits)
}

/// Writes a block of literals and matches with codes made for it.
fn write_block(writer: &mut Writer, items: &[u32], last: bool) {
    let mut literal_counts = [0u32; 286];
    let mut distance_counts = [0u32; 30];
    for item in items {
        let length = (item >> 16) as usize;
        if length == 0 {
            literal_counts[*item as usize] += 1;
        } else {
            literal_counts[257 + length_symbol(length)] += 1;
            distance_counts[distance_symbol((item & 0xffff) as usize)] += 1;
        }
    }
    literal_counts[256] = 1;
    let mut literal_lengths = lengths(&literal_counts, 15);
    let mut distance_lengths = lengths(&distance_counts, 15);
    let used = |lengths: &[u8], least: usize| {
        let end = lengths.iter().rposition(|length| *length > 0);
        end.map_or(least, |end| (end + 1).max(least))
    };
    if literal_lengths.iter().filter(|length| **length > 0).count() < 2 {
        literal_lengths[0] = 1;
    }
    literal_lengths.truncate(used(&literal_lengths, 257));
    distance_lengths.truncate(used(&distance_lengths, 1));
    writer.put(last.into(), 1);
    writer.put(2, 2);
    write_lengths(writer, &literal_lengths, &distance_lengths);
    let literal_codes = codes(&literal_lengths);
    let distance_codes = codes(&distance_lengths);
    for item in items {
        let length = (item >> 16) as usize;
        if length == 0 {
            let symbol = *item as usize;
            writer.put(literal_codes[symbol].into(), literal_lengths[symbol].into());
            continue;
        }
        let symbol = length_symbol(length);
        writer.put(
            literal_codes[257 + symbol].into(),
            literal_lengths[257 + symbol].into(),
        );
        writer.put(
            (length - usize::from(LENGTHS[symbol])) as u32,
            LENGTH_BITS[symbol].into(),
        );
        let distance = (item & 0xffff) as usize;
        let symbol = distance_symbol(distance);
        writer.put(
            distance_codes[symbol].into(),
            distance_lengths[symbol].into(),
        );
        writer.put(
            (distance - usize::from(DISTANCES[symbol])) as u32,
            distance_bits(symbol),
        );
    }
    writer.put(literal_codes[256].into(), literal_lengths[256].into());
}

/// Writes the code lengths of a block.
fn write_lengths(writer: &mut Writer, literals: &[u8], distances: &[u8]) {
    let all: Vec<u8> = literals.iter().chain(distances).copied().collect();
    let mut runs: Vec<(u8, u8, u8)> = Vec::new();
    let mut at = 0;
    while at < all.len() {
        let value = all[at];
        let run = all[at..].iter().take_while(|next| **next == value).count();
        let taken = if value == 0 && run >= 11 {
            let taken = run.min(138);
            runs.push((18, (taken - 11) as u8, 7));
            taken
        } else if value == 0 && run >= 3 {
            let taken = run.min(10);
            runs.push((17, (taken - 3) as u8, 3));
            taken
        } else if run >= 4 {
            let taken = (run - 1).min(6);
            runs.push((value, 0, 0));
            runs.push((16, (taken - 3) as u8, 2));
            taken + 1
        } else {
            runs.push((value, 0, 0));
            1
        };
        at += taken;
    }
    let mut counts = [0u32; 19];
    for (symbol, _, _) in &runs {
        counts[usize::from(*symbol)] += 1;
    }
    let mut code_lengths = lengths(&counts, 7);
    if code_lengths.iter().filter(|length| **length > 0).count() < 2 {
        let spare = usize::from(code_lengths[0] > 0);
        code_lengths[spare] = 1;
    }
    let code = codes(&code_lengths);
    let count = ORDER
        .iter()
        .rposition(|symbol| code_lengths[usize::from(*symbol)] > 0)
        .map_or(4, |at| (at + 1).max(4));
    writer.put(literals.len() as u32 - 257, 5);
    writer.put(distances.len() as u32 - 1, 5);
    writer.put(count as u32 - 4, 4);
    for symbol in &ORDER[..count] {
        writer.put(code_lengths[usize::from(*symbol)].into(), 3);
    }
    for (symbol, extra, bits) in runs {
        let symbol = usize::from(symbol);
        writer.put(code[symbol].into(), code_lengths[symbol].into());
        writer.put(extra.into(), bits.into());
    }
}
