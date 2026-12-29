//! Finds likely motion of a block from its neighbours and from other frames.

use super::area::Area;
use super::block::{Bounds, Cell, Frame, GLOBAL_GLOBAL, ITSELF, NOTHING, is_global, is_new};
use super::header::{ALTERNATE, ALTERNATE_2, BACKWARD, GOLDEN, Header, LAST, Sequence, WarpKind};
use super::inter::Warp;
use super::shape::Shape;
use super::store::{Motion, Stored};
use crate::Broken;

/// The largest distance of frames that counts.
const FARTHEST: i32 = 31;

/// Divides by a power of two and rounds, halves away from zero.
fn round_signed(value: i64, shift: u32) -> i64 {
    let half = 1 << shift >> 1;
    if value < 0 {
        -((half - value) >> shift)
    } else {
        (value + half) >> shift
    }
}

impl Motion {
    /// Makes motion of numbers that may be too large.
    fn new(down: i64, right: i64) -> Motion {
        let fit = |value: i64| value.clamp(-(1 << 15) + 1, (1 << 15) - 1) as i16;
        Motion {
            down: fit(down),
            right: fit(right),
        }
    }

    /// Returns the motion in the opposite direction.
    fn turned(self) -> Motion {
        Motion {
            down: -self.down,
            right: -self.right,
        }
    }

    /// Returns the part of motion over `from` frames that belongs to `to`
    /// frames.
    fn projected(self, to: i32, from: i32) -> Motion {
        const PARTS: [i64; 32] = [
            0, 16384, 8192, 5461, 4096, 3276, 2730, 2340, 2048, 1820, 1638, 1489, 1365, 1260, 1170,
            1092, 1024, 963, 910, 862, 819, 780, 744, 712, 682, 655, 630, 606, 585, 564, 546, 528,
        ];
        let factor = i64::from(to.clamp(-FARTHEST, FARTHEST)) * PARTS[from.min(FARTHEST) as usize];
        let part = |value: i16| {
            let most = (1 << 14) - 1;
            round_signed(i64::from(value) * factor, 14).clamp(-most, most) as i16
        };
        Motion {
            down: part(self.down),
            right: part(self.right),
        }
    }

    /// Returns the motion with the precision the frame allows.
    fn lowered(self, header: &Header) -> Motion {
        if header.is_fine {
            return self;
        }
        let lower = |value: i16| {
            if header.is_whole {
                let whole = (value.unsigned_abs() + 3) >> 3 << 3;
                let whole = whole.min(0x7ff8) as i16;
                if value > 0 { whole } else { -whole }
            } else {
                value - value % 2
            }
        };
        Motion {
            down: lower(self.down),
            right: lower(self.right),
        }
    }

    /// Reports whether it is far from another motion.
    fn is_far(self, other: Motion) -> bool {
        self.down.abs_diff(other.down) >= 16 || self.right.abs_diff(other.right) >= 16
    }
}

/// Motion of a reference that goes through 8 by 8 pixels of the frame.
#[derive(Clone, Copy, Debug, Default)]
struct Passing {
    /// The motion.
    motion: Motion,
    /// How many frames it takes, or 0 if there is none.
    frames: u8,
}

/// The motion of references that goes through a frame.
pub(super) struct Field {
    /// The motion for each 8 by 8 pixels.
    all: Vec<Passing>,
    /// How many of them are in a row.
    columns: usize,
}

