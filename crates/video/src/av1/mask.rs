//! The masks that mix two predictions of a block.

use super::shape::Shape;
use std::sync::LazyLock;

/// The width and height of the masks others are cut from.
const SIDE: usize = 64;

/// The direction of the line between both parts of a mask, by the angle.
#[derive(Clone, Copy, Debug)]
enum Line {
    /// Straight across.
    Across,
    /// Straight down.
    Down,
    /// At 27 degrees.
    At27,
    /// At 63 degrees.
    At63,
    /// At 117 degrees.
    At117,
    /// At 153 degrees.
    At153,
}

/// The lines of masks and their places in eighths of the block that all sizes
/// have in common: the first four and the last eight.
const COMMON: [(Line, usize, usize); 12] = [
    (Line::At27, 4, 4),
    (Line::At63, 4, 4),
    (Line::At117, 4, 4),
    (Line::At153, 4, 4),
    (Line::At27, 4, 2),
    (Line::At27, 4, 6),
    (Line::At153, 4, 2),
    (Line::At153, 4, 6),
    (Line::At63, 2, 4),
    (Line::At63, 6, 4),
    (Line::At117, 2, 4),
    (Line::At117, 6, 4),
];

/// The other lines, for tall, wide and square blocks.
const OWN: [[(Line, usize, usize); 4]; 3] = [
    [
        (Line::Across, 4, 2),
        (Line::Across, 4, 4),
        (Line::Across, 4, 6),
        (Line::Down, 4, 4),
    ],
    [
        (Line::Down, 2, 4),
        (Line::Down, 4, 4),
        (Line::Down, 6, 4),
        (Line::Across, 4, 4),
    ],
    [
        (Line::Across, 4, 2),
        (Line::Across, 4, 6),
        (Line::Down, 2, 4),
        (Line::Down, 6, 4),
    ],
];

/// Returns the weight at a distance from a line, given the weights around it.
fn step(near: &[u8; 8], place: i32) -> u8 {
    match place - 28 {
        ..0 => 0,
        at @ 0..8 => near[at as usize],
        _ => 64,
    }
}

/// Returns the weight at a place of the large mask for a line.
fn weight(line: Line, x: usize, y: usize) -> u8 {
    let last = SIDE - 1;
    match line {
        Line::Down => step(&[0, 2, 7, 21, 43, 57, 62, 64], x as i32),
        Line::Across => weight(Line::Down, y, x),
        Line::At63 => {
            let shift = 16 - (y as i32 + 1) / 2;
            let near = if y.is_multiple_of(2) {
                [1, 4, 11, 27, 46, 58, 62, 63]
            } else {
                [1, 2, 6, 18, 37, 53, 60, 63]
            };
            step(&near, x as i32 - shift)
        }
        Line::At27 => weight(Line::At63, y, x),
        Line::At117 => 64 - weight(Line::At63, last - x, y),
        Line::At153 => 64 - weight(Line::At63, last - y, x),
    }
}

/// Makes the mask of a block for one of 16 lines, and says whether it is the
/// one for the other sign.
fn wedge_mask(shape: Shape, index: usize) -> (Vec<u8>, bool) {
    let own = match shape.across.cmp(&shape.down) {
        std::cmp::Ordering::Less => 0,
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Equal => 2,
    };
    let (line, across, down) = match index {
        0..4 => COMMON[index],
        4..8 => OWN[own][index - 4],
        _ => COMMON[index - 4],
    };
    let (width, height) = (shape.width(), shape.height());
    let left = SIDE / 2 - ((across * width) >> 3);
    let top = SIDE / 2 - ((down * height) >> 3);
    let mask: Vec<u8> = (0..width * height)
        .map(|at| weight(line, left + at % width, top + at / width))
        .collect();
    let first_row = mask[..width].iter();
    let first_column = mask[width..].iter().step_by(width);
    let sum: usize = first_row
        .chain(first_column)
        .map(|own| usize::from(*own))
        .sum();
    let count = width + height - 1;
    (mask, (sum + count / 2) / count < 32)
}

/// Reports whether blocks of a size may be mixed along a line.
pub(super) fn has_wedge(shape: Shape) -> bool {
    shape.least() >= 1 && shape.most() <= 3
}

/// The masks of all sizes of blocks that have some, for both signs.
static WEDGES: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| {
    let mut all = Vec::with_capacity(9 * 32);
    for size in 0..9 {
        for index in 0..16 {
            let (mask, is_other) = wedge_mask(Shape::new(size % 3 + 1, size / 3 + 1), index);
            let inverse = mask.iter().map(|own| 64 - own).collect();
            if is_other {
                all.push(inverse);
                all.push(mask);
            } else {
                all.push(mask);
                all.push(inverse);
            }
        }
    }
    all
});

/// Returns the mask of a block along one of 16 lines, row by row.
pub(super) fn wedge(shape: Shape, index: usize, is_other: bool) -> &'static [u8] {
    let size = usize::from(shape.down - 1) * 3 + usize::from(shape.across - 1);
    &WEDGES[(size * 16 + index) * 2 + usize::from(is_other)]
}

/// How much prediction from an edge counts, by the distance from it in 128ths
/// of the longer side of the block.
const FADING: [u8; 128] = [
    60, 58, 56, 54, 52, 50, 48, 47, 45, 44, 42, 41, 39, 38, 37, 35, 34, 33, 32, 31, 30, 29, 28, 27,
    26, 25, 24, 23, 22, 22, 21, 20, 19, 19, 18, 18, 17, 16, 16, 15, 15, 14, 14, 13, 13, 12, 12, 12,
    11, 11, 10, 10, 10, 9, 9, 9, 8, 8, 8, 8, 7, 7, 7, 7, 6, 6, 6, 6, 6, 5, 5, 5, 5, 5, 4, 4, 4, 4,
    4, 4, 4, 4, 3, 3, 3, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
];

/// Fills a mask that fades out from the edges a block is predicted from:
/// none, that above, that to the left or both.
pub(super) fn fade(kind: usize, width: usize, height: usize, out: &mut [u8]) {
    let scale = 128 / width.max(height);
    for (y, row) in out.chunks_exact_mut(width).take(height).enumerate() {
        for (x, own) in row.iter_mut().enumerate() {
            *own = match kind {
                0 => 32,
                1 => FADING[y * scale],
                2 => FADING[x * scale],
                _ => FADING[x.min(y) * scale],
            };
        }
    }
}
