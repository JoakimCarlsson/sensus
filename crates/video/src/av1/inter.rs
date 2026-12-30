//! Predicts blocks from other frames.

use super::area::Area;
use super::weigh::{Finish, weigh, weigh_each};

/// The largest width and height of a block.
pub(super) const MOST: usize = 128;

/// The filter that only mixes the two nearest pixels.
pub(super) const LINEAR: u8 = 3;

/// Halves of the weights of eight pixels, by the kind of filter and 16ths of a
/// pixel. The last two kinds are for blocks of up to four pixels.
const FILTERS: [[[i8; 8]; 16]; 6] = [
    [
        [0, 0, 0, 64, 0, 0, 0, 0],
        [0, 1, -3, 63, 4, -1, 0, 0],
        [0, 1, -5, 61, 9, -2, 0, 0],
        [0, 1, -6, 58, 14, -4, 1, 0],
        [0, 1, -7, 55, 19, -5, 1, 0],
        [0, 1, -7, 51, 24, -6, 1, 0],
        [0, 1, -8, 47, 29, -6, 1, 0],
        [0, 1, -7, 42, 33, -6, 1, 0],
        [0, 1, -7, 38, 38, -7, 1, 0],
        [0, 1, -6, 33, 42, -7, 1, 0],
        [0, 1, -6, 29, 47, -8, 1, 0],
        [0, 1, -6, 24, 51, -7, 1, 0],
        [0, 1, -5, 19, 55, -7, 1, 0],
        [0, 1, -4, 14, 58, -6, 1, 0],
        [0, 0, -2, 9, 61, -5, 1, 0],
        [0, 0, -1, 4, 63, -3, 1, 0],
    ],
    [
        [0, 0, 0, 64, 0, 0, 0, 0],
        [0, 1, 14, 31, 17, 1, 0, 0],
        [0, 0, 13, 31, 18, 2, 0, 0],
        [0, 0, 11, 31, 20, 2, 0, 0],
        [0, 0, 10, 30, 21, 3, 0, 0],
        [0, 0, 9, 29, 22, 4, 0, 0],
        [0, 0, 8, 28, 23, 5, 0, 0],
        [0, -1, 8, 27, 24, 6, 0, 0],
        [0, -1, 7, 26, 26, 7, -1, 0],
        [0, 0, 6, 24, 27, 8, -1, 0],
        [0, 0, 5, 23, 28, 8, 0, 0],
        [0, 0, 4, 22, 29, 9, 0, 0],
        [0, 0, 3, 21, 30, 10, 0, 0],
        [0, 0, 2, 20, 31, 11, 0, 0],
        [0, 0, 2, 18, 31, 13, 0, 0],
        [0, 0, 1, 17, 31, 14, 1, 0],
    ],
    [
        [0, 0, 0, 64, 0, 0, 0, 0],
        [-1, 1, -3, 63, 4, -1, 1, 0],
        [-1, 3, -6, 62, 8, -3, 2, -1],
        [-1, 4, -9, 60, 13, -5, 3, -1],
        [-2, 5, -11, 58, 19, -7, 3, -1],
        [-2, 5, -11, 54, 24, -9, 4, -1],
        [-2, 5, -12, 50, 30, -10, 4, -1],
        [-2, 5, -12, 45, 35, -11, 5, -1],
        [-2, 6, -12, 40, 40, -12, 6, -2],
        [-1, 5, -11, 35, 45, -12, 5, -2],
        [-1, 4, -10, 30, 50, -12, 5, -2],
        [-1, 4, -9, 24, 54, -11, 5, -2],
        [-1, 3, -7, 19, 58, -11, 5, -2],
        [-1, 3, -5, 13, 60, -9, 4, -1],
        [-1, 2, -3, 8, 62, -6, 3, -1],
        [0, 1, -1, 4, 63, -3, 1, -1],
    ],
    [
        [0, 0, 0, 64, 0, 0, 0, 0],
        [0, 0, 0, 60, 4, 0, 0, 0],
        [0, 0, 0, 56, 8, 0, 0, 0],
        [0, 0, 0, 52, 12, 0, 0, 0],
        [0, 0, 0, 48, 16, 0, 0, 0],
        [0, 0, 0, 44, 20, 0, 0, 0],
        [0, 0, 0, 40, 24, 0, 0, 0],
        [0, 0, 0, 36, 28, 0, 0, 0],
        [0, 0, 0, 32, 32, 0, 0, 0],
        [0, 0, 0, 28, 36, 0, 0, 0],
        [0, 0, 0, 24, 40, 0, 0, 0],
        [0, 0, 0, 20, 44, 0, 0, 0],
        [0, 0, 0, 16, 48, 0, 0, 0],
        [0, 0, 0, 12, 52, 0, 0, 0],
        [0, 0, 0, 8, 56, 0, 0, 0],
        [0, 0, 0, 4, 60, 0, 0, 0],
    ],
    [
        [0, 0, 0, 64, 0, 0, 0, 0],
        [0, 0, -2, 63, 4, -1, 0, 0],
        [0, 0, -4, 61, 9, -2, 0, 0],
        [0, 0, -5, 58, 14, -3, 0, 0],
        [0, 0, -6, 55, 19, -4, 0, 0],
        [0, 0, -6, 51, 24, -5, 0, 0],
        [0, 0, -7, 47, 29, -5, 0, 0],
        [0, 0, -6, 42, 33, -5, 0, 0],
        [0, 0, -6, 38, 38, -6, 0, 0],
        [0, 0, -5, 33, 42, -6, 0, 0],
        [0, 0, -5, 29, 47, -7, 0, 0],
        [0, 0, -5, 24, 51, -6, 0, 0],
        [0, 0, -4, 19, 55, -6, 0, 0],
        [0, 0, -3, 14, 58, -5, 0, 0],
        [0, 0, -2, 9, 61, -4, 0, 0],
        [0, 0, -1, 4, 63, -2, 0, 0],
    ],
    [
        [0, 0, 0, 64, 0, 0, 0, 0],
        [0, 0, 15, 31, 17, 1, 0, 0],
        [0, 0, 13, 31, 18, 2, 0, 0],
        [0, 0, 11, 31, 20, 2, 0, 0],
        [0, 0, 10, 30, 21, 3, 0, 0],
        [0, 0, 9, 29, 22, 4, 0, 0],
        [0, 0, 8, 28, 23, 5, 0, 0],
        [0, 0, 7, 27, 24, 6, 0, 0],
        [0, 0, 6, 26, 26, 6, 0, 0],
        [0, 0, 6, 24, 27, 7, 0, 0],
        [0, 0, 5, 23, 28, 8, 0, 0],
        [0, 0, 4, 22, 29, 9, 0, 0],
        [0, 0, 3, 21, 30, 10, 0, 0],
        [0, 0, 2, 20, 31, 11, 0, 0],
        [0, 0, 2, 18, 31, 13, 0, 0],
        [0, 0, 1, 17, 31, 15, 0, 0],
    ],
];

