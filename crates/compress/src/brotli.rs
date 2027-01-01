//! Decompression of Brotli data, RFC 7932.

use crate::bits::Reader;
use crate::huffman::Decoder;
use crate::{Error, copy_match};

/// The words every decoder knows.
static DICTIONARY: &[u8; 122_784] = include_bytes!("brotli.bin");
/// Bits of the index of dictionary words by length.
const WORD_BITS: [u8; 25] = [
    0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5,
];
/// Order in which the lengths of the code for code lengths are stored.
const ORDER: [u8; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
/// Extra bits of insert lengths.
const INSERT_BITS: [u8; 24] = [
    0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 12, 14, 24,
];
/// Extra bits of copy lengths.
const COPY_BITS: [u8; 24] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 24,
];
/// Extra bits of block lengths.
const BLOCK_BITS: [u8; 26] = [
    2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 7, 8, 9, 10, 11, 12, 13, 24,
];

/// Returns the smallest value of a symbol whose predecessors have extra bits.
const fn bases<const N: usize>(first: u32, bits: [u8; N]) -> [u32; N] {
    let mut out = [first; N];
    let mut at = 1;
    while at < N {
        out[at] = out[at - 1] + (1 << bits[at - 1]);
        at += 1;
    }
    out
}

static INSERT_BASES: [u32; 24] = bases(0, INSERT_BITS);
static COPY_BASES: [u32; 24] = bases(2, COPY_BITS);
static BLOCK_BASES: [u32; 26] = bases(1, BLOCK_BITS);

/// What a transform does to a word between prefix and suffix.
#[derive(Clone, Copy)]
enum Change {
    /// Nothing.
    Keep,
    /// Leaves out bytes at the start.
    First(u8),
    /// Leaves out bytes at the end.
    Last(u8),
    /// Makes the first letter upper case.
    Upper,
    /// Makes all letters upper case.
    AllUpper,
}

/// The transforms: prefix, change and suffix.
static TRANSFORMS: [(&str, Change, &str); 121] = {
    use Change::{AllUpper, First, Keep, Last, Upper};
    [
        ("", Keep, ""),
        ("", Keep, " "),
        (" ", Keep, " "),
        ("", First(1), ""),
        ("", Upper, " "),
        ("", Keep, " the "),
        (" ", Keep, ""),
        ("s ", Keep, " "),
        ("", Keep, " of "),
        ("", Upper, ""),
        ("", Keep, " and "),
        ("", First(2), ""),
        ("", Last(1), ""),
        (", ", Keep, " "),
        ("", Keep, ", "),
        (" ", Upper, " "),
        ("", Keep, " in "),
        ("", Keep, " to "),
        ("e ", Keep, " "),
        ("", Keep, "\""),
        ("", Keep, "."),
        ("", Keep, "\">"),
        ("", Keep, "\n"),
        ("", Last(3), ""),
        ("", Keep, "]"),
        ("", Keep, " for "),
        ("", First(3), ""),
        ("", Last(2), ""),
        ("", Keep, " a "),
        ("", Keep, " that "),
        (" ", Upper, ""),
        ("", Keep, ". "),
        (".", Keep, ""),
        (" ", Keep, ", "),
        ("", First(4), ""),
        ("", Keep, " with "),
        ("", Keep, "'"),
        ("", Keep, " from "),
        ("", Keep, " by "),
        ("", First(5), ""),
        ("", First(6), ""),
        (" the ", Keep, ""),
        ("", Last(4), ""),
        ("", Keep, ". The "),
        ("", AllUpper, ""),
        ("", Keep, " on "),
        ("", Keep, " as "),
        ("", Keep, " is "),
        ("", Last(7), ""),
        ("", Last(1), "ing "),
        ("", Keep, "\n\t"),
        ("", Keep, ":"),
        (" ", Keep, ". "),
        ("", Keep, "ed "),
        ("", First(9), ""),
        ("", First(7), ""),
        ("", Last(6), ""),
        ("", Keep, "("),
        ("", Upper, ", "),
        ("", Last(8), ""),
        ("", Keep, " at "),
        ("", Keep, "ly "),
        (" the ", Keep, " of "),
        ("", Last(5), ""),
        ("", Last(9), ""),
        (" ", Upper, ", "),
        ("", Upper, "\""),
        (".", Keep, "("),
        ("", AllUpper, " "),
        ("", Upper, "\">"),
        ("", Keep, "=\""),
        (" ", Keep, "."),
        (".com/", Keep, ""),
        (" the ", Keep, " of the "),
        ("", Upper, "'"),
        ("", Keep, ". This "),
        ("", Keep, ","),
        (".", Keep, " "),
        ("", Upper, "("),
        ("", Upper, "."),
        ("", Keep, " not "),
        (" ", Keep, "=\""),
        ("", Keep, "er "),
        (" ", AllUpper, " "),
        ("", Keep, "al "),
        (" ", AllUpper, ""),
        ("", Keep, "='"),
        ("", AllUpper, "\""),
        ("", Upper, ". "),
        (" ", Keep, "("),
        ("", Keep, "ful "),
        (" ", Upper, ". "),
        ("", Keep, "ive "),
        ("", Keep, "less "),
        ("", AllUpper, "'"),
        ("", Keep, "est "),
        (" ", Upper, "."),
        ("", AllUpper, "\">"),
        (" ", Keep, "='"),
        ("", Upper, ","),
        ("", Keep, "ize "),
        ("", AllUpper, "."),
        ("\u{a0}", Keep, ""),
        (" ", Keep, ","),
        ("", Upper, "=\""),
        ("", AllUpper, "=\""),
        ("", Keep, "ous "),
        ("", AllUpper, ", "),
        ("", Upper, "='"),
        (" ", Upper, ","),
        (" ", AllUpper, "=\""),
        (" ", AllUpper, ", "),
        ("", AllUpper, ","),
        ("", AllUpper, "("),
        ("", AllUpper, ". "),
        (" ", AllUpper, "."),
        ("", AllUpper, "='"),
        (" ", AllUpper, ". "),
        (" ", Upper, "=\""),
        (" ", AllUpper, "='"),
        (" ", Upper, "='"),
    ]
};

