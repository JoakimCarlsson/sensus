//! Reads coefficients.

use super::chances::TokenCounts;
use super::pixel::Pixel;
use super::tables;
use super::transform::{SINE_COLUMNS, SINE_ROWS};
use crate::vp8::bits::Bits;

/// A place where a coefficient goes. Places count column by column.
#[derive(Clone, Copy)]
pub(super) struct Place {
    /// The place itself.
    pub(super) at: u16,
    /// The places before it that tell how large it is likely to be.
    pub(super) near: [u16; 2],
    /// Which chances it has.
    pub(super) band: u8,
    /// Beyond which row and column there is nothing up to here.
    pub(super) reach: u8,
}

/// Returns the places of coefficients in the order they are written.
const fn places<const COUNT: usize>(scan: &[u16; COUNT], kind: u8) -> [Place; COUNT] {
    let side = COUNT.isqrt();
    let mut out = [Place {
        at: 0,
        near: [0; 2],
        band: 0,
        reach: 1,
    }; COUNT];
    let mut reach = 0;
    let mut at = 0;
    while at < COUNT {
        let (row, column) = (scan[at] as usize / side, scan[at] as usize % side);
        let own = column * side + row;
        let above = own.wrapping_sub(1) as u16;
        let left = own.wrapping_sub(side) as u16;
        let near = if at == 0 {
            [0, 0]
        } else if row > 0 && column > 0 {
            match kind {
                SINE_ROWS => [above, above],
                SINE_COLUMNS => [left, left],
                _ => [above, left],
            }
        } else if row > 0 {
            [above, above]
        } else {
            [left, left]
        };
        if row >= reach {
            reach = row + 1;
        }
        if column >= reach {
            reach = column + 1;
        }
        let band = match at {
            0 => 0,
            1..=2 => 1,
            3..=5 => 2,
            6..=9 => 3,
            10..=12 => 4,
            13..=20 if COUNT > 16 => 4,
            _ => 5,
        };
        out[at] = Place {
            at: own as u16,
            near,
            band,
            reach: reach as u8,
        };
        at += 1;
    }
    out
}

/// The places for the cosine transform of 4 by 4 samples.
static PLACES_4: [Place; 16] = places(&tables::SCAN_4, 0);
/// The places when rows are turned with the sine transform.
static COLUMNS_4: [Place; 16] = places(&tables::COLUMNS_4, SINE_ROWS);
/// The places when columns are turned with the sine transform.
static ROWS_4: [Place; 16] = places(&tables::ROWS_4, SINE_COLUMNS);
/// The places for the cosine transform of 8 by 8 samples.
static PLACES_8: [Place; 64] = places(&tables::SCAN_8, 0);
/// The places when rows are turned with the sine transform.
static COLUMNS_8: [Place; 64] = places(&tables::COLUMNS_8, SINE_ROWS);
/// The places when columns are turned with the sine transform.
static ROWS_8: [Place; 64] = places(&tables::ROWS_8, SINE_COLUMNS);
/// The places for the cosine transform of 16 by 16 samples.
static PLACES_16: [Place; 256] = places(&tables::SCAN_16, 0);
/// The places when rows are turned with the sine transform.
static COLUMNS_16: [Place; 256] = places(&tables::COLUMNS_16, SINE_ROWS);
/// The places when columns are turned with the sine transform.
static ROWS_16: [Place; 256] = places(&tables::ROWS_16, SINE_COLUMNS);
/// The places for the cosine transform of 32 by 32 samples.
static PLACES_32: [Place; 1024] = places(&tables::SCAN_32, 0);

/// Returns the places for a size and a kind of transform.
pub(super) fn places_of(size: usize, kind: u8) -> &'static [Place] {
    match (size, kind) {
        (0, SINE_ROWS) => &COLUMNS_4,
        (0, SINE_COLUMNS) => &ROWS_4,
        (0, _) => &PLACES_4,
        (1, SINE_ROWS) => &COLUMNS_8,
        (1, SINE_COLUMNS) => &ROWS_8,
        (1, _) => &PLACES_8,
        (2, SINE_ROWS) => &COLUMNS_16,
        (2, SINE_COLUMNS) => &ROWS_16,
        (2, _) => &PLACES_16,
        _ => &PLACES_32,
    }
}