/// Returns the filters of a kind for blocks of some width or height.
fn filters(kind: u8, size: usize) -> &'static [[i8; 8]; 16] {
    let kind = match kind {
        0 | 2 if size <= 4 => 4,
        1 if size <= 4 => 5,
        kind => usize::from(kind),
    };
    &FILTERS[kind]
}

/// What is subtracted from each of two predictions that are mixed, so that
/// they fit into 16 bits.
const BIAS: i32 = 8192;

/// How far numbers are rounded in between.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rounding {
    /// The bits that are cut after the filter across.
    pub across: u32,
    /// The bits that are cut after the filter down.
    pub down: u32,
    /// What is subtracted at the end.
    pub bias: i32,
}

impl Rounding {
    /// Returns how one or two predictions are rounded.
    pub fn new(depth: u32, is_pair: bool) -> Rounding {
        let across = if depth == 12 { 5 } else { 3 };
        Rounding {
            across,
            down: if is_pair { 7 } else { 14 - across },
            bias: if is_pair { BIAS } else { 0 },
        }
    }
}

/// Divides by a power of two and rounds.
#[inline(always)]
pub(super) fn round(value: i32, shift: u32) -> i32 {
    (value + (1 << shift >> 1)) >> shift
}

/// Pixels to predict from.
pub(super) enum Pixels<'a> {
    /// Those of a finished frame, and how many lie between the starts of two
    /// rows.
    Frame(&'a [u16], usize),
    /// Those of the same frame, and the first column and row that can be used.
    Same(&'a Area<'a>, [i32; 2]),
}