/// Makes the letter at the start of `word` upper case. Returns its length.
fn upper(word: &mut [u8]) -> usize {
    match word {
        [first, ..] if *first < 0xc0 => {
            first.make_ascii_uppercase();
            1
        }
        [first, second, ..] if *first < 0xe0 => {
            *second ^= 32;
            2
        }
        [_, _, third, ..] => {
            *third ^= 5;
            3
        }
        rest => rest.len().max(1),
    }
}

/// Appends a dictionary word.
fn push_word(out: &mut Vec<u8>, length: usize, address: usize) -> Result<(), Error> {
    let bits = u32::from(*WORD_BITS.get(length).ok_or(Error::Invalid)?);
    if bits == 0 {
        return Err(Error::Invalid);
    }
    let offset: usize = (4..length)
        .map(|shorter| shorter << WORD_BITS[shorter])
        .sum();
    let index = address & ((1 << bits) - 1);
    let (prefix, change, suffix) = TRANSFORMS.get(address >> bits).ok_or(Error::Invalid)?;
    let start = offset + index * length;
    let mut word = &DICTIONARY[start..start + length];
    match change {
        Change::First(count) => word = word.get(usize::from(*count)..).unwrap_or_default(),
        Change::Last(count) => {
            word = &word[..word.len().saturating_sub(usize::from(*count))];
        }
        _ => {}
    }
    out.extend_from_slice(prefix.as_bytes());
    let at = out.len();
    out.extend_from_slice(word);
    match change {
        Change::Upper => {
            upper(&mut out[at..]);
        }
        Change::AllUpper => {
            let mut at = at;
            while at < out.len() {
                at += upper(&mut out[at..]);
            }
        }
        _ => {}
    }
    out.extend_from_slice(suffix.as_bytes());
    Ok(())
}

/// Reads a number from 1 to 256.
fn small_number(reader: &mut Reader) -> Result<usize, Error> {
    if reader.take(1)? == 0 {
        return Ok(1);
    }
    let bits = reader.take(3)?;
    Ok(1 + (1 << bits) + reader.take(bits)? as usize)
}

