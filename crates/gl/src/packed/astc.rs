//! ASTC with numbers from 0 to 1.

use super::TEXELS;

/// What blocks that make no sense look like.
const WRONG: [u8; 4] = [255, 0, 255, 255];

/// How numbers are written: how many plain bits there are, and whether a digit
/// with three or five values comes with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scale {
    /// The plain bits.
    bits: u32,
    /// 1, 3 or 5.
    base: u32,
}

/// Makes a scale.
const fn scale(base: u32, bits: u32) -> Scale {
    Scale { bits, base }
}

/// All scales, from the coarsest to the finest.
const SCALES: [Scale; 21] = [
    scale(1, 1),
    scale(3, 0),
    scale(1, 2),
    scale(5, 0),
    scale(3, 1),
    scale(1, 3),
    scale(5, 1),
    scale(3, 2),
    scale(1, 4),
    scale(5, 2),
    scale(3, 3),
    scale(1, 5),
    scale(5, 3),
    scale(3, 4),
    scale(1, 6),
    scale(5, 4),
    scale(3, 5),
    scale(1, 7),
    scale(5, 5),
    scale(3, 6),
    scale(1, 8),
];

impl Scale {
    /// Returns how many bits some numbers take.
    fn size(self, count: u32) -> u32 {
        let digits = match self.base {
            3 => (count * 8).div_ceil(5),
            5 => (count * 7).div_ceil(3),
            _ => 0,
        };
        digits + count * self.bits
    }

    /// Reads numbers. Each is split into its digit and its plain bits.
    fn read(self, word: u128, out: &mut [[u32; 2]]) {
        let size = self.size(out.len() as u32);
        let mut rest = if size == 0 {
            0
        } else {
            word & (u128::MAX >> (128 - size))
        };
        let mut take = |count: u32| {
            let own = (rest & ((1 << count) - 1)) as u32;
            rest >>= count;
            own
        };
        let (group, digit_bits): (usize, &[u32]) = match self.base {
            3 => (5, &[2, 2, 1, 2, 1]),
            5 => (3, &[3, 2, 2]),
            _ => (1, &[0]),
        };
        for own in out.chunks_mut(group) {
            let (mut digits, mut at) = (0, 0);
            for (place, bits) in digit_bits.iter().enumerate() {
                if let Some(own) = own.get_mut(place) {
                    own[1] = take(self.bits);
                    digits |= take(*bits) << at;
                    at += bits;
                }
            }
            let digits = match self.base {
                3 => trits(digits),
                5 => quints(digits),
                _ => [0; 5],
            };
            for (own, digit) in own.iter_mut().zip(digits) {
                own[0] = digit;
            }
        }
    }

    /// Returns a number of a color as a byte.
    fn color(self, [digit, bits]: [u32; 2]) -> u32 {
        let bit = |at: u32| bits >> at & 1;
        let (high, factor) = match (self.base, self.bits) {
            (1, 8) => return bits,
            (1, count) => {
                let mut out = bits << (8 - count);
                let mut size = count;
                while size < 8 {
                    out |= out >> size;
                    size *= 2;
                }
                return out;
            }
            (3, 1) => (0, 204),
            (5, 1) => (0, 113),
            (3, 2) => (bit(1) * 0b1_0001_0110, 93),
            (5, 2) => (bit(1) * 0b1_0000_1100, 54),
            (3, 3) => {
                let own = bits >> 1;
                (own << 7 | own << 2 | own, 44)
            }
            (5, 3) => {
                let own = bits >> 1;
                (own << 7 | own << 1 | own >> 1, 26)
            }
            (3, 4) => {
                let own = bits >> 1;
                (own << 6 | own, 22)
            }
            (5, 4) => {
                let own = bits >> 1;
                (own << 6 | own >> 1, 13)
            }
            (3, 5) => {
                let own = bits >> 1;
                (own << 5 | own >> 2, 11)
            }
            (5, 5) => {
                let own = bits >> 1;
                (own << 5 | own >> 3, 6)
            }
            _ => {
                let own = bits >> 1;
                (own << 4 | own >> 4, 5)
            }
        };
        let flip = if bit(0) == 1 { 0x1ff } else { 0 };
        let value = (digit * factor + high) ^ flip;
        flip & 0x80 | value >> 2
    }