impl Field {
    /// Collects the motion of the references of a frame.
    ///
    /// # Errors
    ///
    /// Fails when a reference is broken.
    pub fn new(
        sequence: &Sequence,
        header: &Header,
        references: [&Stored; 7],
    ) -> Result<Field, Broken> {
        let columns = header.size.columns() / 2;
        let rows = header.size.rows() / 2;
        let mut own = Field {
            all: vec![Passing::default(); columns * rows],
            columns,
        };
        let is_later = |at: usize| sequence.distance(header.orders[at], header.order) > 0;
        let mut add = |at: usize, sign| own.add(sequence, header, at, references[at - 1], sign);
        if references[0].orders[ALTERNATE] != header.orders[GOLDEN] {
            add(LAST, -1)?;
        }
        let mut left = 1;
        for at in [BACKWARD, ALTERNATE_2] {
            if is_later(at) && add(at, 1)? {
                left -= 1;
            }
        }
        if left >= 0 && is_later(ALTERNATE) && add(ALTERNATE, 1)? {
            left -= 1;
        }
        if left >= 0 {
            add(LAST + 1, -1)?;
        }
        Ok(own)
    }

    /// Adds the motion of a reference. Reports whether it has some.
    ///
    /// # Errors
    ///
    /// Fails when the reference is broken.
    fn add(
        &mut self,
        sequence: &Sequence,
        header: &Header,
        at: usize,
        stored: &Stored,
        sign: i32,
    ) -> Result<bool, Broken> {
        let rows = self.all.len() / self.columns;
        let is_same_size = stored.size.columns() == header.size.columns()
            && stored.size.rows() == header.size.rows();
        if !is_same_size || stored.kind.is_intra() {
            return Ok(false);
        }
        let order = header.orders[at];
        let to_frame = sequence.distance(order, header.order);
        if to_frame.abs() > FARTHEST {
            return Ok(true);
        }
        let distances = stored.orders.map(|own| sequence.distance(order, own));
        for (y, row) in stored.read()?.motion.chunks_exact(self.columns).enumerate() {
            for (x, kept) in row.iter().enumerate() {
                let frames = distances[usize::from(kept.reference & 7)];
                if kept.reference == 0 || !(1..=FARTHEST).contains(&frames) {
                    continue;
                }
                let moved = kept.motion.projected(to_frame * sign, frames);
                let y = moved_place(y, moved.down, sign, rows, 0);
                let x = moved_place(x, moved.right, sign, self.columns, 8);
                if let (Some(y), Some(x)) = (y, x) {
                    self.all[y * self.columns + x] = Passing {
                        motion: kept.motion,
                        frames: frames as u8,
                    };
                }
            }
        }
        Ok(true)
    }
}

/// Returns where 8 pixels go that move, unless that is too far.
fn moved_place(from: usize, motion: i16, sign: i32, count: usize, reach: i32) -> Option<usize> {
    let start = (from & !7) as i32;
    let offset = i32::from(motion.unsigned_abs() >> 6) * i32::from(motion.signum());
    let place = from as i32 + sign * offset;
    let is_near = (start - reach..start + 8 + reach).contains(&place);
    (is_near && place >= 0 && place < count as i32).then_some(place as usize)
}

/// What is known about a block whose motion is looked for.
pub(super) struct Search<'a> {
    /// The frame.
    pub frame: &'a Frame<'a>,
    /// What is known about blocks before.
    pub cells: &'a Area<'a, Cell>,
    /// The tile.
    pub bounds: Bounds,
    /// The row of the block.
    pub row: usize,
    /// The column of the block.
    pub column: usize,
    /// The size of the block.
    pub shape: Shape,
    /// The references of the block.
    pub references: [i8; 2],
    /// Whether the block above and to the right was decoded.
    pub has_right: bool,
}

/// How many motions can be found at most.
const MOST_FOUND: usize = 8;
/// What motion next to the block counts more than other.
const NEAR_WEIGHT: u16 = 640;

/// Motions that were found.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Found {
    /// The motions, the most likely ones first.
    pub list: [[Motion; 2]; MOST_FOUND + 1],
    /// How much each counts.
    weights: [u16; MOST_FOUND + 1],
    /// How many there are.
    pub count: usize,
    /// The motion of the whole frame.
    pub global: [Motion; 2],
    /// The context of whether motion is new.
    pub new_context: usize,
    /// The context of whether it is that of the frame.
    pub global_context: usize,
    /// The context of whether it is the nearest one.
    pub nearest_context: usize,
    /// How many neighbours have new motion.
    news: usize,
    /// Whether a neighbour has the same references.
    has_match: bool,
}

