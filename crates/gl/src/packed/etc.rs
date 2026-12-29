//! ETC1, ETC2 and EAC, whose texels go down before they go across.

use super::TEXELS;

/// What is told apart by the packings with colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// ETC1, without the newer modes.
    Old,
    /// ETC2.
    Opaque,
    /// ETC2 with transparent texels.
    Punch,
}

/// How far colors are from the base for each table: a little and a lot.
const STEPS: [[i32; 2]; 8] = [
    [2, 8],
    [5, 17],
    [9, 29],
    [13, 42],
    [18, 60],
    [24, 80],
    [33, 106],
    [47, 183],
];

/// How far the paint colors of the newer modes are from their base.
const DISTANCES: [i32; 8] = [3, 6, 11, 16, 23, 32, 41, 64];

/// How far numbers of EAC are from the base.
const NUMBERS: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

/// Reads eight bytes, the first of which is the highest.
fn high_word(block: &[u8]) -> u64 {
    super::low_word(block).swap_bytes()
}

/// Spreads four bits to a byte.
fn four(value: i32) -> i32 {
    value * 17
}

/// Spreads five bits to a byte.
fn five(value: i32) -> i32 {
    value << 3 | value >> 2
}

/// Adds the same to all parts of a color.
fn shifted(color: [i32; 3], by: i32) -> [u8; 4] {
    let [red, green, blue] = color.map(|part| (part + by).clamp(0, 255) as u8);
    [red, green, blue, 255]
}

/// Unpacks colors.
pub fn colors(block: &[u8], out: &mut [[u8; 4]; TEXELS], flavor: Flavor) {
    let word = high_word(block);
    let bits = |low: u32, count: u32| (word >> low & ((1 << count) - 1)) as i32;
    let index = |texel: u32| (word >> (15 + texel) & 2 | word >> texel & 1) as usize;
    let is_flagged = bits(33, 1) == 1;
    let has_holes = flavor == Flavor::Punch && !is_flagged;
    let is_split = flavor != Flavor::Punch && !is_flagged;
    let mut bases = [[0; 3]; 2];
    if is_split {
        bases[0] = [bits(60, 4), bits(52, 4), bits(44, 4)].map(four);
        bases[1] = [bits(56, 4), bits(48, 4), bits(40, 4)].map(four);
    } else {
        let first = [bits(59, 5), bits(51, 5), bits(43, 5)];
        let steps = [bits(56, 3), bits(48, 3), bits(40, 3)].map(|step| step << 29 >> 29);
        let second = [0, 1, 2].map(|at| first[at] + steps[at]);
        let is_out = second.map(|part| !(0..32).contains(&part));
        if flavor != Flavor::Old && is_out.contains(&true) {
            if is_out[0] || is_out[1] {
                paint(word, out, is_out[0], has_holes);
            } else {
                plane(word, out);
            }
            return;
        }
        bases = [first, second.map(|part| part & 31)].map(|base| base.map(five));
    }
    let tables = [bits(37, 3), bits(34, 3)].map(|table| STEPS[table as usize]);
    let is_flat = bits(32, 1) == 1;
    for x in 0..4 {
        for y in 0..4 {
            let half = usize::from(if is_flat { y > 1 } else { x > 1 });
            let [little, much] = tables[half];
            let out = &mut out[y * 4 + x];
            *out = match index((x * 4 + y) as u32) {
                2 if has_holes => [0; 4],
                0 if has_holes => shifted(bases[half], 0),
                0 => shifted(bases[half], little),
                1 => shifted(bases[half], much),
                2 => shifted(bases[half], -little),
                _ => shifted(bases[half], -much),
            };
        }
    }
}