/// Reads a prefix code over `size` symbols.
fn read_code(reader: &mut Reader, size: usize) -> Result<Decoder, Error> {
    let skip = reader.take(2)?;
    if skip == 1 {
        return simple_code(reader, size);
    }
    let mut code_lengths = [0u8; 18];
    let mut space = 32i32;
    let mut used = 0;
    for symbol in &ORDER[skip as usize..] {
        reader.refill();
        let (length, bits) = match reader.peek() & 15 {
            0 | 4 | 8 | 12 => (0, 2),
            1 | 5 | 9 | 13 => (4, 2),
            2 | 6 | 10 | 14 => (3, 2),
            3 | 11 => (2, 3),
            7 => (1, 4),
            _ => (5, 4),
        };
        reader.consume(bits)?;
        code_lengths[usize::from(*symbol)] = length;
        if length > 0 {
            used += 1;
            space -= 32 >> length;
            if space <= 0 {
                break;
            }
        }
    }
    let decoder = if used == 1 {
        let only = code_lengths.iter().position(|length| *length > 0);
        Decoder::single(only.unwrap_or(0) as u16)
    } else {
        Decoder::new(&code_lengths, false)?
    };
    let mut lengths = vec![0u8; size];
    let mut at = 0;
    let mut space = 1i32 << 15;
    let mut previous = 8;
    let mut repeat = 0usize;
    let mut repeated = 0;
    while at < size && space > 0 {
        reader.refill();
        let symbol = decoder.read(reader)? as u8;
        if symbol < 16 {
            lengths[at] = symbol;
            at += 1;
            repeat = 0;
            if symbol > 0 {
                previous = symbol;
                space -= 1 << (15 - symbol);
            }
            continue;
        }
        let bits = if symbol == 16 { 2 } else { 3 };
        let value = if symbol == 16 { previous } else { 0 };
        if repeated != symbol {
            repeat = 0;
        }
        repeated = symbol;
        let old = repeat;
        if repeat > 0 {
            repeat = (repeat - 2) << bits;
        }
        repeat += reader.take(bits)? as usize + 3;
        let count = repeat - old;
        let end = at + count;
        lengths.get_mut(at..end).ok_or(Error::Invalid)?.fill(value);
        at = end;
        if value > 0 {
            space -= (count as i32) << (15 - value);
        }
    }
    if space != 0 {
        return Err(Error::Invalid);
    }
    Decoder::new(&lengths, false)
}

/// Reads a code of up to four symbols.
fn simple_code(reader: &mut Reader, size: usize) -> Result<Decoder, Error> {
    let count = reader.take(2)? as usize + 1;
    let bits = (size - 1).checked_ilog2().map_or(0, |log| log + 1);
    let mut symbols = [0u16; 4];
    for at in 0..count {
        let symbol = reader.take(bits)? as u16;
        if usize::from(symbol) >= size || symbols[..at].contains(&symbol) {
            return Err(Error::Invalid);
        }
        symbols[at] = symbol;
    }
    let lengths: &[u8] = match count {
        1 => return Ok(Decoder::single(symbols[0])),
        2 => &[1, 1],
        3 => &[1, 2, 2],
        _ if reader.take(1)? == 1 => &[1, 2, 3, 3],
        _ => &[2, 2, 2, 2],
    };
    let mut all = vec![0; size];
    for (symbol, length) in symbols.iter().zip(lengths) {
        all[usize::from(*symbol)] = *length;
    }
    Decoder::new(&all, false)
}

/// The block types of literals, commands or distances.
struct Blocks {
    /// Number of types.
    count: usize,
    /// Codes for types and lengths, when there are several types.
    codes: Option<(Decoder, Decoder)>,
    /// The current type.
    current: usize,
    /// The type before.
    previous: usize,
    /// Symbols left in the current block.
    left: usize,
}

impl Blocks {
    /// Reads the block types of one category.
    fn read(reader: &mut Reader) -> Result<Self, Error> {
        let count = small_number(reader)?;
        let mut blocks = Blocks {
            count,
            codes: None,
            current: 0,
            previous: 1,
            left: 1 << 28,
        };
        if count > 1 {
            let types = read_code(reader, count + 2)?;
            let lengths = read_code(reader, 26)?;
            blocks.left = block_length(reader, &lengths)?;
            blocks.codes = Some((types, lengths));
        }
        Ok(blocks)
    }

