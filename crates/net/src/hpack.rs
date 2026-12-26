//! Header compression of HTTP/2, RFC 7541.

use crate::Error;
use crate::headers::{narrow, widen};
use std::collections::VecDeque;
use std::sync::OnceLock;

/// Fields both sides know from the start.
const STATIC: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// Lengths of the codes of all bytes and the end mark. The codes are
/// canonical, so the lengths define them.
const LENGTHS: [u8; 257] = [
    13, 23, 28, 28, 28, 28, 28, 28, 28, 24, 30, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 30, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 6, 10, 10, 12, 13, 6, 8, 11, 10, 10, 8, 11, 8, 6, 6, 6, 5, 5,
    5, 6, 6, 6, 6, 6, 6, 6, 7, 8, 15, 6, 12, 10, 13, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 8, 7, 8, 13, 19, 13, 14, 6, 15, 5, 6, 5, 6, 5, 6, 6, 6, 5, 7, 7, 6, 6,
    6, 5, 6, 7, 6, 5, 5, 6, 7, 7, 7, 7, 7, 15, 11, 14, 13, 28, 20, 22, 20, 20, 22, 22, 22, 23, 22,
    23, 23, 23, 23, 23, 24, 23, 24, 24, 22, 23, 24, 23, 23, 23, 23, 21, 22, 23, 22, 23, 23, 24, 22,
    21, 20, 22, 22, 23, 23, 21, 23, 22, 22, 24, 21, 22, 23, 23, 21, 21, 22, 21, 23, 22, 23, 23, 20,
    22, 22, 22, 23, 22, 22, 23, 26, 26, 20, 19, 22, 23, 22, 25, 26, 26, 26, 27, 27, 26, 24, 25, 19,
    21, 26, 27, 27, 26, 27, 24, 21, 21, 26, 26, 28, 27, 27, 27, 20, 24, 20, 21, 22, 21, 21, 23, 22,
    22, 25, 25, 24, 24, 26, 23, 26, 27, 26, 26, 27, 27, 27, 27, 27, 28, 27, 27, 27, 27, 27, 26, 30,
];

/// The Huffman code in the forms for writing and reading.
struct Huffman {
    /// Code of each byte.
    codes: [u32; 257],
    /// Symbols in the order of their codes.
    symbols: Vec<u16>,
    /// For each length the first code and the index of its symbol, and the
    /// number of codes.
    lengths: [(u32, u32, u32); 31],
}

/// Returns the Huffman code.
fn huffman() -> &'static Huffman {
    static CODE: OnceLock<Huffman> = OnceLock::new();
    CODE.get_or_init(|| {
        let mut huffman = Huffman {
            codes: [0; 257],
            symbols: Vec::with_capacity(257),
            lengths: [(0, 0, 0); 31],
        };
        let mut code = 0;
        for length in 1..=30 {
            code <<= 1;
            let start = huffman.symbols.len() as u32;
            let first = code;
            for (symbol, other) in LENGTHS.iter().enumerate() {
                if usize::from(*other) == length {
                    huffman.codes[symbol] = code;
                    huffman.symbols.push(symbol as u16);
                    code += 1;
                }
            }
            huffman.lengths[length] = (first, start, code - first);
        }
        huffman
    })
}

/// Decodes a string in Huffman code.
fn decode_huffman(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let table = huffman();
    let mut out = Vec::with_capacity(bytes.len() * 2);
    let (mut code, mut length) = (0u32, 0usize);
    for byte in bytes {
        for shift in (0..8).rev() {
            code = code << 1 | u32::from(byte >> shift & 1);
            length += 1;
            let (first, start, count) = table.lengths[length];
            if code >= first && code - first < count {
                let symbol = table.symbols[(start + code - first) as usize];
                let symbol = u8::try_from(symbol).map_err(|_| BROKEN)?;
                out.push(symbol);
                code = 0;
                length = 0;
            } else if length == 30 {
                return Err(BROKEN);
            }
        }
    }
    if length > 7 || code != (1 << length) - 1 {
        return Err(BROKEN);
    }
    Ok(out)
}

/// What is said about headers that cannot be read.
const BROKEN: Error = Error::Protocol("bad header compression");

