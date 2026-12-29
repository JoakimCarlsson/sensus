//! Reads the coefficients of transforms.

use super::cdf::Coefficients;
use super::shape::Shape;
use super::symbol::Symbols;
use super::tables::{self, Direction};

/// The most coefficients a transform has.
pub(super) const MOST: usize = 1024;

/// The width of the rows of levels: that of the largest transform and what
/// contexts look at to the right of it.
const STRIDE: usize = 36;

/// Where contexts of levels start, by whether the transform is a square, tall
/// or wide, and by row and column.
pub(super) const STARTS: [[[u8; 5]; 5]; 3] = [
    [
        [0, 1, 6, 6, 21],
        [1, 6, 6, 21, 21],
        [6, 6, 21, 21, 21],
        [6, 21, 21, 21, 21],
        [21, 21, 21, 21, 21],
    ],
    [
        [0, 11, 11, 11, 11],
        [11, 11, 11, 11, 11],
        [6, 6, 21, 21, 21],
        [6, 21, 21, 21, 21],
        [21, 21, 21, 21, 21],
    ],
    [
        [0, 16, 6, 6, 21],
        [16, 16, 6, 21, 21],
        [16, 16, 21, 21, 21],
        [16, 16, 21, 21, 21],
        [16, 16, 21, 21, 21],
    ],
];

/// What is known about a transform before its coefficients are read.
pub(super) struct Wanted {
    /// The size.
    pub shape: Shape,
    /// The direction the transform works in.
    pub direction: Direction,
    /// Whether the plane is one of colours.
    pub is_colour: bool,
    /// The context of the sign of the first coefficient.
    pub sign_context: usize,
    /// The quantizers of the first coefficient and of others.
    pub quantizers: [i32; 2],
    /// The matrix these are multiplied by.
    pub matrix: Option<&'static [u8]>,
    /// The bits of samples.
    pub depth: u32,
}

/// What was found out about coefficients.
#[derive(Clone, Copy, Debug)]
pub(super) struct Found {
    /// How many were read.
    pub count: usize,
    /// How many columns from the left may have some that are not 0.
    pub columns: usize,
    /// How many rows from the top may.
    pub rows: usize,
    /// The sum of their levels, up to 63.
    pub sum: u8,
    /// The sign of the first: 0 if it is 0, 1 if it is below, else 2.
    pub sign: u8,
}

/// The levels of coefficients while they are read.
pub(super) struct Levels([u8; STRIDE * STRIDE]);

impl Levels {
    /// Makes room for levels.
    pub fn new() -> Levels {
        Levels([0; STRIDE * STRIDE])
    }
}

/// Reads how many coefficients there are.
fn read_count(symbols: &mut Symbols, chances: &mut Coefficients, wanted: &Wanted) -> usize {
    let shape = wanted.shape.capped(3);
    let plane = usize::from(wanted.is_colour);
    let kind = usize::from(wanted.direction != Direction::Both);
    let range = match shape.across + shape.down {
        0 => symbols.symbol(&mut chances.end_16[plane][kind]),
        1 => symbols.symbol(&mut chances.end_32[plane][kind]),
        2 => symbols.symbol(&mut chances.end_64[plane][kind]),
        3 => symbols.symbol(&mut chances.end_128[plane][kind]),
        4 => symbols.symbol(&mut chances.end_256[plane][kind]),
        5 => symbols.symbol(&mut chances.end_512[plane]),
        _ => symbols.symbol(&mut chances.end_1024[plane]),
    };
    if range < 2 {
        return range + 1;
    }
    let bits = range as u32 - 1;
    let size = size_context(wanted.shape);
    let is_high = symbols.flag(&mut chances.end_high[size][plane][range - 2]);
    let low = symbols.number(bits - 1) as usize;
    (1 << bits) + 1 + (usize::from(is_high) << (bits - 1)) + low
}

/// Returns the context a size stands for.
pub(super) fn size_context(shape: Shape) -> usize {
    usize::from(shape.least() + shape.most()).div_ceil(2)
}