/// A plane to predict from.
pub(super) struct Source<'a> {
    /// The pixels.
    pub pixels: Pixels<'a>,
    /// The last column and row.
    pub last: [i32; 2],
}

impl Source<'_> {
    /// Returns pixels from a place on in rows with some distance. Pixels
    /// outside of the plane are the nearest ones within it.
    #[inline]
    fn fetch<'b>(
        &'b self,
        [x, y]: [i32; 2],
        [width, height]: [usize; 2],
        spare: &'b mut [u16],
    ) -> (&'b [u16], usize) {
        let [last_x, last_y] = self.last;
        let is_inside =
            x >= 0 && y >= 0 && x + width as i32 - 1 <= last_x && y + height as i32 - 1 <= last_y;
        if let (Pixels::Frame(pixels, stride), true) = (&self.pixels, is_inside) {
            return (&pixels[y as usize * stride + x as usize..], *stride);
        }
        let spare = &mut spare[..width * height];
        let [first_x, first_y] = match self.pixels {
            Pixels::Frame(..) => [0, 0],
            Pixels::Same(_, first) => first,
        };
        let count = (last_x + 1 - first_x) as usize;
        for (line, to) in spare.chunks_exact_mut(width).enumerate() {
            let line = (y + line as i32).clamp(first_y, last_y) as usize;
            let row = match self.pixels {
                Pixels::Frame(pixels, stride) => &pixels[line * stride..][..count],
                Pixels::Same(area, _) => area.row(first_x as usize, line, count),
            };
            let from = x - first_x;
            let before = (-from).clamp(0, width as i32) as usize;
            let start = from.max(0) as usize;
            let real = count.saturating_sub(start).min(width - before);
            to[..before].fill(row[0]);
            if real > 0 {
                to[before..before + real].copy_from_slice(&row[start..start + real]);
            }
            to[before + real..].fill(row[count - 1]);
        }
        (spare, width)
    }
}

/// Room for predictions.
pub(super) struct Room {
    /// Pixels with those outside of the plane.
    spare: Vec<u16>,
    /// Pixels that were filtered across.
    middle: Vec<i16>,
    /// The one or two predictions, row by row without gaps.
    pub made: [Vec<i16>; 2],
}

impl Room {
    /// Makes room.
    pub fn new() -> Room {
        let most = 2 * MOST + 16;
        Room {
            spare: vec![0; most * most],
            middle: vec![0; MOST * most],
            made: std::array::from_fn(|_| vec![0; MOST * MOST]),
        }
    }
}

/// What is predicted from where.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wanted {
    /// The place of the first pixel in 1024ths of a pixel, half a 16th added.
    pub start: [i32; 2],
    /// The distance of pixels in 1024ths of a pixel.
    pub step: [i32; 2],
    /// The size.
    pub size: [usize; 2],
    /// The kinds of the filters down and across.
    pub filters: [u8; 2],
    /// How numbers are rounded.
    pub rounding: Rounding,
}

/// Returns weights as they are used.
fn whole(taps: &[i8; 8]) -> [i16; 8] {
    taps.map(i16::from)
}

