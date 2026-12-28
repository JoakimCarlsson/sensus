//! Blocks with two colors and steps between them: S3TC and RGTC.

use super::{TEXELS, low_word};

/// Spreads a color of 16 bits to bytes.
fn spread(color: u32) -> [u32; 3] {
    let (red, green, blue) = (color >> 11, color >> 5 & 63, color & 31);
    [
        red << 3 | red >> 2,
        green << 2 | green >> 4,
        blue << 3 | blue >> 2,
    ]
}

/// Unpacks the colors of S3TC. Only DXT1 `has_modes`: the order of its colors
/// tells whether there is a black one, which can be transparent.
pub fn colors(block: &[u8], out: &mut [[u8; 4]; TEXELS], has_modes: bool, has_alpha: bool) {
    let word = low_word(block);
    let (first, second) = ((word & 0xffff) as u32, (word >> 16 & 0xffff) as u32);
    let (one, two) = (spread(first), spread(second));
    let is_short = has_modes && first <= second;
    let mix = |parts: [u32; 2]| {
        let sum = parts[0] + parts[1];
        [0, 1, 2].map(|at| ((one[at] * parts[0] + two[at] * parts[1]) / sum) as u8)
    };
    let solid = |[red, green, blue]: [u8; 3]| [red, green, blue, 255];
    let colors = [
        solid(mix([1, 0])),
        solid(mix([0, 1])),
        solid(mix(if is_short { [1, 1] } else { [2, 1] })),
        if is_short {
            [0, 0, 0, if has_alpha { 0 } else { 255 }]
        } else {
            solid(mix([1, 2]))
        },
    ];
    for (at, texel) in out.iter_mut().enumerate().take(16) {
        *texel = colors[(word >> (32 + at * 2) & 3) as usize];
    }
}

/// Unpacks a number for each texel to a part of the texels.
pub fn ramp(block: &[u8], out: &mut [[u8; 4]; TEXELS], part: usize) {
    let word = low_word(block);
    let (first, second) = (u32::from(block[0]), u32::from(block[1]));
    for (at, texel) in out.iter_mut().enumerate().take(16) {
        let step = (word >> (16 + at * 3) & 7) as u32;
        let value = match step {
            0 => first,
            1 => second,
            _ if first > second => ((8 - step) * first + (step - 1) * second) / 7,
            6 => 0,
            7 => 255,
            _ => ((6 - step) * first + (step - 1) * second) / 5,
        };
        texel[part] = value as u8;
    }
}

/// Unpacks a number with a sign for each texel to a part of the texels.
pub fn signed_ramp(block: &[u8], out: &mut [[u32; 4]; TEXELS], part: usize) {
    let word = low_word(block);
    let (one, two) = (block[0] as i8, block[1] as i8);
    let number = |own: i8| (f32::from(own) / 127.0).max(-1.0);
    let (first, second) = (number(one), number(two));
    for (at, texel) in out.iter_mut().enumerate().take(16) {
        let step = (word >> (16 + at * 3) & 7) as u8;
        let place = f32::from(step);
        let value = match step {
            0 => first,
            1 => second,
            _ if one > two => ((8.0 - place) * first + (place - 1.0) * second) / 7.0,
            6 => -1.0,
            7 => 1.0,
            _ => ((6.0 - place) * first + (place - 1.0) * second) / 5.0,
        };
        texel[part] = value.to_bits();
    }
}