/// Reads all coefficients of a transform and multiplies them by their
/// quantizers. They are put into columns as high as the transform but at most
/// 32 high; `out` must be 0 before.
pub(super) fn read(
    symbols: &mut Symbols,
    chances: &mut Coefficients,
    levels: &mut Levels,
    wanted: &Wanted,
    out: &mut [i32; MOST],
) -> Found {
    let count = read_count(symbols, chances, wanted);
    let shape = wanted.shape.capped(3);
    let used = (shape.height() + 4) * STRIDE;
    levels.0[..used].fill(0);
    let (columns, rows) = match wanted.direction {
        Direction::Both => read_levels::<0>(symbols, chances, levels, wanted, count),
        Direction::Across => read_levels::<1>(symbols, chances, levels, wanted, count),
        Direction::Down => read_levels::<2>(symbols, chances, levels, wanted, count),
    };
    let order = tables::order(wanted.shape, wanted.direction);
    let bits = u32::from(shape.across) + 2;
    let area = wanted.shape.width() * wanted.shape.height();
    let shift = u32::from(area > 256) + u32::from(area > 1024);
    let most = (1i64 << (7 + wanted.depth)) as u32;
    let mut sum = 0u32;
    let mut sign = 0;
    let context = wanted.sign_context;
    let first_sign = &mut chances.sign[usize::from(wanted.is_colour)][context];
    for (index, place) in order[..count].iter().enumerate() {
        let place = usize::from(*place) % MOST;
        let (row, column) = (place >> bits, place & ((1 << bits) - 1));
        let at = row * STRIDE + column;
        let mut level = u32::from(levels.0[at]);
        if level == 0 {
            continue;
        }
        let is_negative = if index == 0 {
            symbols.flag(first_sign)
        } else {
            symbols.bit()
        };
        if level == 15 {
            level = (level + read_rest(symbols)) & 0xf_ffff;
        }
        if place == 0 {
            sign = if is_negative { 1 } else { 2 };
        }
        sum = sum.saturating_add(level);
        let mut factor = wanted.quantizers[usize::from(place > 0)] as u32;
        if let Some(matrix) = wanted.matrix {
            factor = (factor * u32::from(matrix[place]) + 16) >> 5;
        }
        let value = (level.wrapping_mul(factor) & 0xff_ffff) >> shift;
        out[column << (shape.down + 2) | row] = if is_negative {
            -(value.min(most) as i32)
        } else {
            value.min(most - 1) as i32
        };
    }
    Found {
        count,
        columns,
        rows,
        sum: sum.min(63) as u8,
        sign,
    }
}

/// Reads by how much a level is above 15, coded by the number of its bits.
fn read_rest(symbols: &mut Symbols) -> u32 {
    let mut bits = 0;
    while bits < 20 && !symbols.bit() {
        bits += 1;
    }
    (1 << bits | symbols.number(bits)) - 1
}

/// Reads the levels of `count` coefficients up to 15, the last one first.
/// `KIND` is 0 for transforms in both directions, 1 for those across and 2
/// for those down. Returns how many columns and rows have some.
fn read_levels<const KIND: usize>(
    symbols: &mut Symbols,
    chances: &mut Coefficients,
    levels: &mut Levels,
    wanted: &Wanted,
    count: usize,
) -> (usize, usize) {
    let shape = wanted.shape.capped(3);
    let size = size_context(wanted.shape);
    let plane = usize::from(wanted.is_colour);
    let last_chances = &mut chances.last_level[size][plane];
    let level_chances = &mut chances.level[size][plane];
    let more_chances = &mut chances.more[size.min(3)][plane];
    let starts = match wanted.shape.across.cmp(&wanted.shape.down) {
        std::cmp::Ordering::Equal => &STARTS[0],
        std::cmp::Ordering::Less => &STARTS[1],
        std::cmp::Ordering::Greater => &STARTS[2],
    };
    let order = tables::order(wanted.shape, wanted.direction);
    let bits = u32::from(shape.across) + 2;
    let area = shape.width() * shape.height();
    let levels = &mut levels.0;
    let (mut most_column, mut most_row) = (0, 0);
    for index in (0..count).rev() {
        let place = usize::from(order[index]);
        let (row, column) = (place >> bits, place & ((1 << bits) - 1));
        let at = row * STRIDE + column;
        let near: &[u8; 4 * STRIDE + 1] = levels[at..]
            .first_chunk()
            .expect("there are four rows below all levels");
        let around = |one: usize, two: usize, three: usize| [near[one], near[two], near[three]];
        let nearest = match KIND {
            0 => around(1, STRIDE, STRIDE + 1),
            1 => around(1, STRIDE, 2),
            _ => around(1, STRIDE, 2 * STRIDE),
        };
        let mut level = if index + 1 == count {
            let context = if index == 0 {
                0
            } else {
                1 + usize::from(index > area / 8) + usize::from(index > area / 4)
            };
            symbols.symbol(&mut last_chances[context]) + 1
        } else {
            let farther = match KIND {
                0 => [near[2], near[2 * STRIDE]],
                1 => [near[3], near[4]],
                _ => [near[3 * STRIDE], near[4 * STRIDE]],
            };
            let sum: u8 = nearest.iter().chain(&farther).map(|own| own.min(&3)).sum();
            let near = usize::from((sum + 1) >> 1).min(4);
            let context = match KIND {
                0 if place == 0 => 0,
                0 => near + usize::from(starts[row.min(4)][column.min(4)]),
                1 => near + 26 + 5 * column.min(2),
                _ => near + 26 + 5 * row.min(2),
            };
            symbols.symbol(&mut level_chances[context])
        };
        if level == 0 {
            continue;
        }
        most_column = most_column.max(column);
        most_row = most_row.max(row);
        if level > 2 {
            let sum: u8 = nearest.iter().sum();
            let is_first = match KIND {
                0 => row < 2 && column < 2,
                1 => column == 0,
                _ => row == 0,
            };
            let start = match (place, is_first) {
                (0, _) => 0,
                (_, true) => 7,
                _ => 14,
            };
            let context = usize::from((sum + 1) >> 1).min(6) + start;
            for _ in 0..4 {
                let more = symbols.symbol(&mut more_chances[context]);
                level += more;
                if more < 3 {
                    break;
                }
            }
        }
        levels[at] = level as u8;
    }
    (most_column + 1, most_row + 1)
}
