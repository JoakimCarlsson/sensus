//! Writes what is said of macroblocks, with codes of variable length or with
//! arithmetic ones.

use super::cabac::Block;
use super::cabac_writer::CabacWriter;
use super::choose::{CUTS, Coder, Inter, Writer, cell};
use super::macroblock::{COLUMNS, ROWS};
use super::picture::{Coding, Macroblock};
use super::put::{BitWriter, put_block};
use super::tables::{PATTERNS_INTER, PATTERNS_INTRA};

impl Coder<'_, '_> {
    /// Writes the macroblock that was encoded and is kept.
    pub(super) fn write(&mut self, inter: &Inter) {
        let mut writer =
            std::mem::replace(&mut self.writer, Writer::Plain(BitWriter::default(), 0));
        match &mut writer {
            Writer::Plain(bits, skipped) => {
                if self.block.coding == Coding::Skipped {
                    *skipped += 1;
                } else {
                    if !self.shared.list.is_empty() {
                        bits.number(std::mem::take(skipped));
                    }
                    self.write_plain(bits, inter);
                }
            }
            Writer::Arithmetic(cabac) => {
                if !self.shared.list.is_empty() {
                    let context = self.count_around(|other| other.coding != Coding::Skipped);
                    cabac.bit(11 + context, self.block.coding == Coding::Skipped);
                }
                if self.block.coding != Coding::Skipped {
                    self.write_arithmetic(cabac, inter);
                }
            }
        }
        self.writer = writer;
    }

    /// Returns for how many of the macroblocks to the left and above something
    /// holds.
    fn count_around(&self, holds: impl Fn(&Macroblock) -> bool) -> usize {
        self.neighbors()
            .into_iter()
            .flatten()
            .filter(|other| holds(other))
            .count()
    }

    /// Returns the number of the `mb_type` of a macroblock that is predicted as
    /// a whole, from 1 on.
    fn whole_number(&self) -> u32 {
        let block = &self.block;
        1 + u32::from(block.modes[0])
            + 4 * u32::from(block.pattern >> 4)
            + if block.pattern & 15 != 0 { 12 } else { 0 }
    }

    /// Returns the blocks whose ways of prediction are written, each as column
    /// and row.
    fn mode_places(&self) -> impl Iterator<Item = (usize, usize)> + use<> {
        let step = if self.block.is_wide { 4 } else { 1 };
        (0..16)
            .step_by(step)
            .map(|number| (usize::from(COLUMNS[number]), usize::from(ROWS[number])))
    }

    /// Writes a macroblock that is not skipped with codes of variable length.
    fn write_plain(&mut self, bits: &mut BitWriter, inter: &Inter) {
        let block = self.block;
        let is_inter_slice = !self.shared.list.is_empty();
        let first_intra = if is_inter_slice { 5 } else { 0 };
        match block.coding {
            Coding::Inter => bits.number(inter.cut as u32),
            Coding::Whole => bits.number(first_intra + self.whole_number()),
            _ => bits.number(first_intra),
        }
        if block.coding == Coding::Blocks {
            for (x, y) in self.mode_places() {
                let expected = self.expected_mode(x, y);
                let mode = block.modes[y * 4 + x];
                bits.flag(mode == expected);
                if mode != expected {
                    bits.put(u32::from(mode - u8::from(mode > expected)), 3);
                }
            }
        }
        if block.coding == Coding::Inter {
            let count = CUTS[inter.cut].len();
            if inter.cut == 3 {
                for _ in 0..count {
                    bits.number(0);
                }
            }
            let pictures = self.shared.list.len();
            for &index in inter.indexes.iter().take(count) {
                match pictures {
                    1 => {}
                    2 => bits.flag(index == 0),
                    _ => bits.number(index as u32),
                }
            }
            for step in inter.steps.iter().take(count) {
                bits.signed(step[0].into());
                bits.signed(step[1].into());
            }
        } else {
            bits.number(block.color_mode.into());
        }
        if block.coding != Coding::Whole {
            let list = match block.coding {
                Coding::Inter => &PATTERNS_INTER,
                _ => &PATTERNS_INTRA,
            };
            let number = list.iter().position(|&own| own == block.pattern);
            bits.number(number.unwrap_or(0) as u32);
        }
        if block.coding == Coding::Inter && block.pattern & 15 != 0 && self.shared.is_high {
            bits.flag(block.is_wide);
        }
        if block.pattern == 0 && block.coding != Coding::Whole {
            return;
        }
        bits.signed(0);
        let is_whole = block.coding == Coding::Whole;
        if is_whole {
            let around = self.mean_count(0, 0, 0);
            put_block(bits, &self.levels.averages, Some(around));
        }
        for quarter in 0..4 {
            if block.pattern >> quarter & 1 == 0 {
                continue;
            }
            for number in quarter * 4..quarter * 4 + 4 {
                let (x, y) = (usize::from(COLUMNS[number]), usize::from(ROWS[number]));
                let around = self.mean_count(0, x, y);
                let levels = &self.levels.bright[y * 4 + x];
                put_block(bits, &levels[usize::from(is_whole)..], Some(around));
            }
        }
        if block.pattern >> 4 == 0 {
            return;
        }
        for averages in &self.levels.color_averages {
            put_block(bits, averages, None);
        }
        if block.pattern >> 4 != 2 {
            return;
        }
        for plane in 1..3 {
            for number in 0..4 {
                let around = self.mean_count(plane, number % 2, number / 2);
                let levels = &self.levels.color[plane - 1][number];
                put_block(bits, &levels[1..], Some(around));
            }
        }
    }