/// Predicts from a frame of the same size.
fn unscaled(wanted: &Wanted, source: &Source, room: &mut Room, which: usize) {
    let [width, height] = wanted.size;
    let rounding = wanted.rounding;
    let [x, y] = wanted.start.map(|start| start >> 10);
    let [part_x, part_y] = wanted.start.map(|start| (start >> 6 & 15) as usize);
    let across = whole(&filters(wanted.filters[1], width)[part_x]);
    let taps_down = whole(&filters(wanted.filters[0], height)[part_y]);
    let out = &mut room.made[which][..width * height];
    let spare = &mut room.spare;
    let left = 7 - rounding.across;
    let last = Finish {
        bias: rounding.bias,
        ..Finish::cut(rounding.down - 1)
    };
    match (part_x > 0, part_y > 0) {
        (false, false) => {
            let (from, stride) = source.fetch([x, y], [width, height], spare);
            let shift = left + 7 - rounding.down;
            crate::wide(
                #[inline(always)]
                || {
                    for (line, out) in out.chunks_exact_mut(width).enumerate() {
                        for (to, from) in out.iter_mut().zip(&from[line * stride..][..width]) {
                            *to = ((i32::from(*from) << shift) - rounding.bias) as i16;
                        }
                    }
                },
            );
        }
        (true, false) => {
            let from = source.fetch([x - 3, y], [width + 7, height], spare);
            let finish = Finish {
                shifts: [rounding.across - 1, rounding.down - 7],
                ..last
            };
            weigh(from, 1, &across, &finish, (out, width), wanted.size);
        }
        (false, true) => {
            let from = source.fetch([x, y - 3], [width, height + 7], spare);
            let finish = Finish {
                shifts: [rounding.down - left - 1, 0],
                ..last
            };
            weigh(from, from.1, &taps_down, &finish, (out, width), wanted.size);
        }
        (true, true) => {
            let from = source.fetch([x - 3, y - 3], [width + 7, height + 7], spare);
            let middle = &mut room.middle[..width * (height + 7)];
            let finish = Finish::cut(rounding.across - 1);
            let size = [width, height + 7];
            weigh(from, 1, &across, &finish, (&mut *middle, width), size);
            let from = (&*middle, width);
            weigh(from, width, &taps_down, &last, (out, width), wanted.size);
        }
    }
}

/// Predicts from a frame of another size.
#[inline(always)]
fn scaled(wanted: &Wanted, source: &Source, room: &mut Room, which: usize) {
    let [width, height] = wanted.size;
    let rounding = wanted.rounding;
    let [x, y] = wanted.start.map(|start| start >> 10);
    let [part_x, part_y] = wanted.start.map(|start| start & 1023);
    let [step_x, step_y] = wanted.step;
    let reach =
        |part: i32, step: i32, size: usize| ((part + step * (size as i32 - 1)) >> 10) as usize + 8;
    let size = [reach(part_x, step_x, width), reach(part_y, step_y, height)];
    let (from, stride) = source.fetch([x - 3, y - 3], size, &mut room.spare);
    let across = filters(wanted.filters[1], width);
    let taps_down = filters(wanted.filters[0], height);
    let middle = &mut room.middle[..width * size[1]];
    for (line, out) in middle.chunks_exact_mut(width).enumerate() {
        let row = &from[line * stride..][..size[0]];
        for (column, to) in out.iter_mut().enumerate() {
            let place = part_x + step_x * column as i32;
            let taps = &across[(place >> 6 & 15) as usize];
            let pixels = &row[(place >> 10) as usize..][..8];
            let pairs = pixels.iter().zip(taps);
            let sum = pairs
                .map(|(own, tap)| i32::from(*own) * i32::from(*tap))
                .sum();
            *to = round(sum, rounding.across - 1) as i16;
        }
    }
    let finish = Finish {
        bias: rounding.bias,
        ..Finish::cut(rounding.down - 1)
    };
    let out = &mut room.made[which][..width * height];
    for (line, out) in out.chunks_exact_mut(width).enumerate() {
        let place = part_y + step_y * line as i32;
        let taps = whole(&taps_down[(place >> 6 & 15) as usize]);
        let from = (&middle[(place >> 10) as usize * width..], width);
        weigh(from, width, &taps, &finish, (out, width), [width, 1]);
    }
}

/// Predicts a block and puts it into the room as the first or second
/// prediction.
pub(super) fn predict(wanted: &Wanted, source: &Source, room: &mut Room, which: usize) {
    if wanted.step == [1024; 2] {
        unscaled(wanted, source, room, which);
    } else {
        crate::wide(
            #[inline(always)]
            || scaled(wanted, source, room, which),
        );
    }
}

/// Returns eight numbers from a place on.
#[inline(always)]
fn eight<T>(from: &[T], start: usize) -> &[T; 8] {
    from[start..].first_chunk().expect("there are eight")
}