impl Found {
    /// Returns the context of whether a further motion is looked for.
    pub fn next_context(&self, at: usize) -> usize {
        let is_near = |at: usize| self.weights[at] >= NEAR_WEIGHT;
        match (is_near(at), is_near(at + 1)) {
            _ if at + 1 >= self.count => 0,
            (true, false) => 1,
            (true, true) => 0,
            _ => 2,
        }
    }

    /// Adds motion, or its weight if it is there already.
    fn add(&mut self, motion: [Motion; 2], weight: u16) {
        let list = &self.list[..self.count];
        if let Some(at) = list.iter().position(|own| *own == motion) {
            self.weights[at] += weight;
        } else if self.count < MOST_FOUND {
            self.list[self.count] = motion;
            self.weights[self.count] = weight;
            self.count += 1;
        }
    }

    /// Takes the mark that there was a match.
    fn take_match(&mut self) -> bool {
        std::mem::take(&mut self.has_match)
    }

    /// Puts those that count the most first, between two places.
    fn sort(&mut self, start: usize, mut end: usize) {
        while end > start {
            let mut new_end = start;
            for at in start + 1..end {
                if self.weights[at - 1] < self.weights[at] {
                    self.weights.swap(at - 1, at);
                    self.list.swap(at - 1, at);
                    new_end = at;
                }
            }
            end = new_end;
        }
    }
}