/// Reads a number whose first byte has `prefix` bits for it.
fn read_number(input: &mut &[u8], prefix: u32) -> Result<usize, Error> {
    let (first, rest) = input.split_first().ok_or(BROKEN)?;
    *input = rest;
    let most = (1usize << prefix) - 1;
    let mut value = usize::from(*first) & most;
    if value < most {
        return Ok(value);
    }
    for shift in (0..28).step_by(7) {
        let (byte, rest) = input.split_first().ok_or(BROKEN)?;
        *input = rest;
        value += usize::from(byte & 127) << shift;
        if byte & 128 == 0 {
            return Ok(value);
        }
    }
    Err(BROKEN)
}

/// Appends a number after the bits in `flags`.
fn write_number(out: &mut Vec<u8>, flags: u8, prefix: u32, value: usize) {
    let most = (1usize << prefix) - 1;
    if value < most {
        out.push(flags | value as u8);
        return;
    }
    out.push(flags | most as u8);
    let mut rest = value - most;
    while rest >= 128 {
        out.push(rest as u8 | 128);
        rest >>= 7;
    }
    out.push(rest as u8);
}

/// Reads a string.
fn read_string(input: &mut &[u8]) -> Result<String, Error> {
    let compressed = input.first().ok_or(BROKEN)? & 128 != 0;
    let length = read_number(input, 7)?;
    let (bytes, rest) = input.split_at_checked(length).ok_or(BROKEN)?;
    *input = rest;
    if compressed {
        decode_huffman(bytes).map(|bytes| widen(&bytes))
    } else {
        Ok(widen(bytes))
    }
}

/// Appends a string in the shorter of both forms.
fn write_string(out: &mut Vec<u8>, text: &str) {
    let mut bytes = Vec::with_capacity(text.len());
    narrow(&mut bytes, text);
    let bits: usize = bytes
        .iter()
        .map(|byte| usize::from(LENGTHS[usize::from(*byte)]))
        .sum();
    let length = bits.div_ceil(8);
    if length >= bytes.len() {
        write_number(out, 0, 7, bytes.len());
        out.extend_from_slice(&bytes);
        return;
    }
    write_number(out, 128, 7, length);
    let table = huffman();
    let (mut buffer, mut count) = (0u64, 0);
    for byte in bytes {
        let length = LENGTHS[usize::from(byte)];
        buffer = buffer << length | u64::from(table.codes[usize::from(byte)]);
        count += length;
        while count >= 8 {
            count -= 8;
            out.push((buffer >> count) as u8);
        }
    }
    if count > 0 {
        let padding = 8 - count;
        out.push((buffer << padding) as u8 | ((1 << padding) - 1));
    }
}

/// Fields that were sent before, the latest first.
struct Table {
    /// The fields.
    fields: VecDeque<(String, String)>,
    /// Their size as the standard counts it.
    size: usize,
    /// The largest size.
    limit: usize,
}

impl Table {
    /// Creates an empty table of the usual size.
    fn new() -> Self {
        Table {
            fields: VecDeque::new(),
            size: 0,
            limit: 4096,
        }
    }

    /// Adds a field.
    fn insert(&mut self, name: String, value: String) {
        self.size += field_size(&name, &value);
        self.fields.push_front((name, value));
        self.shrink();
    }

    /// Drops the oldest fields until the rest fits.
    fn shrink(&mut self) {
        while self.size > self.limit {
            let Some((name, value)) = self.fields.pop_back() else {
                return;
            };
            self.size -= field_size(&name, &value);
        }
    }

    /// Returns the field with an index from 1.
    fn get(&self, index: usize) -> Result<(&str, &str), Error> {
        if let Some(field) = STATIC.get(index.wrapping_sub(1)) {
            return Ok(*field);
        }
        let field = self.fields.get(index.wrapping_sub(62)).ok_or(BROKEN)?;
        Ok((&field.0, &field.1))
    }
}

/// Returns the size of a field as the standard counts it.
fn field_size(name: &str, value: &str) -> usize {
    name.chars().count() + value.chars().count() + 32
}

/// Reads compressed headers.
pub(crate) struct Decoder(Table);

