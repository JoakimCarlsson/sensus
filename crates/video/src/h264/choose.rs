//! Chooses how macroblocks are predicted, encodes what is left and puts
//! together what a decoder gets.

use super::cabac_writer::CabacWriter;
use super::forward::{
    forward_wide, quantize, quantize_average, quantize_wide, scaled, scaled_wide, worth,
};
use super::inter::{self, Room, View};
use super::intra::{self, Around, HORIZONTAL, MEAN, PLANE, VERTICAL};
use super::macroblock::{COLUMNS, ROWS, color_averages, is_before};
use super::motion::{WRITTEN, middle};
use super::picture::{Coding, Macroblock, Motion};
use super::put::BitWriter;
use super::sets::Scales;
use super::tables::ZIGZAG;
use super::transform;
use crate::encode::measure::Measure;
use crate::encode::picture::{Bordered, Input};
use crate::encode::search::{Field, Move, Search, refine};
use crate::vp8::motion::Source;

/// A picture that macroblocks may come from.
pub(super) struct Reference<'a> {
    /// Its planes, without edges.
    pub planes: [View<'a, u8>; 3],
    /// Its brightness with a border, for the search.
    pub bright: &'a Bordered<u8>,
}

/// What all slices of a picture know.
pub(super) struct Shared<'a> {
    /// The picture that is encoded.
    pub input: &'a Input<u8>,
    /// The pictures of the list.
    pub list: &'a [Reference<'a>],
    /// About where blocks come from in the first of them.
    pub field: Option<&'a Field>,
    /// What levels are multiplied with.
    pub scales: &'a Scales,
    /// The quantizer.
    pub quantizer: usize,
    /// The quantizer of colour.
    pub color_quantizer: usize,
    /// What a bit costs, in 16ths of a difference of one.
    pub price: u32,
    /// How many macroblocks are in a row.
    pub width: usize,
    /// Whether blocks of eight by eight may be transformed.
    pub is_high: bool,
    /// Whether levels are coded arithmetically.
    pub is_arithmetic: bool,
    /// How far vectors may go downwards, in quarters of pixels.
    pub vertical: i32,
}

impl Shared<'_> {
    /// Returns what so many bits are worth.
    #[inline(always)]
    pub fn toll(&self, bits: u32) -> u32 {
        (bits * self.price) >> 4
    }
}

/// The rows of macroblocks of a slice.
pub(super) struct Rows<'a> {
    /// The samples of its rows.
    pub planes: [&'a mut [u8]; 3],
    /// Its macroblocks.
    pub blocks: &'a mut [Macroblock],
    /// Their motion.
    pub motion: &'a mut [[Motion; 16]],
    /// Which pictures of the list their quarters come from.
    pub indexes: &'a mut [[[i8; 4]; 2]],
    /// By how much motion differs from what was expected.
    pub steps: &'a mut [[[u8; 2]; 16]],
}

/// Writes the codes of a slice.
pub(super) enum Writer {
    /// Codes of variable length, with the macroblocks that were skipped since
    /// the last one that was not.
    Plain(BitWriter, u32),
    /// Arithmetic codes.
    Arithmetic(Box<CabacWriter>),
}

/// A part of a macroblock, in blocks of four by four.
#[derive(Clone, Copy)]
pub(super) struct Area {
    /// The first column.
    pub x: usize,
    /// The first row.
    pub y: usize,
    /// How many columns it has.
    pub width: usize,
    /// How many rows it has.
    pub height: usize,
}

/// The whole macroblock.
const WHOLE: Area = Area {
    x: 0,
    y: 0,
    width: 4,
    height: 4,
};

/// Makes a part.
const fn area(x: usize, y: usize, width: usize, height: usize) -> Area {
    Area {
        x,
        y,
        width,
        height,
    }
}

/// The parts of the four ways to cut a macroblock, in the order of their
/// `mb_type`: not, into an upper and a lower half, into a left and a right one
/// and into quarters.
pub(super) const CUTS: [&[Area]; 4] = [
    &[WHOLE],
    &[area(0, 0, 4, 2), area(0, 2, 4, 2)],
    &[area(0, 0, 2, 4), area(2, 0, 2, 4)],
    &[
        area(0, 0, 2, 2),
        area(2, 0, 2, 2),
        area(0, 2, 2, 2),
        area(2, 2, 2, 2),
    ],
];

/// How a macroblock that comes from other pictures is predicted.
#[derive(Clone, Copy, Default)]
pub(super) struct Inter {
    /// The place in [`CUTS`].
    pub cut: usize,
    /// The place in the list of each part.
    pub indexes: [i8; 4],
    /// The vector of each part.
    pub moves: [Move; 4],
    /// By how much each vector differs from what was expected.
    pub steps: [Motion; 4],
}

/// The levels of a macroblock, in the order they are scanned.
pub(super) struct Levels {
    /// The blocks of four by four of brightness, in rows.
    pub bright: [[i16; 16]; 16],
    /// The blocks of eight by eight of brightness.
    pub wide: [[i16; 64]; 4],
    /// The averages of the blocks of brightness.
    pub averages: [i16; 16],
    /// The averages of the two colours.
    pub color_averages: [[i16; 4]; 2],
    /// The blocks of the two colours, whose first level is that of the
    /// average.
    pub color: [[[i16; 16]; 4]; 2],
}

