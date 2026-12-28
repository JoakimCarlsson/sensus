//! Macroblocks: how they are written and how their samples are put together.

use super::bits::{Bits, Tokens};
use super::cabac::Block;
use super::header::Kind;
use super::intra::{self, Around, HORIZONTAL, MEAN, VERTICAL};
use super::picture::{Coding, Macroblock, Pixel};
use super::sets::small_kind;
use super::slice::{Slice, Spot, color_quantizer};
use super::tables::{
    FIELD, FIELD_WIDE, GRAY_PATTERNS_INTER, GRAY_PATTERNS_INTRA, PATTERNS_INTER, PATTERNS_INTRA,
    REQUANTIZERS, ZIGZAG, ZIGZAG_WIDE,
};
use super::transform::{self, Sum};
use crate::{Broken, Layout};

/// The columns of the blocks of four by four, in the order they are written.
pub(super) const COLUMNS: [u8; 16] = [0, 1, 0, 1, 2, 3, 2, 3, 0, 1, 0, 1, 2, 3, 2, 3];
/// The rows of the blocks of four by four, in the order they are written.
pub(super) const ROWS: [u8; 16] = [0, 0, 1, 1, 0, 0, 1, 1, 2, 2, 3, 3, 2, 2, 3, 3];
/// Weights that leave levels as they are.
const RAW: [i32; 16] = [16; 16];
/// Weights that leave the levels of large blocks as they are.
const WIDE_RAW: [i32; 64] = [64; 64];
/// Where the averages of colour go where there are eight.
const EIGHT: [u8; 8] = [0, 2, 1, 4, 6, 3, 5, 7];
/// What is said when levels are not there.
const WRONG: Broken = Broken("a macroblock is broken");

/// The kinds of macroblocks as they are written.
#[derive(Clone, Copy)]
enum Written {
    /// Predicted from the picture, with the number of how.
    Intra(u8),
    /// Matches one of an SP slice.
    Switch,
    /// Predicted from other pictures, with the number of how.
    Inter(u8),
}

/// Returns whether the block to the right of and above one of four by four is
/// there already, where both are in the same macroblock.
pub(super) fn is_before(x: usize, y: usize) -> bool {
    x & 1 == 0 || x == 1 && y == 2
}

