//! The large tables of the specification, written by `tools/av1.mjs`, and
//! those that are made of them.

use super::shape::Shape;
use std::sync::LazyLock;

/// The file of tables: words of chances, noise and quantizers, and bytes of
/// matrices.
static DATA: &[u8] = include_bytes!("tables.bin");

/// Where the words of noise start.
const NOISE: usize = 19882;
/// Where those of quantizers start.
const QUANTIZERS: usize = NOISE + 2048;
/// Where those of filters for warps start.
const WARPS: usize = QUANTIZERS + 6 * 256;
/// Where those of filters that stretch start.
const STRETCHES: usize = WARPS + 193 * 8;
/// Where the bytes of matrices start.
const MATRICES: usize = 2 * (STRETCHES + 64 * 8);

/// Returns a word.
fn word(at: usize) -> u16 {
    u16::from_le_bytes([DATA[2 * at], DATA[2 * at + 1]])
}

/// Returns words from a place on.
pub(super) fn words(start: usize, count: usize) -> impl Iterator<Item = u16> {
    (start..start + count).map(word)
}

/// Returns one of 2048 random numbers that are spread around 0.
pub(super) fn noise(at: usize) -> i16 {
    word(NOISE + at) as i16
}

/// Returns the quantizer of an index, for the first coefficient or others.
pub(super) fn quantizer(index: i32, depth: u32, is_first: bool) -> i32 {
    let table = (depth as usize - 8) / 2 + if is_first { 0 } else { 3 };
    i32::from(word(
        QUANTIZERS + table * 256 + index.clamp(0, 255) as usize,
    ))
}

/// Returns filters of eight numbers each.
fn filters<const N: usize>(start: usize) -> [[i16; 8]; N] {
    std::array::from_fn(|at| std::array::from_fn(|tap| word(start + 8 * at + tap) as i16))
}

/// The filters for warps, by 64ths of a pixel from one pixel before to two
/// behind.
pub(super) static WARP_FILTERS: LazyLock<[[i16; 8]; 193]> = LazyLock::new(|| filters(WARPS));

/// The filters that stretch frames, by 64ths of a pixel.
pub(super) static STRETCH_FILTERS: LazyLock<[[i16; 8]; 64]> = LazyLock::new(|| filters(STRETCHES));

/// How many numbers the matrices of all sizes have for one level and kind of
/// plane.
const MATRIX_SIZE: usize = 1024 + 256 + 64 + 16 + 2 * (512 + 128 + 32 + 256 + 64);

/// The sizes that have matrices, in the order in which these lie.
const MATRIX_SHAPES: [Shape; 14] = [
    Shape::square(0),
    Shape::square(1),
    Shape::square(2),
    Shape::square(3),
    Shape::new(0, 1),
    Shape::new(1, 0),
    Shape::new(1, 2),
    Shape::new(2, 1),
    Shape::new(2, 3),
    Shape::new(3, 2),
    Shape::new(0, 2),
    Shape::new(2, 0),
    Shape::new(1, 3),
    Shape::new(3, 1),
];

/// All matrices: for each level those of brightness and of colours.
static ALL_MATRICES: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut all = Vec::with_capacity(30 * MATRIX_SIZE);
    for part in DATA[MATRICES..].as_chunks::<{ 528 + 512 }>().0 {
        let (square, tall) = part.split_at(528);
        for shape in MATRIX_SHAPES {
            let (width, height) = (shape.width(), shape.height());
            for y in 0..height {
                for x in 0..width {
                    all.push(matrix_entry(square, tall, [width, height], [x, y]));
                }
            }
        }
    }
    all
});

/// Finds an entry of a matrix in the one of 32 by 32 numbers up to its
/// diagonal, if it is square, or in that of 16 by 32.
fn matrix_entry(square: &[u8], tall: &[u8], [width, height]: [usize; 2], [x, y]: [usize; 2]) -> u8 {
    if width == height {
        let step = 32 / width;
        let offset = match step {
            8 => 3,
            4 => 1,
            _ => 0,
        };
        let (row, column) = (y * step + offset, x * step + offset);
        let (row, column) = (row.max(column), row.min(column));
        return square[row * (row + 1) / 2 + column];
    }
    let (width, height, x, y) = if width > height {
        (height, width, y, x)
    } else {
        (width, height, x, y)
    };
    let (across, down) = (16 / width, 32 / height);
    let (column_offset, row_offset) = match (width, height) {
        (4, 8) => (1, 1),
        (4, 16) => (1, 0),
        _ => (0, 0),
    };
    tall[(y * down + row_offset) * 16 + x * across + column_offset]
}

/// Returns the matrix of a level for transforms of a size, row by row.
/// There is none for the highest level.
pub(super) fn matrix(level: usize, is_colour: bool, shape: Shape) -> Option<&'static [u8]> {
    if level >= 15 {
        return None;
    }
    let shape = shape.capped(3);
    let place = MATRIX_SHAPES.iter().position(|own| *own == shape)?;
    let count = |own: &Shape| own.width() * own.height();
    let before: usize = MATRIX_SHAPES[..place].iter().map(count).sum();
    let start = (2 * level + usize::from(is_colour)) * MATRIX_SIZE + before;
    Some(&ALL_MATRICES[start..start + count(&shape)])
}

/// Returns the order in which coefficients of a transform are read, going
/// along diagonals: to and fro in squares, else always in one direction.
fn diagonal(width: usize, height: usize) -> Vec<u16> {
    let mut order = Vec::with_capacity(width * height);
    for sum in 0..width + height - 1 {
        let columns = sum.saturating_sub(height - 1)..=sum.min(width - 1);
        let place = |column: usize| ((sum - column) * width + column) as u16;
        let is_forward = if width == height {
            sum % 2 == 0
        } else {
            width > height
        };
        if is_forward {
            order.extend(columns.map(place));
        } else {
            order.extend(columns.rev().map(place));
        }
    }
    order
}

/// The orders of diagonals for all sizes up to 32 pixels.
static DIAGONALS: LazyLock<[[Vec<u16>; 4]; 4]> = LazyLock::new(|| {
    std::array::from_fn(|across| std::array::from_fn(|down| diagonal(4 << across, 4 << down)))
});

/// The orders of columns for all sizes up to 16 pixels.
static COLUMNS: LazyLock<[[Vec<u16>; 3]; 3]> = LazyLock::new(|| {
    std::array::from_fn(|across| {
        std::array::from_fn(|down| {
            let (width, height) = (4 << across, 4 << down);
            let columns = 0..width;
            columns
                .flat_map(|x| (0..height).map(move |y| (y * width + x) as u16))
                .collect()
        })
    })
});

/// The order of rows for up to 16 by 16 pixels.
static ROWS: LazyLock<Vec<u16>> = LazyLock::new(|| (0..256).collect());

/// In which direction a transform works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    /// In both.
    Both,
    /// Only across.
    Across,
    /// Only down.
    Down,
}

/// Returns the order in which coefficients are read: places in rows of the
/// width of the transform, which is cut to 32 pixels.
pub(super) fn order(shape: Shape, direction: Direction) -> &'static [u16] {
    let (across, down) = (usize::from(shape.across), usize::from(shape.down));
    match direction {
        Direction::Both => &DIAGONALS[across.min(3)][down.min(3)],
        Direction::Down => &ROWS,
        Direction::Across => &COLUMNS[across.min(2)][down.min(2)],
    }
}
