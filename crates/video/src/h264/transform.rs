//! Levels that become differences of samples.

use super::picture::Pixel;
use super::wide::{self, has_wide};

/// Transforms the 16 levels of a block, adds them to its samples and clears
/// them.
pub fn add_small<P: Pixel>(out: &mut [P], step: usize, levels: &mut [P::Level], most: i32) {
    let zero = P::Level::default();
    if levels[1..].iter().all(|&level| level == zero) {
        let mean = (P::number(levels[0]) + 32) >> 6;
        levels[0] = zero;
        add_mean::<P, 4>(out, step, mean, most);
        return;
    }
    if has_wide()
        && let (Some(out), Some(levels)) = (P::bytes_mut(out), P::shorts(levels))
        && let Ok(levels) = <&mut [i16; 16]>::try_from(levels)
    {
        wide::add_small(out, step, levels);
        *levels = [0; 16];
        return;
    }
    let mut block: [i32; 16] = std::array::from_fn(|at| P::number(levels[at]));
    levels.fill(zero);
    for row in block.as_chunks_mut::<4>().0 {
        *row = turn(*row);
    }
    block[0] += 32;
    block[1] += 32;
    block[2] += 32;
    block[3] += 32;
    for x in 0..4 {
        let column = turn([block[x], block[x + 4], block[x + 8], block[x + 12]]);
        for (y, value) in column.into_iter().enumerate() {
            let out = &mut out[y * step + x];
            *out = P::narrow((out.wide() + (value >> 6)).clamp(0, most));
        }
    }
}

/// Transforms four levels.
fn turn([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    let (e, f) = (a + c, a - c);
    let (g, h) = ((b >> 1) - d, b + (d >> 1));
    [e + h, f + g, f - g, e - h]
}

/// Adds the same number to a block of `SIZE` by `SIZE` samples.
fn add_mean<P: Pixel, const SIZE: usize>(out: &mut [P], step: usize, mean: i32, most: i32) {
    for row in out.chunks_mut(step).take(SIZE) {
        for sample in &mut row[..SIZE] {
            *sample = P::narrow((sample.wide() + mean).clamp(0, most));
        }
    }
}

/// Transforms the 64 levels of a block, adds them to its samples and clears
/// them.
pub fn add_wide<P: Pixel>(out: &mut [P], step: usize, levels: &mut [P::Level], most: i32) {
    let zero = P::Level::default();
    if levels[1..].iter().all(|&level| level == zero) {
        let mean = (P::number(levels[0]) + 32) >> 6;
        levels[0] = zero;
        add_mean::<P, 8>(out, step, mean, most);
        return;
    }
    if has_wide()
        && let (Some(out), Some(levels)) = (P::bytes_mut(out), P::shorts(levels))
        && let Ok(levels) = <&mut [i16; 64]>::try_from(levels)
    {
        wide::add_wide(out, step, levels);
        *levels = [0; 64];
        return;
    }
    wide::wide(
        #[inline(always)]
        || {
            let mut block: [i32; 64] = std::array::from_fn(|at| P::number(levels[at]));
            levels.fill(zero);
            for row in block.as_chunks_mut::<8>().0 {
                *row = turn_wide(*row);
            }
            for x in 0..8 {
                let mut column: [i32; 8] = std::array::from_fn(|y| block[y * 8 + x]);
                column[0] += 32;
                for (y, value) in turn_wide(column).into_iter().enumerate() {
                    let out = &mut out[y * step + x];
                    *out = P::narrow((out.wide() + (value >> 6)).clamp(0, most));
                }
            }
        },
    );
}

/// Transforms eight levels.
#[inline(always)]
fn turn_wide(d: [i32; 8]) -> [i32; 8] {
    let (a0, a2) = (d[0] + d[4], d[0] - d[4]);
    let (a4, a6) = ((d[2] >> 1) - d[6], (d[6] >> 1) + d[2]);
    let (b0, b2, b4, b6) = (a0 + a6, a2 + a4, a2 - a4, a0 - a6);
    let a1 = d[5] - d[3] - d[7] - (d[7] >> 1);
    let a3 = d[1] + d[7] - d[3] - (d[3] >> 1);
    let a5 = d[7] - d[1] + d[5] + (d[5] >> 1);
    let a7 = d[3] + d[5] + d[1] + (d[1] >> 1);
    let (b1, b7) = (a1 + (a7 >> 2), a7 - (a1 >> 2));
    let (b3, b5) = (a3 + (a5 >> 2), (a3 >> 2) - a5);
    [
        b0 + b7,
        b2 + b5,
        b4 + b3,
        b6 + b1,
        b6 - b1,
        b4 - b3,
        b2 - b5,
        b0 - b7,
    ]
}

/// How differences that are written without loss are added up.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sum {
    /// Not at all.
    None,
    /// Along columns.
    Down,
    /// Along rows.
    Right,
}