impl Default for Levels {
    fn default() -> Levels {
        Levels {
            bright: [[0; 16]; 16],
            wide: [[0; 64]; 4],
            averages: [0; 16],
            color_averages: [[0; 4]; 2],
            color: [[[0; 16]; 4]; 2],
        }
    }
}

/// The blocks in and around a macroblock while its motion is found, eight in a
/// row. The first is left of the macroblock and the first row above it. -1
/// stands for one predicted from the picture and -2 for one that is not there.
pub(super) struct Cells {
    /// The place in the list of the picture each comes from.
    pub indexes: [i8; 40],
    /// Its vector.
    pub motion: [Motion; 40],
}

/// Returns the cell of a block; those before the macroblock are at -1.
#[inline(always)]
pub(super) fn cell(x: isize, y: isize) -> usize {
    ((y + 1) * 8 + x + 1) as usize
}

impl Cells {
    /// Returns the picture and vector of a cell.
    #[inline(always)]
    fn at(&self, x: isize, y: isize) -> (i8, Motion) {
        let at = cell(x, y);
        (self.indexes[at], self.motion[at])
    }

    /// Returns the blocks to the left, above and either to the right of or to
    /// the left of that of a part.
    fn beside(&self, own: Area) -> [(i8, Motion); 3] {
        let (x, y) = (own.x as isize, own.y as isize);
        let end = own.x + own.width;
        let has_right = match own.y {
            0 => true,
            _ => end < 4 && WRITTEN[own.y * 4 - 4 + end] < WRITTEN[own.y * 4 + own.x],
        };
        let mut other = (-2, [0; 2]);
        if has_right {
            other = self.at(end as isize, y - 1);
        }
        if other.0 == -2 {
            other = self.at(x - 1, y - 1);
        }
        [self.at(x - 1, y), self.at(x, y - 1), other]
    }

    /// Returns the vector that is expected for a part of a macroblock that is
    /// cut in a way.
    pub fn expect(&self, own: Area, index: i8, cut: usize) -> Move {
        let beside = self.beside(own);
        let first = match (cut, own.y, own.x) {
            (1, 0, _) => Some(1),
            (1, ..) => Some(0),
            (2, _, 0) => Some(0),
            (2, ..) => Some(2),
            _ => None,
        };
        let motion = match first {
            Some(first) if beside[first].0 == index => beside[first].1,
            _ => middle(beside, index),
        };
        Move::new(motion[0].into(), motion[1].into())
    }

    /// Sets what a part comes from.
    pub fn set(&mut self, own: Area, index: i8, vector: Move) {
        for y in own.y..own.y + own.height {
            let from = cell(own.x as isize, y as isize);
            self.indexes[from..from + own.width].fill(index);
            self.motion[from..from + own.width].fill([vector.x as i16, vector.y as i16]);
        }
    }

    /// Returns the vector of a macroblock that is skipped.
    fn skipped(&self) -> Move {
        let is_still = |own: (i8, Motion)| own.0 == -2 || own == (0, [0; 2]);
        if is_still(self.at(-1, 0)) || is_still(self.at(0, -1)) {
            return Move::default();
        }
        self.expect(WHOLE, 0, 0)
    }
}

/// Returns whether a way to predict from the picture has the samples it needs.
fn is_possible(mode: u8, around: Around) -> bool {
    match mode {
        0 | 3 | 7 => around.above,
        1 | 8 => around.left[0],
        2 => true,
        _ => around.above && around.left[0] && around.corner,
    }
}

/// Returns the differences of the samples of two square blocks, `SIZE` on a
/// side and `COUNT` samples in all.
#[inline(always)]
fn differences<const SIZE: usize, const COUNT: usize>(
    a: Source<'_, u8>,
    samples: &[u8],
    at: usize,
    step: usize,
) -> [i32; COUNT] {
    let mut out = [0; COUNT];
    for (y, out) in out.as_chunks_mut::<SIZE>().0.iter_mut().enumerate() {
        let own = &a.samples[a.at + y * a.stride..][..SIZE];
        let other = &samples[at + y * step..][..SIZE];
        for ((out, own), other) in out.iter_mut().zip(own).zip(other) {
            *out = i32::from(*own) - i32::from(*other);
        }
    }
    out
}

/// Returns about how many bits levels need.
fn weigh_levels(levels: &[i16]) -> u32 {
    levels
        .iter()
        .filter(|&&level| level != 0)
        .map(|level| 4 + 2 * (15 - level.unsigned_abs().leading_zeros()))
        .sum()
}

/// Copies the 16 by 16 samples of a macroblock out of a plane.
fn save(plane: &[u8], at: usize, step: usize) -> [u8; 256] {
    let mut out = [0; 256];
    for (y, out) in out.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        out.copy_from_slice(&plane[at + y * step..][..16]);
    }
    out
}

/// Puts the 16 by 16 samples of a macroblock back into a plane.
fn restore(plane: &mut [u8], at: usize, step: usize, saved: &[u8; 256]) {
    for (y, saved) in saved.as_chunks::<16>().0.iter().enumerate() {
        plane[at + y * step..][..16].copy_from_slice(saved);
    }
}