/// Predicts eight by eight pixels whose filters change from pixel to pixel.
/// `middle` is the place of the pixel in the middle in 65536ths of a pixel,
/// `changes` says how it moves: across by column and row, then down.
fn warped(
    source: &Source,
    middle: [i64; 2],
    changes: [i32; 4],
    rounding: Rounding,
    spare: &mut [u16],
    out: &mut [[i16; 8]; 8],
) {
    let filters = &*super::tables::WARP_FILTERS;
    let whole = middle.map(|place| (place >> 16).clamp(-(1 << 20), 1 << 20) as i32);
    let part = middle.map(|place| (place & 0xffff) as i32);
    let start = [whole[0] - 7, whole[1] - 7];
    let (from, stride) = source.fetch(start, [15, 15], spare);
    let [alpha, beta, gamma, delta] = changes;
    let mut sums = [[0; 8]; 15];
    let finish = Finish::cut(rounding.across);
    let taps = |place: i32, change: i32| -> [&[i16; 8]; 8] {
        std::array::from_fn(|column| {
            let place = place + change * (column as i32 - 4);
            &filters[(round(place, 10) + 64) as usize]
        })
    };
    let each = |line: usize| {
        let from = &from[line * stride..][..15];
        let taps = taps(part[0] + beta * (line as i32 - 7), alpha);
        (std::array::from_fn(|column| eight(from, column)), taps)
    };
    weigh_each(each, &finish, &mut sums);
    let mut columns = [[0; 15]; 8];
    for (line, sums) in sums.iter().enumerate() {
        for (to, sum) in columns.iter_mut().zip(sums) {
            to[line] = *sum;
        }
    }
    let finish = Finish {
        bias: rounding.bias,
        ..Finish::cut(rounding.down)
    };
    let each = |line: usize| {
        let taps = taps(part[1] + delta * (line as i32 - 4), gamma);
        (
            std::array::from_fn(|column| eight(&columns[column], line)),
            taps,
        )
    };
    weigh_each(each, &finish, out);
}

/// How a block is warped.
#[derive(Clone, Copy, Debug)]
pub(super) struct Warp {
    /// The numbers that say where pixels come from.
    pub numbers: [i32; 6],
    /// How filters change across by column and row, and down.
    pub changes: [i32; 4],
}

/// Where a warped block goes to.
#[derive(Clone, Copy, Debug)]
pub(super) struct Target {
    /// The place of the first pixel.
    pub place: [usize; 2],
    /// The size. Both sides are multiples of eight pixels.
    pub size: [usize; 2],
    /// By how many bits places in the plane are smaller than those the warp is
    /// about.
    pub shifts: (u32, u32),
    /// How numbers are rounded.
    pub rounding: Rounding,
}

/// Predicts a warped block and puts it into the room as the first or second
/// prediction.
pub(super) fn predict_warped(
    warp: &Warp,
    source: &Source,
    target: &Target,
    room: &mut Room,
    which: usize,
) {
    let Target {
        place: [x, y],
        size: [width, height],
        shifts,
        rounding,
    } = *target;
    let numbers = warp.numbers.map(i64::from);
    let out = &mut room.made[which][..width * height];
    let spare = &mut room.spare;
    let mut made = [[0; 8]; 8];
    for down in (0..height).step_by(8) {
        for across in (0..width).step_by(8) {
            let from_x = ((x + across + 4) << shifts.0) as i64;
            let from_y = ((y + down + 4) << shifts.1) as i64;
            let to_x = numbers[2] * from_x + numbers[3] * from_y + numbers[0];
            let to_y = numbers[4] * from_x + numbers[5] * from_y + numbers[1];
            let middle = [to_x >> shifts.0, to_y >> shifts.1];
            warped(source, middle, warp.changes, rounding, spare, &mut made);
            for (line, row) in made.iter().enumerate() {
                out[(down + line) * width + across..][..8].copy_from_slice(row);
            }
        }
    }
}