/// Adds the differences of a block of `size` by `size` samples and clears them.
pub fn add_plain<P: Pixel>(
    out: &mut [P],
    step: usize,
    levels: &mut [P::Level],
    size: usize,
    sum: Sum,
    most: i32,
) {
    let mut before = [0; 8];
    for (out, levels) in out.chunks_mut(step).zip(levels.chunks_exact_mut(size)) {
        let mut left = 0;
        for ((out, level), above) in out.iter_mut().zip(levels).zip(&mut before) {
            let mut value = P::number(*level);
            *level = P::Level::default();
            match sum {
                Sum::None => {}
                Sum::Down => {
                    value += *above;
                    *above = value;
                }
                Sum::Right => {
                    value += left;
                    left = value;
                }
            }
            *out = P::narrow((out.wide() + value).clamp(0, most));
        }
    }
}

/// Adds the differences of a block of four by four samples that starts at `at`
/// to the samples `back` places before each, and clears them.
pub fn add_chained<P: Pixel>(
    plane: &mut [P],
    at: usize,
    step: usize,
    back: usize,
    levels: &mut [P::Level],
    most: i32,
) {
    for (y, levels) in levels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        for (x, level) in levels.iter_mut().enumerate() {
            let to = at + y * step + x;
            let value = plane[to - back].wide() + P::number(std::mem::take(level));
            plane[to] = P::narrow(value.clamp(0, most));
        }
    }
}

/// Transforms the averages of a macroblock's 16 blocks, in rows.
pub fn averages(levels: &mut [i32; 16]) {
    let turn = |[a, b, c, d]: [i32; 4]| {
        let (e, f, g, h) = (a + b, a - b, c + d, c - d);
        [e + g, e - g, f - h, f + h]
    };
    for row in levels.as_chunks_mut::<4>().0 {
        *row = turn(*row);
    }
    for x in 0..4 {
        let column = turn(std::array::from_fn(|y| levels[y * 4 + x]));
        for (y, value) in column.into_iter().enumerate() {
            levels[y * 4 + x] = value;
        }
    }
}

/// Transforms the averages of four blocks of colour, in rows of two.
pub fn four_averages([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    let (e, f, g, h) = (a + b, a - b, c + d, c - d);
    [e + g, f + h, e - g, f - h]
}

/// Transforms the averages of eight blocks of colour, in rows of two.
pub fn eight_averages(levels: [i32; 8]) -> [i32; 8] {
    let mut out = [0; 8];
    for x in 0..2 {
        let [a, b, c, d]: [i32; 4] =
            std::array::from_fn(|y| levels[y * 2] + levels[y * 2 + 1] * (1 - 2 * x as i32));
        out[x] = a + b + c + d;
        out[x + 2] = a + b - c - d;
        out[x + 4] = a - b - c + d;
        out[x + 6] = a - b + c - d;
    }
    out
}

/// Turns samples into levels, in rows.
pub fn forward(samples: [i32; 16]) -> [i32; 16] {
    let turn = |[a, b, c, d]: [i32; 4]| {
        let (e, f, g, h) = (a + d, b + c, b - c, a - d);
        [e + f, 2 * h + g, e - f, h - 2 * g]
    };
    let mut out = samples;
    for row in out.as_chunks_mut::<4>().0 {
        *row = turn(*row);
    }
    for x in 0..4 {
        let column = turn(std::array::from_fn(|y| out[y * 4 + x]));
        for (y, value) in column.into_iter().enumerate() {
            out[y * 4 + x] = value;
        }
    }
    out
}