/// Encodes the macroblocks of a slice one after the other.
pub(super) struct Coder<'s, 'a> {
    /// What all slices know.
    pub shared: &'s Shared<'a>,
    /// The rows of the slice.
    pub rows: Rows<'a>,
    /// Writes its codes.
    pub writer: Writer,
    /// The number of the slice in the picture from 1 on.
    pub number: u16,
    /// The first row of macroblocks.
    pub first: usize,
    /// The column of the macroblock.
    pub x: usize,
    /// Its row in the slice.
    pub y: usize,
    /// Its place among those of the slice.
    pub at: usize,
    /// What is around it.
    pub cells: Cells,
    /// Its levels.
    pub levels: Levels,
    /// What is known about it.
    pub block: Macroblock,
    /// Room for samples from beyond the edges of pictures.
    pub room: Box<Room<u8>>,
}

impl<'s, 'a> Coder<'s, 'a> {
    /// Makes one for a slice.
    pub fn new(
        shared: &'s Shared<'a>,
        rows: Rows<'a>,
        writer: Writer,
        number: u16,
        first: usize,
    ) -> Coder<'s, 'a> {
        Coder {
            shared,
            rows,
            writer,
            number,
            first,
            x: 0,
            y: 0,
            at: 0,
            cells: Cells {
                indexes: [-2; 40],
                motion: [[0; 2]; 40],
            },
            levels: Levels::default(),
            block: Macroblock::default(),
            room: Box::new([0; _]),
        }
    }

    /// Encodes all macroblocks and returns the bytes of the slice.
    pub fn run(mut self) -> Vec<u8> {
        for at in 0..self.rows.blocks.len() {
            (self.x, self.y, self.at) = (at % self.shared.width, at / self.shared.width, at);
            if at > 0
                && let Writer::Arithmetic(writer) = &mut self.writer
            {
                writer.go_on();
            }
            self.encode();
        }
        match self.writer {
            Writer::Plain(mut bits, skipped) => {
                if skipped > 0 {
                    bits.number(skipped);
                }
                bits.finish()
            }
            Writer::Arithmetic(writer) => writer.finish(),
        }
    }

    /// Returns where the macroblock starts in a plane of the slice, and how many
    /// samples lie between its rows.
    #[inline(always)]
    pub fn place(&self, plane: usize) -> (usize, usize) {
        let side = if plane == 0 { 16 } else { 8 };
        let stride = self.shared.width * side;
        ((self.y * stride + self.x) * side, stride)
    }