/// How two predictions are mixed.
#[derive(Clone, Copy, Debug)]
pub(super) enum Mix<'a> {
    /// By their mean.
    Even,
    /// By 16ths.
    Distance([i32; 2]),
    /// By a mask in 64ths, whose rows are the given number apart. It is as
    /// large as the block with the given powers of two of its sides.
    Mask(&'a [u8], usize, (u32, u32)),
}

/// Computes a row of a mask for a plane that may be smaller than it.
#[inline(always)]
fn mask_row(mask: &[u8], stride: usize, line: usize, shifts: (u32, u32), out: &mut [u8]) {
    let count = out.len();
    let first = &mask[(line << shifts.1) * stride..];
    match shifts {
        (0, _) => out.copy_from_slice(&first[..count]),
        (_, 0) => {
            for (to, two) in out.iter_mut().zip(first.as_chunks::<2>().0) {
                *to = (two[0] + two[1] + 1) >> 1;
            }
        }
        _ => {
            let first = first[..2 * count].as_chunks::<2>().0.iter();
            let second = mask[(2 * line + 1) * stride..][..2 * count]
                .as_chunks::<2>()
                .0;
            for (to, (one, two)) in out.iter_mut().zip(first.zip(second)) {
                let sum: u16 = [one[0], one[1], two[0], two[1]].map(u16::from).iter().sum();
                *to = ((sum + 2) >> 2) as u8;
            }
        }
    }
}

/// Copies a block of a frame that is whole pixels away and inside of it, whose
/// width and height are given. Reports whether it is, and else does nothing.
pub(super) fn copy(
    wanted: &Wanted,
    (pixels, stride): (&[u16], usize),
    limits: [usize; 2],
    [x, y]: [usize; 2],
    out: &mut Area,
) -> bool {
    let is_whole = wanted.start.iter().all(|start| start >> 6 & 15 == 0);
    if wanted.step != [1024; 2] || !is_whole {
        return false;
    }
    let [width, height] = wanted.size;
    let [Ok(from_x), Ok(from_y)] = wanted.start.map(|start| usize::try_from(start >> 10)) else {
        return false;
    };
    if from_x + width > limits[0] || from_y + height > limits[1] {
        return false;
    }
    for line in 0..height {
        let row = &pixels[(from_y + line) * stride + from_x..][..width];
        out.row_mut(x, y + line, width).copy_from_slice(row);
    }
    true
}

/// Writes a prediction that is not mixed.
pub(super) fn write_one(
    room: &Room,
    depth: u32,
    [x, y]: [usize; 2],
    [width, height]: [usize; 2],
    out: &mut Area,
) {
    let most = ((1i32 << depth) - 1) as i16;
    crate::wide(
        #[inline(always)]
        || {
            let rows = room.made[0].chunks_exact(width).take(height);
            for (line, from) in rows.enumerate() {
                for (to, from) in out.row_mut(x, y + line, width).iter_mut().zip(from) {
                    *to = (*from).clamp(0, most) as u16;
                }
            }
        },
    );
}

/// Mixes two predictions and writes the result.
pub(super) fn write_two(
    room: &Room,
    mix: Mix,
    depth: u32,
    [x, y]: [usize; 2],
    [width, height]: [usize; 2],
    out: &mut Area,
) {
    let most = (1i32 << depth) - 1;
    let after = if depth == 12 { 2 } else { 4 };
    let blend = |one: i16, two: i16, weights: [i32; 2], shift: u32| {
        let sum = i32::from(one) * weights[0] + i32::from(two) * weights[1];
        let bias = (weights[0] + weights[1]) * BIAS;
        round(sum + bias, shift + after).clamp(0, most) as u16
    };
    crate::wide(
        #[inline(always)]
        || {
            let ones = room.made[0].chunks_exact(width);
            let twos = room.made[1].chunks_exact(width);
            let mut weights = [0; MOST];
            for (line, (one, two)) in ones.zip(twos).take(height).enumerate() {
                let out = out.row_mut(x, y + line, width);
                let pairs = out.iter_mut().zip(one.iter().zip(two));
                match mix {
                    Mix::Even => {
                        for (to, (one, two)) in pairs {
                            *to = blend(*one, *two, [1, 1], 1);
                        }
                    }
                    Mix::Distance(weights) => {
                        for (to, (one, two)) in pairs {
                            *to = blend(*one, *two, weights, 4);
                        }
                    }
                    Mix::Mask(mask, stride, shifts) => {
                        let weights = &mut weights[..width];
                        mask_row(mask, stride, line, shifts, weights);
                        for ((to, (one, two)), weight) in pairs.zip(weights) {
                            let weight = i32::from(*weight);
                            *to = blend(*one, *two, [weight, 64 - weight], 6);
                        }
                    }
                }
            }
        },
    );
}

