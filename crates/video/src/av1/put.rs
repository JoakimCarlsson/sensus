//! Writes what is said of blocks: the other side of [`super::modes`] and
//! [`super::coef`].

use super::cdf::{Chances, Coefficients};
use super::coef::{STARTS, size_context};
use super::shape::Shape;
use super::store::Motion;
use super::symbol_writer::SymbolWriter;
use super::tables::{self, Direction};

/// The width of the rows of levels.
const STRIDE: usize = 36;

/// Room for the levels of a transform, up to 15.
pub(super) struct Levels([u8; STRIDE * STRIDE]);

impl Levels {
    /// Makes room.
    pub fn new() -> Levels {
        Levels([0; STRIDE * STRIDE])
    }
}

/// What the coefficients of a transform are written with.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wanted {
    /// The size.
    pub shape: Shape,
    /// Whether the plane is one of colours.
    pub is_colour: bool,
    /// The context of the sign of the first coefficient.
    pub sign_context: usize,
}

/// Writes how many coefficients there are.
fn count(writer: &mut SymbolWriter, chances: &mut Coefficients, wanted: &Wanted, count: usize) {
    let shape = wanted.shape.capped(3);
    let plane = usize::from(wanted.is_colour);
    let range = match count {
        1 | 2 => count - 1,
        _ => (count - 1).ilog2() as usize + 1,
    };
    match shape.across + shape.down {
        0 => writer.symbol(&mut chances.end_16[plane][0], range),
        1 => writer.symbol(&mut chances.end_32[plane][0], range),
        2 => writer.symbol(&mut chances.end_64[plane][0], range),
        3 => writer.symbol(&mut chances.end_128[plane][0], range),
        4 => writer.symbol(&mut chances.end_256[plane][0], range),
        5 => writer.symbol(&mut chances.end_512[plane], range),
        _ => writer.symbol(&mut chances.end_1024[plane], range),
    }
    if range < 2 {
        return;
    }
    let bits = range as u32 - 1;
    let size = size_context(wanted.shape);
    let rest = count - 1 - (1 << bits);
    writer.flag(
        &mut chances.end_high[size][plane][range - 2],
        rest >> (bits - 1) == 1,
    );
    writer.number(rest as u32, bits - 1);
}

/// Writes all coefficients of a transform in both directions, after it was said
/// that there are some. `levels` are in columns of the height of the transform,
/// and `end` is how many in the order of reading there are up to the last one
/// that is not 0.
pub(super) fn coefficients(
    writer: &mut SymbolWriter,
    chances: &mut Coefficients,
    room: &mut Levels,
    wanted: &Wanted,
    levels: &[i32],
    end: usize,
) {
    count(writer, chances, wanted, end);
    let shape = wanted.shape.capped(3);
    let size = size_context(wanted.shape);
    let plane = usize::from(wanted.is_colour);
    let order = &tables::order(wanted.shape, Direction::Both)[..end];
    let bits = u32::from(shape.across) + 2;
    let area = shape.width() * shape.height();
    let split = |place: u16| {
        let place = usize::from(place);
        (place >> bits, place & ((1 << bits) - 1))
    };
    let value = |place: u16| {
        let (row, column) = split(place);
        levels[column << (shape.down + 2) | row]
    };
    let near = &mut room.0;
    near[..(shape.height() + 4) * STRIDE].fill(0);
    for &place in order {
        let (row, column) = split(place);
        near[row * STRIDE + column] = value(place).unsigned_abs().min(15) as u8;
    }
    for (index, &place) in order.iter().enumerate().rev() {
        let (row, column) = split(place);
        let at = row * STRIDE + column;
        let level = usize::from(near[at]);
        let nearest = [near[at + 1], near[at + STRIDE], near[at + STRIDE + 1]];
        if index + 1 == end {
            let context = if index == 0 {
                0
            } else {
                1 + usize::from(index > area / 8) + usize::from(index > area / 4)
            };
            let chances = &mut chances.last_level[size][plane][context];
            writer.symbol(chances, level.min(3) - 1);
        } else {
            let farther = [near[at + 2], near[at + 2 * STRIDE]];
            let sum: u8 = nearest.iter().chain(&farther).map(|own| own.min(&3)).sum();
            let around = usize::from((sum + 1) >> 1).min(4);
            let context = match place {
                0 => 0,
                _ => {
                    let starts = match wanted.shape.across.cmp(&wanted.shape.down) {
                        std::cmp::Ordering::Equal => &STARTS[0],
                        std::cmp::Ordering::Less => &STARTS[1],
                        std::cmp::Ordering::Greater => &STARTS[2],
                    };
                    around + usize::from(starts[row.min(4)][column.min(4)])
                }
            };
            writer.symbol(&mut chances.level[size][plane][context], level.min(3));
        }
        if level > 2 {
            let sum: u8 = nearest.iter().sum();
            let start = match place {
                0 => 0,
                _ if row < 2 && column < 2 => 7,
                _ => 14,
            };
            let context = usize::from((sum + 1) >> 1).min(6) + start;
            let mut rest = level - 3;
            for _ in 0..4 {
                let more = rest.min(3);
                writer.symbol(&mut chances.more[size.min(3)][plane][context], more);
                rest -= more;
                if more < 3 {
                    break;
                }
            }
        }
    }
    for (index, &place) in order.iter().enumerate() {
        let level = value(place);
        if level == 0 {
            continue;
        }
        if index == 0 {
            let chances = &mut chances.sign[plane][wanted.sign_context];
            writer.flag(chances, level < 0);
        } else {
            writer.bit(level < 0);
        }
        if level.unsigned_abs() >= 15 {
            let rest = level.unsigned_abs() - 14;
            let bits = rest.ilog2();
            for _ in 0..bits {
                writer.bit(false);
            }
            writer.bit(true);
            writer.number(rest, bits);
        }
    }
}

/// Writes by how much motion in one direction differs from what was likely, in
/// eighths of a pixel, which is even and not 0.
fn motion_part(writer: &mut SymbolWriter, chances: &mut super::cdf::MotionPart, change: i32) {
    writer.flag(&mut chances.sign, change < 0);
    let value = change.unsigned_abs() - 1;
    let class = if value < 16 {
        0
    } else {
        (value >> 3).ilog2() as usize
    };
    writer.symbol(&mut chances.class, class);
    let start = if class == 0 { 0 } else { 8 << class };
    let whole = (value - start) >> 3;
    let fraction = (value >> 1 & 3) as usize;
    if class == 0 {
        writer.flag(&mut chances.small_whole, whole != 0);
        writer.symbol(&mut chances.small_fraction[whole as usize], fraction);
    } else {
        for (at, chances) in chances.bits[..class].iter_mut().enumerate() {
            writer.flag(chances, whole >> at & 1 == 1);
        }
        writer.symbol(&mut chances.fraction, fraction);
    }
}

/// Writes new motion, given what it is close to.
pub(super) fn motion(writer: &mut SymbolWriter, chances: &mut Chances, own: Motion, from: Motion) {
    let chances = &mut chances.modes.motion[0];
    let down = i32::from(own.down) - i32::from(from.down);
    let right = i32::from(own.right) - i32::from(from.right);
    let joint = usize::from(right != 0) + 2 * usize::from(down != 0);
    writer.symbol(&mut chances.joint, joint);
    for (part, change) in chances.parts.iter_mut().zip([down, right]) {
        if change != 0 {
            motion_part(writer, part, change);
        }
    }
}
