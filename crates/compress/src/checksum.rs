//! Checksums of gzip, zlib and PNG.

/// Remainders for each byte at eight positions.
static TABLE: [[u32; 256]; 8] = tables();

/// Computes [`TABLE`].
const fn tables() -> [[u32; 256]; 8] {
    let mut tables = [[0; 256]; 8];
    let mut byte = 0;
    while byte < 256 {
        let mut value = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                value >> 1 ^ 0xedb8_8320
            } else {
                value >> 1
            };
            bit += 1;
        }
        tables[0][byte] = value;
        byte += 1;
    }
    let mut table = 1;
    while table < 8 {
        let mut byte = 0;
        while byte < 256 {
            let value = tables[table - 1][byte];
            tables[table][byte] = value >> 8 ^ tables[0][(value & 0xff) as usize];
            byte += 1;
        }
        table += 1;
    }
    tables
}

/// Continues a CRC-32 over more data; start with 0.
pub fn crc32(before: u32, data: &[u8]) -> u32 {
    let mut crc = !before;
    let (chunks, rest) = data.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk) ^ u64::from(crc);
        crc = 0;
        for (at, table) in TABLE.iter().rev().enumerate() {
            crc ^= table[(word >> (at * 8) & 0xff) as usize];
        }
    }
    for byte in rest {
        crc = crc >> 8 ^ TABLE[0][((crc ^ u32::from(*byte)) & 0xff) as usize];
    }
    !crc
}

/// Returns the Adler-32 checksum of data.
pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for byte in chunk {
            a += u32::from(*byte);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}