/// The chances of large tokens by that of one that is not one.
pub(super) static LARGE: [[u8; 8]; 256] = {
    let mut out = [[0; 8]; 256];
    let mut chance = 1;
    while chance < 256 {
        let own = (chance - 1) / 2;
        let mut at = 0;
        while at < 8 {
            out[chance][at] = if chance % 2 == 1 {
                tables::PARETO[own][at]
            } else {
                let sum = tables::PARETO[own][at] as u16 + tables::PARETO[own + 1][at] as u16;
                (sum >> 1) as u8
            };
            at += 1;
        }
        chance += 1;
    }
    out
};

/// The least value and the chances of the bits of the largest tokens.
pub(super) const TAILS: [(i32, &[u8]); 6] = [
    (5, &[159]),
    (7, &[165, 145]),
    (11, &[173, 148, 140]),
    (19, &[176, 155, 140, 135]),
    (35, &[180, 157, 141, 134, 130]),
    (
        67,
        &[
            255, 255, 255, 255, 254, 254, 254, 252, 249, 243, 230, 196, 177, 153, 140, 133, 130,
            129,
        ],
    ),
];

/// Reads a coefficient that is larger than one and how it counts for those
/// after it.
#[inline]
fn large(bits: &mut Bits<'_>, chance: u8, depth: u8) -> (i32, u8) {
    let chances = &LARGE[usize::from(chance)];
    if !bits.bit(chances[0]) {
        if !bits.bit(chances[1]) {
            return (2, 2);
        }
        return (3 + i32::from(bits.bit(chances[2])), 3);
    }
    let kind = if !bits.bit(chances[3]) {
        usize::from(bits.bit(chances[4]))
    } else if !bits.bit(chances[5]) {
        2 + usize::from(bits.bit(chances[6]))
    } else {
        4 + usize::from(bits.bit(chances[7]))
    };
    let (least, mut chances) = TAILS[kind];
    if kind == 5 {
        chances = &chances[usize::from(12 - depth)..];
    }
    let more = chances
        .iter()
        .fold(0, |more, chance| more << 1 | i32::from(bits.bit(*chance)));
    (least + more, if kind < 2 { 4 } else { 5 })
}

/// What the coefficients of a block depend on.
#[derive(Clone, Copy)]
pub(super) struct Scale {
    /// What the first and the other ones are multiplied with.
    pub steps: [i32; 2],
    /// Whether they are halved.
    pub is_halved: bool,
    /// The bits of a sample.
    pub depth: u8,
}

/// Reads the coefficients of a block and returns beyond which row and column
/// there are none, or 0 if there are none at all. `before` is how many of the
/// blocks above and to the left have any, and `seen` is room for how large the
/// coefficients are.
#[allow(clippy::too_many_arguments)]
pub(super) fn read<P: Pixel>(
    from: &mut Bits<'_>,
    chances: &[[[u8; 3]; 6]; 6],
    counts: &mut TokenCounts,
    places: &[Place],
    mut before: usize,
    scale: Scale,
    seen: &mut [u8; 1024],
    out: &mut [P::Coefficient],
) -> usize {
    let mut bits = from.clone();
    let mut step = scale.steps[0];
    let mut reach = 0;
    let mut may_end = true;
    for place in places {
        if reach > 0 {
            let [a, b] = place.near;
            let (a, b) = (seen[usize::from(a) & 1023], seen[usize::from(b) & 1023]);
            before = usize::from((1 + a + b) >> 1);
        }
        let band = usize::from(place.band);
        let (chances, counts) = (&chances[band][before], &mut counts[band][before]);
        if may_end {
            if !bits.bit(chances[0]) {
                counts[3] += 1;
                break;
            }
            counts[4] += 1;
        }
        reach = usize::from(place.reach);
        let at = usize::from(place.at) & 1023;
        may_end = bits.bit(chances[1]);
        if !may_end {
            counts[0] += 1;
            seen[at] = 0;
            step = scale.steps[1];
            continue;
        }
        let (value, size) = if bits.bit(chances[2]) {
            counts[2] += 1;
            large(&mut bits, chances[2], scale.depth)
        } else {
            counts[1] += 1;
            (1, 1)
        };
        seen[at] = size;
        let mut value = value.wrapping_mul(step);
        if scale.is_halved {
            value /= 2;
        }
        out[at] = P::coefficient(if bits.flag() {
            value.wrapping_neg()
        } else {
            value
        });
        step = scale.steps[1];
    }
    *from = bits;
    reach
}