/// Mixes the first prediction with the pixels that are there, which were
/// predicted from edges. These count as much as the mask says.
pub(super) fn write_over(
    room: &Room,
    (mask, stride, shifts): (&[u8], usize, (u32, u32)),
    depth: u32,
    [x, y]: [usize; 2],
    [width, height]: [usize; 2],
    out: &mut Area,
) {
    let most = (1i32 << depth) - 1;
    let mut weights = [0; MOST];
    let rows = room.made[0].chunks_exact(width).take(height);
    for (line, from) in rows.enumerate() {
        let weights = &mut weights[..width];
        mask_row(mask, stride, line, shifts, weights);
        let out = out.row_mut(x, y + line, width).iter_mut();
        for ((to, from), weight) in out.zip(from).zip(weights) {
            let weight = i32::from(*weight);
            let own = i32::from(*from).clamp(0, most);
            *to = round(weight * i32::from(*to) + (64 - weight) * own, 6) as u16;
        }
    }
}

/// How much the pixels that are there count against those predicted with the
/// motion of neighbours, by distance from these, for all lengths.
const OVERLAPS: [&[u8]; 5] = [
    &[45, 64],
    &[39, 50, 59, 64],
    &[36, 42, 48, 53, 57, 61, 64, 64],
    &[
        34, 37, 40, 43, 46, 49, 52, 54, 56, 58, 60, 61, 64, 64, 64, 64,
    ],
    &[
        33, 35, 36, 38, 40, 41, 43, 44, 45, 47, 48, 50, 51, 52, 53, 55, 56, 57, 58, 59, 60, 60, 61,
        62, 64, 64, 64, 64, 64, 64, 64, 64,
    ],
];

/// Mixes pixels with those that are predicted with the motion of a neighbour
/// to the left or above.
pub(super) fn write_overlap(
    room: &Room,
    is_left: bool,
    depth: u32,
    [x, y]: [usize; 2],
    [width, height]: [usize; 2],
    out: &mut Area,
) {
    let most = (1i32 << depth) - 1;
    let length = if is_left { width } else { height };
    let weights = OVERLAPS[length.ilog2() as usize - 1];
    let mix = |to: &mut u16, from: i16, weight: u8| {
        let weight = i32::from(weight);
        let own = i32::from(from).clamp(0, most);
        *to = round(weight * i32::from(*to) + (64 - weight) * own, 6) as u16;
    };
    let rows = room.made[0].chunks_exact(width).take(height);
    for (line, from) in rows.enumerate() {
        let out = out.row_mut(x, y + line, width).iter_mut().zip(from);
        if is_left {
            for ((to, from), weight) in out.zip(weights) {
                mix(to, *from, *weight);
            }
        } else {
            for (to, from) in out {
                mix(to, *from, weights[line]);
            }
        }
    }
}

/// Computes a mask from how much two predictions differ.
pub(super) fn difference_mask(
    room: &Room,
    depth: u32,
    is_inverse: bool,
    count: usize,
    out: &mut [u8],
) {
    let after = if depth == 12 { 2 } else { 4 };
    let shift = depth - 8 + after;
    crate::wide(
        #[inline(always)]
        || {
            let pairs = room.made[0].iter().zip(&room.made[1]);
            for (to, (one, two)) in out[..count].iter_mut().zip(pairs) {
                let difference = (i32::from(*one) - i32::from(*two)).abs();
                let weight = (38 + round(difference, shift) / 16).min(64) as u8;
                *to = if is_inverse { 64 - weight } else { weight };
            }
        },
    );
}