    /// Accounts for a symbol, starting the next block when the current one is
    /// used up.
    #[inline(always)]
    fn step(&mut self, reader: &mut Reader) -> Result<(), Error> {
        if self.left == 0 {
            self.switch(reader)?;
        }
        self.left -= 1;
        Ok(())
    }

    /// Starts the next block.
    #[cold]
    fn switch(&mut self, reader: &mut Reader) -> Result<(), Error> {
        let (types, lengths) = self.codes.as_ref().ok_or(Error::Invalid)?;
        reader.refill();
        let next = match types.read(reader)? {
            0 => self.previous,
            1 => (self.current + 1) % self.count,
            symbol => usize::from(symbol) - 2,
        };
        self.previous = self.current;
        self.current = next;
        self.left = block_length(reader, lengths)?;
        Ok(())
    }
}

/// Reads the length of a block.
fn block_length(reader: &mut Reader, code: &Decoder) -> Result<usize, Error> {
    reader.refill();
    let symbol = usize::from(code.read(reader)?);
    let extra = reader.take(BLOCK_BITS[symbol].into())?;
    Ok((BLOCK_BASES[symbol] + extra) as usize)
}

/// Reads a map from contexts to codes. Returns it with the number of codes.
fn read_map(reader: &mut Reader, size: usize) -> Result<(Vec<u8>, usize), Error> {
    let codes = small_number(reader)?;
    let mut map = vec![0u8; size];
    if codes == 1 {
        return Ok((map, 1));
    }
    let longest = if reader.take(1)? == 1 {
        reader.take(4)? + 1
    } else {
        0
    };
    let decoder = read_code(reader, codes + longest as usize)?;
    let mut at = 0;
    while at < size {
        reader.refill();
        let symbol = u32::from(decoder.read(reader)?);
        if symbol == 0 {
            at += 1;
        } else if symbol <= longest {
            at += (1 << symbol) + reader.take(symbol)? as usize;
        } else {
            map[at] = (symbol - longest) as u8;
            at += 1;
        }
    }
    if at > size {
        return Err(Error::Invalid);
    }
    if reader.take(1)? == 1 {
        let mut recent: Vec<u8> = (0..=255).collect();
        for value in &mut map {
            let index = usize::from(*value);
            let found = recent[index];
            recent.copy_within(..index, 1);
            recent[0] = found;
            *value = found;
        }
    }
    Ok((map, codes))
}

/// Returns the class of a byte for UTF-8 contexts, as last byte.
fn utf8_first(byte: u8) -> u8 {
    const CLASSES: [u8; 128] = [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 8, 12, 16, 12, 12, 20, 12, 16, 24, 28, 12, 12, 32, 12, 36, 12, 44, 44, 44, 44, 44,
        44, 44, 44, 44, 44, 32, 32, 24, 40, 28, 12, 12, 48, 52, 52, 52, 48, 52, 52, 52, 48, 52, 52,
        52, 52, 52, 48, 52, 52, 52, 52, 52, 48, 52, 52, 52, 52, 52, 24, 12, 28, 12, 12, 12, 56, 60,
        60, 60, 56, 60, 60, 60, 56, 60, 60, 60, 60, 60, 56, 60, 60, 60, 60, 60, 56, 60, 60, 60, 60,
        60, 24, 12, 28, 12, 0,
    ];
    match byte {
        0..=127 => CLASSES[usize::from(byte)],
        128..=191 => byte & 1,
        _ => 2 + (byte & 1),
    }
}

/// Returns the class of a byte for UTF-8 contexts, as the byte before last.
fn utf8_second(byte: u8) -> u8 {
    match byte {
        0..=31 | 127..=223 => 0,
        b'0'..=b'9' | b'A'..=b'Z' | 224..=255 => 2,
        b'a'..=b'z' => 3,
        b' ' => 0,
        _ => 1,
    }
}