impl Decoder {
    /// Creates a decoder for a new connection.
    pub(crate) fn new() -> Self {
        Decoder(Table::new())
    }

    /// Reads all fields of a block.
    ///
    /// # Errors
    ///
    /// Fails when the block is broken; the connection cannot be used then.
    pub(crate) fn decode(&mut self, block: &[u8]) -> Result<Vec<(String, String)>, Error> {
        let mut input = block;
        let mut fields = Vec::new();
        while let Some(first) = input.first() {
            if first & 0x80 != 0 {
                let index = read_number(&mut input, 7)?;
                let (name, value) = self.0.get(index)?;
                fields.push((name.to_owned(), value.to_owned()));
                continue;
            }
            if first & 0xe0 == 0x20 {
                let limit = read_number(&mut input, 5)?;
                if limit > 4096 {
                    return Err(BROKEN);
                }
                self.0.limit = limit;
                self.0.shrink();
                continue;
            }
            let remember = first & 0x40 != 0;
            let index = read_number(&mut input, if remember { 6 } else { 4 })?;
            let name = if index == 0 {
                read_string(&mut input)?
            } else {
                self.0.get(index)?.0.to_owned()
            };
            let value = read_string(&mut input)?;
            if remember {
                self.0.insert(name.clone(), value.clone());
            }
            fields.push((name, value));
        }
        Ok(fields)
    }
}

/// Writes compressed headers.
pub(crate) struct Encoder(Table);

impl Encoder {
    /// Creates an encoder for a new connection.
    pub(crate) fn new() -> Self {
        Encoder(Table::new())
    }

    /// Follows the size the other side allows.
    pub(crate) fn set_limit(&mut self, out: &mut Vec<u8>, limit: usize) {
        let limit = limit.min(4096);
        if limit != self.0.limit {
            self.0.limit = limit;
            self.0.shrink();
            write_number(out, 0x20, 5, limit);
        }
    }

    /// Appends a field. The name must be in lower case.
    pub(crate) fn encode(&mut self, out: &mut Vec<u8>, name: &str, value: &str) {
        let mut same_name = 0;
        let fixed = STATIC.iter().copied();
        let sent = self.0.fields.iter();
        let all = fixed.chain(sent.map(|(name, value)| (name.as_str(), value.as_str())));
        for (index, (other, other_value)) in all.enumerate() {
            if other == name {
                if other_value == value {
                    write_number(out, 0x80, 7, index + 1);
                    return;
                }
                if same_name == 0 {
                    same_name = index + 1;
                }
            }
        }
        let secret = name == "authorization" || (name == "cookie" && value.len() < 20);
        if secret {
            write_number(out, 0x10, 4, same_name);
        } else {
            write_number(out, 0x40, 6, same_name);
        }
        if same_name == 0 {
            write_string(out, name);
        }
        write_string(out, value);
        if !secret {
            self.0.insert(name.to_owned(), value.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Decoder, Encoder};

    /// Turns hexadecimal digits into bytes.
    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn examples_of_the_standard() {
        let mut decoder = Decoder::new();
        let first = hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff");
        let fields = decoder.decode(&first).unwrap();
        assert_eq!(fields[3], (":authority".into(), "www.example.com".into()));
        let second = hex("8286 84be 5886 a8eb 1064 9cbf");
        let fields = decoder.decode(&second).unwrap();
        assert_eq!(fields[4], ("cache-control".into(), "no-cache".into()));
        let mut encoder = Encoder::new();
        let mut out = Vec::new();
        for (name, value) in [
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
        ] {
            encoder.encode(&mut out, name, value);
        }
        assert_eq!(out, first);
    }

    #[test]
    fn fields_survive_a_round_trip() {
        let (mut encoder, mut decoder) = (Encoder::new(), Decoder::new());
        for round in 0..200 {
            let fields: Vec<(String, String)> = (0..8)
                .map(|at| {
                    (
                        format!("x-{at}"),
                        format!("value {} é", round * at % 13).repeat(at),
                    )
                })
                .collect();
            let mut out = Vec::new();
            for (name, value) in &fields {
                encoder.encode(&mut out, name, value);
            }
            assert_eq!(decoder.decode(&out).unwrap(), fields);
        }
    }
}