    /// Returns a weight from 0 to 64.
    fn weight(self, [digit, bits]: [u32; 2]) -> u32 {
        let bit = |at: u32| bits >> at & 1;
        let value = match (self.base, self.bits) {
            (3, 0) => return [0, 32, 64][digit as usize],
            (5, 0) => return [0, 16, 32, 48, 64][digit as usize],
            (1, count) => {
                let mut out = bits << 6 >> count;
                let mut size = count;
                while size < 6 {
                    out |= out >> size;
                    size *= 2;
                }
                out
            }
            (base, count) => {
                let (high, factor) = match (base, count) {
                    (3, 1) => (0, 50),
                    (5, 1) => (0, 28),
                    (3, 2) => (bit(1) * 0b100_0101, 23),
                    (5, 2) => (bit(1) * 0b100_0010, 13),
                    _ => {
                        let own = bits >> 1;
                        (own << 5 | own, 11)
                    }
                };
                let flip = if bit(0) == 1 { 0x7f } else { 0 };
                let value = (digit * factor + high) ^ flip;
                flip & 0x20 | value >> 2
            }
        };
        value + u32::from(value > 32)
    }
}

/// Splits eight bits into five digits from 0 to 2.
fn trits(word: u32) -> [u32; 5] {
    let bit = |at: u32| word >> at & 1;
    let bits = |low: u32, count: u32| word >> low & ((1 << count) - 1);
    let (rest, fourth, fifth) = if bits(2, 3) == 7 {
        (bits(5, 3) << 2 | bits(0, 2), 2, 2)
    } else if bits(5, 2) == 3 {
        (bits(0, 5), bit(7), 2)
    } else {
        (bits(0, 5), bits(5, 2), bit(7))
    };
    let own = |at: u32| rest >> at & 1;
    let (first, second, third) = if rest & 3 == 3 {
        (own(3) << 1 | own(2) & (own(3) ^ 1), own(4), 2)
    } else if rest >> 2 & 3 == 3 {
        (rest & 3, 2, 2)
    } else {
        (own(1) << 1 | own(0) & (own(1) ^ 1), rest >> 2 & 3, own(4))
    };
    [first, second, third, fourth, fifth]
}

/// Splits seven bits into three digits from 0 to 4.
fn quints(word: u32) -> [u32; 5] {
    let bit = |at: u32| word >> at & 1;
    let bits = |low: u32, count: u32| word >> low & ((1 << count) - 1);
    if bits(1, 2) == 3 && bits(5, 2) == 0 {
        let flip = bit(0) ^ 1;
        return [
            4,
            4,
            bit(0) << 2 | (bit(4) & flip) << 1 | bit(3) & flip,
            0,
            0,
        ];
    }
    let (rest, third) = if bits(1, 2) == 3 {
        (bits(3, 2) << 3 | (bits(5, 2) ^ 3) << 1 | bit(0), 4)
    } else {
        (bits(0, 5), bits(5, 2))
    };
    if rest & 7 == 5 {
        [rest >> 3, 4, third, 0, 0]
    } else {
        [rest & 7, rest >> 3, third, 0, 0]
    }
}

/// How the weights of a block are laid out.
struct Grid {
    /// Weights across.
    width: u32,
    /// Weights down.
    height: u32,
    /// Whether a part of the colors has weights of its own.
    is_double: bool,
    /// How they are written.
    scale: Scale,
}

/// Reads how weights are laid out.
fn grid(mode: u32) -> Option<Grid> {
    let bits = |low: u32, count: u32| mode >> low & ((1 << count) - 1);
    let (a, b) = (bits(5, 2), bits(7, 2));
    let mut has_flags = true;
    let (range, width, height) = if bits(0, 2) != 0 {
        let (width, height) = match bits(2, 2) {
            0 => (b + 4, a + 2),
            1 => (b + 8, a + 2),
            2 => (a + 2, b + 8),
            _ if b < 2 => (a + 2, b + 6),
            _ => (b, a + 2),
        };
        (bits(0, 2) << 1 | bits(4, 1), width, height)
    } else {
        if bits(2, 2) == 0 {
            return None;
        }
        let (width, height) = match b {
            0 => (12, a + 2),
            1 => (a + 2, 12),
            2 => {
                has_flags = false;
                (a + 6, bits(9, 2) + 6)
            }
            _ if a == 0 => (6, 10),
            _ if a == 1 => (10, 6),
            _ => return None,
        };
        (bits(2, 2) << 1 | bits(4, 1), width, height)
    };
    let is_fine = has_flags && bits(9, 1) == 1;
    let scale = range.checked_sub(2)? + if is_fine { 6 } else { 0 };
    Some(Grid {
        width,
        height,
        is_double: has_flags && bits(10, 1) == 1,
        scale: SCALES[scale as usize],
    })
}

