//! BPTC, whose blocks choose between modes: BC6H and BC7.

use super::TEXELS;
use crate::format::half_to_float;
use std::sync::LazyLock;

/// Which texels belong to the second of two regions, a bit for each.
const PAIRS: [u16; 64] = [
    0xcccc, 0x8888, 0xeeee, 0xecc8, 0xc880, 0xfeec, 0xfec8, 0xec80, 0xc800, 0xffec, 0xfe80, 0xe800,
    0xffe8, 0xff00, 0xfff0, 0xf000, 0xf710, 0x008e, 0x7100, 0x08ce, 0x008c, 0x7310, 0x3100, 0x8cce,
    0x088c, 0x3110, 0x6666, 0x366c, 0x17e8, 0x0ff0, 0x718e, 0x399c, 0xaaaa, 0xf0f0, 0x5a5a, 0x33cc,
    0x3c3c, 0x55aa, 0x9696, 0xa55a, 0x73ce, 0x13c8, 0x324c, 0x3bdc, 0x6996, 0xc33c, 0x9966, 0x0660,
    0x0272, 0x04e4, 0x4e40, 0x2720, 0xc936, 0x936c, 0x39c6, 0x639c, 0x9336, 0x9cc6, 0x817e, 0xe718,
    0xccf0, 0x0fcc, 0x7744, 0xee22,
];

/// Which of three regions texels belong to, two bits for each.
const TRIPLES: [u32; 64] = [
    0xaa685050, 0x6a5a5040, 0x5a5a4200, 0x5450a0a8, 0xa5a50000, 0xa0a05050, 0x5555a0a0, 0x5a5a5050,
    0xaa550000, 0xaa555500, 0xaaaa5500, 0x90909090, 0x94949494, 0xa4a4a4a4, 0xa9a59450, 0x2a0a4250,
    0xa5945040, 0x0a425054, 0xa5a5a500, 0x55a0a0a0, 0xa8a85454, 0x6a6a4040, 0xa4a45000, 0x1a1a0500,
    0x0050a4a4, 0xaaa59090, 0x14696914, 0x69691400, 0xa08585a0, 0xaa821414, 0x50a4a450, 0x6a5a0200,
    0xa9a58000, 0x5090a0a8, 0xa8a09050, 0x24242424, 0x00aa5500, 0x24924924, 0x24499224, 0x50a50a50,
    0x500aa550, 0xaaaa4444, 0x66660000, 0xa5a0a5a0, 0x50a050a0, 0x69286928, 0x44aaaa44, 0x66666600,
    0xaa444444, 0x54a854a8, 0x95809580, 0x96969600, 0xa85454a8, 0x80959580, 0xaa141414, 0x96960000,
    0xaaaa1414, 0xa05050a0, 0xa0a5a5a0, 0x96000000, 0x40804080, 0xa9a8a9a8, 0xaaaaaa44, 0x2a4a5254,
];

/// The texel of the second of two regions whose index is a bit shorter.
const PAIR_ANCHORS: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8,
    2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2,
    2, 15, 15, 15, 15, 15, 2, 2, 15,
];

/// The same for the second of three regions.
const SECOND_ANCHORS: [u8; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5,
    15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5,
    10, 8, 13, 15, 12, 3, 3,
];

