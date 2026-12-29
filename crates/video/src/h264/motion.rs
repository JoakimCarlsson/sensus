//! Where macroblocks come from in other pictures.

use super::header::Kind;
use super::inter::{self, View};
use super::picture::{Coding, Motion, Pixel, field_bits, field_name, order_of};
use super::slice::{NONE, Slice, Spot, distance};
use super::wide::{fetch, wide};
use crate::{Broken, Layout};

/// The order in which the blocks of four by four are written, by place.
pub(super) const WRITTEN: [u8; 16] = [0, 1, 4, 5, 2, 3, 6, 7, 8, 9, 12, 13, 10, 11, 14, 15];

/// How macroblocks of B slices are cut and which lists their two parts use: 1
/// for the first, 2 for the second and 3 for both.
const BOTH_KINDS: [(Cut, u8, u8); 22] = [
    (Cut::Not, 0, 0),
    (Cut::Not, 1, 1),
    (Cut::Not, 2, 2),
    (Cut::Not, 3, 3),
    (Cut::Across, 1, 1),
    (Cut::Down, 1, 1),
    (Cut::Across, 2, 2),
    (Cut::Down, 2, 2),
    (Cut::Across, 1, 2),
    (Cut::Down, 1, 2),
    (Cut::Across, 2, 1),
    (Cut::Down, 2, 1),
    (Cut::Across, 1, 3),
    (Cut::Down, 1, 3),
    (Cut::Across, 2, 3),
    (Cut::Down, 2, 3),
    (Cut::Across, 3, 1),
    (Cut::Down, 3, 1),
    (Cut::Across, 3, 2),
    (Cut::Down, 3, 2),
    (Cut::Across, 3, 3),
    (Cut::Down, 3, 3),
];

/// How blocks of eight by eight are cut in B slices, and which lists they use.
const SMALL_KINDS: [(Cut, u8); 13] = [
    (Cut::Not, 0),
    (Cut::Not, 1),
    (Cut::Not, 2),
    (Cut::Not, 3),
    (Cut::Across, 1),
    (Cut::Down, 1),
    (Cut::Across, 2),
    (Cut::Down, 2),
    (Cut::Across, 3),
    (Cut::Down, 3),
    (Cut::Both, 1),
    (Cut::Both, 2),
    (Cut::Both, 3),
];

/// How a block is cut into parts that move on their own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// Not at all.
    Not,
    /// Into an upper and a lower half.
    Across,
    /// Into a left and a right half.
    Down,
    /// Into quarters.
    Both,
}

/// A part of a macroblock, in blocks of four by four.
#[derive(Clone, Copy)]
struct Area {
    /// The first column.
    x: usize,
    /// The first row.
    y: usize,
    /// How many columns it has.
    width: usize,
    /// How many rows it has.
    height: usize,
}

impl Area {
    /// Makes a part.
    const fn new(x: usize, y: usize, width: usize, height: usize) -> Area {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    /// Cuts it into parts, of which the first few that are returned count.
    fn cut(self, cut: Cut) -> ([Area; 4], usize) {
        let Area {
            x,
            y,
            width,
            height,
        } = self;
        let (wide, high) = (width / 2, height / 2);
        match cut {
            Cut::Not => ([self; 4], 1),
            Cut::Across => {
                let upper = Area {
                    height: high,
                    ..self
                };
                let lower = Area {
                    y: y + high,
                    ..upper
                };
                ([upper, lower, upper, lower], 2)
            }
            Cut::Down => {
                let left = Area {
                    width: wide,
                    ..self
                };
                let right = Area {
                    x: x + wide,
                    ..left
                };
                ([left, right, left, right], 2)
            }
            Cut::Both => {
                let part = |right: usize, down: usize| {
                    Area::new(x + right * wide, y + down * high, wide, high)
                };
                ([part(0, 0), part(1, 0), part(0, 1), part(1, 1)], 4)
            }
        }
    }
}

/// The whole macroblock.
const WHOLE: Area = Area::new(0, 0, 4, 4);

/// Returns the cell of a block; those before the macroblock are at -1.
#[inline(always)]
fn cell(x: isize, y: isize) -> usize {
    ((y + 1) * 8 + x + 1) as usize
}

/// Which picture a block is predicted from, or a number below 0, and from
/// where.
type Moved = (i8, Motion);

/// What a macroblock that takes over the motion of another picture knows about
/// a block there.
struct Colocated {
    /// The index of the picture it is predicted from, or -1.
    index: i8,
    /// Its motion.
    motion: Motion,
    /// Four times the number of the frame it is predicted from plus the bits of
    /// the fields.
    name: u32,
    /// How rows there relate to those here.
    rows: Rows,
}

/// How the rows of two macroblocks relate.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rows {
    /// They are alike.
    Same,
    /// The other one has those of a frame, and this one those of a field.
    FromFrame,
    /// The other one has those of a field, and this one those of a frame.
    FromField,
}