/// Returns the region of a texel, as the format's own random numbers have it.
fn region(seed: u32, regions: u32, x: u32, y: u32, is_small: bool) -> usize {
    if regions == 1 {
        return 0;
    }
    let (x, y) = if is_small { (x * 2, y * 2) } else { (x, y) };
    let seed = seed + (regions - 1) * 1024;
    let mut random = seed;
    random ^= random >> 15;
    random = random.wrapping_sub(random << 17);
    random = random.wrapping_add(random << 7);
    random = random.wrapping_add(random << 4);
    random ^= random >> 5;
    random = random.wrapping_add(random << 16);
    random ^= random >> 7;
    random ^= random >> 3;
    random ^= random << 6;
    random ^= random >> 17;
    let part = |at: u32| {
        let own = random >> at & 15;
        own * own
    };
    let (first, second) = if seed & 1 == 1 {
        (
            if seed & 2 == 2 { 4 } else { 5 },
            if regions == 3 { 6 } else { 5 },
        )
    } else {
        (
            if regions == 3 { 6 } else { 5 },
            if seed & 2 == 2 { 4 } else { 5 },
        )
    };
    let sum = |across: u32, down: u32, offset: u32| {
        let own = (part(across) >> first) * x + (part(down) >> second) * y;
        own.wrapping_add(random >> offset) & 63
    };
    let sums = [
        sum(0, 4, 14),
        sum(8, 12, 10),
        if regions > 2 { sum(16, 20, 6) } else { 0 },
        if regions > 3 { sum(24, 28, 2) } else { 0 },
    ];
    let mut best = 0;
    for (at, sum) in sums.iter().enumerate() {
        if *sum > sums[best] {
            best = at;
        }
    }
    best
}

/// Moves the top bit of the second number to the first.
fn transfer(first: &mut i32, second: &mut i32) {
    *second = *second >> 1 | *first & 0x80;
    *first = *first >> 1 & 0x3f;
    if *first & 0x20 != 0 {
        *first -= 0x40;
    }
}

/// Reads two colors. Returns nothing for those with a high dynamic range.
fn ends(mode: u32, numbers: &[u32]) -> Option<[[u32; 4]; 2]> {
    let mut v = [0i32; 8];
    for (own, number) in v.iter_mut().zip(numbers) {
        *own = *number as i32;
    }
    let bluer =
        |[red, green, blue, alpha]: [i32; 4]| [(red + blue) >> 1, (green + blue) >> 1, blue, alpha];
    let pair = match mode {
        0 => [[v[0], v[0], v[0], 255], [v[1], v[1], v[1], 255]],
        1 => {
            let low = v[0] >> 2 | v[1] & 0xc0;
            let high = (low + (v[1] & 0x3f)).min(255);
            [[low, low, low, 255], [high, high, high, 255]]
        }
        4 => [[v[0], v[0], v[0], v[2]], [v[1], v[1], v[1], v[3]]],
        5 => {
            let [mut light, mut more, mut alpha, mut other, ..] = v;
            transfer(&mut more, &mut light);
            transfer(&mut other, &mut alpha);
            let end = light + more;
            [[light, light, light, alpha], [end, end, end, alpha + other]]
        }
        6 | 10 => {
            let (one, two) = if mode == 10 { (v[4], v[5]) } else { (255, 255) };
            let dark = |part: i32| (part * v[3]) >> 8;
            [
                [dark(v[0]), dark(v[1]), dark(v[2]), one],
                [v[0], v[1], v[2], two],
            ]
        }
        8 | 12 => {
            let (one, two) = if mode == 12 { (v[6], v[7]) } else { (255, 255) };
            let first = [v[0], v[2], v[4], one];
            let second = [v[1], v[3], v[5], two];
            if v[1] + v[3] + v[5] >= v[0] + v[2] + v[4] {
                [first, second]
            } else {
                [bluer(second), bluer(first)]
            }
        }
        9 | 13 => {
            let count = if mode == 13 { 4 } else { 3 };
            let mut base = [0, 0, 0, 255];
            let mut other = [0; 4];
            for part in 0..count {
                (base[part], other[part]) = (v[part * 2], v[part * 2 + 1]);
                transfer(&mut other[part], &mut base[part]);
            }
            let end = [0, 1, 2, 3].map(|part| base[part] + other[part]);
            if other[0] + other[1] + other[2] >= 0 {
                [base, end]
            } else {
                [bluer(end), bluer(base)]
            }
        }
        _ => return None,
    };
    Some(pair.map(|color| color.map(|part| part.clamp(0, 255) as u32)))
}

/// Unpacks a block of a size.
pub fn colors(block: u128, size: [u32; 2], is_srgb: bool, out: &mut [[u8; 4]; TEXELS]) {
    let count = (size[0] * size[1]) as usize;
    if unpack(block, size, is_srgb, &mut out[..count]).is_none() {
        out[..count].fill(WRONG);
    }
}