    /// Returns how many levels the blocks to the left of and above one have,
    /// or nothing for those outside the slice.
    fn counts(&self, plane: usize, x: usize, y: usize) -> [Option<u8>; 2] {
        let [left, above] = self.neighbors();
        let last = if plane == 0 { 3 } else { 1 };
        let own = &self.block.counts[plane];
        let left = match x {
            0 => left.map(|other| other.counts[plane][y * 4 + last]),
            _ => Some(own[y * 4 + x - 1]),
        };
        let above = match y {
            0 => above.map(|other| other.counts[plane][last * 4 + x]),
            _ => Some(own[y * 4 + x - 4]),
        };
        [left, above]
    }

    /// Returns the mean number of levels around a block, which tells the codes.
    fn mean_count(&self, plane: usize, x: usize, y: usize) -> u8 {
        match self.counts(plane, x, y) {
            [Some(left), Some(above)] => (left + above + 1) >> 1,
            [Some(count), None] | [None, Some(count)] => count,
            [None, None] => 0,
        }
    }

    /// Returns whether the blocks to the left of and above one have levels.
    fn coded_around(&self, plane: usize, x: usize, y: usize) -> [bool; 2] {
        let usual = u8::from(self.block.is_intra());
        self.counts(plane, x, y)
            .map(|count| count.unwrap_or(usual) != 0)
    }

    /// Returns whether the macroblocks to the left and above have averages of a
    /// plane.
    fn averages_around(&self, plane: usize) -> [bool; 2] {
        let usual = u8::from(self.block.is_intra());
        self.neighbors()
            .map(|other| other.map_or(usual, |other| other.averages >> plane & 1) != 0)
    }

    /// Writes the kind of a macroblock that is predicted from the picture with
    /// arithmetic codes, after the bit that tells it is no `I_NxN`.
    fn write_whole_kind(&self, cabac: &mut CabacWriter, contexts: [usize; 6]) {
        let [luma, color, more, high, low, _] = contexts;
        let block = &self.block;
        cabac.go_on();
        cabac.bit(luma, block.pattern & 15 != 0);
        let chroma = block.pattern >> 4;
        cabac.bit(color, chroma != 0);
        if chroma != 0 {
            cabac.bit(more, chroma == 2);
        }
        cabac.bit(high, block.modes[0] & 2 != 0);
        cabac.bit(low, block.modes[0] & 1 != 0);
    }

    /// Writes a macroblock that is not skipped with arithmetic codes.
    fn write_arithmetic(&mut self, cabac: &mut CabacWriter, inter: &Inter) {
        let block = self.block;
        let is_inter_slice = !self.shared.list.is_empty();
        let is_whole = block.coding == Coding::Whole;
        if block.coding == Coding::Inter {
            let bits: [bool; 2] = match inter.cut {
                0 => [false, false],
                3 => [false, true],
                1 => [true, true],
                _ => [true, false],
            };
            cabac.bit(14, false);
            cabac.bit(15, bits[0]);
            cabac.bit(if bits[0] { 17 } else { 16 }, bits[1]);
        } else if is_inter_slice {
            cabac.bit(14, true);
            cabac.bit(17, is_whole);
            if is_whole {
                self.write_whole_kind(cabac, [18, 19, 19, 20, 20, 0]);
            }
        } else {
            let context = 3 + self.count_around(|other| other.coding != Coding::Blocks);
            cabac.bit(context, is_whole);
            if is_whole {
                self.write_whole_kind(cabac, [6, 7, 8, 9, 10, 0]);
            }
        }
        let wide_context = 399 + self.count_around(|other| other.is_wide);
        if block.coding == Coding::Blocks {
            if self.shared.is_high {
                cabac.bit(wide_context, block.is_wide);
            }
            for (x, y) in self.mode_places() {
                let expected = self.expected_mode(x, y);
                let mode = block.modes[y * 4 + x];
                cabac.bit(68, mode == expected);
                if mode != expected {
                    let rest = mode - u8::from(mode > expected);
                    for at in 0..3 {
                        cabac.bit(69, rest >> at & 1 != 0);
                    }
                }
            }
        }
        if block.is_intra() {
            let context = 64 + self.count_around(|other| other.color_mode != 0);
            let mode = block.color_mode;
            cabac.bit(context, mode != 0);
            if mode != 0 {
                cabac.bit(67, mode > 1);
                if mode > 1 {
                    cabac.bit(67, mode > 2);
                }
            }
        } else {
            self.write_motion(cabac, inter);
        }
        if !is_whole {
            self.write_pattern(cabac);
            if block.coding == Coding::Inter && block.pattern & 15 != 0 && self.shared.is_high {
                cabac.bit(wide_context, block.is_wide);
            }
        }
        if block.pattern == 0 && !is_whole {
            return;
        }
        cabac.bit(60, false);
        if is_whole {
            let around = self.averages_around(0);
            cabac.block(Block::Averages, &self.levels.averages, Some(around));
        }
        for quarter in 0..4 {
            if block.pattern >> quarter & 1 == 0 {
                continue;
            }
            if block.is_wide {
                cabac.block(Block::Wide, &self.levels.wide[quarter], None);
                continue;
            }
            for number in quarter * 4..quarter * 4 + 4 {
                let (x, y) = (usize::from(COLUMNS[number]), usize::from(ROWS[number]));
                let around = self.coded_around(0, x, y);
                let levels = &self.levels.bright[y * 4 + x];
                match is_whole {
                    true => cabac.block(Block::Rest, &levels[1..], Some(around)),
                    false => cabac.block(Block::Small, levels, Some(around)),
                }
            }
        }
        if block.pattern >> 4 == 0 {
            return;
        }
        for plane in 1..3 {
            let around = self.averages_around(plane);
            let levels = &self.levels.color_averages[plane - 1];
            cabac.block(Block::ColorAverages, levels, Some(around));
        }
        if block.pattern >> 4 != 2 {
            return;
        }
        for plane in 1..3 {
            for number in 0..4 {
                let around = self.coded_around(plane, number % 2, number / 2);
                let levels = &self.levels.color[plane - 1][number];
                cabac.block(Block::ColorRest, &levels[1..], Some(around));
            }
        }
    }

