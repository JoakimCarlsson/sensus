//! Finds out how large pictures are without decoding them, as streams may
//! change that anywhere.

use crate::Codec;
use crate::file::Bits;

/// How many of the first bytes of a key frame say how large it is.
pub const HEAD: usize = 32;

/// Returns the width and height of a key frame from its first bytes, if they
/// say it.
pub fn of_key(codec: Codec, head: &[u8]) -> Option<(u32, u32)> {
    match codec {
        Codec::Vp8 => {
            let head = head.get(..10)?;
            let side = |at: usize| u32::from(u16::from_le_bytes([head[at], head[at + 1]]) & 0x3fff);
            (head[0] & 1 == 0 && head[3..6] == [0x9d, 1, 0x2a]).then(|| (side(6), side(8)))
        }
        Codec::Vp9 => vp9(head),
        _ => None,
    }
}

/// Returns the width and height pictures have by what decoders are told first,
/// if that says it.
pub fn of_setup(codec: Codec, setup: &[u8]) -> Option<(u32, u32)> {
    if codec != Codec::H264 || setup.get(5)? & 31 == 0 {
        return None;
    }
    let size = usize::from(u16::from_be_bytes([*setup.get(6)?, *setup.get(7)?]));
    h264(setup.get(8..8 + size)?)
}

/// Reads the header of a key frame of VP9.
fn vp9(head: &[u8]) -> Option<(u32, u32)> {
    let mut bits = Bits::new(head);
    if bits.take(2)? != 2 {
        return None;
    }
    let profile = bits.take(1)? | bits.take(1)? << 1;
    if profile == 3 {
        bits.take(1)?;
    }
    let is_key = bits.take(2)? == 0;
    bits.take(2)?;
    if !is_key || bits.take(24)? != 0x49_8342 {
        return None;
    }
    if profile >= 2 {
        bits.take(1)?;
    }
    let is_rich = profile & 1 == 1;
    match (bits.take(3)?, is_rich) {
        (7, true) => bits.take(1)?,
        (7, false) => 0,
        (_, true) => bits.take(4)?,
        (_, false) => bits.take(1)?,
    };
    Some((bits.take(16)? + 1, bits.take(16)? + 1))
}

/// Reads a number that is written with as many zeros before it as it has bits.
fn number(bits: &mut Bits) -> Option<u32> {
    let mut zeros = 0;
    while bits.take(1)? == 0 {
        zeros += 1;
        if zeros > 31 {
            return None;
        }
    }
    Some((1 << zeros) - 1 + bits.take(zeros)?)
}

/// Skips a table of `count` numbers that say how colours are weighed.
fn skip_table(bits: &mut Bits, count: usize) -> Option<()> {
    let (mut last, mut next) = (8, 8);
    for _ in 0..count {
        if next != 0 {
            let coded = number(bits)?;
            let step = i64::from(coded.div_ceil(2));
            let step = if coded & 1 == 1 { step } else { -step };
            next = (last + step) & 255;
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// Reads a sequence parameter set of H.264.
fn h264(unit: &[u8]) -> Option<(u32, u32)> {
    const RICH: [u32; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
    let mut plain = Vec::with_capacity(unit.len());
    for (at, byte) in unit.iter().enumerate() {
        if *byte != 3 || at < 2 || unit[at - 2..at] != [0, 0] {
            plain.push(*byte);
        }
    }
    let mut bits = Bits::new(plain.get(1..)?);
    let profile = bits.take(8)?;
    bits.take(16)?;
    number(&mut bits)?;
    let mut kind = 1;
    let mut is_split = false;
    if RICH.contains(&profile) {
        kind = number(&mut bits)?;
        if kind == 3 {
            is_split = bits.take(1)? == 1;
        }
        number(&mut bits)?;
        number(&mut bits)?;
        bits.take(1)?;
        if bits.take(1)? == 1 {
            for table in 0..if kind == 3 { 12 } else { 8 } {
                if bits.take(1)? == 1 {
                    skip_table(&mut bits, if table < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    number(&mut bits)?;
    match number(&mut bits)? {
        0 => {
            number(&mut bits)?;
        }
        1 => {
            bits.take(1)?;
            number(&mut bits)?;
            number(&mut bits)?;
            for _ in 0..number(&mut bits)?.min(255) {
                number(&mut bits)?;
            }
        }
        _ => {}
    }
    number(&mut bits)?;
    bits.take(1)?;
    let across = number(&mut bits)?.checked_add(1)?.checked_mul(16)?;
    let down = number(&mut bits)?.checked_add(1)?.checked_mul(16)?;
    let is_whole = bits.take(1)? == 1;
    let down = if is_whole { down } else { down.checked_mul(2)? };
    if !is_whole {
        bits.take(1)?;
    }
    bits.take(1)?;
    let mut cut = [0; 4];
    if bits.take(1)? == 1 {
        for side in &mut cut {
            *side = number(&mut bits)?;
        }
    }
    let kind = if is_split { 0 } else { kind };
    let wide = if matches!(kind, 1 | 2) { 2 } else { 1 };
    let high = if kind == 1 { 2 } else { 1 } * if is_whole { 1 } else { 2 };
    let less = |a: u32, b: u32, unit: u32| a.checked_add(b)?.checked_mul(unit);
    Some((
        across.checked_sub(less(cut[0], cut[1], wide)?)?,
        down.checked_sub(less(cut[2], cut[3], high)?)?,
    ))
}