impl<P: Pixel> Slice<'_, P> {
    /// Starts a macroblock.
    fn start_block(&mut self) {
        if self.set.is_arithmetic && self.header.kind.is_inter() {
            self.map.steps[0][self.at] = [[0; 2]; 16];
            self.map.steps[1][self.at] = [[0; 2]; 16];
        }
        self.block = Macroblock {
            slice: self.number,
            is_field: self.is_field,
            quantizer: self.block.quantizer,
            color_quantizers: self.block.color_quantizers,
            ..Macroblock::default()
        };
    }

    /// Reads whether the macroblock is skipped.
    pub fn read_skipped(&mut self) -> bool {
        let context = self.count_around(|other| other.coding != Coding::Skipped);
        let first = if self.header.kind == Kind::B { 24 } else { 11 };
        self.cabac.bit(&mut self.states[first + context])
    }

    /// Returns for how many of the macroblocks to the left and above something
    /// holds.
    fn count_around(&self, holds: impl Fn(&Macroblock) -> bool) -> usize {
        let left = self.other(self.near.left[0].at).is_some_and(&holds);
        let above = self.other(self.near.above).is_some_and(&holds);
        usize::from(left) + usize::from(above)
    }

    /// Decodes a macroblock that is skipped.
    pub fn skip(&mut self) {
        self.start_block();
        self.block.coding = Coding::Skipped;
        self.has_changed = false;
        self.skip_motion();
        self.finish_block();
    }

    /// Decodes a macroblock that is not skipped.
    ///
    /// # Errors
    ///
    /// Fails when there is something that cannot be.
    pub fn decode_block(&mut self) -> Result<(), Broken> {
        self.start_block();
        let mut is_small = false;
        match self.read_kind()? {
            Written::Intra(25) => return self.read_plain(),
            Written::Intra(0) => {
                self.block.coding = Coding::Blocks;
                self.block.is_wide = self.set.has_wide && self.read_wide();
                self.read_modes()?;
            }
            Written::Switch => {
                self.block.coding = Coding::Switch;
                self.read_modes()?;
            }
            Written::Intra(number) => {
                self.block.coding = Coding::Whole;
                self.block.modes = [(number - 1) % 4; 16];
                let bright = if number > 12 { 15 } else { 0 };
                self.block.pattern = bright | ((number - 1) / 4 % 3) << 4;
            }
            Written::Inter(number) => {
                self.block.coding = Coding::Inter;
                is_small = self.read_motion(number)?;
            }
        }
        let is_intra = self.block.is_intra();
        if is_intra {
            self.map.indexes[self.at] = [[-1; 4]; 2];
            if matches!(self.sequence.chroma, Layout::Half | Layout::HalfWide) {
                self.block.color_mode = self.read_color_mode()?;
            }
        }
        if self.block.coding != Coding::Whole {
            self.block.pattern = self.read_pattern()?;
            if !is_intra && !is_small && self.set.has_wide && self.block.pattern & 15 != 0 {
                self.block.is_wide = self.read_wide();
            }
        }
        if self.block.pattern != 0 || self.block.coding == Coding::Whole {
            self.read_quantizer()?;
            self.read_levels()?;
        } else {
            self.has_changed = false;
        }
        self.finish_block();
        Ok(())
    }

    /// Puts the samples of the macroblock together and keeps what is known
    /// about it.
    fn finish_block(&mut self) {
        let is_switching = self.header.kind.is_switching();
        if !self.block.is_intra() {
            self.predict_motion();
            if is_switching {
                self.switch_bright(None);
                self.switch_colors();
            } else {
                self.add_bright();
                self.add_colors();
            }
        } else if self.block.coding == Coding::Switch {
            self.switch_bright(Some(self.around()));
            self.predict_colors(self.around());
            self.switch_colors();
        } else {
            let around = self.around();
            match self.block.coding {
                Coding::Whole => self.predict_whole(around),
                _ => self.predict_blocks(around),
            }
            self.predict_colors(around);
            self.add_colors();
        }
        self.keep_block();
    }

    /// Keeps what is known about the macroblock.
    fn keep_block(&mut self) {
        let counts = &mut self.block.counts[0];
        if self.block.is_wide {
            for at in [0, 2, 8, 10] {
                if counts[at] | counts[at + 1] | counts[at + 4] | counts[at + 5] != 0 {
                    self.block.coded |= 0x33 << at;
                }
            }
        } else {
            for (at, &count) in counts.iter().enumerate() {
                self.block.coded |= u16::from(count != 0) << at;
            }
        }
        self.map.blocks[self.at] = self.block;
    }

    /// Reads how the macroblock is coded.
    ///
    /// # Errors
    ///
    /// Fails when there is no such kind.
    fn read_kind(&mut self) -> Result<Written, Broken> {
        let kind = self.header.kind;
        if !self.set.is_arithmetic {
            let number = self.bits[0].number();
            let inter = match kind {
                Kind::I => 0,
                Kind::SI if number == 0 => return Ok(Written::Switch),
                Kind::SI => 1,
                Kind::P | Kind::SP => 5,
                Kind::B => 23,
            };
            return match number {
                _ if number < inter => Ok(Written::Inter(number as u8)),
                _ if number - inter <= 25 => Ok(Written::Intra((number - inter) as u8)),
                _ => Err(WRONG),
            };
        }
        Ok(match kind {
            Kind::I => self.read_intra_kind(),
            Kind::SI => {
                let context = self.count_around(|other| other.coding != Coding::Switch);
                match self.cabac.bit(&mut self.states[context]) {
                    false => Written::Switch,
                    true => self.read_intra_kind(),
                }
            }
            Kind::P | Kind::SP => {
                if self.bit(14) {
                    return Ok(Written::Intra(self.read_intra_rest(17)));
                }
                Written::Inter(match (self.bit(15), kind) {
                    (false, _) => 3 * u8::from(self.bit(16)),
                    (true, _) => 2 - u8::from(self.bit(17)),
                })
            }
            Kind::B => {
                let context = self.count_around(|other| other.direct & 16 == 0);
                if !self.bit(27 + context) {
                    return Ok(Written::Inter(0));
                }
                if !self.bit(30) {
                    return Ok(Written::Inter(1 + u8::from(self.bit(32))));
                }
                let mut number = u8::from(self.bit(31));
                for _ in 0..3 {
                    number = number * 2 + u8::from(self.bit(32));
                }
                Written::Inter(match number {
                    0..=7 => number + 3,
                    13 => return Ok(Written::Intra(self.read_intra_rest(32))),
                    14 => 11,
                    15 => 22,
                    _ => (number - 8) * 2 + 12 + u8::from(self.bit(32)),
                })
            }
        })
    }

    /// Reads a bit with a context.
    #[inline(always)]
    pub fn bit(&mut self, context: usize) -> bool {
        self.cabac.bit(&mut self.states[context & 1023])
    }

    /// Reads how a macroblock is predicted from the picture, in slices where
    /// all are.
    fn read_intra_kind(&mut self) -> Written {
        let context = 3 + self.count_around(|other| other.coding != Coding::Blocks);
        if !self.bit(context) {
            return Written::Intra(0);
        }
        if self.cabac.is_end() {
            return Written::Intra(25);
        }
        let mut number = 1 + 12 * u8::from(self.bit(6));
        if self.bit(7) {
            number += 4 + 4 * u8::from(self.bit(8));
        }
        number += 2 * u8::from(self.bit(9));
        Written::Intra(number + u8::from(self.bit(10)))
    }

    /// Reads how a macroblock is predicted from the picture, in slices where
    /// not all are.
    fn read_intra_rest(&mut self, first: usize) -> u8 {
        if !self.bit(first) {
            return 0;
        }
        if self.cabac.is_end() {
            return 25;
        }
        let mut number = 1 + 12 * u8::from(self.bit(first + 1));
        if self.bit(first + 2) {
            number += 4 + 4 * u8::from(self.bit(first + 2));
        }
        number += 2 * u8::from(self.bit(first + 3));
        number + u8::from(self.bit(first + 3))
    }

    /// Reads whether the macroblock is transformed in blocks of eight by eight.
    fn read_wide(&mut self) -> bool {
        if !self.set.is_arithmetic {
            return self.bits[0].flag();
        }
        let context = self.count_around(|other| other.is_wide);
        self.bit(399 + context)
    }

    /// Reads how the blocks are predicted from the picture.
    ///
    /// # Errors
    ///
    /// Fails when there is no such way.
    fn read_modes(&mut self) -> Result<(), Broken> {
        let step = if self.block.is_wide { 4 } else { 1 };
        for number in (0..16).step_by(step) {
            let (x, y) = (usize::from(COLUMNS[number]), usize::from(ROWS[number]));
            let left = match x {
                0 => self.mode_of(self.near.left[y], 3),
                _ => Some(self.block.modes[y * 4 + x - 1]),
            };
            let above = match y {
                0 => self.mode_of(
                    Spot {
                        at: self.near.above,
                        row: 3,
                    },
                    x,
                ),
                _ => Some(self.block.modes[y * 4 + x - 4]),
            };
            let expected = match (left, above) {
                (Some(left), Some(above)) => left.min(above),
                _ => MEAN,
            };
            let is_expected = match self.set.is_arithmetic {
                true => self.bit(68),
                false => self.bits[0].flag(),
            };
            let mut mode = expected;
            if !is_expected {
                let rest = match self.set.is_arithmetic {
                    true => (0..3).fold(0, |rest, at| rest | u8::from(self.bit(69)) << at),
                    false => self.bits[0].take(3) as u8,
                };
                mode = rest + u8::from(rest >= expected);
            }
            if mode >= intra::MODES {
                return Err(WRONG);
            }
            for at in match step {
                4 => [0, 1, 4, 5],
                _ => [0; 4],
            } {
                self.block.modes[y * 4 + x + at] = mode;
            }
        }
        Ok(())
    }

    /// Returns how a block in another macroblock is predicted, or nothing if it
    /// must not matter.
    fn mode_of(&self, spot: Spot, x: usize) -> Option<u8> {
        let other = self.other(spot.at)?;
        if !other.is_intra() && self.set.is_constrained {
            return None;
        }
        match other.coding {
            Coding::Blocks | Coding::Switch => Some(other.modes[usize::from(spot.row) * 4 + x]),
            _ => Some(MEAN),
        }
    }

    /// Reads how the colours are predicted from the picture.
    ///
    /// # Errors
    ///
    /// Fails when there is no such way.
    fn read_color_mode(&mut self) -> Result<u8, Broken> {
        if !self.set.is_arithmetic {
            return Ok(self.bits[0].up_to(3)? as u8);
        }
        let context = self.count_around(|other| other.color_mode != 0);
        if !self.bit(64 + context) {
            return Ok(0);
        }
        Ok(match (self.bit(67), 0) {
            (false, _) => 1,
            _ => 2 + u8::from(self.bit(67)),
        })
    }

    /// Reads which blocks have levels.
    ///
    /// # Errors
    ///
    /// Fails when there is no such pattern.
    fn read_pattern(&mut self) -> Result<u8, Broken> {
        let has_color = matches!(self.sequence.chroma, Layout::Half | Layout::HalfWide);
        if !self.set.is_arithmetic {
            let number = self.bits[0].number() as usize;
            let list: &[u8] = match (has_color, self.block.is_intra()) {
                (true, true) => &PATTERNS_INTRA,
                (true, false) => &PATTERNS_INTER,
                (false, true) => &GRAY_PATTERNS_INTRA,
                (false, false) => &GRAY_PATTERNS_INTER,
            };
            return list.get(number).copied().ok_or(WRONG);
        }
        let missing = |spot: Spot, x: u8| {
            let other = self.other(spot.at);
            other.is_some_and(|other| other.pattern >> (spot.row / 2 * 2 + x) & 1 == 0)
        };
        let above = Spot {
            at: self.near.above,
            row: 3,
        };
        let left = [missing(self.near.left[0], 1), missing(self.near.left[2], 1)];
        let above = [missing(above, 0), missing(above, 1)];
        let mut pattern = 0u8;
        for at in 0..4 {
            let left = if at & 1 == 0 {
                left[at / 2]
            } else {
                pattern >> (at - 1) & 1 == 0
            };
            let above = if at < 2 {
                above[at]
            } else {
                pattern >> (at - 2) & 1 == 0
            };
            let context = usize::from(left) + 2 * usize::from(above);
            pattern |= u8::from(self.bit(73 + context)) << at;
        }
        if has_color {
            let context = |least: u8| {
                let holds = |at| {
                    self.other(at)
                        .is_some_and(|other| other.pattern >> 4 >= least)
                };
                usize::from(holds(self.near.left[0].at)) + 2 * usize::from(holds(self.near.above))
            };
            let (first, second) = (context(1), context(2));
            if self.bit(77 + first) {
                pattern |= 16 << u8::from(self.bit(81 + second));
            }
        }
        Ok(pattern)
    }

    /// Reads how much the quantizer changes.
    ///
    /// # Errors
    ///
    /// Fails when it changes too much.
    fn read_quantizer(&mut self) -> Result<(), Broken> {
        let change = if self.set.is_arithmetic {
            let mut number = 0;
            let mut context = 60 + usize::from(self.has_changed);
            while self.bit(context) {
                number += 1;
                context = if number == 1 { 62 } else { 63 };
                if number > 200 {
                    return Err(WRONG);
                }
            }
            if number & 1 == 1 {
                (number + 1) / 2
            } else {
                -(number / 2)
            }
        } else {
            self.bits[0].signed()
        };
        let more = 6 * (i32::from(self.sequence.depth) - 8);
        self.has_changed = change != 0;
        if change != 0 {
            if !(-52 - more..=52 + more).contains(&change) {
                return Err(WRONG);
            }
            let range = 52 + more;
            self.set_quantizer((self.quantizer + change + more).rem_euclid(range) - more);
        }
        Ok(())
    }

    /// Reads samples that are written as they are.
    ///
    /// # Errors
    ///
    /// Fails when they are cut off.
    fn read_plain(&mut self) -> Result<(), Broken> {
        self.block.coding = Coding::Plain;
        self.block.pattern = 0x2f;
        self.block.averages = 7;
        self.block.counts = [[16; 16]; 3];
        self.block.coded = 0xffff;
        self.map.indexes[self.at] = [[-1; 4]; 2];
        self.has_changed = false;
        let color = self.sequence.color_size();
        let depths = [self.sequence.depth, self.sequence.color_depth].map(usize::from);
        let size = 256 * depths[0] + 2 * color.0 * color.1 * depths[1];
        let data = match self.set.is_arithmetic {
            true => self.cabac.rest(),
            false => {
                self.bits[0].align();
                self.bits[0].rest()
            }
        };
        let Some((data, rest)) = data.split_at_checked(size.div_ceil(8)) else {
            return Err(Broken("samples are cut off"));
        };
        let mut bits = Bits::new(data);
        let planes = if color.0 == 0 { 1 } else { 3 };
        for plane in 0..planes {
            let (width, height) = if plane == 0 { (16, 16) } else { color };
            let depth = depths[usize::from(plane > 0)] as u32;
            let plane = if plane == 0 {
                self.bright_plane()
            } else {
                plane
            };
            let (at, step) = self.place(plane);
            for y in 0..height {
                for sample in &mut self.canvas.planes[plane][at + y * step..][..width] {
                    *sample = P::narrow(bits.take(depth) as i32);
                }
            }
        }
        match self.set.is_arithmetic {
            true => self.cabac.restart(rest),
            false => self.bits[0].skip(size.next_multiple_of(8) as u32),
        }
        let quantizer = self.quantizer;
        self.block.quantizer = 0;
        for plane in 0..2 {
            let more = 6 * (i32::from(self.sequence.color_depth) - 8);
            let own = color_quantizer(0, self.set.color_offsets[plane], more);
            self.block.color_quantizers[plane] = own as i8;
        }
        self.map.blocks[self.at] = self.block;
        self.set_quantizer(quantizer);
        Ok(())
    }

    /// Reads all levels.
    ///
    /// # Errors
    ///
    /// Fails when there is no such code.
    fn read_levels(&mut self) -> Result<(), Broken> {
        let part = match (self.is_split, self.block.is_intra()) {
            (false, _) => 0,
            (true, true) => 1,
            (true, false) => 2,
        };
        if !self.has_part[part] {
            self.block.pattern = 0;
            return Ok(());
        }
        self.read_bright_levels(0, part)?;
        match self.sequence.chroma {
            Layout::Gray => {}
            Layout::Full => {
                self.read_bright_levels(1, part)?;
                self.read_bright_levels(2, part)?;
            }
            Layout::Half => self.read_color_levels::<4>(part)?,
            Layout::HalfWide => self.read_color_levels::<8>(part)?,
        }
        if self.bits[part].is_over() {
            return Err(Broken("levels are cut off"));
        }
        Ok(())
    }

    /// Returns whether the levels are kept as they are written.
    fn is_raw(&self) -> bool {
        let is_switched = match self.block.coding {
            Coding::Inter => self.header.kind == Kind::SP,
            coding => coding == Coding::Switch,
        };
        self.is_lossless || is_switched
    }

    /// Returns which codes tell how many levels a block has.
    #[inline(always)]
    fn tokens(&self, plane: usize, x: usize, y: usize) -> Tokens {
        Tokens::Around(match self.counts(plane, x, y) {
            [Some(left), Some(above)] => (left + above + 1) >> 1,
            [Some(count), None] | [None, Some(count)] => count,
            [None, None] => 0,
        })
    }

    /// Returns whether the blocks to the left and above have levels, or what to
    /// take for it.
    #[inline(always)]
    fn coded_around(&self, plane: usize, x: usize, y: usize) -> [bool; 2] {
        let usual = u8::from(self.block.is_intra());
        self.counts(plane, x, y)
            .map(|count| count.unwrap_or(usual) != 0)
    }

    /// Returns whether the macroblocks to the left and above have averages of a
    /// plane, or what to take for it.
    fn averages_around(&self, plane: usize) -> [bool; 2] {
        [self.near.left[0].at, self.near.above].map(|at| match self.other(at) {
            Some(other) => other.averages >> plane & 1 == 1,
            None => self.block.is_intra(),
        })
    }

    /// Reads the levels of a plane that is coded like brightness.
    ///
    /// # Errors
    ///
    /// Fails when there is no such code.
    fn read_bright_levels(&mut self, plane: usize, part: usize) -> Result<(), Broken> {
        let is_raw = self.is_raw();
        let is_inter = !self.block.is_intra();
        let own = if self.sequence.is_separate {
            self.header.plane
        } else {
            plane
        };
        let quantizer = self.levels_at[plane];
        let scan = if self.is_field { &FIELD } else { &ZIGZAG };
        let scales = self.scales;
        let scale = match is_raw {
            true => &RAW,
            false => &scales.small[own + 3 * usize::from(is_inter)][quantizer],
        };
        let is_whole = self.block.coding == Coding::Whole;
        let is_arithmetic = self.set.is_arithmetic;
        if is_whole {
            let averages = &mut self.averages[plane];
            averages.fill(0);
            if is_arithmetic {
                let around = self.averages_around(plane);
                let kind = Block::Averages.of(plane);
                if self.read_coded(kind, around) {
                    let averages = &mut self.averages[plane];
                    self.block.averages |= 1 << plane;
                    let put = |place: usize, level| averages[usize::from(scan[place])] = level;
                    self.cabac
                        .levels(&mut self.states, kind, 16, self.is_field, put);
                }
            } else {
                let tokens = self.tokens(plane, 0, 0);
                let averages = &mut self.averages[plane];
                let put = |place: usize, level| averages[usize::from(scan[place])] = level;
                self.bits[part].levels(tokens, 16, put)?;
            }
            self.spread_averages(plane, scale[0]);
        }
        for quarter in 0..4 {
            if self.block.pattern >> quarter & 1 == 0 {
                continue;
            }
            if self.block.is_wide && is_arithmetic {
                let list = 2 * own + usize::from(is_inter);
                let scale = if is_raw {
                    &WIDE_RAW
                } else {
                    &scales.wide[list][quantizer]
                };
                self.read_wide_block(plane, quarter, scale);
                continue;
            }
            for small in 0..4 {
                let number = quarter * 4 + small;
                let (x, y) = (usize::from(COLUMNS[number]), usize::from(ROWS[number]));
                let at = y * 4 + x;
                let count = if self.block.is_wide {
                    let list = 2 * own + usize::from(is_inter);
                    let scale = if is_raw {
                        &WIDE_RAW
                    } else {
                        &scales.wide[list][quantizer]
                    };
                    let scan = if self.is_field {
                        &FIELD_WIDE
                    } else {
                        &ZIGZAG_WIDE
                    };
                    let tokens = self.tokens(plane, x, y);
                    let levels = &mut self.levels[plane][quarter * 64..][..64];
                    self.bits[part].levels(tokens, 16, |place, level| {
                        let to = usize::from(scan[(place * 4 + small) & 63]);
                        let level = level.wrapping_mul(scale[to]).wrapping_add(32) >> 6;
                        levels[to] = P::level(level);
                    })?
                } else {
                    let first = usize::from(is_whole);
                    let around = match is_arithmetic {
                        true => self.coded_around(plane, x, y),
                        false => [false; 2],
                    };
                    let tokens = match is_arithmetic {
                        true => Tokens::Four,
                        false => self.tokens(plane, x, y),
                    };
                    let kind = if is_whole { Block::Rest } else { Block::Small }.of(plane);
                    if is_arithmetic && !self.read_coded(kind, around) {
                        continue;
                    }
                    let levels = &mut self.levels[plane][at * 16..][..16];
                    let put = |place: usize, level: i32| {
                        let to = usize::from(scan[(place + first) & 15]);
                        let level = level.wrapping_mul(scale[to]).wrapping_add(8) >> 4;
                        levels[to] = P::level(level);
                    };
                    let (cabac, states) = (&mut self.cabac, &mut self.states);
                    match (is_arithmetic, is_whole) {
                        (true, false) => cabac.levels(states, kind, 16, self.is_field, put),
                        (true, true) => cabac.levels(states, kind, 15, self.is_field, put),
                        (false, _) => self.bits[part].levels(tokens, 16 - first, put)?,
                    }
                };
                self.block.counts[plane][at] = count as u8;
            }
        }
        Ok(())
    }

    /// Reads the levels of a block of eight by eight whose codes are
    /// arithmetic.
    fn read_wide_block(&mut self, plane: usize, quarter: usize, scale: &[i32; 64]) {
        let kind = Block::Wide.of(plane);
        let (x, y) = (quarter % 2 * 2, quarter / 2 * 2);
        if self.sequence.chroma == Layout::Full {
            let mut around = self.coded_around(plane, x, y);
            let is_narrow = |at: u32| {
                self.other(at)
                    .is_some_and(|other| !other.is_wide && other.coding != Coding::Plain)
            };
            around[0] &= x > 0 || !is_narrow(self.near.left[y].at);
            around[1] &= y > 0 || !is_narrow(self.near.above);
            if !self.read_coded(kind, around) {
                return;
            }
        }
        let scan = if self.is_field {
            &FIELD_WIDE
        } else {
            &ZIGZAG_WIDE
        };
        let levels = &mut self.levels[plane][quarter * 64..][..64];
        let put = |place: usize, level: i32| {
            let to = usize::from(scan[place & 63]);
            levels[to] = P::level(level.wrapping_mul(scale[to]).wrapping_add(32) >> 6);
        };
        let count = self
            .cabac
            .levels(&mut self.states, kind, 64, self.is_field, put);
        for at in [0, 1, 4, 5] {
            self.block.counts[plane][y * 4 + x + at] = count.min(16) as u8;
        }
    }

    /// Transforms the averages of a plane and puts them into its blocks.
    fn spread_averages(&mut self, plane: usize, scale: i32) {
        let averages = &mut self.averages[plane];
        if averages.iter().all(|&level| level == 0) {
            return;
        }
        if !self.is_lossless {
            transform::averages(averages);
            for level in averages.iter_mut() {
                *level = level.wrapping_mul(scale).wrapping_add(32) >> 6;
            }
        }
        for (block, &level) in self.levels[plane]
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .zip(averages.iter())
        {
            block[0] = P::level(level);
        }
    }

    /// Reads the levels of the colours, each of which has `COUNT` blocks.
    ///
    /// # Errors
    ///
    /// Fails when there is no such code.
    fn read_color_levels<const COUNT: usize>(&mut self, part: usize) -> Result<(), Broken> {
        if self.block.pattern >> 4 == 0 {
            return Ok(());
        }
        let is_raw = self.is_raw();
        let list = 3 * usize::from(!self.block.is_intra());
        let is_arithmetic = self.set.is_arithmetic;
        let scales = self.scales;
        for plane in 1..3 {
            let mut averages = [0; COUNT];
            let mut put = |place: usize, level| {
                let to = if COUNT == 4 {
                    place & 3
                } else {
                    usize::from(EIGHT[place & 7])
                };
                averages[to] = level;
            };
            if is_arithmetic {
                let around = self.averages_around(plane);
                if self.read_coded(Block::ColorAverages, around) {
                    self.block.averages |= 1 << plane;
                    let (cabac, states) = (&mut self.cabac, &mut self.states);
                    let kind = Block::ColorAverages;
                    match COUNT {
                        4 => cabac.levels(states, kind, 4, self.is_field, &mut put),
                        _ => cabac.levels(states, kind, 8, self.is_field, &mut put),
                    };
                }
            } else {
                let tokens = if COUNT == 4 {
                    Tokens::Four
                } else {
                    Tokens::Eight
                };
                self.bits[part].levels(tokens, COUNT, &mut put)?;
            }
            if !is_raw {
                let quantizer = self.levels_at[plane];
                let scales = &scales.small[plane + list];
                color_averages(&mut averages, quantizer, |at| scales[at][0]);
            }
            for (at, level) in averages.into_iter().enumerate() {
                self.levels[plane][(at / 2 * 4 + at % 2) * 16] = P::level(level);
            }
        }
        if self.block.pattern >> 4 != 2 {
            return Ok(());
        }
        let scan = if self.is_field { &FIELD } else { &ZIGZAG };
        for plane in 1..3 {
            let scale = match is_raw {
                true => &RAW,
                false => &scales.small[plane + list][self.levels_at[plane]],
            };
            for number in 0..COUNT {
                let (x, y) = (number % 2, number / 2);
                let at = y * 4 + x;
                let kind = Block::ColorRest;
                let mut tokens = Tokens::Four;
                if is_arithmetic {
                    let around = self.coded_around(plane, x, y);
                    if !self.read_coded(kind, around) {
                        continue;
                    }
                } else {
                    tokens = self.tokens(plane, x, y);
                }
                let levels = &mut self.levels[plane][at * 16..][..16];
                let put = |place: usize, level: i32| {
                    let to = usize::from(scan[(place + 1) & 15]);
                    let level = level.wrapping_mul(scale[to]).wrapping_add(8) >> 4;
                    levels[to] = P::level(level);
                };
                let count = match is_arithmetic {
                    true => self
                        .cabac
                        .levels(&mut self.states, kind, 15, self.is_field, put),
                    false => self.bits[part].levels(tokens, 15, put)?,
                };
                self.block.counts[plane][at] = count as u8;
            }
        }
        Ok(())
    }

    /// Returns how many planes are coded like brightness.
    fn bright_planes(&self) -> usize {
        if self.sequence.chroma == Layout::Full {
            3
        } else {
            1
        }
    }

    /// Returns the plane of the picture that one of the planes that are coded
    /// like brightness is.
    fn target(&self, plane: usize) -> usize {
        if self.sequence.is_separate {
            self.header.plane
        } else {
            plane
        }
    }

    /// Predicts blocks from the picture and adds their levels one by one.
    fn predict_blocks(&mut self, around: Around) {
        for plane in 0..self.bright_planes() {
            let target = self.target(plane);
            let (at, step) = self.place(target);
            let (most, depth) = (self.most(target), self.depth(target));
            let samples = &mut self.canvas.planes[target][..];
            if self.block.is_wide {
                for quarter in 0..4 {
                    let (x, y) = (quarter % 2, quarter / 2);
                    let at = at + y * 8 * step + x * 8;
                    let mode = self.block.modes[y * 8 + x * 2];
                    let own = Around {
                        left: [x > 0 || around.left[y]; 2],
                        above: y > 0 || around.above,
                        corner: match (x, y) {
                            (0, 0) => around.corner,
                            (0, _) => around.left[0],
                            (_, 0) => around.above,
                            _ => true,
                        },
                        right: [around.above, around.right, true, false][quarter],
                    };
                    let mut block = intra::Block {
                        plane: samples,
                        at,
                        step,
                        depth,
                    };
                    block.wide(mode, own);
                    if self.block.pattern >> quarter & 1 == 0 {
                        continue;
                    }
                    let levels = &mut self.levels[plane][quarter * 64..][..64];
                    if self.is_lossless {
                        let sum = sum_of(mode);
                        transform::add_plain(&mut samples[at..], step, levels, 8, sum, most);
                    } else {
                        transform::add_wide(&mut samples[at..], step, levels, most);
                    }
                }
                continue;
            }
            for number in 0..16 {
                let (x, y) = (usize::from(COLUMNS[number]), usize::from(ROWS[number]));
                let at = at + y * 4 * step + x * 4;
                let mode = self.block.modes[y * 4 + x];
                let own = Around {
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
                };
                intra::Block {
                    plane: samples,
                    at,
                    step,
                    depth,
                }
                .small(mode, own);
                if self.block.counts[plane][y * 4 + x] == 0 {
                    continue;
                }
                let levels = &mut self.levels[plane][(y * 4 + x) * 16..][..16];
                if self.is_lossless {
                    let sum = sum_of(mode);
                    transform::add_plain(&mut samples[at..], step, levels, 4, sum, most);
                } else {
                    transform::add_small(&mut samples[at..], step, levels, most);
                }
            }
        }
    }

    /// Predicts the whole macroblock from the picture and adds its levels.
    fn predict_whole(&mut self, around: Around) {
        let mode = self.block.modes[0];
        for plane in 0..self.bright_planes() {
            let target = self.target(plane);
            let (at, step) = self.place(target);
            let depth = self.depth(target);
            let samples = &mut self.canvas.planes[target][..];
            intra::Block {
                plane: samples,
                at,
                step,
                depth,
            }
            .whole(mode, around);
            if self.is_lossless && mode <= HORIZONTAL {
                let has_edge = if mode == VERTICAL {
                    around.above
                } else {
                    around.left[0]
                };
                self.add_chain(plane, 4, 4, mode == VERTICAL, has_edge);
            }
        }
        self.add_bright();
    }

    /// Adds levels without loss to what comes before each sample.
    fn add_chain(
        &mut self,
        plane: usize,
        width: usize,
        height: usize,
        is_down: bool,
        has_edge: bool,
    ) {
        if !has_edge {
            return;
        }
        let target = if width == 4 {
            self.target(plane)
        } else {
            plane
        };
        let (at, step) = self.place(target);
        let most = self.most(target);
        let back = if is_down { step } else { 1 };
        let samples = &mut self.canvas.planes[target][..];
        for y in 0..height {
            for x in 0..width {
                let levels = &mut self.levels[plane][(y * 4 + x) * 16..][..16];
                let at = at + y * 4 * step + x * 4;
                transform::add_chained(samples, at, step, back, levels, most);
            }
        }
    }

    /// Adds the levels of the planes that are coded like brightness.
    fn add_bright(&mut self) {
        let is_whole = self.block.coding == Coding::Whole;
        if self.block.pattern & 15 == 0 && !is_whole {
            return;
        }
        let zero = P::Level::default();
        for plane in 0..self.bright_planes() {
            let target = self.target(plane);
            let (at, step) = self.place(target);
            let most = self.most(target);
            let samples = &mut self.canvas.planes[target][..];
            if self.block.is_wide {
                for quarter in 0..4 {
                    let (x, y) = (quarter % 2, quarter / 2);
                    let counts = &self.block.counts[plane][y * 8 + x * 2..];
                    if counts[0] | counts[1] | counts[4] | counts[5] == 0 {
                        continue;
                    }
                    let out = &mut samples[at + y * 8 * step + x * 8..];
                    let levels = &mut self.levels[plane][quarter * 64..][..64];
                    if self.is_lossless {
                        transform::add_plain(out, step, levels, 8, Sum::None, most);
                    } else {
                        transform::add_wide(out, step, levels, most);
                    }
                }
                continue;
            }
            for block in 0..16 {
                let levels = &mut self.levels[plane][block * 16..][..16];
                if self.block.counts[plane][block] == 0 && (!is_whole || levels[0] == zero) {
                    continue;
                }
                let out = &mut samples[at + block / 4 * 4 * step + block % 4 * 4..];
                if self.is_lossless {
                    transform::add_plain(out, step, levels, 4, Sum::None, most);
                } else {
                    transform::add_small(out, step, levels, most);
                }
            }
        }
    }

    /// Predicts the colours from the picture where they have fewer samples than
    /// brightness.
    fn predict_colors(&mut self, around: Around) {
        let (width, height) = self.sequence.color_size();
        if width != 8 {
            return;
        }
        let mode = self.block.color_mode;
        for plane in 1..3 {
            let (at, step) = self.place(plane);
            let depth = self.depth(plane);
            let samples = &mut self.canvas.planes[plane][..];
            intra::Block {
                plane: samples,
                at,
                step,
                depth,
            }
            .color(mode, around, height);
            if self.is_lossless && matches!(mode, 1 | 2) && self.block.pattern >> 4 != 0 {
                let has_edge = if mode == 2 {
                    around.above
                } else {
                    around.left == [true; 2]
                };
                self.add_chain(plane, 2, height / 4, mode == 2, has_edge);
            }
        }
    }

    /// Adds the levels of the colours where they have fewer samples than
    /// brightness.
    fn add_colors(&mut self) {
        let (width, height) = self.sequence.color_size();
        if width != 8 || self.block.pattern >> 4 == 0 {
            return;
        }
        let zero = P::Level::default();
        for plane in 1..3 {
            let (at, step) = self.place(plane);
            let most = self.most(plane);
            let samples = &mut self.canvas.planes[plane][..];
            for number in 0..height / 2 {
                let (x, y) = (number % 2, number / 2);
                let block = y * 4 + x;
                let levels = &mut self.levels[plane][block * 16..][..16];
                if self.block.counts[plane][block] == 0 && levels[0] == zero {
                    continue;
                }
                let out = &mut samples[at + y * 4 * step + x * 4..];
                if self.is_lossless {
                    transform::add_plain(out, step, levels, 4, Sum::None, most);
                } else {
                    transform::add_small(out, step, levels, most);
                }
            }
        }
    }

    /// Returns samples of a block as numbers that are transformed.
    fn transformed(&self, plane: usize, at: usize, step: usize) -> [i32; 16] {
        let samples = &self.canvas.planes[plane];
        transform::forward(std::array::from_fn(|i| {
            samples[at + i / 4 * step + i % 4].wide()
        }))
    }

    /// Quantizes the brightness of a macroblock again after it was predicted,
    /// so that it does not depend on from what. With `around` its blocks are
    /// predicted one by one from the picture first.
    fn switch_bright(&mut self, around: Option<Around>) {
        let (at, step) = self.place(0);
        let (most, depth) = (self.most(0), self.depth(0));
        let own = self.header.switch_quantizer as usize;
        let is_switch = self.header.is_switch || around.is_some();
        let list = 3 * usize::from(around.is_none());
        let scales = self.scales;
        let scale = &scales.small[list][self.levels_at[0]];
        let own_scale = &scales.small[list][own];
        for number in 0..16 {
            let (x, y) = (usize::from(COLUMNS[number]), usize::from(ROWS[number]));
            let block = y * 4 + x;
            let at = at + y * 4 * step + x * 4;
            if let Some(around) = around {
                let own = Around {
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
                };
                let plane = &mut self.canvas.planes[0][..];
                let mode = self.block.modes[block];
                intra::Block {
                    plane,
                    at,
                    step,
                    depth,
                }
                .small(mode, own);
            }
            let expected = self.transformed(0, at, step);
            let levels = &mut self.levels[0][block * 16..][..16];
            for (place, (level, expected)) in levels.iter_mut().zip(expected).enumerate() {
                let raw = P::number(*level);
                let sum = switched(raw, expected, is_switch, scale[place], own, place);
                *level = P::level(sum.wrapping_mul(own_scale[place]).wrapping_add(8) >> 4);
            }
            let out = &mut self.canvas.planes[0][at..];
            for row in out.chunks_mut(step).take(4) {
                row[..4].fill(P::default());
            }
            transform::add_small(out, step, levels, most);
        }
    }

    /// Quantizes the colours of a macroblock again after they were predicted.
    fn switch_colors(&mut self) {
        if self.sequence.chroma != Layout::Half {
            return;
        }
        let is_switch = self.header.is_switch || self.block.is_intra();
        let list = 3 * usize::from(!self.block.is_intra());
        let scales = self.scales;
        for plane in 1..3 {
            let (at, step) = self.place(plane);
            let most = self.most(plane);
            let offset = self.set.color_offsets[plane - 1];
            let own = color_quantizer(self.header.switch_quantizer, offset, 0) as usize;
            let scale = &scales.small[plane + list][self.levels_at[plane]];
            let own_scale = &scales.small[plane + list][own];
            let blocks = [0, 1, 4, 5];
            let places = blocks.map(|block| at + block / 4 * 4 * step + block % 4 * 4);
            let expected = places.map(|at| self.transformed(plane, at, step));
            let averages = transform::four_averages(expected.map(|block| block[0]));
            let mut sums = [0; 4];
            for ((sum, expected), block) in sums.iter_mut().zip(averages).zip(blocks) {
                let raw = P::number(self.levels[plane][block * 16]);
                *sum = match is_switch {
                    true => requantize(expected, own, 0, 1) + raw,
                    false => {
                        let level = raw.wrapping_mul(scale[0]).wrapping_mul(16) >> 9;
                        requantize(expected.wrapping_add(level), own, 0, 1)
                    }
                };
            }
            let averages = transform::four_averages(sums);
            for (number, block) in blocks.into_iter().enumerate() {
                let levels = &mut self.levels[plane][block * 16..][..16];
                for place in 1..16 {
                    let raw = P::number(levels[place]);
                    let expected = expected[number][place];
                    let sum = switched(raw, expected, is_switch, scale[place], own, place);
                    let level = sum.wrapping_mul(own_scale[place]).wrapping_add(8) >> 4;
                    levels[place] = P::level(level);
                }
                levels[0] = P::level(averages[number].wrapping_mul(own_scale[0]) >> 5);
                let out = &mut self.canvas.planes[plane][places[number]..];
                for row in out.chunks_mut(step).take(4) {
                    row[..4].fill(P::default());
                }
                transform::add_small(out, step, levels, most);
            }
        }
    }
}