/// Unpacks a block with a single color.
fn plain(block: u128, out: &mut [[u8; 4]]) -> Option<()> {
    let bits = |low: u32, count: u32| (block >> low & ((1 << count) - 1)) as u32;
    let limits = [bits(12, 13), bits(25, 13), bits(38, 13), bits(51, 13)];
    let is_empty = limits != [0x1fff; 4] && (limits[0] >= limits[1] || limits[2] >= limits[3]);
    if bits(9, 1) == 1 || bits(10, 2) != 3 || is_empty {
        return None;
    }
    out.fill([64, 80, 96, 112].map(|low| (bits(low, 16) >> 8) as u8));
    Some(())
}

/// Unpacks a block. Returns nothing if it makes no sense.
fn unpack(block: u128, size: [u32; 2], is_srgb: bool, out: &mut [[u8; 4]]) -> Option<()> {
    let bits = |low: u32, count: u32| (block >> low & ((1 << count) - 1)) as u32;
    if bits(0, 9) == 0x1fc {
        return plain(block, out);
    }
    let grid = grid(bits(0, 11))?;
    let planes = if grid.is_double { 2 } else { 1 };
    let count = grid.width * grid.height * planes;
    let weight_bits = grid.scale.size(count);
    let regions = bits(11, 2) + 1;
    if grid.width > size[0]
        || grid.height > size[1]
        || count > 64
        || !(24..=96).contains(&weight_bits)
        || regions == 4 && grid.is_double
    {
        return None;
    }
    let mut end = 128 - weight_bits;
    let mut modes = [bits(13, 4); 4];
    let mut start = 17;
    if regions > 1 {
        start = 29;
        let own = bits(23, 6);
        if own & 3 == 0 {
            modes = [own >> 2; 4];
        } else {
            let more = regions * 3 - 4;
            end -= more;
            let own = own | bits(end, more) << 6;
            for (at, mode) in (0..regions).zip(&mut modes) {
                let class = (own & 3) - 1 + (own >> (2 + at) & 1);
                *mode = class << 2 | own >> (2 + regions + at * 2) & 3;
            }
        }
    }
    let mut second = 4;
    if grid.is_double {
        end -= 2;
        second = bits(end, 2) as usize;
    }
    let modes = &modes[..regions as usize];
    let needed: u32 = modes.iter().map(|mode| ((mode >> 2) + 1) * 2).sum();
    let room = end.checked_sub(start)?;
    if needed > 18 {
        return None;
    }
    let scale = SCALES[4..]
        .iter()
        .rev()
        .find(|scale| scale.size(needed) <= room)?;
    let mut raw = [[0; 2]; 18];
    scale.read(block >> start, &mut raw[..needed as usize]);
    let numbers = raw.map(|own| scale.color(own));
    let mut pairs = [[[0; 4]; 2]; 4];
    let mut at = 0;
    for (pair, mode) in pairs.iter_mut().zip(modes) {
        let count = ((mode >> 2) + 1) as usize * 2;
        *pair = ends(*mode, &numbers[at..at + count])?;
        at += count;
    }
    let mut raw = [[0; 2]; 64];
    grid.scale
        .read(block.reverse_bits(), &mut raw[..count as usize]);
    let weights = raw.map(|own| grid.scale.weight(own));
    let step = |side: u32| (1024 + side / 2) / (side - 1);
    let (across, down) = (step(size[0]), step(size[1]));
    let is_small = size[0] * size[1] < 31;
    let seed = bits(13, 10);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let left = (across * x * (grid.width - 1) + 32) >> 6;
            let top = (down * y * (grid.height - 1) + 32) >> 6;
            let (column, row) = (left >> 4, top >> 4);
            let (right, below) = (left & 15, top & 15);
            let last = (right * below + 8) >> 4;
            let shares = [16 + last - right - below, right - last, below - last, last];
            let weight = |plane: u32| {
                let at = |x: u32, y: u32| {
                    let place = ((row + y) * grid.width + column + x) * planes + plane;
                    weights.get(place as usize).copied().unwrap_or(0)
                };
                let all = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
                let sum: u32 = all.iter().zip(shares).map(|(own, share)| own * share).sum();
                (sum + 8) >> 4
            };
            let first = weight(0);
            let other = if grid.is_double { weight(1) } else { first };
            let [one, two] = pairs[region(seed, regions, x, y, is_small)];
            out[(y * size[0] + x) as usize] = std::array::from_fn(|part| {
                let share = if part == second { other } else { first };
                let wide = |own: u32| own << 8 | if is_srgb { 0x80 } else { own };
                ((wide(one[part]) * (64 - share) + wide(two[part]) * share + 32) >> 14) as u8
            });
        }
    }
    Some(())
}