impl Search<'_> {
    /// Reports whether two references are used.
    fn is_pair(&self) -> bool {
        self.references[1] > ITSELF
    }

    /// Returns the motion of the whole frame at the block.
    fn global(&self, reference: i8) -> Motion {
        let header = self.frame.header;
        if reference <= ITSELF {
            return Motion::default();
        }
        let warp = header.warps[reference as usize].map(i64::from);
        let motion = match header.warp_kinds[reference as usize] {
            WarpKind::None => return Motion::default(),
            WarpKind::Move => Motion::new(warp[0] >> 13, warp[1] >> 13),
            _ => {
                let x = (self.column * 4 + self.shape.width() / 2) as i64 - 1;
                let y = (self.row * 4 + self.shape.height() / 2) as i64 - 1;
                let right = (warp[2] - (1 << 16)) * x + warp[3] * y + warp[0];
                let down = warp[4] * x + (warp[5] - (1 << 16)) * y + warp[1];
                if header.is_fine {
                    Motion::new(round_signed(down, 13), round_signed(right, 13))
                } else {
                    Motion::new(round_signed(down, 14) * 2, round_signed(right, 14) * 2)
                }
            }
        };
        motion.lowered(header)
    }

    /// Finds all motions.
    pub fn run(&self) -> Found {
        let mut own = Found {
            global: self.references.map(|reference| self.global(reference)),
            ..Found::default()
        };
        if !self.is_pair() {
            own.global[1] = Motion::default();
        }
        let (columns, rows) = (self.shape.columns(), self.shape.rows());
        self.scan_row(&mut own, -1);
        let mut has_above = own.take_match();
        self.scan_column(&mut own, -1);
        let mut has_left = own.take_match();
        if columns.max(rows) <= 16 && self.has_right {
            self.scan_place(&mut own, -1, columns as i32);
        }
        has_above |= own.take_match();
        let close = usize::from(has_above) + usize::from(has_left);
        let (nearest, news) = (own.count, own.news);
        for weight in &mut own.weights[..nearest] {
            *weight += NEAR_WEIGHT;
        }
        if let Some(field) = &self.frame.field {
            self.scan_field(&mut own, field);
        }
        self.scan_place(&mut own, -1, -1);
        has_above |= own.take_match();
        self.scan_row(&mut own, -3);
        has_above |= own.take_match();
        self.scan_column(&mut own, -3);
        has_left |= own.take_match();
        if rows > 1 {
            self.scan_row(&mut own, -5);
            has_above |= own.take_match();
        }
        if columns > 1 {
            self.scan_column(&mut own, -5);
            has_left |= own.take_match();
        }
        let total = usize::from(has_above) + usize::from(has_left);
        own.sort(0, nearest);
        let count = own.count;
        own.sort(nearest, count);
        if own.count < 2 {
            self.search_more(&mut own);
        }
        let is_new = usize::from(news > 0);
        (own.new_context, own.nearest_context) = match close {
            0 => (total.min(1), total),
            1 => (3 - is_new, 2 + total),
            _ => (5 - is_new, 5),
        };
        for motions in &mut own.list[..own.count] {
            for motion in motions {
                *motion = self.clamp(*motion);
            }
        }
        own
    }

    /// Keeps motion from leading too far out of the frame.
    fn clamp(&self, motion: Motion) -> Motion {
        let limit = |value: i16, place: usize, own: usize, count: usize| {
            let border = 128 + 32 * own as i32;
            let least = -(32 * place as i32) - border;
            let most = 32 * (count as i32 - own as i32 - place as i32) + border;
            i32::from(value).clamp(least, most) as i16
        };
        let (columns, rows) = (self.shape.columns(), self.shape.rows());
        Motion {
            down: limit(motion.down, self.row, rows, self.frame.rows),
            right: limit(motion.right, self.column, columns, self.frame.columns),
        }
    }

    /// Returns what is known about a place, given relative to the block, if
    /// that is within the tile.
    fn cell(&self, down: i32, right: i32) -> Option<&Cell> {
        let (row, column) = (self.row as i32 + down, self.column as i32 + right);
        if !self.bounds.has(row, column) {
            return None;
        }
        Some(&self.cells.row(column as usize, row as usize, 1)[0])
    }

    /// Looks at blocks in a row above.
    fn scan_row(&self, own: &mut Found, down: i32) {
        let columns = self.shape.columns();
        let end = columns.min(self.frame.columns - self.column).min(16);
        let (down, right) = if down < -1 {
            (down + (self.row & 1) as i32, 1 - (self.column & 1) as i32)
        } else {
            (down, 0)
        };
        let least = if columns >= 16 {
            4
        } else if down < -1 {
            2
        } else {
            1
        };
        let mut at = 0;
        while at < end {
            let Some(cell) = self.cell(down, right + at as i32) else {
                break;
            };
            let length = columns.min(cell.shape.columns()).max(least);
            self.add(own, cell, 2 * length as u16);
            at += length;
        }
    }

    /// Looks at blocks in a column to the left.
    fn scan_column(&self, own: &mut Found, right: i32) {
        let rows = self.shape.rows();
        let end = rows.min(self.frame.rows - self.row).min(16);
        let (down, right) = if right < -1 {
            (1 - (self.row & 1) as i32, right + (self.column & 1) as i32)
        } else {
            (0, right)
        };
        let least = if rows >= 16 {
            4
        } else if right < -1 {
            2
        } else {
            1
        };
        let mut at = 0;
        while at < end {
            let Some(cell) = self.cell(down + at as i32, right) else {
                break;
            };
            let length = rows.min(cell.shape.rows()).max(least);
            self.add(own, cell, 2 * length as u16);
            at += length;
        }
    }

    /// Looks at one place.
    fn scan_place(&self, own: &mut Found, down: i32, right: i32) {
        if let Some(cell) = self.cell(down, right) {
            self.add(own, cell, 4);
        }
    }

    /// Adds the motion of a block if it has the same references.
    fn add(&self, own: &mut Found, cell: &Cell, weight: u16) {
        if !cell.is(Cell::INTER) {
            return;
        }
        let header = self.frame.header;
        let is_warped =
            |reference: i8| header.warp_kinds[reference.max(0) as usize] > WarpKind::Move;
        if self.is_pair() {
            if cell.references != self.references {
                return;
            }
            let mut motion = cell.motion;
            for (at, motion) in motion.iter_mut().enumerate() {
                if cell.mode == GLOBAL_GLOBAL && is_warped(self.references[at]) {
                    *motion = own.global[at];
                }
                *motion = motion.lowered(header);
            }
            own.has_match = true;
            own.news += usize::from(is_new(cell.mode));
            own.add(motion, weight);
            return;
        }
        for (at, reference) in cell.references.iter().enumerate() {
            if *reference != self.references[0] {
                continue;
            }
            let is_large = cell.shape.least() >= 1;
            let motion = if is_global(cell.mode) && is_large && is_warped(*reference) {
                own.global[0]
            } else {
                cell.motion[at]
            };
            own.has_match = true;
            own.news += usize::from(is_new(cell.mode));
            own.add([motion.lowered(header), Motion::default()], weight);
        }
    }

    /// Looks at the motion of references.
    fn scan_field(&self, own: &mut Found, field: &Field) {
        let (columns, rows) = (self.shape.columns(), self.shape.rows());
        let step = |count: usize| if count >= 16 { 4 } else { 2 };
        for down in (0..rows.min(16)).step_by(step(rows)) {
            for right in (0..columns.min(16)).step_by(step(columns)) {
                self.add_passing(own, field, down, right as i32);
            }
        }
        let is_medium = |count: usize| (2..16).contains(&count);
        if !is_medium(columns) || !is_medium(rows) {
            return;
        }
        let around = [
            (rows, -2),
            (rows, columns as i32),
            (rows - 2, columns as i32),
        ];
        for (down, right) in around {
            let column = (self.column & 15) as i32 + right;
            if (self.row & 15) + down < 16 && (0..16).contains(&column) {
                self.add_passing(own, field, down, right);
            }
        }
    }

    /// Adds the motion of references that goes through a place.
    fn add_passing(&self, own: &mut Found, field: &Field, down: usize, right: i32) {
        let row = (self.row + down) | 1;
        let column = (self.column as i32 + right) | 1;
        if !self.bounds.has(row as i32, column) {
            return;
        }
        let is_first = down == 0 && right == 0;
        if is_first {
            own.global_context = 1;
        }
        let passing = field.all[(row >> 1) * field.columns + (column >> 1) as usize];
        if passing.frames == 0 {
            return;
        }
        let mut motion = [Motion::default(); 2];
        let count = 1 + usize::from(self.is_pair());
        for (motion, reference) in motion[..count].iter_mut().zip(self.references) {
            let distance = self.frame.distances[reference.max(0) as usize];
            let projected = passing.motion.projected(distance, passing.frames.into());
            *motion = projected.lowered(self.frame.header);
        }
        if is_first {
            let mut pairs = motion[..count].iter().zip(own.global);
            let is_far = pairs.any(|(motion, global)| motion.is_far(global));
            own.global_context = usize::from(is_far);
        }
        own.add(motion, 2);
    }

    /// Looks at neighbours with other references until there are two motions.
    fn search_more(&self, own: &mut Found) {
        let columns = self.shape.columns().min(self.frame.columns - self.column);
        let rows = self.shape.rows().min(self.frame.rows - self.row);
        let count = columns.min(rows).min(16);
        let mut same = [Few::default(); 2];
        let mut other = [Few::default(); 2];
        for is_left in [false, true] {
            let mut at = 0;
            while at < count && own.count < 2 {
                let place = if is_left {
                    (at as i32, -1)
                } else {
                    (-1, at as i32)
                };
                let Some(cell) = self.cell(place.0, place.1) else {
                    break;
                };
                if self.is_pair() {
                    self.add_parts(cell, &mut same, &mut other);
                } else {
                    self.add_other(own, cell);
                }
                at += if is_left {
                    cell.shape.rows()
                } else {
                    cell.shape.columns()
                };
            }
        }
        if !self.is_pair() {
            for at in own.count..2 {
                own.list[at] = [own.global[0], Motion::default()];
            }
            return;
        }
        let mut mixed = [own.global; 2];
        for list in 0..2 {
            let all = same[list].iter().chain(other[list].iter());
            for (mixed, motion) in mixed.iter_mut().zip(all) {
                mixed[list] = motion;
            }
        }
        if own.count == 1 {
            let at = usize::from(mixed[0] == own.list[0]);
            own.list[1] = mixed[at];
        } else {
            own.list[..2].copy_from_slice(&mixed);
        }
        own.weights[own.count..2].fill(2);
        own.count = 2;
    }

    /// Reports whether two references lead to different sides in time.
    fn is_opposite(&self, one: i8, other: i8) -> bool {
        let is_later = |at: i8| self.frame.header.is_later[at.max(0) as usize];
        is_later(one) != is_later(other)
    }

    /// Adds motion of a neighbour whose references are others.
    fn add_other(&self, own: &mut Found, cell: &Cell) {
        for (motion, reference) in cell.motion.iter().zip(cell.references) {
            if reference <= ITSELF {
                continue;
            }
            let motion = if self.is_opposite(reference, self.references[0]) {
                motion.turned()
            } else {
                *motion
            };
            let list = &own.list[..own.count];
            if !list.iter().any(|own| own[0] == motion) {
                own.add([motion, Motion::default()], 2);
            }
        }
    }

    /// Collects motion of a neighbour for each of two references on its own.
    fn add_parts(&self, cell: &Cell, same: &mut [Few; 2], other: &mut [Few; 2]) {
        for (motion, reference) in cell.motion.iter().zip(cell.references) {
            if reference <= ITSELF {
                continue;
            }
            for list in 0..2 {
                let wanted = self.references[list];
                if reference == wanted && same[list].count < 2 {
                    same[list].add(*motion);
                } else if self.is_opposite(reference, wanted) {
                    other[list].add(motion.turned());
                } else {
                    other[list].add(*motion);
                }
            }
        }
    }

    /// Reports whether neighbours are predicted from other frames, so that
    /// their motion can be used beside that of the block.
    pub fn has_overlap(&self) -> bool {
        let has_reference =
            |cell: Option<&Cell>| cell.is_some_and(|cell| cell.references[0] > ITSELF);
        let columns = self.shape.columns().min(self.frame.columns - self.column);
        let rows = self.shape.rows().min(self.frame.rows - self.row);
        let odd = |place: usize, at: usize| (((place + at) | 1) - place) as i32;
        let mut above = (0..columns).step_by(2);
        let mut left = (0..rows).step_by(2);
        above.any(|at| has_reference(self.cell(-1, odd(self.column, at))))
            || left.any(|at| has_reference(self.cell(odd(self.row, at), -1)))
    }

    /// Collects how the middles of neighbours move that have the same single
    /// reference.
    pub fn find_samples(&self, motion: Motion) -> Samples {
        let mut own = Samples::default();
        let (columns, rows) = (self.shape.columns(), self.shape.rows());
        let (mut has_corner, mut has_right) = (true, self.has_right);
        if let Some(above) = self.cell(-1, 0) {
            let width = above.shape.columns();
            if columns <= width {
                let before = self.column & (width - 1);
                has_corner &= before == 0;
                has_right &= width - before <= columns;
                self.add_sample(&mut own, motion, -1, 0);
            } else {
                let end = columns.min(self.frame.columns - self.column);
                let mut at = 0;
                while at < end {
                    self.add_sample(&mut own, motion, -1, at as i32);
                    let width = self
                        .cell(-1, at as i32)
                        .map_or(1, |own| own.shape.columns());
                    at += columns.min(width);
                }
            }
        }
        if let Some(left) = self.cell(0, -1) {
            let height = left.shape.rows();
            if rows <= height {
                has_corner &= self.row & (height - 1) == 0;
                self.add_sample(&mut own, motion, 0, -1);
            } else {
                let end = rows.min(self.frame.rows - self.row);
                let mut at = 0;
                while at < end {
                    self.add_sample(&mut own, motion, at as i32, -1);
                    let height = self.cell(at as i32, -1).map_or(1, |own| own.shape.rows());
                    at += rows.min(height);
                }
            }
        }
        if has_corner {
            self.add_sample(&mut own, motion, -1, -1);
        }
        if has_right && columns.max(rows) <= 16 {
            self.add_sample(&mut own, motion, -1, columns as i32);
        }
        if own.count == 0 && own.scanned > 0 {
            own.count = 1;
        }
        own
    }

    /// Adds how the middle of a neighbour moves.
    fn add_sample(&self, own: &mut Samples, motion: Motion, down: i32, right: i32) {
        if own.scanned >= MOST_SAMPLES {
            return;
        }
        let Some(cell) = self.cell(down, right) else {
            return;
        };
        if cell.references != [self.references[0], NOTHING] {
            return;
        }
        let (columns, rows) = (cell.shape.columns() as i32, cell.shape.rows() as i32);
        let row = (self.row as i32 + down) & !(rows - 1);
        let column = (self.column as i32 + right) & !(columns - 1);
        let y = 8 * (row * 4 + rows * 2 - 1);
        let x = 8 * (column * 4 + columns * 2 - 1);
        let own_motion = cell.motion[0];
        let limit = self.shape.width().max(self.shape.height()).clamp(16, 112) as u32;
        let difference = u32::from(own_motion.down.abs_diff(motion.down))
            + u32::from(own_motion.right.abs_diff(motion.right));
        let is_valid = difference <= limit;
        own.scanned += 1;
        if !is_valid && own.scanned > 1 {
            return;
        }
        own.list[own.count] = [
            y,
            x,
            y + i32::from(own_motion.down),
            x + i32::from(own_motion.right),
        ];
        own.count += usize::from(is_valid);
    }

    /// Computes how a block is warped so that its neighbours move as they do.
    pub fn find_warp(&self, samples: &Samples, motion: Motion) -> Option<Warp> {
        let middle_y = (self.row * 4 + self.shape.rows() * 2) as i64 - 1;
        let middle_x = (self.column * 4 + self.shape.columns() * 2) as i64 - 1;
        let (down, right) = (i64::from(motion.down), i64::from(motion.right));
        let mut squares = [0i64; 3];
        let mut across = [0i64; 2];
        let mut along = [0i64; 2];
        let product = |one: i64, other: i64| ((one * other) >> 2) + one + other;
        for sample in &samples.list[..samples.count] {
            let [y, x, to_y, to_x] = sample.map(i64::from);
            let (y, x) = (y - 8 * middle_y, x - 8 * middle_x);
            let (to_y, to_x) = (to_y - 8 * middle_y - down, to_x - 8 * middle_x - right);
            if (x - to_x).abs() >= 256 || (y - to_y).abs() >= 256 {
                continue;
            }
            squares[0] += product(x, x) + 8;
            squares[1] += product(x, y) + 4;
            squares[2] += product(y, y) + 8;
            across[0] += product(x, to_x) + 8;
            across[1] += product(y, to_x) + 4;
            along[0] += product(x, to_y) + 4;
            along[1] += product(y, to_y) + 8;
        }
        let [xx, xy, yy] = squares;
        let determinant = xx * yy - xy * xy;
        if determinant == 0 {
            return None;
        }
        let (mut factor, shift) = divisor(determinant);
        let shift = shift as i32 - 16;
        factor <<= (-shift).max(0);
        let shift = shift.max(0) as u32;
        let divide = |value: i64, middle: i64| {
            let value = i128::from(value) * i128::from(factor);
            let half = 1i128 << shift >> 1;
            let value = (value.abs() + half) >> shift;
            let value = value.min(1 << 40) as i64;
            let limit = (1 << 13) - 1;
            (middle - limit, middle + limit, value)
        };
        let signed = |value: i64, middle: i64| {
            let (least, most, size) = divide(value, middle);
            let sign = value.signum() * factor.signum();
            (size * sign).clamp(least, most)
        };
        let one = 1 << 16;
        let numbers = [
            signed(yy * across[0] - xy * across[1], one),
            signed(xx * across[1] - xy * across[0], 0),
            signed(yy * along[0] - xy * along[1], 0),
            signed(xx * along[1] - xy * along[0], one),
        ];
        let limit = 1 << 23;
        let move_x = right * (1 << 13) - middle_x * (numbers[0] - one) - middle_y * numbers[1];
        let move_y = down * (1 << 13) - middle_x * numbers[2] - middle_y * (numbers[3] - one);
        shear([
            move_x.clamp(-limit, limit - 1) as i32,
            move_y.clamp(-limit, limit - 1) as i32,
            numbers[0] as i32,
            numbers[1] as i32,
            numbers[2] as i32,
            numbers[3] as i32,
        ])
    }
}