    /// Writes the pictures and vectors of a macroblock with arithmetic codes.
    fn write_motion(&self, cabac: &mut CabacWriter, inter: &Inter) {
        let parts = CUTS[inter.cut];
        if inter.cut == 3 {
            for _ in parts {
                cabac.bit(21, true);
            }
        }
        if self.shared.list.len() > 1 {
            for (&part, &index) in parts.iter().zip(&inter.indexes) {
                let at = cell(part.x as isize, part.y as isize);
                let left = usize::from(self.cells.indexes[at - 1] > 0);
                let mut context = left + 2 * usize::from(self.cells.indexes[at - 8] > 0);
                for bit in 0..=index {
                    cabac.bit(54 + context, bit < index);
                    context = (context >> 2) + 4;
                }
            }
        }
        let width = self.shared.width;
        for (&part, step) in parts.iter().zip(&inter.steps) {
            let (x, y) = (part.x, part.y);
            let left = match x {
                0 if self.x == 0 => [0; 2],
                0 => self.rows.steps[self.at - 1][y * 4 + 3],
                _ => self.rows.steps[self.at][y * 4 + x - 1],
            };
            let above = match y {
                0 if self.y == 0 => [0; 2],
                0 => self.rows.steps[self.at - width][12 + x],
                _ => self.rows.steps[self.at][y * 4 + x - 4],
            };
            for side in 0..2 {
                let around = u32::from(left[side]) + u32::from(above[side]);
                put_difference(cabac, 40 + 7 * side, around, step[side].into());
            }
        }
    }

    /// Writes `coded_block_pattern` with arithmetic codes.
    fn write_pattern(&self, cabac: &mut CabacWriter) {
        let pattern = self.block.pattern;
        let [left, above] = self.neighbors();
        let missing = |other: Option<&Macroblock>, quarter: usize| {
            other.is_some_and(|other| other.pattern >> quarter & 1 == 0)
        };
        for at in 0..4 {
            let left = match at & 1 {
                0 => missing(left, at + 1),
                _ => pattern >> (at - 1) & 1 == 0,
            };
            let above = match at {
                0 | 1 => missing(above, at + 2),
                _ => pattern >> (at - 2) & 1 == 0,
            };
            let context = usize::from(left) + 2 * usize::from(above);
            cabac.bit(73 + context, pattern >> at & 1 != 0);
        }
        let context = |least: u8| {
            let holds =
                |other: Option<&Macroblock>| other.is_some_and(|other| other.pattern >> 4 >= least);
            usize::from(holds(left)) + 2 * usize::from(holds(above))
        };
        let chroma = pattern >> 4;
        cabac.bit(77 + context(1), chroma != 0);
        if chroma != 0 {
            cabac.bit(81 + context(2), chroma == 2);
        }
    }
}

/// Writes one part of by how much a vector differs from what was expected.
/// `around` is the sum of the sizes of those beside it.
fn put_difference(cabac: &mut CabacWriter, first: usize, around: u32, value: i32) {
    let context = match around {
        0..=2 => 0,
        3..=32 => 1,
        _ => 2,
    };
    cabac.bit(first + context, value != 0);
    if value == 0 {
        return;
    }
    let size = value.unsigned_abs();
    let prefix = size.min(9) as usize;
    for step in 1..prefix {
        cabac.bit(first + 2 + step.min(4), true);
    }
    if size < 9 {
        cabac.bit(first + 2 + prefix.min(4), false);
    } else {
        cabac.long_rest(size - 9, 3);
    }
    cabac.even(value < 0);
}