/// Unpacks the modes that choose between four colors: `is_first` is the one
/// called T, the other H.
fn paint(word: u64, out: &mut [[u8; 4]; TEXELS], is_first: bool, has_holes: bool) {
    let bits = |low: u32, count: u32| (word >> low & ((1 << count) - 1)) as i32;
    let mut colors = if is_first {
        let one = [bits(59, 2) << 2 | bits(56, 2), bits(52, 4), bits(48, 4)].map(four);
        let two = [bits(44, 4), bits(40, 4), bits(36, 4)].map(four);
        let distance = DISTANCES[(bits(34, 2) << 1 | bits(32, 1)) as usize];
        [
            shifted(one, 0),
            shifted(two, distance),
            shifted(two, 0),
            shifted(two, -distance),
        ]
    } else {
        let one = [
            bits(59, 4),
            bits(56, 3) << 1 | bits(52, 1),
            bits(51, 1) << 3 | bits(47, 3),
        ];
        let two = [bits(43, 4), bits(39, 4), bits(35, 4)];
        let whole = |color: [i32; 3]| color[0] << 8 | color[1] << 4 | color[2];
        let order = i32::from(whole(one) >= whole(two));
        let distance = DISTANCES[(bits(34, 1) << 2 | bits(32, 1) << 1 | order) as usize];
        let (one, two) = (one.map(four), two.map(four));
        [
            shifted(one, distance),
            shifted(one, -distance),
            shifted(two, distance),
            shifted(two, -distance),
        ]
    };
    if has_holes {
        colors[2] = [0; 4];
    }
    for x in 0..4 {
        for y in 0..4 {
            let texel = x * 4 + y;
            out[y * 4 + x] = colors[(word >> (15 + texel) & 2 | word >> texel & 1) as usize];
        }
    }
}

/// Unpacks the mode with a color that changes evenly.
fn plane(word: u64, out: &mut [[u8; 4]; TEXELS]) {
    let bits = |low: u32, count: u32| (word >> low & ((1 << count) - 1)) as i32;
    let six = |value: i32| value << 2 | value >> 4;
    let seven = |value: i32| value << 1 | value >> 6;
    let spread = |[red, green, blue]: [i32; 3]| [six(red), seven(green), six(blue)];
    let origin = spread([
        bits(57, 6),
        bits(56, 1) << 6 | bits(49, 6),
        bits(48, 1) << 5 | bits(43, 2) << 3 | bits(39, 3),
    ]);
    let across = spread([bits(34, 5) << 1 | bits(32, 1), bits(25, 7), bits(19, 6)]);
    let down = spread([bits(13, 6), bits(6, 7), bits(0, 6)]);
    for y in 0..4i32 {
        for x in 0..4i32 {
            let color = [0, 1, 2].map(|at| {
                let steps = x * (across[at] - origin[at]) + y * (down[at] - origin[at]);
                (steps + 4 * origin[at] + 2) >> 2
            });
            out[(y * 4 + x) as usize] = shifted(color, 0);
        }
    }
}

/// Returns the base, the factor and the distance of each texel of EAC, which
/// go down first.
fn distances(block: &[u8]) -> (i32, i32, [i32; 16]) {
    let word = high_word(block);
    let table = NUMBERS[(word >> 48 & 15) as usize];
    let mut out = [0; 16];
    for (at, out) in out.iter_mut().enumerate() {
        *out = table[(word >> (45 - at * 3) & 7) as usize];
    }
    (block[0].into(), (word >> 52 & 15) as i32, out)
}

/// Unpacks alpha.
pub fn alphas(block: &[u8], out: &mut [[u8; 4]; TEXELS]) {
    let (base, factor, steps) = distances(block);
    for (at, step) in steps.iter().enumerate() {
        out[at % 4 * 4 + at / 4][3] = (base + step * factor).clamp(0, 255) as u8;
    }
}

/// Unpacks numbers of 11 bits to a part of the texels, as the bits of `f32`.
pub fn numbers(block: &[u8], is_signed: bool, out: &mut [[u32; 4]; TEXELS], part: usize) {
    let (base, factor, steps) = distances(block);
    let factor = if factor == 0 { 1 } else { factor * 8 };
    for (at, step) in steps.iter().enumerate() {
        let value = if is_signed {
            let base = i32::from(base as u8 as i8).max(-127) * 8;
            (base + step * factor).clamp(-1023, 1023) as f32 / 1023.0
        } else {
            (base * 8 + 4 + step * factor).clamp(0, 2047) as f32 / 2047.0
        };
        out[at % 4 * 4 + at / 4][part] = value.to_bits();
    }
}