/// Returns a level quantized again together with what was expected.
fn switched(
    raw: i32,
    expected: i32,
    is_switch: bool,
    scale: i32,
    quantizer: usize,
    place: usize,
) -> i32 {
    let kind = small_kind(place);
    if is_switch {
        return requantize(expected, quantizer, kind, 0) + raw;
    }
    let factor = [16, 25, 20][kind];
    let level = raw.wrapping_mul(scale).wrapping_mul(factor) >> 10;
    requantize(expected.wrapping_add(level), quantizer, kind, 0)
}

/// Quantizes a transformed number.
fn requantize(value: i32, quantizer: usize, kind: usize, more: usize) -> i32 {
    let factor = i64::from(REQUANTIZERS[quantizer % 6][kind]);
    let shift = 15 + more + quantizer / 6;
    let size = ((i64::from(value).abs() * factor + (1 << (shift - 1))) >> shift) as i32;
    if value < 0 { -size } else { size }
}

/// Returns how levels that are written without loss are added up.
fn sum_of(mode: u8) -> Sum {
    match mode {
        VERTICAL => Sum::Down,
        HORIZONTAL => Sum::Right,
        _ => Sum::None,
    }
}

/// Transforms and scales the averages of a colour. `scale` tells what averages
/// are multiplied with for a quantizer.
pub(super) fn color_averages<const COUNT: usize>(
    averages: &mut [i32; COUNT],
    quantizer: usize,
    scale: impl Fn(usize) -> i32,
) {
    if averages.iter().all(|&level| level == 0) {
        return;
    }
    if let Ok(four) = <[i32; 4]>::try_from(&averages[..]) {
        let factor = scale(quantizer);
        for (out, level) in averages.iter_mut().zip(transform::four_averages(four)) {
            *out = level.wrapping_mul(factor) >> 5;
        }
    } else if let Ok(eight) = <[i32; 8]>::try_from(&averages[..]) {
        let factor = scale(quantizer + 3);
        for (out, level) in averages.iter_mut().zip(transform::eight_averages(eight)) {
            *out = level.wrapping_mul(factor).wrapping_add(32) >> 6;
        }
    }
}