/// The same for the third of three regions.
const THIRD_ANCHORS: [u8; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6,
    10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

/// Reads bits from the lowest on.
struct Bits(u128);

impl Bits {
    /// Takes the next bits.
    fn take(&mut self, count: u32) -> u32 {
        let own = (self.0 & ((1 << count) - 1)) as u32;
        self.0 >>= count;
        own
    }
}

/// Returns the region of a texel.
fn region(regions: usize, shape: usize, texel: usize) -> usize {
    match regions {
        2 => usize::from(PAIRS[shape] >> texel & 1),
        3 => (TRIPLES[shape] >> (texel * 2) & 3) as usize,
        _ => 0,
    }
}

/// Reports whether the index of a texel is a bit shorter.
fn is_anchor(regions: usize, shape: usize, texel: usize) -> bool {
    let is_it = |anchors: &[u8; 64]| usize::from(anchors[shape]) == texel;
    texel == 0
        || match regions {
            2 => is_it(&PAIR_ANCHORS),
            3 => is_it(&SECOND_ANCHORS) || is_it(&THIRD_ANCHORS),
            _ => false,
        }
}

/// Returns the share of the second color for an index, out of 64.
fn weight(bits: u32, index: u32) -> u32 {
    const TWO: [u32; 4] = [0, 21, 43, 64];
    const THREE: [u32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
    const FOUR: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    match bits {
        2 => TWO[index as usize],
        3 => THREE[index as usize],
        _ => FOUR[index as usize],
    }
}

/// How a mode of BC7 shares out its bits.
struct Mode {
    /// How many regions there are.
    regions: usize,
    /// The bits of the number of the regions' shape.
    shape: u32,
    /// The bits that say which part is swapped with alpha.
    rotation: u32,
    /// The bits that say which indexes are for colors.
    choice: u32,
    /// The bits of a color.
    color: u32,
    /// The bits of alpha.
    alpha: u32,
    /// How many low bits are shared: 0, 1 for each end or 2 for each region.
    shared: u32,
    /// The bits of an index.
    index: u32,
    /// The bits of a second index.
    other: u32,
}

/// Makes a mode of BC7.
const fn mode(regions: usize, bits: [u32; 8]) -> Mode {
    let [shape, rotation, choice, color, alpha, shared, index, other] = bits;
    Mode {
        regions,
        shape,
        rotation,
        choice,
        color,
        alpha,
        shared,
        index,
        other,
    }
}

/// The modes of BC7.
const MODES: [Mode; 8] = [
    mode(3, [4, 0, 0, 4, 0, 1, 3, 0]),
    mode(2, [6, 0, 0, 6, 0, 2, 3, 0]),
    mode(3, [6, 0, 0, 5, 0, 0, 2, 0]),
    mode(2, [6, 0, 0, 7, 0, 1, 2, 0]),
    mode(1, [0, 2, 1, 5, 6, 0, 2, 3]),
    mode(1, [0, 2, 0, 7, 8, 0, 2, 2]),
    mode(1, [0, 0, 0, 7, 7, 1, 4, 0]),
    mode(2, [6, 0, 0, 5, 5, 1, 2, 0]),
];

/// Unpacks BC7.
pub fn colors(block: u128, out: &mut [[u8; 4]; TEXELS]) {
    let number = block.trailing_zeros() as usize;
    let Some(mode) = MODES.get(number) else {
        out[..16].fill([0; 4]);
        return;
    };
    let mut bits = Bits(block >> (number + 1));
    let shape = bits.take(mode.shape) as usize;
    let rotation = bits.take(mode.rotation) as usize;
    let is_swapped = bits.take(mode.choice) == 1;
    let ends = mode.regions * 2;
    let mut colors = [[255u32; 4]; 6];
    for part in 0..3 {
        for color in &mut colors[..ends] {
            color[part] = bits.take(mode.color);
        }
    }
    if mode.alpha > 0 {
        for color in &mut colors[..ends] {
            color[3] = bits.take(mode.alpha);
        }
    }
    let mut low = [0; 6];
    match mode.shared {
        1 => low[..ends].fill_with(|| bits.take(1)),
        2 => {
            for pair in low[..ends].as_chunks_mut::<2>().0 {
                pair.fill(bits.take(1));
            }
        }
        _ => {}
    }
    let has_low = u32::from(mode.shared > 0);
    for (color, low) in colors[..ends].iter_mut().zip(low) {
        for (part, own) in color.iter_mut().enumerate() {
            let size = if part == 3 { mode.alpha } else { mode.color };
            if size > 0 {
                let size = size + has_low;
                let whole = (*own << has_low | low) << (8 - size);
                *own = whole | whole >> size;
            }
        }
    }
    let mut first = [0; 16];
    let mut second = [0; 16];
    for (texel, index) in first.iter_mut().enumerate() {
        let is_short = is_anchor(mode.regions, shape, texel);
        *index = weight(mode.index, bits.take(mode.index - u32::from(is_short)));
    }
    if mode.other > 0 {
        for (texel, index) in second.iter_mut().enumerate() {
            *index = weight(mode.other, bits.take(mode.other - u32::from(texel == 0)));
        }
    } else {
        second = first;
    }
    if is_swapped {
        std::mem::swap(&mut first, &mut second);
    }
    for (texel, out) in out.iter_mut().enumerate().take(16) {
        let own = region(mode.regions, shape, texel) * 2;
        let (one, two) = (colors[own], colors[own + 1]);
        for (part, out) in out.iter_mut().enumerate() {
            let share = if part == 3 {
                second[texel]
            } else {
                first[texel]
            };
            *out = ((one[part] * (64 - share) + two[part] * share + 32) >> 6) as u8;
        }
        if rotation > 0 {
            out.swap(rotation - 1, 3);
        }
    }
}

/// How a mode of BC6H shares out its bits.
struct FloatMode {
    /// What tells it from others.
    tag: u32,
    /// The bits of the first color, and of the differences of the others.
    sizes: [u32; 4],
    /// Whether the others are differences.
    is_relative: bool,
    /// Where bits go, from the lowest on: the part and color like `gy`, and
    /// the bit, or the last and the first of several.
    layout: &'static str,
}

/// The modes of BC6H.
const FLOAT_MODES: [FloatMode; 14] = [
    FloatMode {
        tag: 0,
        sizes: [10, 5, 5, 5],
        is_relative: true,
        layout: "gy4 by4 bz4 rw9:0 gw9:0 bw9:0 rx4:0 gz4 gy3:0 gx4:0 bz0 gz3:0 bx4:0 bz1 by3:0 \
                 ry4:0 bz2 rz4:0 bz3",
    },
    FloatMode {
        tag: 1,
        sizes: [7, 6, 6, 6],
        is_relative: true,
        layout: "gy5 gz4 gz5 rw6:0 bz0 bz1 by4 gw6:0 by5 bz2 gy4 bw6:0 bz3 bz5 bz4 rx5:0 gy3:0 \
                 gx5:0 gz3:0 bx5:0 by3:0 ry5:0 rz5:0",
    },
    FloatMode {
        tag: 2,
        sizes: [11, 5, 4, 4],
        is_relative: true,
        layout: "rw9:0 gw9:0 bw9:0 rx4:0 rw10 gy3:0 gx3:0 gw10 bz0 gz3:0 bx3:0 bw10 bz1 by3:0 \
                 ry4:0 bz2 rz4:0 bz3",
    },
    FloatMode {
        tag: 6,
        sizes: [11, 4, 5, 4],
        is_relative: true,
        layout: "rw9:0 gw9:0 bw9:0 rx3:0 rw10 gz4 gy3:0 gx4:0 gw10 gz3:0 bx3:0 bw10 bz1 by3:0 \
                 ry3:0 bz0 bz2 rz3:0 gy4 bz3",
    },
    FloatMode {
        tag: 10,
        sizes: [11, 4, 4, 5],
        is_relative: true,
        layout: "rw9:0 gw9:0 bw9:0 rx3:0 rw10 by4 gy3:0 gx3:0 gw10 bz0 gz3:0 bx4:0 bw10 by3:0 \
                 ry3:0 bz1 bz2 rz3:0 bz4 bz3",
    },
    FloatMode {
        tag: 14,
        sizes: [9, 5, 5, 5],
        is_relative: true,
        layout: "rw8:0 by4 gw8:0 gy4 bw8:0 bz4 rx4:0 gz4 gy3:0 gx4:0 bz0 gz3:0 bx4:0 bz1 by3:0 \
                 ry4:0 bz2 rz4:0 bz3",
    },
    FloatMode {
        tag: 18,
        sizes: [8, 6, 5, 5],
        is_relative: true,
        layout: "rw7:0 gz4 by4 gw7:0 bz2 gy4 bw7:0 bz3 bz4 rx5:0 gy3:0 gx4:0 bz0 gz3:0 bx4:0 bz1 \
                 by3:0 ry5:0 rz5:0",
    },
    FloatMode {
        tag: 22,
        sizes: [8, 5, 6, 5],
        is_relative: true,
        layout: "rw7:0 bz0 by4 gw7:0 gy5 gy4 bw7:0 gz5 bz4 rx4:0 gz4 gy3:0 gx5:0 gz3:0 bx4:0 bz1 \
                 by3:0 ry4:0 bz2 rz4:0 bz3",
    },
    FloatMode {
        tag: 26,
        sizes: [8, 5, 5, 6],
        is_relative: true,
        layout: "rw7:0 bz1 by4 gw7:0 by5 gy4 bw7:0 bz5 bz4 rx4:0 gz4 gy3:0 gx4:0 bz0 gz3:0 bx5:0 \
                 by3:0 ry4:0 bz2 rz4:0 bz3",
    },
    FloatMode {
        tag: 30,
        sizes: [6, 6, 6, 6],
        is_relative: false,
        layout: "rw5:0 gz4 bz0 bz1 by4 gw5:0 gy5 by5 bz2 gy4 bw5:0 gz5 bz3 bz5 bz4 rx5:0 gy3:0 \
                 gx5:0 gz3:0 bx5:0 by3:0 ry5:0 rz5:0",
    },
    FloatMode {
        tag: 3,
        sizes: [10, 10, 10, 10],
        is_relative: false,
        layout: "rw9:0 gw9:0 bw9:0 rx9:0 gx9:0 bx9:0",
    },
    FloatMode {
        tag: 7,
        sizes: [11, 9, 9, 9],
        is_relative: true,
        layout: "rw9:0 gw9:0 bw9:0 rx8:0 rw10 gx8:0 gw10 bx8:0 bw10",
    },
    FloatMode {
        tag: 11,
        sizes: [12, 8, 8, 8],
        is_relative: true,
        layout: "rw9:0 gw9:0 bw9:0 rx7:0 rw10:11 gx7:0 gw10:11 bx7:0 bw10:11",
    },
    FloatMode {
        tag: 15,
        sizes: [16, 4, 4, 4],
        is_relative: true,
        layout: "rw9:0 gw9:0 bw9:0 rx3:0 rw10:15 gx3:0 gw10:15 bx3:0 bw10:15",
    },
];

/// The part, the color and the bit that each bit of a mode goes to.
type Places = Vec<[u8; 3]>;

/// Where the bits of all modes go.
static PLACES: LazyLock<Vec<Places>> =
    LazyLock::new(|| FLOAT_MODES.iter().map(|mode| places(mode.layout)).collect());

/// Works out where the bits of a mode go.
fn places(layout: &str) -> Places {
    let mut out = Vec::new();
    for word in layout.split_whitespace() {
        let (name, bits) = word.split_at(2);
        let part = "rgb".find(&name[..1]).unwrap_or(0) as u8;
        let color = "wxyz".find(&name[1..]).unwrap_or(0) as u8;
        let (last, first) = bits.split_once(':').unwrap_or((bits, bits));
        let last: u8 = last.parse().unwrap_or(0);
        let first: u8 = first.parse().unwrap_or(0);
        if first <= last {
            out.extend((first..=last).map(|bit| [part, color, bit]));
        } else {
            out.extend((last..=first).rev().map(|bit| [part, color, bit]));
        }
    }
    out
}

/// Spreads the sign of a number with fewer bits.
fn with_sign(value: i32, bits: u32) -> i32 {
    value << (32 - bits) >> (32 - bits)
}

/// Spreads an end to 16 bits.
fn widen(value: i32, bits: u32, is_signed: bool) -> i32 {
    if is_signed {
        if bits >= 16 {
            return value;
        }
        let size = value.abs();
        let wide = if size == 0 {
            0
        } else if size >= (1 << (bits - 1)) - 1 {
            0x7fff
        } else {
            ((size << 15) + 0x4000) >> (bits - 1)
        };
        return if value < 0 { -wide } else { wide };
    }
    if bits >= 15 || value == 0 {
        value
    } else if value == (1 << bits) - 1 {
        0xffff
    } else {
        ((value << 16) + 0x8000) >> bits
    }
}

/// Unpacks BC6H to the bits of `f32`.
pub fn floats(block: u128, is_signed: bool, out: &mut [[u32; 4]; TEXELS]) {
    let mut bits = Bits(block);
    let mut tag = bits.take(2);
    if tag > 1 {
        tag |= bits.take(3) << 2;
    }
    let Some(number) = FLOAT_MODES.iter().position(|mode| mode.tag == tag) else {
        return;
    };
    let mode = &FLOAT_MODES[number];
    let mut ends = [[0i32; 3]; 4];
    for [part, color, bit] in &PLACES[number] {
        ends[usize::from(*color)][usize::from(*part)] |= (bits.take(1) as i32) << bit;
    }
    let regions = if number < 10 { 2 } else { 1 };
    let shape = if regions == 2 {
        bits.take(5) as usize
    } else {
        0
    };
    let index_bits = if regions == 2 { 3 } else { 4 };
    let size = mode.sizes[0];
    let mut first = [0; 3];
    for (number, end) in ends.iter_mut().enumerate().take(regions * 2) {
        for (part, own) in end.iter_mut().enumerate() {
            if number > 0 && mode.is_relative {
                let difference = with_sign(*own, mode.sizes[part + 1]);
                *own = (first[part] + difference) & ((1 << size) - 1);
            }
            if number == 0 {
                first[part] = *own;
            }
        }
    }
    for own in ends.iter_mut().flatten() {
        let value = if is_signed {
            with_sign(*own, size)
        } else {
            *own
        };
        *own = widen(value, size, is_signed);
    }
    for (texel, out) in out.iter_mut().enumerate().take(16) {
        let is_short = is_anchor(regions, shape, texel);
        let share = weight(index_bits, bits.take(index_bits - u32::from(is_short))) as i32;
        let own = region(regions, shape, texel) * 2;
        for (part, out) in out.iter_mut().enumerate().take(3) {
            let value = (ends[own][part] * (64 - share) + ends[own + 1][part] * share + 32) >> 6;
            let half = if !is_signed {
                ((value * 31) >> 6) as u16
            } else if value < 0 {
                0x8000 | ((-value * 31) >> 5) as u16
            } else {
                ((value * 31) >> 5) as u16
            };
            *out = half_to_float(half).to_bits();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorter_indexes_belong_to_their_regions() {
        for shape in 0..64 {
            assert_eq!(region(2, shape, 0), 0);
            assert_eq!(region(2, shape, PAIR_ANCHORS[shape].into()), 1);
            assert_eq!(region(3, shape, 0), 0);
            assert_eq!(region(3, shape, SECOND_ANCHORS[shape].into()), 1, "{shape}");
            assert_eq!(region(3, shape, THIRD_ANCHORS[shape].into()), 2, "{shape}");
        }
    }

    #[test]
    fn modes_place_every_bit_once() {
        for (mode, places) in FLOAT_MODES.iter().zip(&*PLACES) {
            let mut sorted = places.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), places.len(), "{}", mode.tag);
            let colors = if mode.tag % 4 == 3 { 2 } else { 4 };
            let others = mode.sizes[1..].iter().sum::<u32>() * (colors - 1);
            assert_eq!(
                places.len() as u32,
                mode.sizes[0] * 3 + others,
                "{}",
                mode.tag
            );
            let start = if mode.tag < 2 { 2 } else { 5 };
            let end = if colors == 2 { 65 } else { 77 };
            assert_eq!(places.len() as u32 + start, end, "{}", mode.tag);
        }
    }
}