/// Returns the class of a byte for signed contexts.
fn signed(byte: u8) -> u8 {
    match byte {
        0 => 0,
        1..=15 => 1,
        16..=63 => 2,
        64..=127 => 3,
        128..=191 => 4,
        192..=239 => 5,
        240..=254 => 6,
        255 => 7,
    }
}

/// Returns the context of a literal after two bytes.
#[inline(always)]
fn literal_context(mode: u8, last: u8, before: u8) -> u8 {
    match mode {
        0 => last & 63,
        1 => last >> 2,
        2 => utf8_first(last) | utf8_second(before),
        _ => signed(last) << 3 | signed(before),
    }
}

/// Decompresses Brotli data.
///
/// # Errors
///
/// Fails when the data is broken or the result larger than `limit`.
pub fn decompress(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    let mut reader = Reader::new(data);
    let window = window_bits(&mut reader)?;
    let mut state = State {
        out: Vec::with_capacity(data.len().saturating_mul(4).min(limit)),
        recent: [16, 15, 11, 4],
        window: (1 << window) - 16,
        limit,
    };
    loop {
        let last = reader.take(1)? == 1;
        if last && reader.take(1)? == 1 {
            break;
        }
        let nibbles = reader.take(2)?;
        if nibbles == 3 {
            if reader.take(1)? != 0 {
                return Err(Error::Invalid);
            }
            let bytes = reader.take(2)?;
            let skip = if bytes == 0 {
                0
            } else {
                reader.take(bytes * 8)? as usize + 1
            };
            reader.align();
            reader.bytes(skip)?;
        } else {
            let length = reader.take((nibbles + 4) * 4)? as usize + 1;
            if state.out.len() + length > limit {
                return Err(Error::TooLarge);
            }
            if !last && reader.take(1)? == 1 {
                reader.align();
                let bytes = reader.bytes(length)?;
                state.out.extend_from_slice(bytes);
            } else {
                state.block(&mut reader, length)?;
            }
        }
        if last {
            break;
        }
    }
    reader.align();
    if reader.position() < data.len() {
        return Err(Error::Invalid);
    }
    Ok(state.out)
}

/// Reads the size of the window as a power of two.
fn window_bits(reader: &mut Reader) -> Result<u32, Error> {
    if reader.take(1)? == 0 {
        return Ok(16);
    }
    let bits = reader.take(3)?;
    if bits != 0 {
        return Ok(17 + bits);
    }
    match reader.take(3)? {
        0 => Ok(17),
        1 => Err(Error::Invalid),
        bits => Ok(8 + bits),
    }
}

/// What lasts from one block of data to the next.
struct State {
    /// The result so far.
    out: Vec<u8>,
    /// The last four distances, the latest at the end.
    recent: [usize; 4],
    /// The farthest a copy may reach back.
    window: usize,
    /// The largest result allowed.
    limit: usize,
}

