//! Decrypts AES in the mode in which blocks are chained (FIPS 197 and SP
//! 800-38A), as parts of streams are encrypted. `ring` has no such mode.

/// How many bytes a block has.
const BLOCK: usize = 16;

/// Multiplies with x in the field of the cipher.
const fn double(byte: u8) -> u8 {
    byte << 1 ^ if byte & 0x80 != 0 { 0x1b } else { 0 }
}

/// What each byte is replaced with to encrypt, and to decrypt.
const BOXES: [[u8; 256]; 2] = {
    let mut boxes = [[0; 256]; 2];
    let (mut power, mut inverse) = (1u8, 1u8);
    loop {
        power ^= double(power);
        inverse ^= inverse << 1;
        inverse ^= inverse << 2;
        inverse ^= inverse << 4;
        if inverse & 0x80 != 0 {
            inverse ^= 9;
        }
        let turned = inverse.rotate_left(1) ^ inverse.rotate_left(2);
        let turned = turned ^ inverse.rotate_left(3) ^ inverse.rotate_left(4);
        boxes[0][power as usize] = inverse ^ turned ^ 0x63;
        if power == 1 {
            break;
        }
    }
    boxes[0][0] = 0x63;
    let mut byte = 0;
    while byte < 256 {
        boxes[1][boxes[0][byte] as usize] = byte as u8;
        byte += 1;
    }
    boxes
};

/// What a byte of the first row adds to its column when columns are mixed back.
/// Those of other rows add the same, turned.
const MIXED: [u32; 256] = {
    let mut mixed = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let one = byte as u8;
        let two = double(one);
        let four = double(two);
        let eight = double(four);
        let column = [
            eight ^ four ^ two,
            eight ^ one,
            eight ^ four ^ one,
            eight ^ two ^ one,
        ];
        mixed[byte] = u32::from_be_bytes(column);
        byte += 1;
    }
    mixed
};

/// Mixes a column back.
fn mix(column: u32) -> u32 {
    let bytes = column.to_be_bytes();
    let own = |row: usize| MIXED[usize::from(bytes[row])].rotate_right(8 * row as u32);
    own(0) ^ own(1) ^ own(2) ^ own(3)
}

/// Replaces the bytes of a column by one of [`BOXES`].
fn replaced(column: u32, table: &[u8; 256]) -> u32 {
    u32::from_be_bytes(column.to_be_bytes().map(|byte| table[usize::from(byte)]))
}

/// Makes the keys of all rounds, the last one first and mixed for decryption.
fn schedule(key: &[u8]) -> Vec<[u32; 4]> {
    let size = key.len() / 4;
    let rounds = size + 7;
    let columns = key.as_chunks::<4>().0.iter();
    let mut words: Vec<u32> = columns.map(|own| u32::from_be_bytes(*own)).collect();
    let mut constant = 1;
    for at in size..4 * rounds {
        let mut last = words[at - 1];
        if at % size == 0 {
            last = replaced(last.rotate_left(8), &BOXES[0]) ^ u32::from(constant) << 24;
            constant = double(constant);
        } else if size > 6 && at % size == 4 {
            last = replaced(last, &BOXES[0]);
        }
        words.push(words[at - size] ^ last);
    }
    let mut keys: Vec<[u32; 4]> = words.as_chunks::<4>().0.iter().rev().copied().collect();
    let last = keys.len() - 1;
    for key in &mut keys[1..last] {
        *key = key.map(mix);
    }
    keys
}

/// Decrypts a block.
fn open_block(keys: &[[u32; 4]], block: u128) -> u128 {
    let column = |at: usize| (block >> (96 - 32 * at)) as u32 ^ keys[0][at];
    let mut state = [column(0), column(1), column(2), column(3)];
    let last = keys.len() - 1;
    for (round, key) in keys.iter().enumerate().skip(1) {
        let gather = |at: usize| {
            let row = |row: usize| state[(at + 4 - row) % 4] & 0xff00_0000 >> (8 * row);
            replaced(row(0) | row(1) | row(2) | row(3), &BOXES[1])
        };
        let next = [gather(0), gather(1), gather(2), gather(3)];
        state = std::array::from_fn(|at| {
            key[at]
                ^ match round == last {
                    true => next[at],
                    false => mix(next[at]),
                }
        });
    }
    state
        .iter()
        .fold(0, |sum, column| sum << 32 | u128::from(*column))
}

/// Decrypts data with a key of 16 or 32 bytes and the block that counts as the one
/// before the first. What fills up the last block is taken off. Returns nothing if
/// the key or the data cannot be right.
pub fn decrypt(key: &[u8], start: [u8; BLOCK], data: &[u8]) -> Option<Vec<u8>> {
    let is_whole = !data.is_empty() && data.len().is_multiple_of(BLOCK);
    if !matches!(key.len(), 16 | 32) || !is_whole {
        return None;
    }
    let keys = schedule(key);
    let mut plain = Vec::with_capacity(data.len());
    let mut last = u128::from_be_bytes(start);
    for block in data.as_chunks::<BLOCK>().0 {
        let block = u128::from_be_bytes(*block);
        plain.extend_from_slice(&(open_block(&keys, block) ^ last).to_be_bytes());
        last = block;
    }
    let fill = *plain.last()?;
    let size = plain.len().checked_sub(usize::from(fill))?;
    let is_right =
        (1..=BLOCK as u8).contains(&fill) && plain[size..].iter().all(|own| *own == fill);
    is_right.then(|| {
        plain.truncate(size);
        plain
    })
}

#[cfg(test)]
mod tests {
    use super::decrypt;

    /// Makes bytes of a text with two digits for each.
    fn bytes(text: &str) -> Vec<u8> {
        let digits = text.as_bytes().chunks(2);
        let read = |own: &[u8]| u8::from_str_radix(std::str::from_utf8(own).unwrap(), 16).unwrap();
        digits.map(read).collect()
    }

    /// Decrypts what OpenSSL made of the bytes from 0 to 19.
    #[test]
    fn decrypts() {
        let plain: Vec<u8> = (0..20).collect();
        let start: [u8; 16] = std::array::from_fn(|at| at as u8);
        let made = [
            (
                16,
                "dbf184112eb9111659712bafcff2ab24be1e2a4c2c7ec071a2e66febdb2409df",
            ),
            (
                32,
                "a73c5576667b7b43a23a9fd930b5465d4b89fdec194cfcf7003a835c49f99e81",
            ),
        ];
        for (size, text) in made {
            let key: Vec<u8> = (1..=size).collect();
            let data = bytes(text);
            assert_eq!(decrypt(&key, start, &data).as_deref(), Some(&plain[..]));
            assert_eq!(decrypt(&key[1..], start, &data), None);
            assert_eq!(decrypt(&key, start, &data[1..]), None);
        }
    }
}