/// Up to two motions.
#[derive(Clone, Copy, Debug, Default)]
struct Few {
    /// The motions.
    all: [Motion; 2],
    /// How many there are.
    count: usize,
}

impl Few {
    /// Adds motion if there is room.
    fn add(&mut self, motion: Motion) {
        if self.count < 2 {
            self.all[self.count] = motion;
            self.count += 1;
        }
    }

    /// Returns all motions.
    fn iter(&self) -> impl Iterator<Item = Motion> {
        self.all.into_iter().take(self.count)
    }
}

/// How many neighbours are looked at for a warp.
const MOST_SAMPLES: usize = 8;

/// How the middles of neighbours move.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Samples {
    /// Where each comes from and goes to, row and column in eighths of a
    /// pixel.
    list: [[i32; 4]; MOST_SAMPLES + 1],
    /// How many there are.
    pub count: usize,
    /// How many were looked at.
    scanned: usize,
}

/// Returns a factor and a number of bits to divide by instead of dividing by a
/// number other than 0.
fn divisor(number: i64) -> (i64, u32) {
    let size = number.unsigned_abs();
    let bits = size.ilog2();
    let rest = size - (1 << bits);
    let part = if bits > 8 {
        (rest + (1 << (bits - 8) >> 1)) >> (bits - 8)
    } else {
        rest << (8 - bits)
    };
    let own = 256 + part as i64;
    let factor = ((1 << 22) + own / 2) / own;
    (factor * number.signum(), bits + 14)
}

/// Splits a warp into two shears, if it can be computed that way.
pub(super) fn shear(numbers: [i32; 6]) -> Option<Warp> {
    if numbers[2] <= 0 {
        return None;
    }
    let [_, _, across_x, across_y, down_x, down_y] = numbers.map(i64::from);
    let limit = |value: i64| value.clamp(-(1 << 15), (1 << 15) - 1);
    let (factor, shift) = divisor(across_x);
    let one = 1 << 16;
    let changes = [
        limit(across_x - one),
        limit(across_y),
        limit(round_signed((down_x << 16) * factor, shift)),
        limit(down_y - round_signed(across_y * down_x * factor, shift) - one),
    ];
    let changes = changes.map(|value| round_signed(value, 6) << 6);
    let [alpha, beta, gamma, delta] = changes.map(i64::abs);
    let is_valid = 4 * alpha + 7 * beta < one && 4 * gamma + 4 * delta < one;
    is_valid.then_some(Warp {
        numbers,
        changes: changes.map(|value| value as i32),
    })
}