impl<P: Pixel> Slice<'_, P> {
    /// Returns the motion of a block outside of the macroblock, in the units of
    /// this one.
    #[inline(always)]
    fn outside(&self, list: usize, spot: Spot, x: usize) -> Moved {
        if spot.at == NONE {
            return (-2, [0; 2]);
        }
        let at = spot.at as usize;
        let row = usize::from(spot.row);
        let index = self.map.indexes[at][list][row / 2 * 2 + x / 2];
        if index < 0 {
            return (-1, [0; 2]);
        }
        let motion = self.map.motion[list][at][row * 4 + x];
        if self.is_adaptive {
            return match (self.is_field, self.map.blocks[at].is_field) {
                (true, false) => (index << 1, [motion[0], motion[1] / 2]),
                (false, true) => (index >> 1, [motion[0], motion[1].wrapping_mul(2)]),
                _ => (index, motion),
            };
        }
        (index, motion)
    }

    /// Returns by how much the motion of a block outside of the macroblock
    /// differed from what was expected, and whether its index is above 0.
    #[inline(always)]
    fn step_outside(&self, list: usize, spot: Spot, x: usize) -> ([u8; 2], bool) {
        let Some(other) = self.other(spot.at) else {
            return ([0; 2], false);
        };
        let at = spot.at as usize;
        let row = usize::from(spot.row);
        let quarter = row / 2 * 2 + x / 2;
        let mut step = self.map.steps[list][at][row * 4 + x];
        let mut least = 0;
        if self.is_adaptive {
            match (self.is_field, other.is_field) {
                (true, false) => step[1] /= 2,
                (false, true) => {
                    step[1] = step[1].saturating_mul(2);
                    least = 1;
                }
                _ => {}
            }
        }
        let is_direct = other.direct >> quarter & 1 == 1;
        (
            step,
            !is_direct && self.map.indexes[at][list][quarter] > least,
        )
    }

    /// Looks up the motion around the macroblock.
    fn look_around(&mut self, list: usize) {
        let above = Spot {
            at: self.near.above,
            row: 3,
        };
        for x in 0..4 {
            let at = cell(x as isize, -1);
            let (index, motion) = self.outside(list, above, x);
            self.cells[list].indexes[at] = index;
            self.cells[list].motion[at] = motion;
        }
        for y in 0..4 {
            let at = cell(-1, y as isize);
            let (index, motion) = self.outside(list, self.near.left[y], 3);
            self.cells[list].indexes[at] = index;
            self.cells[list].motion[at] = motion;
        }
        let right = self.outside(
            list,
            Spot {
                at: self.near.right,
                row: 3,
            },
            0,
        );
        self.cells[list].indexes[cell(4, -1)] = right.0;
        self.cells[list].motion[cell(4, -1)] = right.1;
        let corner = self.outside(list, self.near.corners[0], 3);
        self.cells[list].indexes[cell(-1, -1)] = corner.0;
        self.cells[list].motion[cell(-1, -1)] = corner.1;
        if self.is_adaptive {
            for y in 1..4 {
                self.cells[list].corners[y] = self.outside(list, self.near.corners[y], 3);
            }
        }
        if self.set.is_arithmetic {
            for x in 0..4 {
                let at = cell(x as isize, -1);
                let (step, is_later) = self.step_outside(list, above, x);
                self.cells[list].steps[at] = step;
                self.cells[list].is_later[at] = is_later;
            }
            for y in 0..4 {
                let at = cell(-1, y as isize);
                let (step, is_later) = self.step_outside(list, self.near.left[y], 3);
                self.cells[list].steps[at] = step;
                self.cells[list].is_later[at] = is_later;
            }
        }
    }

    /// Returns the motion of the blocks to the left, above and either to the
    /// right of or to the left of that of a part.
    #[inline(always)]
    fn beside(&self, list: usize, area: Area) -> [Moved; 3] {
        let cells = &self.cells[list];
        let look = |at: usize| (cells.indexes[at], cells.motion[at]);
        let (x, y) = (area.x as isize, area.y as isize);
        let end = area.x + area.width;
        let has_right = match area.y {
            0 => true,
            _ => end < 4 && WRITTEN[area.y * 4 - 4 + end] < WRITTEN[area.y * 4 + area.x],
        };
        let mut other = (-2, [0; 2]);
        if has_right {
            other = look(cell(end as isize, y - 1));
        }
        if other.0 == -2 {
            other = match self.is_adaptive && x == 0 && y > 0 {
                true => cells.corners[area.y],
                false => look(cell(x - 1, y - 1)),
            };
        }
        [look(cell(x - 1, y)), look(cell(x, y - 1)), other]
    }

    /// Returns the motion that is expected for a part. `cut` tells how the
    /// macroblock is cut into halves.
    #[inline(always)]
    fn expect(&self, list: usize, area: Area, index: i8, cut: Cut) -> Motion {
        let beside = self.beside(list, area);
        let first = match (cut, area.y, area.x) {
            (Cut::Across, 0, _) => Some(1),
            (Cut::Across, ..) => Some(0),
            (Cut::Down, _, 0) => Some(0),
            (Cut::Down, ..) => Some(2),
            _ => None,
        };
        match first {
            Some(first) if beside[first].0 == index => beside[first].1,
            _ => middle(beside, index),
        }
    }

    /// Sets a part of the cells.
    #[inline(always)]
    fn set_cells(&mut self, list: usize, area: Area, (index, motion): Moved) {
        let cells = &mut self.cells[list];
        for y in area.y..area.y + area.height {
            let from = cell(area.x as isize, y as isize);
            cells.indexes[from..from + area.width].fill(index);
            cells.motion[from..from + area.width].fill(motion);
        }
    }

    /// Keeps the motion in the cells for the blocks that follow.
    fn keep_motion(&mut self) {
        let lists = if self.header.kind == Kind::B { 2 } else { 1 };
        let mut indexes = [[-1; 4]; 2];
        for (list, indexes) in indexes.iter_mut().enumerate().take(lists) {
            let cells = &self.cells[list];
            for (quarter, index) in indexes.iter_mut().enumerate() {
                let (x, y) = (quarter % 2 * 2, quarter / 2 * 2);
                *index = cells.indexes[cell(x as isize, y as isize)];
            }
            let motion = &mut self.map.motion[list][self.at];
            for y in 0..4 {
                let from = cell(0, y as isize);
                motion[y * 4..y * 4 + 4].copy_from_slice(&cells.motion[from..from + 4]);
            }
            if self.set.is_arithmetic {
                let steps = &mut self.map.steps[list][self.at];
                for y in 0..4 {
                    let from = cell(0, y as isize);
                    steps[y * 4..y * 4 + 4].copy_from_slice(&cells.steps[from..from + 4]);
                }
            }
        }
        self.map.indexes[self.at] = indexes;
    }

    /// Finds the motion of a macroblock that is skipped.
    pub fn skip_motion(&mut self) {
        if self.header.kind == Kind::B {
            self.derive_whole();
            return;
        }
        let beside = self.beside_whole(0);
        let is_still = |other: Moved| other.0 == -2 || other == (0, [0; 2]);
        let motion = match is_still(beside[0]) || is_still(beside[1]) {
            true => [0; 2],
            false => middle(beside, 0),
        };
        self.map.indexes[self.at] = [[0; 4], [-1; 4]];
        self.map.motion[0][self.at] = [motion; 16];
    }

    /// Returns the motion of the blocks to the left, above and either to the
    /// right of or to the left of that of the macroblock.
    fn beside_whole(&self, list: usize) -> [Moved; 3] {
        let above = |at: u32, x: usize| self.outside(list, Spot { at, row: 3 }, x);
        let mut other = above(self.near.right, 0);
        if other.0 == -2 {
            other = self.outside(list, self.near.corners[0], 3);
        }
        [
            self.outside(list, self.near.left[0], 3),
            above(self.near.above, 0),
            other,
        ]
    }

    /// Derives the motion of the whole macroblock, and keeps it for the blocks
    /// that follow.
    fn derive_whole(&mut self) {
        self.block.direct = 31;
        if !self.header.is_spatial {
            self.derive_from_picture(15);
            self.keep_motion();
            return;
        }
        let (moved, can_stop) = self.expect_derived([self.beside_whole(0), self.beside_whole(1)]);
        self.map.indexes[self.at] = moved.map(|moved| [moved.0; 4]);
        for (motion, moved) in self.map.motion.iter_mut().zip(moved) {
            motion[self.at] = [moved.1; 16];
        }
        let mut is_mixed = false;
        for (area, (x, y)) in self.derived_parts(15).filter(|_| can_stop) {
            if !self.is_still(x, y) {
                continue;
            }
            is_mixed = true;
            for (motion, _) in self
                .map
                .motion
                .iter_mut()
                .zip(moved)
                .filter(|(_, own)| own.0 == 0)
            {
                for row in motion[self.at]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .skip(area.y)
                    .take(area.height)
                {
                    row[area.x..area.x + area.width].fill([0; 2]);
                }
            }
        }
        self.block.detail = self.derived_detail(is_mixed);
    }

    /// Reads the motion of a macroblock and returns whether any of its parts is
    /// smaller than eight by eight.
    ///
    /// # Errors
    ///
    /// Fails when there is something that cannot be.
    pub fn read_motion(&mut self, number: u8) -> Result<bool, Broken> {
        let is_both = self.header.kind == Kind::B;
        if is_both && number == 0 {
            self.derive_whole();
            return Ok(!self.sequence.is_direct_wide);
        }
        self.look_around(0);
        if is_both {
            self.look_around(1);
        }
        let (cut, first, second) = match (is_both, number) {
            (true, 22) | (false, 3..) => return self.read_quarters(number),
            (true, _) => BOTH_KINDS[usize::from(number)],
            (false, 0) => (Cut::Not, 1, 1),
            (false, 1) => (Cut::Across, 1, 1),
            (false, _) => (Cut::Down, 1, 1),
        };
        self.block.detail = u8::from(cut != Cut::Not);
        let (areas, count) = WHOLE.cut(cut);
        let uses = [first, second];
        let lists = if is_both { 2 } else { 1 };
        for list in 0..lists {
            for (area, uses) in areas.into_iter().zip(uses).take(count) {
                let mut index = -1;
                if uses >> list & 1 == 1 {
                    index = self.read_index(list, area)?;
                }
                self.set_index(list, area, index);
            }
        }
        for list in 0..lists {
            for (area, uses) in areas.into_iter().zip(uses).take(count) {
                if uses >> list & 1 == 1 {
                    let index = self.cells[list].indexes[cell(area.x as isize, area.y as isize)];
                    let expected = self.expect(list, area, index, cut);
                    self.read_step(list, area, (index, expected));
                }
            }
        }
        self.keep_motion();
        Ok(false)
    }

    /// Sets which picture a part is predicted from.
    fn set_index(&mut self, list: usize, area: Area, index: i8) {
        self.set_cells(list, area, (index, [0; 2]));
        let cells = &mut self.cells[list];
        for y in area.y..area.y + area.height {
            let from = cell(area.x as isize, y as isize);
            cells.is_later[from..from + area.width].fill(index > 0);
            cells.steps[from..from + area.width].fill([0; 2]);
        }
    }

    /// Reads the motion of a macroblock whose quarters are cut on their own,
    /// and returns whether any part is smaller than eight by eight.
    ///
    /// # Errors
    ///
    /// Fails when there is something that cannot be.
    fn read_quarters(&mut self, number: u8) -> Result<bool, Broken> {
        let is_both = self.header.kind == Kind::B;
        let mut kinds = [(Cut::Not, 1); 4];
        let mut direct = 0;
        for (quarter, kind) in kinds.iter_mut().enumerate() {
            let number = self.read_small_kind()?;
            *kind = match (is_both, number) {
                (true, _) => *SMALL_KINDS
                    .get(number)
                    .ok_or(Broken("there is no such part"))?,
                (false, 0) => (Cut::Not, 1),
                (false, 1) => (Cut::Across, 1),
                (false, 2) => (Cut::Down, 1),
                (false, 3) => (Cut::Both, 1),
                _ => return Err(Broken("there is no such part")),
            };
            direct |= u8::from(kind.1 == 0) << quarter;
        }
        self.block.direct = direct;
        let is_cut = kinds.iter().any(|kind| kind.0 != Cut::Not);
        let is_small = is_cut || direct != 0 && !self.sequence.is_direct_wide;
        if direct != 0 {
            self.derive(direct);
        }
        self.block.detail = if is_small { 2 } else { 1 };
        let areas = WHOLE.cut(Cut::Both).0;
        let lists = if is_both { 2 } else { 1 };
        for list in 0..lists {
            for (area, kind) in areas.into_iter().zip(kinds) {
                if kind.1 == 0 {
                    continue;
                }
                let mut index = -1;
                if kind.1 >> list & 1 == 1 {
                    index = if number == 4 {
                        0
                    } else {
                        self.read_index(list, area)?
                    };
                }
                self.set_index(list, area, index);
            }
        }
        for list in 0..lists {
            for (area, kind) in areas.into_iter().zip(kinds) {
                if kind.1 >> list & 1 == 0 {
                    continue;
                }
                let index = self.cells[list].indexes[cell(area.x as isize, area.y as isize)];
                let (parts, count) = area.cut(kind.0);
                for part in &parts[..count] {
                    let expected = self.expect(list, *part, index, Cut::Not);
                    self.read_step(list, *part, (index, expected));
                }
            }
        }
        self.keep_motion();
        Ok(is_small)
    }

    /// Reads how a quarter is cut.
    ///
    /// # Errors
    ///
    /// Fails when there is no such way.
    fn read_small_kind(&mut self) -> Result<usize, Broken> {
        if !self.set.is_arithmetic {
            return Ok(self.bits[0].up_to(12)? as usize);
        }
        if self.header.kind != Kind::B {
            return Ok(match self.bit(21) {
                true => 0,
                false if !self.bit(22) => 1,
                false => 3 - usize::from(self.bit(23)),
            });
        }
        if !self.bit(36) {
            return Ok(0);
        }
        if !self.bit(37) {
            return Ok(1 + usize::from(self.bit(39)));
        }
        let mut first = 3;
        if self.bit(38) {
            if self.bit(39) {
                return Ok(11 + usize::from(self.bit(39)));
            }
            first = 7;
        }
        let high = 2 * usize::from(self.bit(39));
        Ok(first + high + usize::from(self.bit(39)))
    }

    /// Reads which picture a part is predicted from.
    ///
    /// # Errors
    ///
    /// Fails when there is no such picture.
    fn read_index(&mut self, list: usize, area: Area) -> Result<i8, Broken> {
        let in_field = self.is_adaptive && self.is_field;
        let count = (self.header.counts[list] as u32) << u32::from(in_field);
        if count == 1 {
            return Ok(0);
        }
        let mut index = 0;
        if self.set.is_arithmetic {
            let at = cell(area.x as isize, area.y as isize);
            let cells = &self.cells[list];
            let left = usize::from(cells.is_later[at - 1]);
            let mut context = left + 2 * usize::from(cells.is_later[at - 8]);
            while self.bit(54 + context) {
                index += 1;
                context = (context >> 2) + 4;
                if index >= 32 {
                    break;
                }
            }
        } else {
            index = self.bits[0].choice(count - 1);
        }
        if index >= count {
            return Err(Broken("a macroblock refers to a picture that is not there"));
        }
        Ok(index as i8)
    }

    /// Reads by how much the motion of a part differs from what is expected and
    /// sets it.
    #[inline(always)]
    fn read_step(&mut self, list: usize, area: Area, (index, expected): Moved) {
        let mut motion = expected;
        if self.set.is_arithmetic {
            let at = cell(area.x as isize, area.y as isize);
            let cells = &self.cells[list];
            let (left, above) = (cells.steps[at - 1], cells.steps[at - 8]);
            let mut step = [0u8; 2];
            for side in 0..2 {
                let around = u32::from(left[side]) + u32::from(above[side]);
                let value = self.read_difference(40 + 7 * side, around);
                motion[side] = motion[side].wrapping_add(value as i16);
                step[side] = value.unsigned_abs().min(100) as u8;
            }
            let cells = &mut self.cells[list];
            for y in area.y..area.y + area.height {
                let from = cell(area.x as isize, y as isize);
                cells.steps[from..from + area.width].fill(step);
            }
        } else {
            for motion in &mut motion {
                *motion = motion.wrapping_add(self.bits[0].signed() as i16);
            }
        }
        self.set_cells(list, area, (index, motion));
    }

    /// Reads a difference whose code is arithmetic. `around` is the sum of
    /// those beside it.
    fn read_difference(&mut self, first: usize, around: u32) -> i32 {
        let context = match around {
            0..=2 => 0,
            3..=32 => 1,
            _ => 2,
        };
        if !self.bit(first + context) {
            return 0;
        }
        let mut size = 1;
        while size < 9 && self.bit(first + 2 + (size as usize).min(4)) {
            size += 1;
        }
        if size == 9 {
            size += self.cabac.long_rest(3);
        }
        if self.cabac.even() { -size } else { size }
    }

    /// Derives the motion of some quarters from what is around the macroblock
    /// or from another picture.
    fn derive(&mut self, quarters: u8) {
        if self.header.is_spatial {
            self.derive_from_around(quarters);
        } else {
            self.derive_from_picture(quarters);
        }
    }

    /// Returns the parts whose motion is derived on its own, each with the
    /// block it is taken from.
    fn derived_parts(&self, quarters: u8) -> impl Iterator<Item = (Area, (usize, usize))> + use<P> {
        let is_wide = self.sequence.is_direct_wide;
        let areas = WHOLE.cut(Cut::Both).0;
        let chosen = (0..4).filter(move |quarter| quarters >> quarter & 1 == 1);
        chosen.flat_map(move |quarter| {
            let area = areas[quarter];
            let (parts, count) = area.cut(if is_wide { Cut::Not } else { Cut::Both });
            parts.into_iter().take(count).map(move |part| {
                let from = match is_wide {
                    true => (part.x / 2 * 3, part.y / 2 * 3),
                    false => (part.x, part.y),
                };
                (part, from)
            })
        })
    }

    /// Returns the motion that is derived from what is around the macroblock for
    /// both lists, and whether blocks may stand still instead.
    fn expect_derived(&self, beside: [[Moved; 3]; 2]) -> ([Moved; 2], bool) {
        let mut moved = beside.map(|beside| {
            let index = beside.iter().map(|other| other.0 as u8).min().unwrap_or(0) as i8;
            match index {
                0.. => (index, middle(beside, index)),
                _ => (-1, [0; 2]),
            }
        });
        if moved[0].0 < 0 && moved[1].0 < 0 {
            moved = [(0, [0; 2]); 2];
        }
        let is_moving = |moved: &Moved| moved.0 == 0 && moved.1 != [0; 2];
        let can_stop = moved.iter().any(is_moving)
            && self.lists[1].first().is_some_and(|source| !source.is_long);
        (moved, can_stop)
    }

    /// Returns whether a block stands still in the first picture of the second
    /// list.
    fn is_still(&self, x: usize, y: usize) -> bool {
        let other = self.colocated(x, y);
        other.index == 0 && other.motion.iter().all(|motion| (-1..=1).contains(motion))
    }

    /// Returns how much motion differs within a macroblock that is derived from
    /// what is around it, given whether some blocks stand still.
    fn derived_detail(&self, is_mixed: bool) -> u8 {
        match (is_mixed, self.sequence.is_direct_wide) {
            (false, _) => 0,
            (true, true) => 1,
            (true, false) => 2,
        }
    }

    /// Derives motion from what is around the macroblock.
    fn derive_from_around(&mut self, quarters: u8) {
        let beside = [self.beside(0, WHOLE), self.beside(1, WHOLE)];
        let (moved, can_stop) = self.expect_derived(beside);
        for (area, (x, y)) in self.derived_parts(quarters) {
            let is_still = can_stop && self.is_still(x, y);
            for (list, mut own) in moved.into_iter().enumerate() {
                if is_still && own.0 == 0 {
                    own.1 = [0; 2];
                }
                self.set_index(list, area, own.0);
                self.set_cells(list, area, own);
            }
        }
        self.forget_later(quarters);
    }

    /// Makes derived indexes not count as ones that were read.
    fn forget_later(&mut self, quarters: u8) {
        for (quarter, area) in WHOLE.cut(Cut::Both).0.into_iter().enumerate() {
            if quarters >> quarter & 1 == 1 {
                for cells in self.cells.iter_mut() {
                    for y in area.y..area.y + 2 {
                        let from = cell(area.x as isize, y as isize);
                        cells.is_later[from..from + 2].fill(false);
                    }
                }
            }
        }
    }

    /// Derives motion from that of another picture.
    fn derive_from_picture(&mut self, quarters: u8) {
        let in_field = self.is_adaptive && self.is_field;
        let is_bottom = self.y & 1 == 1;
        let current = match in_field {
            true => self.order[usize::from(is_bottom)],
            false => order_of(self.order, self.header.part),
        };
        for (area, (x, y)) in self.derived_parts(quarters) {
            let other = self.colocated(x, y);
            let mut index = 0;
            let mut motion = [0; 2];
            if other.index >= 0 {
                index = self.index_of(other.name, other.rows);
                motion = other.motion;
                motion[1] = match other.rows {
                    Rows::Same => motion[1],
                    Rows::FromFrame => motion[1] / 2,
                    Rows::FromField => motion[1].wrapping_mul(2),
                };
            }
            let order = |list: usize, index: usize| {
                let at = index >> u32::from(in_field);
                self.lists[list].get(at).map_or((0, true), |source| {
                    let order = match in_field {
                        true => source.order[field_bits(index, is_bottom) as usize - 1],
                        false => order_of(source.order, source.part),
                    };
                    (order, source.is_long)
                })
            };
            let (first, is_long) = order(0, index);
            let scale = distance(current, first, order(1, 0).0).filter(|_| !is_long);
            let mut moved = [(index as i8, motion), (0, [0; 2])];
            if let Some(scale) = scale {
                for side in 0..2 {
                    let own = ((scale * i32::from(motion[side]) + 128) >> 8) as i16;
                    moved[0].1[side] = own;
                    moved[1].1[side] = own.wrapping_sub(motion[side]);
                }
            }
            for (list, own) in moved.into_iter().enumerate() {
                self.set_index(list, area, own.0);
                self.set_cells(list, area, own);
            }
        }
        self.block.detail = if self.sequence.is_direct_wide { 1 } else { 2 };
        self.forget_later(quarters);
    }

    /// Returns the index of a picture that a macroblock of another picture
    /// refers to, or 0 if it is not there.
    fn index_of(&self, name: u32, rows: Rows) -> usize {
        let find = |holds: &dyn Fn(u32) -> bool| {
            self.lists[0]
                .iter()
                .position(|source| holds(source.name))
                .unwrap_or(0)
        };
        let is_bottom = self.y & 1 == 1;
        if self.header.part.is_field() {
            let name = match rows {
                Rows::FromFrame => name & !3 | u32::from(self.header.part.fields()),
                _ => name,
            };
            return find(&|own| own == name);
        }
        let frame = find(&|own| own >> 2 == name >> 2);
        match (self.is_adaptive && self.is_field, rows) {
            (false, _) => frame,
            (true, Rows::Same) => frame * 2 + usize::from((name & 3 == 2) != is_bottom),
            (true, _) => frame * 2,
        }
    }

    /// Returns what is known about the block at the same place in the first
    /// picture of the second list.
    fn colocated(&self, x: usize, y: usize) -> Colocated {
        let nothing = |rows| Colocated {
            index: -1,
            motion: [0; 2],
            name: 0,
            rows,
        };
        let Some(source) = self.lists[1].first() else {
            return nothing(Rows::Same);
        };
        if let Some(strips) = source.strips {
            let quarter = y / 2 * 2 + x / 2;
            let still = strips.still(self.x, self.y);
            let Some(still) = still.filter(|own| own.indexes[quarter] >= 0) else {
                return nothing(Rows::Same);
            };
            return Colocated {
                index: still.indexes[quarter],
                motion: still.motion[y * 4 + x],
                name: still.names[quarter],
                rows: Rows::Same,
            };
        }
        let picture = source.picture;
        let plane = if self.sequence.is_separate {
            self.header.plane
        } else {
            0
        };
        let Some((whole, map)) = source
            .whole
            .and_then(|own| Some((own, own.maps.get(plane)?)))
        else {
            return nothing(Rows::Same);
        };
        let pair = self.y / 2 * 2;
        let half = self.y & 1;
        let nearest = || {
            let current = order_of(self.order, self.header.part);
            let far = source
                .order
                .map(|order| order.wrapping_sub(current).unsigned_abs());
            usize::from(far[0] >= far[1])
        };
        let is_field_there = |row: usize| {
            picture.is_adaptive
                && map
                    .blocks
                    .get(row * self.width + self.x)
                    .is_some_and(|block| block.is_field)
        };
        let from_frame = (pair + y / 2, 2 * y % 4, Rows::FromFrame);
        let (row, y, rows) = if self.header.part.is_field() {
            if picture.has_fields {
                (pair + usize::from(source.part.fields() == 2), y, Rows::Same)
            } else if is_field_there(pair) {
                (self.y, y, Rows::Same)
            } else {
                from_frame
            }
        } else if picture.has_fields {
            match self.is_adaptive && self.is_field {
                true => (self.y, y, Rows::Same),
                false => (pair + nearest(), 2 * half + y / 2, Rows::FromField),
            }
        } else if self.is_adaptive {
            match (self.is_field, is_field_there(self.y)) {
                (false, true) => (pair + nearest(), 2 * half + y / 2, Rows::FromField),
                (true, false) => from_frame,
                _ => (self.y, y, Rows::Same),
            }
        } else {
            (self.y, y, Rows::Same)
        };
        let at = row * self.width + self.x;
        let (Some(block), Some(indexes)) = (map.blocks.get(at), map.indexes.get(at)) else {
            return nothing(rows);
        };
        let quarter = y / 2 * 2 + x / 2;
        let list = usize::from(indexes[0][quarter] < 0);
        let index = indexes[list][quarter];
        let note = usize::from(block.slice)
            .checked_sub(1)
            .and_then(|at| whole.notes.get(at));
        let Some(note) = note.filter(|_| index >= 0) else {
            return nothing(rows);
        };
        let names = &note.names[list];
        let name = match picture.is_adaptive && block.is_field {
            true => field_name(names[index as usize >> 1], index as usize, row & 1 == 1),
            false => names[index as usize & 31],
        };
        Colocated {
            index,
            motion: map.motion[list][at][y * 4 + x],
            name,
            rows,
        }
    }

    /// Predicts the samples of the macroblock from other pictures.
    pub fn predict_motion(&mut self) {
        let indexes = self.map.indexes[self.at];
        let motion = [self.map.motion[0][self.at], self.map.motion[1][self.at]];
        self.fetch_ahead([indexes[0][0], indexes[1][0]], [motion[0][0], motion[1][0]]);
        if self.block.coding == Coding::Skipped && self.header.kind != Kind::B
            || self.block.detail == 0
        {
            let motion = [motion[0][0], motion[1][0]];
            self.predict_area(WHOLE, [indexes[0][0], indexes[1][0]], motion);
            return;
        }
        let quarter = |at: usize| {
            let from = at / 2 * 8 + at % 2 * 2;
            let own = |list: usize| match indexes[list][at] {
                0.. => [from, from + 1, from + 4, from + 5].map(|at| motion[list][at]),
                _ => [[0; 2]; 4],
            };
            ([indexes[0][at], indexes[1][at]], [own(0), own(1)])
        };
        let quarters = [quarter(0), quarter(1), quarter(2), quarter(3)];
        let is_even = |quarter: &([i8; 2], [[Motion; 4]; 2])| {
            quarter
                .1
                .iter()
                .all(|motion| motion[1..].iter().all(|other| *other == motion[0]))
        };
        let areas = WHOLE.cut(Cut::Both).0;
        if self.block.detail == 1 {
            let part = |at: usize| (quarters[at].0, [quarters[at].1[0][0], quarters[at].1[1][0]]);
            let is_across = quarters[0] == quarters[1] && quarters[2] == quarters[3];
            let is_down = quarters[0] == quarters[2] && quarters[1] == quarters[3];
            let (cut, parts): (_, &[usize]) = match (is_across, is_down) {
                (true, true) => (Cut::Not, &[0]),
                (true, false) => (Cut::Across, &[0, 2]),
                (false, true) => (Cut::Down, &[0, 1]),
                (false, false) => (Cut::Both, &[0, 1, 2, 3]),
            };
            for (area, &at) in WHOLE.cut(cut).0.into_iter().zip(parts) {
                let (indexes, motion) = part(at);
                self.predict_area(area, indexes, motion);
            }
            return;
        }
        for (area, quarter) in areas.into_iter().zip(&quarters) {
            let (indexes, motion) = quarter;
            let own = |at: usize| [motion[0][at], motion[1][at]];
            let is_across = own(0) == own(1) && own(2) == own(3);
            let is_down = own(0) == own(2) && own(1) == own(3);
            let (cut, parts): (_, &[usize]) = match (is_across, is_down) {
                _ if is_even(quarter) => (Cut::Not, &[0]),
                (true, _) => (Cut::Across, &[0, 2]),
                (_, true) => (Cut::Down, &[0, 1]),
                _ => (Cut::Both, &[0, 1, 2, 3]),
            };
            for (area, &at) in area.cut(cut).0.into_iter().zip(parts) {
                self.predict_area(area, *indexes, own(at));
            }
        }
    }

    /// Asks for the samples that the macroblocks further right are likely to be
    /// predicted from and written to.
    fn fetch_ahead(&self, indexes: [i8; 2], motion: [Motion; 2]) {
        /// How far ahead samples are fetched.
        const AHEAD: usize = 64;
        let (column, shift) = (self.x & 3, u32::from(self.is_adaptive && self.is_field));
        for plane in 0..3 {
            let (at, step) = self.place(plane);
            let (rows, part) = if self.is_whole(plane) {
                (column * 4, 2)
            } else {
                (column * 2, 3)
            };
            fetch(&self.canvas.planes[plane], at + rows * step + AHEAD, step);
            for list in 0..2 {
                let source = self.lists[list].get(indexes[list] as usize >> shift);
                let Some(source) = source.filter(|_| indexes[list] >= 0) else {
                    continue;
                };
                let from = &source.planes[plane];
                let [right, down] = motion[list].map(|by| (by >> part) as isize);
                let first = (at + rows * step + AHEAD) as isize;
                let place = first + down * step as isize + right;
                from.fetch(place as usize, step);
            }
        }
    }

    /// Predicts the samples of a part from up to two pictures.
    fn predict_area(&mut self, area: Area, indexes: [i8; 2], motion: [Motion; 2]) {
        let in_field = self.is_adaptive && self.is_field;
        let is_bottom = self.y & 1 == 1;
        let bright = if self.sequence.chroma == Layout::Full {
            3
        } else {
            1
        };
        let (color_width, color_height) = self.sequence.color_size();
        let planes = if color_width == 8 { 3 } else { bright };
        let row = if self.is_field { self.y / 2 } else { self.y };
        let (x, y) = (
            (self.x * 16 + area.x * 4) as i32,
            (row * 16 + area.y * 4) as i32,
        );
        for plane in 0..planes {
            let target = if self.sequence.is_separate {
                self.header.plane
            } else {
                plane
            };
            let is_bright = plane < bright;
            let weights = self.weights(indexes, plane);
            let most = self.most(target);
            let (start, step) = self.place(target);
            let (width, height, down) = match (is_bright, color_height) {
                (true, _) => (area.width * 4, area.height * 4, area.y * 4),
                (false, 8) => (area.width * 2, area.height * 2, area.y * 2),
                _ => (area.width * 2, area.height * 4, area.y * 4),
            };
            let right = if is_bright { area.x * 4 } else { area.x * 2 };
            let size = (width, height);
            let out = &mut self.canvas.planes[target][start + down * step + right..];
            let room = &mut *self.room;
            let mut predict = |list: usize, out: &mut [P], step: usize| {
                let index = indexes[list] as usize;
                let at = index >> u32::from(in_field);
                let Some(source) = self.lists[list].get(at) else {
                    return;
                };
                let mut from: View<P> = source.planes[target];
                let mut is_from_bottom = source.part.fields() == 2;
                if in_field {
                    is_from_bottom = field_bits(index, is_bottom) == 2;
                    from = from.field(is_from_bottom);
                }
                if from.is_empty() {
                    return;
                }
                let by = motion[list].map(i32::from);
                if is_bright {
                    let place = (x * 4 + by[0], y * 4 + by[1]);
                    inter::brightness(out, step, &from, place, size, most, room);
                } else if color_height == 8 {
                    let shift = match (self.is_field, is_bottom, is_from_bottom) {
                        (true, true, false) => 2,
                        (true, false, true) => -2,
                        _ => 0,
                    };
                    let place = (x * 4 + by[0], y * 4 + by[1] + shift);
                    inter::color(out, step, &from, place, size, room);
                } else {
                    let place = (x * 4 + by[0], (y * 4 + by[1]) * 2);
                    inter::color(out, step, &from, place, size, room);
                }
            };
            match (indexes[0] >= 0, indexes[1] >= 0) {
                (true, true) => {
                    let other = &mut self.tile;
                    predict(0, out, step);
                    predict(1, other, 16);
                    match weights {
                        Some((shift, weights)) => {
                            inter::weigh_both(out, step, other, size, shift, weights, most);
                        }
                        None => wide(
                            #[inline(always)]
                            || inter::mean(out, step, other, size),
                        ),
                    }
                }
                (false, false) => {}
                (has_first, _) => {
                    let list = usize::from(!has_first);
                    predict(list, out, step);
                    if let Some((shift, weights)) = weights {
                        inter::weigh(out, step, size, shift, weights[list], most);
                    }
                }
            }
        }
    }
}

/// Returns the motion that is expected from three blocks.
#[inline(always)]
pub(super) fn middle(mut beside: [Moved; 3], index: i8) -> Motion {
    if beside[1].0 == -2 && beside[2].0 == -2 && beside[0].0 != -2 {
        return beside[0].1;
    }
    let mut same = beside.iter().filter(|other| other.0 == index);
    if let (Some(only), None) = (same.next(), same.next()) {
        return only.1;
    }
    std::array::from_fn(|side| {
        beside.sort_unstable_by_key(|other| other.1[side]);
        beside[1].1[side]
    })
}