impl State {
    /// Decompresses a block that yields `length` bytes.
    fn block(&mut self, reader: &mut Reader, length: usize) -> Result<(), Error> {
        let mut literals = Blocks::read(reader)?;
        let mut commands = Blocks::read(reader)?;
        let mut distances = Blocks::read(reader)?;
        let postfix = reader.take(2)?;
        let direct = (reader.take(4)? as usize) << postfix;
        let modes: Vec<u8> = (0..literals.count)
            .map(|_| reader.take(2).map(|mode| mode as u8))
            .collect::<Result<_, _>>()?;
        let (literal_map, literal_count) = read_map(reader, literals.count * 64)?;
        let (distance_map, distance_count) = read_map(reader, distances.count * 4)?;
        let read_codes = |reader: &mut Reader, count: usize, size: usize| {
            (0..count)
                .map(|_| read_code(reader, size))
                .collect::<Result<Vec<_>, _>>()
        };
        let literal_codes = read_codes(reader, literal_count, 256)?;
        let command_codes = read_codes(reader, commands.count, 704)?;
        let size = 16 + direct + (48 << postfix);
        let distance_codes = read_codes(reader, distance_count, size)?;
        let end = self.out.len() + length;
        while self.out.len() < end {
            commands.step(reader)?;
            reader.refill();
            let command = usize::from(command_codes[commands.current].read(reader)?);
            const CELLS: [(usize, usize); 11] = [
                (0, 0),
                (0, 8),
                (0, 0),
                (0, 8),
                (8, 0),
                (8, 8),
                (0, 16),
                (16, 0),
                (8, 16),
                (16, 8),
                (16, 16),
            ];
            let (insert, copy) = CELLS[command >> 6];
            let insert = insert + (command >> 3 & 7);
            let copy = copy + (command & 7);
            let inserted = INSERT_BASES[insert] + reader.take(INSERT_BITS[insert].into())?;
            let copied = (COPY_BASES[copy] + reader.take(COPY_BITS[copy].into())?) as usize;
            if self.out.len() + inserted as usize > end {
                return Err(Error::Invalid);
            }
            for _ in 0..inserted {
                literals.step(reader)?;
                reader.refill();
                let at = self.out.len();
                let last = if at > 0 { self.out[at - 1] } else { 0 };
                let before = if at > 1 { self.out[at - 2] } else { 0 };
                let kind = literals.current;
                let context = literal_context(modes[kind], last, before);
                let code = literal_map[kind * 64 + usize::from(context)];
                let byte = literal_codes[usize::from(code)].read(reader)?;
                self.out.push(byte as u8);
            }
            if self.out.len() >= end {
                break;
            }
            let (distance, repeated) = if command < 128 {
                (self.recent[3], true)
            } else {
                distances.step(reader)?;
                let context = (copied - 2).min(3);
                let code = distance_map[distances.current * 4 + context];
                reader.refill();
                let symbol = usize::from(distance_codes[usize::from(code)].read(reader)?);
                let distance = self.distance(reader, symbol, postfix, direct)?;
                (distance, symbol == 0)
            };
            let reach = self.out.len().min(self.window);
            if distance > reach {
                push_word(&mut self.out, copied, distance - reach - 1)?;
                if self.out.len() > end {
                    return Err(Error::Invalid);
                }
                continue;
            }
            if !repeated {
                self.recent.rotate_left(1);
                self.recent[3] = distance;
            }
            if self.out.len() + copied > end {
                return Err(Error::Invalid);
            }
            copy_match(&mut self.out, distance, copied, self.limit)?;
        }
        Ok(())
    }

    /// Turns a distance symbol into a distance.
    fn distance(
        &self,
        reader: &mut Reader,
        symbol: usize,
        postfix: u32,
        direct: usize,
    ) -> Result<usize, Error> {
        if symbol < 4 {
            return Ok(self.recent[3 - symbol]);
        }
        if symbol < 16 {
            let base = self.recent[if symbol < 10 { 3 } else { 2 }] as isize;
            let step = (symbol as isize - 4) % 6;
            let delta = step / 2 + 1;
            let value = if step % 2 == 0 {
                base - delta
            } else {
                base + delta
            };
            return usize::try_from(value)
                .ok()
                .filter(|value| *value > 0)
                .ok_or(Error::Invalid);
        }
        let symbol = symbol - 16;
        if symbol < direct {
            return Ok(symbol + 1);
        }
        let symbol = symbol - direct;
        let high = symbol >> postfix;
        let low = symbol & ((1 << postfix) - 1);
        let bits = 1 + (high as u32 >> 1);
        let offset = ((2 + (high & 1)) << bits) - 4;
        let extra = reader.take(bits)? as usize;
        Ok(((offset + extra) << postfix) + low + direct + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, TRANSFORMS};

    #[test]
    fn transforms_have_the_checksum_of_the_standard() {
        let mut bytes = Vec::new();
        for (prefix, change, suffix) in TRANSFORMS {
            bytes.extend_from_slice(prefix.as_bytes());
            bytes.push(0);
            bytes.push(match change {
                Change::Keep => 0,
                Change::Upper => 1,
                Change::AllUpper => 2,
                Change::First(count) => 2 + count,
                Change::Last(count) => 11 + count,
            });
            bytes.extend_from_slice(suffix.as_bytes());
            bytes.push(0);
        }
        assert_eq!(bytes.len(), 648);
        assert_eq!(crate::crc32(0, &bytes), 0x3d96_5f81);
    }
}