    /// Returns a block of the picture that is encoded, at a place within the
    /// macroblock.
    #[inline(always)]
    fn source(&self, plane: usize, right: usize, down: usize) -> Source<'a, u8> {
        let side = if plane == 0 { 16 } else { 8 };
        let shared: &'s Shared<'a> = self.shared;
        let input: &'a Input<u8> = shared.input;
        input.planes[plane].from(
            (self.x * side + right) as i32,
            ((self.first + self.y) * side + down) as i32,
        )
    }

    /// Returns how much a block of a plane differs from the picture, in
    /// frequencies.
    #[inline(always)]
    fn gap(&self, plane: usize, right: usize, down: usize, width: usize, height: usize) -> u32 {
        let (at, stride) = self.place(plane);
        let own = Source {
            samples: &*self.rows.planes[plane],
            at: at + down * stride + right,
            stride,
        };
        u8::satd(self.source(plane, right, down), own, width, height)
    }

    /// Returns which samples around the macroblock can be used.
    fn around(&self) -> Around {
        let (left, above) = (self.x > 0, self.y > 0);
        Around {
            left: [left; 2],
            above,
            corner: left && above,
            right: above && self.x + 1 < self.shared.width,
        }
    }

    /// Returns the macroblocks to the left and above, where they are in the
    /// slice.
    pub fn neighbors(&self) -> [Option<&Macroblock>; 2] {
        let width = self.shared.width;
        [
            (self.x > 0).then(|| &self.rows.blocks[self.at - 1]),
            (self.y > 0).then(|| &self.rows.blocks[self.at - width]),
        ]
    }

    /// Fills the cells with what is around the macroblock.
    fn look_around(&mut self) {
        let (at, width) = (self.at, self.shared.width);
        let rows = &self.rows;
        let cells = &mut self.cells;
        cells.indexes = [-2; 40];
        cells.motion = [[0; 2]; 40];
        let mut take = |to: usize, from: usize, block: usize| {
            cells.indexes[to] = rows.indexes[from][0][block / 8 * 2 + block % 4 / 2];
            cells.motion[to] = rows.motion[from][block];
        };
        if self.y > 0 {
            for x in 0..4 {
                take(cell(x as isize, -1), at - width, 12 + x);
            }
            if self.x + 1 < width {
                take(cell(4, -1), at - width + 1, 12);
            }
            if self.x > 0 {
                take(cell(-1, -1), at - width - 1, 15);
            }
        }
        if self.x > 0 {
            for y in 0..4 {
                take(cell(-1, y as isize), at - 1, y * 4 + 3);
            }
        }
    }

    /// Predicts a part of the macroblock from a picture of the list.
    fn predict(&mut self, index: i8, part: Area, vector: Move) {
        let shared = self.shared;
        let reference = &shared.list[index as usize];
        let x = ((self.x * 16 + part.x * 4) * 4) as i32 + vector.x;
        let y = (((self.first + self.y) * 16 + part.y * 4) * 4) as i32 + vector.y;
        for plane in 0..3 {
            let (at, stride) = self.place(plane);
            let scale = if plane == 0 { 4 } else { 2 };
            let at = at + part.y * scale * stride + part.x * scale;
            let out = &mut self.rows.planes[plane][at..];
            let size = (part.width * scale, part.height * scale);
            let from = &reference.planes[plane];
            if plane == 0 {
                inter::brightness(out, stride, from, (x, y), size, 255, &mut self.room);
            } else {
                inter::color(out, stride, from, (x, y), size, &mut self.room);
            }
        }
    }

    /// Finds where a part comes from in a picture of the list. Returns the
    /// vector and what it costs with the bits of its difference from
    /// `expected`.
    fn find(&mut self, index: i8, part: Area, expected: Move, starts: &[Move]) -> (Move, u32) {
        let shared = self.shared;
        let reference = &shared.list[index as usize];
        let (width, height) = (part.width * 4, part.height * 4);
        let place = (
            self.x * 16 + part.x * 4,
            (self.first + self.y) * 16 + part.y * 4,
        );
        let own = self.source(0, part.x * 4, part.y * 4);
        let search = Search {
            own,
            place,
            width,
            height,
            other: reference.bright,
            expected,
            parts: 2,
            price: shared.price,
        };
        let (whole, _) = search.whole(starts);
        let most = shared.vertical / 4;
        let start = Move::new(whole.x * 4, whole.y.clamp(-most, most) * 4);
        let view = &reference.planes[0];
        let room = &mut self.room;
        let cost = |vector: Move| {
            if vector.y.abs() > shared.vertical {
                return u32::MAX;
            }
            let mut guess = [0; 256];
            let at = (place.0 as i32 * 4 + vector.x, place.1 as i32 * 4 + vector.y);
            inter::brightness(&mut guess, 16, view, at, (width, height), 255, room);
            let guess = Source {
                samples: &guess[..],
                at: 0,
                stride: 16,
            };
            u8::satd(own, guess, width, height) + search.toll(vector)
        };
        let mut cost = cost;
        let first = cost(start);
        refine((start, first), 2, 1, cost)
    }

    /// Returns how many bits tell which picture of the list a part comes from.
    fn index_bits(&self, index: usize) -> u32 {
        match (self.shared.list.len(), index) {
            (1, _) => 0,
            (2, _) | (_, 0) => 1,
            _ => 3,
        }
    }

    /// Finds the parts of a macroblock that is cut in a way, all from pictures
    /// that start at `seeds`. Returns them with what they cost.
    fn find_parts(&mut self, cut: usize, index: i8, seeds: [Move; 4]) -> (Inter, u32) {
        let mut own = Inter {
            cut,
            indexes: [index; 4],
            ..Inter::default()
        };
        let mut total = self.shared.toll([1, 3, 3, 9][cut]);
        for (number, &part) in CUTS[cut].iter().enumerate() {
            let expected = self.cells.expect(part, index, cut);
            let seed = seeds[part.y / 2 * 2 + part.x / 2];
            let starts = [
                Move::new(seed.x >> 2, seed.y >> 2),
                Move::new(expected.x >> 2, expected.y >> 2),
            ];
            let (vector, cost) = self.find(index, part, expected, &starts);
            self.cells.set(part, index, vector);
            own.moves[number] = vector;
            total = total.saturating_add(cost + self.shared.toll(self.index_bits(index as usize)));
        }
        (own, total)
    }

    /// Finds how the macroblock is best predicted from other pictures, and what
    /// that costs.
    fn search(&mut self) -> (Inter, u32) {
        let shared = self.shared;
        let (left, top) = (self.x * 16, (self.first + self.y) * 16);
        let mut best = (Inter::default(), u32::MAX);
        for index in 0..shared.list.len() {
            let own = index as i8;
            let expected = self.cells.expect(WHOLE, own, 0);
            let near = |at: usize| {
                let by = self.cells.motion[at];
                Move::new(i32::from(by[0]) >> 2, i32::from(by[1]) >> 2)
            };
            let coarse = shared.field.filter(|_| index == 0);
            let starts = [
                Move::new(expected.x >> 2, expected.y >> 2),
                near(cell(-1, 0)),
                near(cell(0, -1)),
                coarse.map_or(Move::default(), |field| field.near(left, top)),
                coarse.map_or(Move::default(), |field| field.near(left + 16, top + 16)),
            ];
            let (vector, cost) = self.find(own, WHOLE, expected, &starts);
            let cost = cost.saturating_add(shared.toll(self.index_bits(index) + 1));
            if cost < best.1 {
                let mut inter = Inter {
                    indexes: [own; 4],
                    ..Inter::default()
                };
                inter.moves[0] = vector;
                best = (inter, cost);
            }
        }
        if best.1 <= shared.toll(96) + 1500 {
            return best;
        }
        let (index, whole) = (best.0.indexes[0], best.0.moves[0]);
        let (quarters, cost) = self.find_parts(3, index, [whole; 4]);
        if cost >= best.1 {
            return best;
        }
        best = (quarters, cost);
        for cut in [1, 2] {
            let halves = self.find_parts(cut, index, quarters.moves);
            if halves.1 < best.1 {
                best = halves;
            }
        }
        best
    }

    /// Transforms what is left of brightness after the prediction in blocks of
    /// four by four, drops what is not worth it and adds it to the prediction.
    /// Returns which quarters have levels.
    fn code_small(&mut self) -> u8 {
        let shared = self.shared;
        let (at, stride) = self.place(0);
        let scale = &shared.scales.small[3][shared.quantizer];
        let mut sums = [0; 4];
        for block in 0..16 {
            let (x, y) = (block % 4, block / 4);
            let source = self.source(0, x * 4, y * 4);
            let place = at + y * 4 * stride + x * 4;
            let samples = &*self.rows.planes[0];
            let frequencies =
                transform::forward(differences::<4, 16>(source, samples, place, stride));
            let levels = quantize(&frequencies, shared.quantizer, false, true);
            sums[y / 2 * 2 + x / 2] += worth(&levels);
            self.levels.bright[block] = levels;
        }
        let is_kept = sums.iter().sum::<u32>() >= 6;
        let mut pattern = 0;
        for block in 0..16 {
            let (x, y) = (block % 4, block / 4);
            let quarter = y / 2 * 2 + x / 2;
            let levels = &mut self.levels.bright[block];
            if !is_kept || sums[quarter] < 4 {
                *levels = [0; 16];
            }
            let count = levels.iter().filter(|&&level| level != 0).count();
            self.block.counts[0][block] = count as u8;
            if count > 0 {
                pattern |= 1 << quarter;
                let mut buffer = scaled(levels, scale);
                let out = &mut self.rows.planes[0][at + y * 4 * stride + x * 4..];
                transform::add_small(out, stride, &mut buffer, 255);
            }
        }
        pattern
    }

    /// Does the same as [`Coder::code_small`] in blocks of eight by eight.
    fn code_wide(&mut self) -> u8 {
        let shared = self.shared;
        let (at, stride) = self.place(0);
        let scale = &shared.scales.wide[1][shared.quantizer];
        let mut sums = [0; 4];
        for quarter in 0..4 {
            let (x, y) = (quarter % 2 * 8, quarter / 2 * 8);
            let source = self.source(0, x, y);
            let samples = &*self.rows.planes[0];
            let place = at + y * stride + x;
            let frequencies = forward_wide(differences::<8, 64>(source, samples, place, stride));
            let levels = quantize_wide(&frequencies, shared.quantizer, false);
            sums[quarter] = worth(&levels);
            self.levels.wide[quarter] = levels;
        }
        let is_kept = sums.iter().sum::<u32>() >= 6;
        let mut pattern = 0;
        self.block.counts[0] = [0; 16];
        for quarter in 0..4 {
            let levels = &mut self.levels.wide[quarter];
            if !is_kept || sums[quarter] < 4 {
                *levels = [0; 64];
            }
            let count = levels.iter().filter(|&&level| level != 0).count();
            if count == 0 {
                continue;
            }
            pattern |= 1 << quarter;
            let (x, y) = (quarter % 2 * 2, quarter / 2 * 2);
            for block in [0, 1, 4, 5] {
                self.block.counts[0][y * 4 + x + block] = count.min(16) as u8;
            }
            let mut buffer = scaled_wide(levels, scale);
            let out = &mut self.rows.planes[0][at + y * 4 * stride + x * 4..];
            transform::add_wide(out, stride, &mut buffer, 255);
        }
        pattern
    }

    /// Returns how much the brightness of the macroblock differs from the
    /// picture, with what its levels cost.
    fn cost_of(&self, bits: u32) -> u64 {
        let (at, stride) = self.place(0);
        let own = Source {
            samples: &*self.rows.planes[0],
            at,
            stride,
        };
        let far = u8::squares(self.source(0, 0, 0), own, 16, 16);
        let price = u64::from(self.shared.price);
        far + ((u64::from(bits) * price * price * 85 / 100) >> 8)
    }

    /// Encodes the brightness of a macroblock that was predicted from other
    /// pictures, in blocks of either size. Returns which quarters have levels.
    fn code_inter_bright(&mut self, may_be_wide: bool) -> u8 {
        let (at, stride) = self.place(0);
        let may_be_wide = may_be_wide && self.shared.is_high;
        let guess = may_be_wide.then(|| save(self.rows.planes[0], at, stride));
        let pattern = self.code_small();
        let Some(guess) = guess.filter(|_| pattern != 0) else {
            return pattern;
        };
        let bits = self.levels.bright.iter().map(|own| weigh_levels(own)).sum();
        let small_cost = self.cost_of(bits);
        let small = save(self.rows.planes[0], at, stride);
        let counts = self.block.counts[0];
        restore(self.rows.planes[0], at, stride, &guess);
        let wide_pattern = self.code_wide();
        let bits = self.levels.wide.iter().map(|own| weigh_levels(own)).sum();
        if self.cost_of(bits) < small_cost {
            self.block.is_wide = wide_pattern != 0;
            return wide_pattern;
        }
        restore(self.rows.planes[0], at, stride, &small);
        self.block.counts[0] = counts;
        pattern
    }

    /// Encodes what is left of both colours after their prediction, and returns
    /// 0 without levels, 1 with averages only and 2 with more.
    fn code_colors(&mut self, is_intra: bool) -> u8 {
        let shared = self.shared;
        let quantizer = shared.color_quantizer;
        let mut found = 0;
        for plane in 1..3 {
            let (at, stride) = self.place(plane);
            let mut averages = [0; 4];
            let mut sum = 0;
            for block in 0..4 {
                let (x, y) = (block % 2 * 4, block / 2 * 4);
                let source = self.source(plane, x, y);
                let samples = &*self.rows.planes[plane];
                let place = at + y * stride + x;
                let frequencies =
                    transform::forward(differences::<4, 16>(source, samples, place, stride));
                averages[block] = frequencies[0];
                let levels = quantize(&frequencies, quantizer, is_intra, false);
                sum += worth(&levels);
                self.levels.color[plane - 1][block] = levels;
            }
            if !is_intra && sum < 7 {
                self.levels.color[plane - 1] = [[0; 16]; 4];
            }
            let averages = transform::four_averages(averages)
                .map(|value| quantize_average(value, quantizer, is_intra));
            self.levels.color_averages[plane - 1] = averages;
            let mut values = averages.map(i32::from);
            let list = plane + if is_intra { 0 } else { 3 };
            let scales = &shared.scales.small[list];
            color_averages(&mut values, quantizer, |at| scales[at][0]);
            if values != [0; 4] {
                found = found.max(1);
                self.block.averages |= 1 << plane;
            }
            for (block, &average) in values.iter().enumerate() {
                let (x, y) = (block % 2, block / 2);
                let levels = &self.levels.color[plane - 1][block];
                let count = levels.iter().filter(|&&level| level != 0).count();
                self.block.counts[plane][y * 4 + x] = count as u8;
                if count > 0 {
                    found = 2;
                }
                if count > 0 || average != 0 {
                    let mut buffer = scaled(levels, &scales[quantizer]);
                    buffer[0] = average as i16;
                    let out = &mut self.rows.planes[plane][at + y * 4 * stride + x * 4..];
                    transform::add_small(out, stride, &mut buffer, 255);
                }
            }
        }
        found
    }

    /// Predicts the whole macroblock from the picture in a way.
    fn predict_whole(&mut self, mode: u8) {
        let (at, step) = self.place(0);
        let around = self.around();
        intra::Block {
            plane: self.rows.planes[0],
            at,
            step,
            depth: 8,
        }
        .whole(mode, around);
    }

    /// Returns the best way to predict the whole macroblock from the picture and
    /// what it costs.
    fn find_whole(&mut self) -> (u8, u32) {
        let around = self.around();
        let mut best = (MEAN, u32::MAX);
        for mode in [VERTICAL, HORIZONTAL, MEAN, PLANE] {
            let fits = match mode {
                PLANE => around.above && around.left[0] && around.corner,
                _ => is_possible(mode, around),
            };
            if !fits {
                continue;
            }
            self.predict_whole(mode);
            let cost = self.gap(0, 0, 0, 16, 16) + self.shared.toll(3);
            if cost < best.1 {
                best = (mode, cost);
            }
        }
        best
    }

    /// Encodes the brightness of a macroblock that is predicted as a whole.
    fn code_whole(&mut self, mode: u8) {
        let shared = self.shared;
        let quantizer = shared.quantizer;
        let (at, stride) = self.place(0);
        self.predict_whole(mode);
        self.block.coding = Coding::Whole;
        self.block.is_wide = false;
        self.block.modes = [mode; 16];
        let mut averages = [0; 16];
        let mut pattern = 0;
        for block in 0..16 {
            let (x, y) = (block % 4, block / 4);
            let source = self.source(0, x * 4, y * 4);
            let samples = &*self.rows.planes[0];
            let place = at + y * 4 * stride + x * 4;
            let frequencies =
                transform::forward(differences::<4, 16>(source, samples, place, stride));
            averages[block] = frequencies[0];
            let levels = quantize(&frequencies, quantizer, true, false);
            let count = levels.iter().filter(|&&level| level != 0).count();
            self.block.counts[0][block] = count as u8;
            if count > 0 {
                pattern = 15;
            }
            self.levels.bright[block] = levels;
        }
        transform::averages(&mut averages);
        let mut values = [0; 16];
        for (level, &place) in self.levels.averages.iter_mut().zip(&ZIGZAG) {
            let value = averages[usize::from(place)] / 2;
            *level = quantize_average(value, quantizer, true);
            values[usize::from(place)] = i32::from(*level);
        }
        let scale = &shared.scales.small[0][quantizer];
        if values != [0; 16] {
            self.block.averages |= 1;
            transform::averages(&mut values);
            for value in &mut values {
                *value = value.wrapping_mul(scale[0]).wrapping_add(32) >> 6;
            }
        }
        for (block, &average) in values.iter().enumerate() {
            if self.block.counts[0][block] == 0 && average == 0 {
                continue;
            }
            let (x, y) = (block % 4, block / 4);
            let mut buffer = scaled(&self.levels.bright[block], scale);
            buffer[0] = average as i16;
            let out = &mut self.rows.planes[0][at + y * 4 * stride + x * 4..];
            transform::add_small(out, stride, &mut buffer, 255);
        }
        self.block.pattern = pattern;
    }

    /// Returns how the block of four by four at a place is expected to be
    /// predicted.
    pub fn expected_mode(&self, x: usize, y: usize) -> u8 {
        let [left, above] = self.neighbors();
        let of = |other: Option<&Macroblock>, block: usize| {
            other.map(|other| match other.coding {
                Coding::Blocks => other.modes[block],
                _ => MEAN,
            })
        };
        let left = match x {
            0 => of(left, y * 4 + 3),
            _ => Some(self.block.modes[y * 4 + x - 1]),
        };
        let above = match y {
            0 => of(above, 12 + x),
            _ => Some(self.block.modes[y * 4 + x - 4]),
        };
        match (left, above) {
            (Some(left), Some(above)) => left.min(above),
            _ => MEAN,
        }
    }

    /// Predicts each block of the macroblock from the picture and encodes it,
    /// with blocks of eight by eight if `is_wide`. Returns what that costs, or
    /// nothing if more than `most`.
    fn code_blocks(&mut self, is_wide: bool, most: u32) -> Option<u32> {
        let shared = self.shared;
        let quantizer = shared.quantizer;
        let (at, stride) = self.place(0);
        let around = self.around();
        self.block.coding = Coding::Blocks;
        self.block.is_wide = is_wide;
        let size = if is_wide { 8 } else { 4 };
        let mut total = shared.toll(if is_wide { 6 } else { 24 });
        let mut pattern = 0;
        for number in (0..16).step_by(if is_wide { 4 } else { 1 }) {
            let (x, y) = (usize::from(COLUMNS[number]), usize::from(ROWS[number]));
            let quarter = y / 2 * 2 + x / 2;
            let place = at + y * 4 * stride + x * 4;
            let own = if is_wide {
                let (right, down) = (x / 2, y / 2);
                Around {
                    left: [right > 0 || around.left[down]; 2],
                    above: down > 0 || around.above,
                    corner: match (right, down) {
                        (0, 0) => around.corner,
                        (0, _) => around.left[0],
                        (_, 0) => around.above,
                        _ => true,
                    },
                    right: [around.above, around.right, true, false][quarter],
                }
            } else {
                Around {
                    left: [x > 0 || around.left[y / 2]; 2],
                    above: y > 0 || around.above,
                    corner: match (x, y) {
                        (0, 0) => around.corner,
                        (0, _) => around.left[(y * 4 - 1) / 8],
                        (_, 0) => around.above,
                        _ => true,
                    },
                    right: match (x, y) {
                        (3, 0) => around.right,
                        (_, 0) => around.above,
                        _ => is_before(x, y),
                    },
                }
            };
            let expected = self.expected_mode(x, y);
            let mut best = (MEAN, u32::MAX);
            let mut last = MEAN;
            for mode in 0..intra::MODES {
                if !is_possible(mode, own) {
                    continue;
                }
                self.predict_block(mode, place, own, is_wide);
                last = mode;
                let bits = if mode == expected { 1 } else { 4 };
                let cost = self.gap(0, x * 4, y * 4, size, size) + shared.toll(bits);
                if cost < best.1 {
                    best = (mode, cost);
                }
            }
            total += best.1;
            if total > most {
                return None;
            }
            let mode = best.0;
            if mode != last {
                self.predict_block(mode, place, own, is_wide);
            }
            let source = self.source(0, x * 4, y * 4);
            let samples = &*self.rows.planes[0];
            if is_wide {
                let frequencies =
                    forward_wide(differences::<8, 64>(source, samples, place, stride));
                let levels = quantize_wide(&frequencies, quantizer, true);
                let count = levels.iter().filter(|&&level| level != 0).count();
                for block in [0, 1, 4, 5] {
                    self.block.modes[y * 4 + x + block] = mode;
                    self.block.counts[0][y * 4 + x + block] = count.min(16) as u8;
                }
                if count > 0 {
                    pattern |= 1 << quarter;
                    let mut buffer = scaled_wide(&levels, &shared.scales.wide[0][quantizer]);
                    let out = &mut self.rows.planes[0][place..];
                    transform::add_wide(out, stride, &mut buffer, 255);
                }
                self.levels.wide[quarter] = levels;
            } else {
                let frequencies =
                    transform::forward(differences::<4, 16>(source, samples, place, stride));
                let levels = quantize(&frequencies, quantizer, true, true);
                let count = levels.iter().filter(|&&level| level != 0).count();
                self.block.modes[y * 4 + x] = mode;
                self.block.counts[0][y * 4 + x] = count as u8;
                if count > 0 {
                    pattern |= 1 << quarter;
                    let mut buffer = scaled(&levels, &shared.scales.small[0][quantizer]);
                    let out = &mut self.rows.planes[0][place..];
                    transform::add_small(out, stride, &mut buffer, 255);
                }
                self.levels.bright[y * 4 + x] = levels;
            }
        }
        self.block.pattern = pattern;
        Some(total)
    }

    /// Predicts one block of the brightness from the picture.
    fn predict_block(&mut self, mode: u8, at: usize, around: Around, is_wide: bool) {
        let step = self.place(0).1;
        let mut block = intra::Block {
            plane: self.rows.planes[0],
            at,
            step,
            depth: 8,
        };
        if is_wide {
            block.wide(mode, around);
        } else {
            block.small(mode, around);
        }
    }

    /// Chooses how the colours are predicted from the picture and encodes them.
    fn code_intra_colors(&mut self) {
        let around = self.around();
        let predict = |own: &mut Self, mode: u8| {
            for plane in 1..3 {
                let (at, step) = own.place(plane);
                intra::Block {
                    plane: own.rows.planes[plane],
                    at,
                    step,
                    depth: 8,
                }
                .color(mode, around, 8);
            }
        };
        let mut best = (0, u32::MAX);
        for (mode, bits) in [(0, 1), (1, 3), (2, 3), (3, 3)] {
            let fits = match mode {
                0 => true,
                1 => around.left[0],
                2 => around.above,
                _ => around.corner,
            };
            if !fits {
                continue;
            }
            predict(self, mode);
            let cost = self.gap(1, 0, 0, 8, 8) + self.gap(2, 0, 0, 8, 8) + self.shared.toll(bits);
            if cost < best.1 {
                best = (mode, cost);
            }
        }
        predict(self, best.0);
        self.block.color_mode = best.0;
        let color = self.code_colors(true);
        self.block.pattern |= color << 4;
    }

    /// Chooses the best way to predict from the picture if it costs less than
    /// `most`, and encodes the macroblock that way. Returns whether it did.
    fn try_intra(&mut self, most: u32) -> bool {
        let is_inter = !self.shared.list.is_empty();
        let extra = self.shared.toll(if is_inter { 6 } else { 0 });
        let (mode, whole) = self.find_whole();
        let whole = whole + extra;
        if is_inter && whole > most.saturating_add(most / 8) {
            return false;
        }
        let saved = self.block;
        let mut best = whole.min(most);
        let mut wide = None;
        if self.shared.is_high
            && let Some(cost) = self.code_blocks(true, best.saturating_sub(extra))
        {
            wide = Some(cost + extra);
            best = best.min(cost + extra);
        }
        let small = self
            .code_blocks(false, best.saturating_sub(extra))
            .map(|cost| cost + extra);
        if small.is_none_or(|cost| cost >= most) {
            match wide {
                Some(cost) if cost < most && cost <= whole => {
                    self.block = saved;
                    self.code_blocks(true, u32::MAX);
                }
                _ if whole < most => {
                    self.block = saved;
                    self.code_whole(mode);
                }
                _ => {
                    self.block = saved;
                    return false;
                }
            }
        }
        self.code_intra_colors();
        true
    }

    /// Chooses how the macroblock is coded, encodes and writes it.
    fn encode(&mut self) {
        let shared = self.shared;
        self.block = Macroblock {
            slice: self.number,
            quantizer: shared.quantizer as i8,
            color_quantizers: [shared.color_quantizer as i8; 2],
            ..Macroblock::default()
        };
        if shared.list.is_empty() {
            self.try_intra(u32::MAX);
            self.keep(None);
            return;
        }
        self.look_around();
        let still = self.cells.skipped();
        let clean = self.block;
        if still.y.abs() <= shared.vertical {
            self.predict(0, WHOLE, still);
            if self.code_small() == 0 && self.code_colors(false) == 0 {
                self.cells.set(WHOLE, 0, still);
                self.block.coding = Coding::Skipped;
                self.block.counts = [[0; 16]; 3];
                self.block.averages = 0;
                self.keep(Some(Inter::default()));
                return;
            }
        }
        self.block = clean;
        let (mut inter, cost) = self.search();
        if self.try_intra(cost) {
            self.keep(None);
            return;
        }
        self.block = clean;
        self.block.coding = Coding::Inter;
        self.block.detail = u8::from(inter.cut != 0);
        self.look_around();
        for (number, &part) in CUTS[inter.cut].iter().enumerate() {
            let (index, vector) = (inter.indexes[number], inter.moves[number]);
            let expected = self.cells.expect(part, index, inter.cut);
            inter.steps[number] = [
                (vector.x - expected.x) as i16,
                (vector.y - expected.y) as i16,
            ];
            self.cells.set(part, index, vector);
            self.predict(index, part, vector);
        }
        let bright = self.code_inter_bright(true);
        self.block.pattern = bright | self.code_colors(false) << 4;
        let is_skipped = self.block.pattern == 0
            && inter.cut == 0
            && inter.indexes[0] == 0
            && inter.moves[0] == still;
        if is_skipped {
            self.block.coding = Coding::Skipped;
        }
        self.keep(Some(inter));
    }

    /// Writes the macroblock and keeps what is known about it.
    fn keep(&mut self, inter: Option<Inter>) {
        for (block, &count) in self.block.counts[0].iter().enumerate() {
            self.block.coded |= u16::from(count != 0) << block;
        }
        let at = self.at;
        self.rows.indexes[at] = [[-1; 4]; 2];
        self.rows.motion[at] = [[0; 2]; 16];
        self.rows.steps[at] = [[0; 2]; 16];
        if let Some(inter) = &inter {
            for y in 0..4 {
                let from = cell(0, y as isize);
                self.rows.motion[at][y * 4..y * 4 + 4]
                    .copy_from_slice(&self.cells.motion[from..from + 4]);
            }
            for (quarter, index) in self.rows.indexes[at][0].iter_mut().enumerate() {
                let (x, y) = (quarter % 2 * 2, quarter / 2 * 2);
                *index = self.cells.indexes[cell(x as isize, y as isize)];
            }
            if self.block.coding == Coding::Inter {
                for (&part, step) in CUTS[inter.cut].iter().zip(inter.steps) {
                    let size = step.map(|step| step.unsigned_abs().min(100) as u8);
                    for y in part.y..part.y + part.height {
                        self.rows.steps[at][y * 4 + part.x..][..part.width].fill(size);
                    }
                }
            }
        }
        self.rows.blocks[at] = self.block;
        self.write(&inter.unwrap_or_default());
    }
}
