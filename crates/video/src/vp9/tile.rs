//! Decodes the blocks of a column of tiles.

use super::chances::{
    CLASS_TREE, Chances, Counts, FILTER_TREE, JOINT_TREE, MODE_TREE, PARTITION_TREE, QUARTER_TREE,
    SEGMENT_TREE, VECTOR_MODE_TREE, VectorChances, VectorCounts,
};
use super::header::{ANY_FILTER, ANY_SIZE, Header, Kept, Pairs, REFERENCE, SKIP};
use super::intra::{self, Around};
use super::pixel::Pixel;
use super::tables;
use super::tokens::{self, Scale};
use super::transform::{ROOM, SINE_COLUMNS, SINE_ROWS, Turn};
use crate::vp8::bits::Bits;
use crate::vp8::motion::Target;
use crate::vp8::reference::{self, Reference, Square};

/// The vector is the most likely one.
pub(super) const NEAREST: u8 = 10;
/// The vector is the second likely one.
pub(super) const NEAR: u8 = 11;
/// The vector is zero.
pub(super) const ZERO: u8 = 12;
/// The vector is written.
pub(super) const NEW: u8 = 13;
/// The size of a block of 8 by 8 pixels. Smaller ones are smaller numbers.
pub(super) const EIGHT: usize = 3;
/// The power of two of how wide blocks are, less two.
pub(super) const WIDTHS: [u8; 13] = [0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4];
/// The power of two of how high blocks are, less two.
pub(super) const HEIGHTS: [u8; 13] = [0, 1, 0, 1, 2, 1, 2, 3, 2, 3, 4, 3, 4];
/// Which chances the modes of a block have.
pub(super) const GROUPS: [u8; 13] = [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3];
/// How the modes of a block are turned.
pub(super) const TURNS: [u8; 14] = [
    0,
    SINE_COLUMNS,
    SINE_ROWS,
    0,
    SINE_ROWS | SINE_COLUMNS,
    SINE_COLUMNS,
    SINE_ROWS,
    SINE_ROWS,
    SINE_COLUMNS,
    SINE_ROWS | SINE_COLUMNS,
    0,
    0,
    0,
    0,
];
/// How much a mode counts for finding out how likely those of vectors are.
pub(super) const WEIGHTS: [u8; 14] = [9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 0, 0, 3, 1];
/// Which chances the modes of vectors have by the sum of two weights.
pub(super) const SUMS: [u8; 19] = [2, 3, 4, 1, 3, 0, 0, 0, 0, 5, 5, 0, 5, 0, 0, 0, 0, 0, 6];
/// How far vectors may lead out of the picture when they are looked for.
const BORDER: i32 = 128;
/// How far likely vectors may lead out of the picture.
pub(super) const FAR_BORDER: i32 = (160 - 4) << 3;

/// A vector in eighths of a pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Vector {
    /// Downwards.
    pub y: i16,
    /// To the right.
    pub x: i16,
}

impl Vector {
    /// Reports whether it is short enough for eighth steps.
    pub(super) fn is_short(self) -> bool {
        self.y.unsigned_abs() >> 3 < 8 && self.x.unsigned_abs() >> 3 < 8
    }

    /// Returns it without eighth steps, unless it may have them.
    pub(super) fn rounded(self, has_fine: bool) -> Vector {
        if has_fine && self.is_short() {
            return self;
        }
        let round = |own: i16| own - own % 2;
        Vector {
            y: round(self.y),
            x: round(self.x),
        }
    }

    /// Turns it around.
    fn back(self) -> Vector {
        Vector {
            y: self.y.wrapping_neg(),
            x: self.x.wrapping_neg(),
        }
    }
}

/// What is known about 8 by 8 pixels.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Info {
    /// The vectors.
    pub vectors: [Vector; 2],
    /// The references, or 0 for none.
    pub references: [u8; 2],
    /// The size of the block.
    pub size: u8,
    /// The power of two of the size of its transforms, less two.
    pub transform: u8,
    /// How it is predicted.
    pub mode: u8,
    /// How it is weighed.
    pub filter: u8,
    /// Its segment.
    pub segment: u8,
    /// Whether it has no coefficients.
    pub is_skipped: bool,
}

impl Info {
    /// Returns how many times 8 pixels the block is wide and high.
    pub fn extent(&self) -> (u8, u8) {
        let size = usize::from(self.size);
        (
            (1 << WIDTHS[size] >> 1).max(1),
            (1 << HEIGHTS[size] >> 1).max(1),
        )
    }

    /// Returns the power of two of the size of transforms of colour, less two.
    pub fn tint_transform(&self, halves: (bool, bool)) -> u8 {
        let size = usize::from(self.size);
        if size < EIGHT {
            return 0;
        }
        let width = WIDTHS[size] - u8::from(halves.0);
        let height = HEIGHTS[size] - u8::from(halves.1);
        self.transform.min(width).min(height)
    }
}

/// What is known about the blocks of a column of tiles.
#[derive(Clone, Debug, Default)]
pub(super) struct Part {
    /// Its first column, in 8 pixels.
    pub first: usize,
    /// How many columns there are.
    pub columns: usize,
    /// What is known, row by row.
    pub infos: Vec<Info>,
}

/// What all tiles of a frame need.
pub(super) struct Plan<'f, P> {
    /// What is written before the blocks.
    pub header: &'f Header,
    /// What stays from frame to frame.
    pub kept: &'f Kept,
    /// The chances.
    pub chances: &'f Chances,
    /// How many times 8 pixels there are in a row and in a column.
    pub extent: (usize, usize),
    /// The largest size of transforms.
    pub size: u8,
    /// Which blocks have two references.
    pub pairs: Pairs,
    /// What coefficients are multiplied with, by segment and whether they are
    /// of colour.
    pub steps: [[[i32; 2]; 2]; 8],
    /// The references.
    pub references: [Option<Reference<'f, P>>; 3],
    /// What is known about the last frame, if vectors may come from there.
    pub last: Option<&'f [Part]>,
    /// The segments of the last frame.
    pub segments: &'f [u8],
    /// The largest sample.
    pub most: i32,
}

/// A plane that is written.
pub(super) struct Canvas<'t, P> {
    /// The samples.
    pub samples: &'t mut [P],
    /// How many lie between two rows.
    pub stride: usize,
}

/// What blocks need to know about those above them.
#[derive(Default)]
struct Above {
    /// How blocks were split.
    partitions: Vec<u8>,
    /// Which had coefficients, by plane.
    used: [Vec<u8>; 3],
    /// Whose segment was that of the last frame.
    guessed: Vec<u8>,
    /// How they were predicted.
    modes: Vec<u8>,
    /// Their vectors.
    vectors: Vec<[Vector; 2]>,
}

/// What blocks need to know about those to the left.
#[derive(Default)]
struct Left {
    /// How blocks were split.
    partitions: [u8; 8],
    /// Which had coefficients, by plane.
    used: [[u8; 16]; 3],
    /// Whose segment was that of the last frame.
    guessed: [u8; 8],
    /// How they were predicted.
    modes: [u8; 16],
    /// Their vectors.
    vectors: [[Vector; 2]; 16],
}

/// Where a block is.
#[derive(Clone, Copy)]
pub(super) struct Place {
    /// Its row, in 8 pixels.
    pub(super) row: usize,
    /// Its column in the column of tiles, in 8 pixels.
    pub(super) column: usize,
    /// Its size.
    pub(super) size: usize,
    /// How many times 8 pixels it is wide.
    pub(super) width: usize,
    /// How many times 8 pixels it is high.
    pub(super) height: usize,
}

/// How the four parts of a block are predicted.
#[derive(Clone, Copy, Default)]
pub(super) struct Guess {
    /// The modes of brightness.
    pub(super) modes: [u8; 4],
    /// The mode of colour.
    pub(super) tint: u8,
    /// The vectors.
    pub(super) vectors: [[Vector; 2]; 4],
}

/// Decodes a column of tiles.
pub(super) struct Tile<'t, P: Pixel> {
    /// What all tiles need.
    plan: &'t Plan<'t, P>,
    /// The bits of the tile.
    bits: Bits<'t>,
    /// What is known about the blocks.
    pub(super) part: Part,
    /// The planes.
    pub(super) planes: [Canvas<'t, P>; 3],
    /// What is counted.
    counts: Box<Counts>,
    /// What is above.
    above: Above,
    /// What is to the left.
    left: Left,
    /// The coefficients.
    coefficients: Vec<P::Coefficient>,
    /// How large they are.
    seen: Box<[u8; 1024]>,
    /// Room for samples of references.
    pub(super) room: Vec<P>,
    /// Whether something cannot be right.
    is_broken: bool,
}

impl<'t, P: Pixel> Tile<'t, P> {
    /// Starts at the top of some columns.
    pub fn new(plan: &'t Plan<'t, P>, planes: [Canvas<'t, P>; 3], mut part: Part) -> Tile<'t, P> {
        let columns = part.columns.next_multiple_of(8);
        part.infos.clear();
        part.infos
            .resize(part.columns * plan.extent.1, Info::default());
        Tile {
            plan,
            bits: Bits::new(&[]),
            part,
            planes,
            counts: Box::default(),
            above: Above {
                partitions: vec![0; columns],
                used: std::array::from_fn(|_| vec![0; columns * 2]),
                guessed: vec![0; columns],
                modes: vec![0; columns * 2],
                vectors: vec![[Vector::default(); 2]; columns * 2],
            },
            left: Left::default(),
            coefficients: vec![P::Coefficient::default(); ROOM],
            seen: Box::new([0; 1024]),
            room: vec![P::default(); reference::ROOM],
            is_broken: false,
        }
    }

    /// Decodes a tile that reaches over some rows.
    pub fn decode(&mut self, data: &'t [u8], rows: std::ops::Range<usize>) {
        self.bits = Bits::new(data);
        self.is_broken |= data.is_empty() || self.bits.flag();
        for row in rows.step_by(8) {
            self.left = Left::default();
            for column in (0..self.part.columns).step_by(8) {
                self.split(row, column, 3);
            }
            self.is_broken |= self.bits.is_over();
            if self.is_broken {
                return;
            }
        }
    }

    /// Returns what is known and what was counted, or nothing if something
    /// cannot be right.
    pub fn finish(self) -> Option<(Part, Box<Counts>)> {
        (!self.is_broken).then_some((self.part, self.counts))
    }

    /// Decodes a square of 8 times some power of two of pixels.
    fn split(&mut self, row: usize, column: usize, level: usize) {
        let (columns, rows) = (self.part.columns, self.plan.extent.1);
        if row >= rows || column >= columns {
            return;
        }
        let (side, half) = (1 << level, 1 << level >> 1);
        let has_rows = row + half < rows;
        let has_columns = column + half < columns;
        let bit = 8 >> level;
        let any = |own: &[u8]| usize::from(own.iter().any(|own| own & bit != 0));
        let above = any(&self.above.partitions[column..column + side]);
        let left = any(&self.left.partitions[row % 8..row % 8 + side]);
        let context = level * 4 + left * 2 + above;
        let chances = if self.plan.header.is_intra {
            &tables::KEY_PARTITIONS[context]
        } else {
            &self.plan.chances.partitions[context]
        };
        let how = match (has_rows, has_columns) {
            (true, true) => self.bits.tree(&PARTITION_TREE, chances),
            (false, true) => 1 + 2 * u8::from(self.bits.bit(chances[1])),
            (true, false) => 2 + u8::from(self.bits.bit(chances[2])),
            (false, false) => 3,
        };
        self.counts.partitions[context][usize::from(how)] += 1;
        let size = level * 3 + EIGHT - usize::from(how);
        if level == 0 || how == 0 {
            self.block(row, column, size);
        } else if how == 1 {
            self.block(row, column, size);
            if has_rows {
                self.block(row + half, column, size);
            }
        } else if how == 2 {
            self.block(row, column, size);
            if has_columns {
                self.block(row, column + half, size);
            }
        } else {
            self.split(row, column, level - 1);
            self.split(row, column + half, level - 1);
            self.split(row + half, column, level - 1);
            self.split(row + half, column + half, level - 1);
        }
        if level == 0 || how != 3 {
            self.above.partitions[column..column + side].fill(15 >> WIDTHS[size]);
            self.left.partitions[row % 8..row % 8 + side].fill(15 >> HEIGHTS[size]);
        }
    }

    /// Returns what is known about the block above and the one to the left.
    pub(super) fn neighbors(&self, place: Place) -> [Option<Info>; 2] {
        let at = place.row * self.part.columns + place.column;
        [
            (place.row > 0).then(|| self.part.infos[at - self.part.columns]),
            (place.column > 0).then(|| self.part.infos[at - 1]),
        ]
    }

    /// Decodes a block.
    fn block(&mut self, row: usize, column: usize, size: usize) {
        if self.is_broken {
            return;
        }
        let place = Place {
            row,
            column,
            size,
            width: (1 << WIDTHS[size] >> 1).max(1),
            height: (1 << HEIGHTS[size] >> 1).max(1),
        };
        let near = self.neighbors(place);
        let mut info = Info {
            size: size as u8,
            ..Info::default()
        };
        let mut guess = Guess::default();
        if self.plan.header.is_intra {
            if let Some(map) = &self.plan.header.map {
                info.segment = self.bits.tree(&SEGMENT_TREE, &map.tree);
            }
            info.is_skipped = self.read_skip(&info, near);
            info.transform = self.read_size(place, near, true);
            self.read_key_modes(place, &mut info, &mut guess);
        } else {
            info.segment = self.read_segment(place);
            info.is_skipped = self.read_skip(&info, near);
            let is_inter = self.read_is_inter(&info, near);
            info.transform = self.read_size(place, near, !info.is_skipped || !is_inter);
            if is_inter {
                self.read_vectors(place, &mut info, &mut guess, near);
            } else {
                self.read_modes(place, &mut info, &mut guess);
            }
        }
        if self.is_broken {
            return;
        }
        if info.references[0] > 0 {
            self.predict(place, &info, &guess);
        }
        if info.is_skipped {
            self.clear_used(place);
            if info.references[0] == 0 {
                self.rebuild(place, &info, &guess);
            }
        } else {
            let has_any = self.rebuild(place, &info, &guess);
            info.is_skipped = info.references[0] > 0 && size >= EIGHT && !has_any;
        }
        let columns = self.part.columns;
        let end = (column + place.width).min(columns);
        let rows = row..(row + place.height).min(self.plan.extent.1);
        for row in rows {
            self.part.infos[row * columns + column..row * columns + end].fill(info);
        }
    }

    /// Reads whether a block has no coefficients.
    fn read_skip(&mut self, info: &Info, near: [Option<Info>; 2]) -> bool {
        let segment = usize::from(info.segment);
        let plan = self.plan;
        if plan.header.feature(plan.kept, segment, SKIP).is_some() {
            return true;
        }
        let context = near.iter().flatten().filter(|near| near.is_skipped).count();
        let is_skipped = self.bits.bit(plan.chances.skip[context]);
        self.counts.skip[context][usize::from(is_skipped)] += 1;
        is_skipped
    }

    /// Reads the size of the transforms of a block.
    fn read_size(&mut self, place: Place, near: [Option<Info>; 2], may_choose: bool) -> u8 {
        let most = WIDTHS[place.size].min(HEIGHTS[place.size]).min(3);
        if !may_choose || self.plan.size != ANY_SIZE || place.size < EIGHT {
            return most.min(self.plan.size);
        }
        let own = near.map(|near| {
            near.map(|near| {
                if near.is_skipped {
                    most
                } else {
                    near.transform
                }
            })
        });
        let (above, left) = match own {
            [Some(above), Some(left)] => (above, left),
            [Some(one), None] | [None, Some(one)] => (one, one),
            [None, None] => (most, most),
        };
        let context = usize::from(above + left > most);
        let chances = &self.plan.chances.sizes[usize::from(most)][context];
        let mut size = 0;
        while size < most && self.bits.bit(chances[usize::from(size)]) {
            size += 1;
        }
        self.counts.sizes[usize::from(most)][context][usize::from(size)] += 1;
        size
    }

    /// Goes through the parts of a small block that have their own modes and
    /// calls a function that returns how one is predicted.
    fn each_part(size: usize, mut body: impl FnMut(usize)) {
        for part in 0..4 {
            let is_first_row = part < 2 || HEIGHTS[size] == 0;
            let is_first_column = part % 2 == 0 || WIDTHS[size] == 0;
            if is_first_row && is_first_column {
                body(part);
            }
        }
    }

    /// Gives a value to all parts of a small block that share it with one.
    fn spread<T: Copy>(size: usize, part: usize, values: &mut [T; 4]) {
        let value = values[part];
        if WIDTHS[size] > 0 {
            values[part + 1] = value;
        }
        if HEIGHTS[size] > 0 {
            values[part + 2] = value;
            if WIDTHS[size] > 0 {
                values[part + 3] = value;
            }
        }
    }

    /// Reads how a block of a frame without references is predicted.
    fn read_key_modes(&mut self, place: Place, info: &mut Info, guess: &mut Guess) {
        let (x, y) = (place.column * 2, place.row % 8 * 2);
        if place.size >= EIGHT {
            let (above, left) = (self.above.modes[x], self.left.modes[y]);
            let chances = &tables::KEY_MODES[usize::from(above)][usize::from(left)];
            guess.modes = [self.bits.tree(&MODE_TREE, chances); 4];
        } else {
            Self::each_part(place.size, |part| {
                let above = if part >= 2 {
                    guess.modes[part - 2]
                } else {
                    self.above.modes[x + part]
                };
                let left = if part % 2 == 1 {
                    guess.modes[part - 1]
                } else {
                    self.left.modes[y + part / 2]
                };
                let chances = &tables::KEY_MODES[usize::from(above)][usize::from(left)];
                guess.modes[part] = self.bits.tree(&MODE_TREE, chances);
                Self::spread(place.size, part, &mut guess.modes);
            });
        }
        info.mode = guess.modes[3];
        let chances = &tables::KEY_TINT_MODES[usize::from(info.mode)];
        guess.tint = self.bits.tree(&MODE_TREE, chances);
        for (at, mode) in self.above.modes[x..x + place.width * 2]
            .iter_mut()
            .enumerate()
        {
            *mode = guess.modes[2 + at % 2];
        }
        for (at, mode) in self.left.modes[y..y + place.height * 2]
            .iter_mut()
            .enumerate()
        {
            *mode = guess.modes[1 + at % 2 * 2];
        }
    }

    /// Reads a mode of brightness.
    fn read_mode(&mut self, group: usize) -> u8 {
        let mode = self.bits.tree(&MODE_TREE, &self.plan.chances.modes[group]);
        self.counts.modes[group][usize::from(mode)] += 1;
        mode
    }

    /// Reads how a block is predicted from its neighbors in a frame with
    /// references.
    fn read_modes(&mut self, place: Place, info: &mut Info, guess: &mut Guess) {
        if place.size >= EIGHT {
            guess.modes = [self.read_mode(usize::from(GROUPS[place.size])); 4];
        } else {
            Self::each_part(place.size, |part| {
                guess.modes[part] = self.read_mode(0);
                Self::spread(place.size, part, &mut guess.modes);
            });
        }
        info.mode = guess.modes[3];
        let own = usize::from(info.mode);
        guess.tint = self
            .bits
            .tree(&MODE_TREE, &self.plan.chances.tint_modes[own]);
        self.counts.tint_modes[own][usize::from(guess.tint)] += 1;
    }

    /// Reads the segment of a block in a frame with references.
    fn read_segment(&mut self, place: Place) -> u8 {
        let plan = self.plan;
        if !plan.header.has_segments {
            return 0;
        }
        let guess = || {
            let columns = plan.extent.0;
            let first = self.part.first + place.column;
            let end = (first + place.width).min(columns);
            let rows = place.row..(place.row + place.height).min(plan.extent.1);
            let rows = rows.map(|row| &plan.segments[row * columns + first..row * columns + end]);
            rows.flatten().copied().min().unwrap_or(0)
        };
        let Some(map) = &plan.header.map else {
            return guess();
        };
        let Some(guesses) = map.guesses else {
            return self.bits.tree(&SEGMENT_TREE, &map.tree);
        };
        let guess = guess();
        let row = place.row % 8;
        let context = self.above.guessed[place.column] + self.left.guessed[row];
        let is_guessed = self.bits.bit(guesses[usize::from(context)]);
        self.above.guessed[place.column..place.column + place.width].fill(is_guessed.into());
        self.left.guessed[row..row + place.height].fill(is_guessed.into());
        if is_guessed {
            guess
        } else {
            self.bits.tree(&SEGMENT_TREE, &map.tree)
        }
    }

    /// Reads whether a block is predicted from other pictures.
    fn read_is_inter(&mut self, info: &Info, near: [Option<Info>; 2]) -> bool {
        let plan = self.plan;
        let segment = usize::from(info.segment);
        if let Some(reference) = plan.header.feature(plan.kept, segment, REFERENCE) {
            return reference != 0;
        }
        let context = match near.map(|near| near.map(|near| near.references[0] == 0)) {
            [Some(true), Some(true)] => 3,
            [Some(above), Some(left)] => usize::from(above || left),
            [Some(one), None] | [None, Some(one)] => 2 * usize::from(one),
            [None, None] => 0,
        };
        let is_inter = self.bits.bit(plan.chances.inter[context]);
        self.counts.inter[context][usize::from(is_inter)] += 1;
        is_inter
    }

    /// Reads the references of a block.
    fn read_references(&mut self, info: &Info, near: [Option<Info>; 2]) -> [u8; 2] {
        let plan = self.plan;
        let segment = usize::from(info.segment);
        if let Some(reference) = plan.header.feature(plan.kept, segment, REFERENCE) {
            return [reference as u8, 0];
        }
        let near = near.map(|near| near.map(|near| near.references));
        let biases = &plan.header.biases;
        let (fixed, others) = if biases[1] == biases[2] {
            (3, [1, 2])
        } else if biases[1] == biases[3] {
            (2, [1, 3])
        } else {
            (1, [2, 3])
        };
        let is_pair = match plan.pairs {
            Pairs::None => false,
            Pairs::All => true,
            Pairs::Some => {
                let context = contexts::pair(near, fixed);
                let is_pair = self.bits.bit(plan.chances.pair[context]);
                self.counts.pair[context][usize::from(is_pair)] += 1;
                is_pair
            }
        };
        if is_pair {
            let at = usize::from(biases[usize::from(fixed)]);
            let context = contexts::other(near, fixed, others, 1 - at);
            let which = usize::from(self.bits.bit(plan.chances.pair_reference[context]));
            self.counts.pair_reference[context][which] += 1;
            let mut out = [others[which]; 2];
            out[at] = fixed;
            return out;
        }
        let context = contexts::first(near);
        let is_late = self.bits.bit(plan.chances.reference[context][0]);
        self.counts.reference[context][0][usize::from(is_late)] += 1;
        if !is_late {
            return [1, 0];
        }
        let context = contexts::second(near);
        let is_last = self.bits.bit(plan.chances.reference[context][1]);
        self.counts.reference[context][1][usize::from(is_last)] += 1;
        [2 + u8::from(is_last), 0]
    }

    /// Returns what is known about a place near a block, if vectors may come
    /// from there.
    pub(super) fn near(&self, place: Place, [down, right]: [i8; 2]) -> Option<&Info> {
        let row = place.row.checked_add_signed(down.into())?;
        let column = place.column.checked_add_signed(right.into())?;
        (row < self.plan.extent.1 && column < self.part.columns)
            .then(|| &self.part.infos[row * self.part.columns + column])
    }

    /// Cuts a vector so that it does not lead further out of the picture than
    /// some border.
    pub(super) fn cut(&self, place: Place, own: Vector, border: i32) -> Vector {
        let (columns, rows) = self.plan.extent;
        let cut = |own: i16, at: usize, size: usize, count: usize| {
            let (at, size, count) = (at as i32, size as i32, count as i32);
            let least = -(at * 64) - border;
            let most = (count - size - at) * 64 + border;
            i32::from(own).min(most).max(least) as i16
        };
        Vector {
            y: cut(own.y, place.row, place.height, rows),
            x: cut(own.x, self.part.first + place.column, place.width, columns),
        }
    }

    /// Finds the two most likely vectors of a block for a reference, or of a
    /// part of a small block. `last` is what is known about the last frame, if
    /// vectors may come from there.
    pub(super) fn find(
        &self,
        place: Place,
        reference: u8,
        part: Option<usize>,
        last: Option<&[Part]>,
    ) -> [Vector; 2] {
        let mut out = [Vector::default(); 2];
        let mut count = 0;
        let mut add = |own: Vector| {
            if count == 0 || count == 1 && own != out[0] {
                out[count] = own;
                count += 1;
            }
            count == 2
        };
        let biases = &self.plan.header.biases;
        let same = |info: &Info| {
            let at = info.references.iter().position(|own| *own == reference);
            at.map(|at| info.vectors[at])
        };
        let before = last.and_then(|parts| {
            let column = self.part.first + place.column;
            let part = parts
                .iter()
                .find(|part| (part.first..part.first + part.columns).contains(&column))?;
            part.infos
                .get(place.row * part.columns + column - part.first)
        });
        'found: {
            let nears = &tables::NEAR[place.size];
            for (at, near) in nears.iter().enumerate() {
                let Some(info) = self.near(place, *near) else {
                    continue;
                };
                let Some(which) = info.references.iter().position(|own| *own == reference) else {
                    continue;
                };
                let own = match part {
                    Some(part) if at < 2 && near[1] == 0 => {
                        self.above.vectors[place.column * 2 + part % 2][which]
                    }
                    Some(part) if at < 2 => self.left.vectors[place.row % 8 * 2 + part / 2][which],
                    _ => info.vectors[which],
                };
                if add(own) {
                    break 'found;
                }
            }
            if let Some(own) = before.and_then(same)
                && add(own)
            {
                break 'found;
            }
            let mut add_other = |info: &Info| {
                let turned = |at: usize| {
                    let from = usize::from(info.references[at]);
                    let own = info.vectors[at];
                    if biases[from] == biases[usize::from(reference)] {
                        own
                    } else {
                        own.back()
                    }
                };
                let [first, second] = info.references;
                if first > 0 && first != reference && add(turned(0)) {
                    return true;
                }
                second > 0
                    && second != reference
                    && info.vectors[0] != info.vectors[1]
                    && add(turned(1))
            };
            for near in nears {
                if self.near(place, *near).is_some_and(&mut add_other) {
                    break 'found;
                }
            }
            let _ = before.is_some_and(&mut add_other);
        };
        out.map(|own| self.cut(place, own, BORDER))
    }

    /// Finds the likely vectors of a part of a small block, of which some may
    /// be known.
    fn find_part(
        &self,
        place: Place,
        reference: u8,
        part: usize,
        known: [Vector; 4],
    ) -> [Vector; 2] {
        let found = self.find(place, reference, Some(part), self.plan.last);
        let (first, others) = match part {
            0 => return found,
            1 | 2 => (known[0], [found[0], found[1], found[1], found[1]]),
            _ => (known[2], [known[1], known[0], found[0], found[1]]),
        };
        let second = others.into_iter().find(|own| *own != first);
        [first, second.unwrap_or_default()]
    }

    /// Reads how a block is predicted from other pictures.
    fn read_vectors(
        &mut self,
        place: Place,
        info: &mut Info,
        guess: &mut Guess,
        near: [Option<Info>; 2],
    ) {
        let plan = self.plan;
        info.references = self.read_references(info, near);
        let count = 1 + usize::from(info.references[1] > 0);
        for reference in &info.references[..count] {
            let own = &plan.references[usize::from(*reference) - 1];
            if own.is_none() {
                self.is_broken = true;
                return;
            }
        }
        let sum: u8 = tables::NEAR[place.size][..2]
            .iter()
            .filter_map(|near| self.near(place, *near))
            .map(|info| WEIGHTS[usize::from(info.mode)])
            .sum();
        let context = usize::from(SUMS[usize::from(sum)]);
        let is_small = place.size < EIGHT;
        let segment = usize::from(info.segment);
        if plan.header.feature(plan.kept, segment, SKIP).is_some() {
            info.mode = ZERO;
            if is_small {
                self.is_broken = true;
                return;
            }
        } else if !is_small {
            info.mode = self.read_vector_mode(context);
        }
        let mut likely = [[Vector::default(); 2]; 2];
        if is_small || info.mode != ZERO {
            for (likely, reference) in likely[..count].iter_mut().zip(info.references) {
                *likely = self.find(place, reference, None, plan.last).map(|own| {
                    let own = own.rounded(plan.header.has_fine_vectors);
                    self.cut(place, own, FAR_BORDER)
                });
            }
        }
        info.filter = plan.header.filter;
        if info.filter == ANY_FILTER {
            info.filter = self.read_filter(near);
        }
        if is_small {
            Self::each_part(place.size, |part| {
                info.mode = self.read_vector_mode(context);
                let mut own = likely;
                if matches!(info.mode, NEAREST | NEAR) {
                    for (list, own) in own[..count].iter_mut().enumerate() {
                        let known = guess.vectors.map(|own| own[list]);
                        *own = self.find_part(place, info.references[list], part, known);
                    }
                }
                guess.vectors[part] = self.read_vector(info.mode, own, count);
                Self::spread(place.size, part, &mut guess.vectors);
            });
        } else {
            guess.vectors = [self.read_vector(info.mode, likely, count); 4];
        }
        guess.modes = [info.mode; 4];
        info.vectors = guess.vectors[3];
        let x = place.column * 2;
        let above = &mut self.above.vectors[x..x + place.width * 2];
        for (at, own) in above.iter_mut().enumerate() {
            *own = guess.vectors[2 + at % 2];
        }
        let y = place.row % 8 * 2;
        let left = &mut self.left.vectors[y..y + place.height * 2];
        for (at, own) in left.iter_mut().enumerate() {
            *own = guess.vectors[1 + at % 2 * 2];
        }
    }

    /// Reads how a vector is found.
    fn read_vector_mode(&mut self, context: usize) -> u8 {
        let chances = &self.plan.chances.vector_modes[context];
        let mode = self.bits.tree(&VECTOR_MODE_TREE, chances);
        self.counts.vector_modes[context][usize::from(mode)] += 1;
        NEAREST + mode
    }

    /// Reads the filter of a block.
    fn read_filter(&mut self, near: [Option<Info>; 2]) -> u8 {
        let [above, left] = near.map(|near| match near {
            Some(near) if near.references[0] > 0 => near.filter,
            _ => 3,
        });
        let context = if left == above || above == 3 {
            left
        } else if left == 3 {
            above
        } else {
            3
        };
        let context = usize::from(context);
        let chances = &self.plan.chances.filters[context.min(3)];
        let filter = self.bits.tree(&FILTER_TREE, chances);
        self.counts.filters[context.min(3)][usize::from(filter)] += 1;
        filter
    }

    /// Returns the vectors that a mode stands for. `likely` are the two most
    /// likely ones for each reference.
    fn read_vector(&mut self, mode: u8, likely: [[Vector; 2]; 2], count: usize) -> [Vector; 2] {
        let mut out = [Vector::default(); 2];
        for (own, likely) in out[..count].iter_mut().zip(likely) {
            *own = match mode {
                NEAREST => likely[0],
                NEAR => likely[1],
                NEW => self.read_new_vector(likely[0]),
                _ => Vector::default(),
            };
        }
        out
    }

    /// Reads how a vector differs from the most likely one.
    fn read_new_vector(&mut self, likely: Vector) -> Vector {
        let chances = self.plan.chances;
        let has_fine = self.plan.header.has_fine_vectors && likely.is_short();
        let joint = self.bits.tree(&JOINT_TREE, &chances.joints);
        self.counts.joints[usize::from(joint)] += 1;
        let mut change = |at: usize| {
            let counts = &mut self.counts.vectors[at];
            read_change(&mut self.bits, &chances.vectors[at], counts, has_fine)
        };
        let y = i32::from(likely.y) + if joint >= 2 { change(0) } else { 0 };
        let x = i32::from(likely.x) + if joint % 2 == 1 { change(1) } else { 0 };
        let most = 1 << 14;
        self.is_broken |= y.abs() >= most || x.abs() >= most;
        Vector {
            y: y as i16,
            x: x as i16,
        }
    }

    /// Predicts a block from other pictures.
    pub(super) fn predict(&mut self, place: Place, info: &Info, guess: &Guess) {
        let halves = self.plan.kept.format.halves;
        let count = 1 + usize::from(info.references[1] > 0);
        for plane in 0..3 {
            let (right, below) = if plane == 0 {
                (0, 0)
            } else {
                (usize::from(halves.0), usize::from(halves.1))
            };
            let square = Square {
                x: ((self.part.first + place.column) * 8) >> right,
                y: (place.row * 8) >> below,
                width: (place.width * 8) >> right,
                height: (place.height * 8) >> below,
            };
            for list in 0..count {
                if place.size >= EIGHT {
                    let own = guess.vectors[0][list];
                    self.predict_square(place, info, (plane, list), square, own);
                    continue;
                }
                let (across, down) = (square.width / 4, square.height / 4);
                for part in 0..across * down {
                    let own = |more: usize| guess.vectors[(part + more) & 3][list];
                    let vector = match (plane > 0, halves) {
                        (false, _) | (_, (false, false)) => own(0),
                        (_, (false, true)) => mean(&[own(0), own(2)]),
                        (_, (true, false)) => mean(&[own(0), own(1)]),
                        _ => mean(&guess.vectors.map(|own| own[list])),
                    };
                    let square = Square {
                        x: square.x + part % across * 4,
                        y: square.y + part / across * 4,
                        width: 4,
                        height: 4,
                    };
                    self.predict_square(place, info, (plane, list), square, vector);
                }
            }
        }
    }

    /// Returns a vector of a block in a plane, in 16ths of samples, cut so that
    /// it does not lead further out of the picture than a decoder follows it.
    pub(super) fn clamped(&self, place: Place, plane: usize, vector: Vector) -> (i32, i32) {
        let plan = self.plan;
        let halves = if plane == 0 {
            (false, false)
        } else {
            plan.kept.format.halves
        };
        let cut = |own: i16, at: usize, size: usize, count: usize, is_half: bool| {
            let (at, size, count) = (at as i32, size as i32, count as i32);
            let half = i32::from(is_half);
            let border = (4 + ((size * 8) >> half)) << 4;
            let least = (-(at * 128) >> half) - border;
            let most = (((count - size - at) * 128) >> half) + border - 16;
            ((2 * i32::from(own)) >> half).min(most).max(least)
        };
        let column = self.part.first + place.column;
        (
            cut(vector.x, column, place.width, plan.extent.0, halves.0),
            cut(vector.y, place.row, place.height, plan.extent.1, halves.1),
        )
    }

    /// Predicts a part of a plane of a block from one other picture.
    fn predict_square(
        &mut self,
        place: Place,
        info: &Info,
        (plane, list): (usize, usize),
        mut square: Square,
        vector: Vector,
    ) {
        let plan = self.plan;
        let halves = if plane == 0 {
            (false, false)
        } else {
            plan.kept.format.halves
        };
        let vector = self.clamped(place, plane, vector);
        let end = (plan.extent.0 * 8) >> u32::from(halves.0);
        let below = (plan.extent.1 * 8) >> u32::from(halves.1);
        square.width = square.width.min(end - square.x);
        square.height = square.height.min(below - square.y);
        let Some(reference) = &plan.references[usize::from(info.references[list]) - 1] else {
            return;
        };
        let canvas = &mut self.planes[plane];
        let first = (self.part.first * 8) >> u32::from(halves.0);
        let to = Target {
            at: square.y * canvas.stride + square.x - first,
            samples: canvas.samples,
            stride: canvas.stride,
        };
        let filter = &tables::FILTERS[usize::from(info.filter & 3)];
        reference.predict(
            plane,
            halves,
            square,
            vector,
            filter,
            list > 0,
            &mut self.room,
            to,
        );
    }

    /// Notes that a block has no coefficients.
    fn clear_used(&mut self, place: Place) {
        let halves = self.plan.kept.format.halves;
        for plane in 0..3 {
            let (right, below) = if plane == 0 {
                (0, 0)
            } else {
                (usize::from(halves.0), usize::from(halves.1))
            };
            let (x, y) = ((place.column * 2) >> right, (place.row % 8 * 2) >> below);
            let (width, height) = ((place.width * 2) >> right, (place.height * 2) >> below);
            self.above.used[plane][x..x + width].fill(0);
            self.left.used[plane][y..y + height].fill(0);
        }
    }

    /// Reads the coefficients of a block and adds them to what is predicted,
    /// which is done here if that depends on the neighbors. Returns whether
    /// there are any.
    fn rebuild(&mut self, place: Place, info: &Info, guess: &Guess) -> bool {
        let plan = self.plan;
        let is_inter = info.references[0] > 0;
        let steps = &plan.steps[usize::from(info.segment)];
        let mut has_any = false;
        for plane in 0..3 {
            let is_tint = plane > 0;
            let halves = if is_tint {
                plan.kept.format.halves
            } else {
                (false, false)
            };
            let (right, below) = (usize::from(halves.0), usize::from(halves.1));
            let size = if is_tint {
                info.tint_transform(halves)
            } else {
                info.transform
            };
            let size = usize::from(size);
            let step = 1 << size;
            let (left, top) = ((place.column * 2) >> right, (place.row * 2) >> below);
            let (width, height) = ((place.width * 2) >> right, (place.height * 2) >> below);
            let first = (self.part.first * 2) >> right;
            let end = ((plan.extent.0 * 2) >> right) - first;
            let bottom = (plan.extent.1 * 2) >> below;
            for y in (0..height.min(bottom - top)).step_by(step) {
                for x in (0..width.min(end - left)).step_by(step) {
                    let part = y * 2 + x;
                    let mode = match (is_tint, place.size < EIGHT) {
                        (true, _) => guess.tint,
                        (false, true) => guess.modes[part & 3],
                        (false, false) => info.mode,
                    };
                    let at = (left + x, top + y);
                    if !is_inter {
                        let around = self.around(plane, at, (end, bottom), step, x + step < width);
                        let canvas = &mut self.planes[plane];
                        let to = Target {
                            at: (at.1 * canvas.stride + at.0) * 4,
                            samples: canvas.samples,
                            stride: canvas.stride,
                        };
                        intra::predict(to, size, mode, &around, plan.most);
                    }
                    if info.is_skipped {
                        continue;
                    }
                    let kind = if is_tint
                        || size == 3
                        || size == 0 && (is_inter || plan.header.is_lossless)
                    {
                        0
                    } else {
                        TURNS[usize::from(mode)]
                    };
                    let above = &mut self.above.used[plane][at.0..at.0 + step];
                    let beside = at.1 % (16 >> below);
                    let left = &mut self.left.used[plane][beside..beside + step];
                    let is_used = |own: &[u8]| usize::from(own.iter().any(|own| *own > 0));
                    let reach = tokens::read::<P>(
                        &mut self.bits,
                        &plan.chances.coefficients[size][usize::from(is_tint)]
                            [usize::from(is_inter)],
                        &mut self.counts.tokens[size][usize::from(is_tint)][usize::from(is_inter)],
                        tokens::places_of(size, kind),
                        is_used(above) + is_used(left),
                        Scale {
                            steps: steps[usize::from(is_tint)],
                            is_halved: size == 3,
                            depth: plan.kept.format.depth,
                        },
                        &mut self.seen,
                        &mut self.coefficients,
                    );
                    let is_used = u8::from(reach > 0);
                    for (place, own) in above.iter_mut().enumerate() {
                        *own = if at.0 + place < end { is_used } else { 0 };
                    }
                    for (place, own) in left.iter_mut().enumerate() {
                        *own = if at.1 + place < bottom { is_used } else { 0 };
                    }
                    if reach == 0 {
                        continue;
                    }
                    has_any = true;
                    let canvas = &mut self.planes[plane];
                    let to = Target {
                        at: (at.1 * canvas.stride + at.0) * 4,
                        samples: canvas.samples,
                        stride: canvas.stride,
                    };
                    let turn = Turn {
                        size,
                        kind,
                        reach,
                        is_lossless: plan.header.is_lossless,
                        most: plan.most,
                    };
                    P::inverse(&mut self.coefficients, to, turn);
                }
            }
            if !info.is_skipped {
                let above = &mut self.above.used[plane];
                above[(left + width).min(end)..left + width].fill(0);
                let beside = top % (16 >> below);
                let seen = height.min(bottom - top);
                self.left.used[plane][beside + seen..beside + height].fill(0);
            }
        }
        has_any
    }

    /// Returns the samples around a square of four times `step` samples.
    /// `at` and `end` count four samples each. `has_right` tells whether the
    /// block goes on to the right.
    pub(super) fn around(
        &self,
        plane: usize,
        at: (usize, usize),
        end: (usize, usize),
        step: usize,
        has_right: bool,
    ) -> Around<P> {
        let canvas = &self.planes[plane];
        let side = step * 4;
        let base = (self.plan.most + 1) / 2;
        let below = P::cut(base - 1, self.plan.most);
        let over = P::cut(base + 1, self.plan.most);
        let (has_left, has_above) = (at.0 > 0, at.1 > 0);
        let mut out = Around {
            above: [below; 64],
            left: [over; 32],
            corner: below,
            has_above,
            has_left,
        };
        let from = (at.1 * canvas.stride + at.0) * 4;
        if has_above {
            let row = from - canvas.stride;
            let want = if step == 1 && has_right { 8 } else { side };
            let count = want.min((end.0 - at.0) * 4);
            out.above[..count].copy_from_slice(&canvas.samples[row..row + count]);
            let last = out.above[count - 1];
            out.above[count..side * 2].fill(last);
            out.corner = if has_left {
                canvas.samples[row - 1]
            } else {
                over
            };
        }
        if has_left {
            let count = side.min((end.1 - at.1) * 4);
            for (y, own) in out.left[..count].iter_mut().enumerate() {
                *own = canvas.samples[from + y * canvas.stride - 1];
            }
            let last = out.left[count - 1];
            out.left[count..side].fill(last);
        }
        out
    }
}

/// Returns the mean of vectors.
fn mean(vectors: &[Vector]) -> Vector {
    let count = vectors.len() as i32;
    let mean = |get: fn(&Vector) -> i16| {
        let sum: i32 = vectors.iter().map(|own| i32::from(get(own))).sum();
        ((sum + sum.signum() * count / 2) / count) as i16
    };
    Vector {
        y: mean(|own| own.y),
        x: mean(|own| own.x),
    }
}

/// Reads how a part of a vector changes.
fn read_change(
    bits: &mut Bits<'_>,
    chances: &VectorChances,
    counts: &mut VectorCounts,
    has_fine: bool,
) -> i32 {
    let is_back = bits.bit(chances.sign);
    counts.sign[usize::from(is_back)] += 1;
    let class = usize::from(bits.tree(&CLASS_TREE, &chances.class));
    counts.class[class] += 1;
    let size = if class == 0 {
        let whole = usize::from(bits.bit(chances.small));
        counts.small[whole] += 1;
        let quarter = bits.tree(&QUARTER_TREE, &chances.small_quarters[whole]);
        counts.small_quarters[whole][usize::from(quarter)] += 1;
        let eighth = !has_fine || bits.bit(chances.small_eighth);
        counts.small_eighth[usize::from(eighth)] += 1;
        whole << 3 | usize::from(quarter) << 1 | usize::from(eighth)
    } else {
        let mut whole = 0;
        for at in 0..class {
            let bit = usize::from(bits.bit(chances.bits[at]));
            counts.bits[at][bit] += 1;
            whole |= bit << at;
        }
        let quarter = bits.tree(&QUARTER_TREE, &chances.quarters);
        counts.quarters[usize::from(quarter)] += 1;
        let eighth = !has_fine || bits.bit(chances.eighth);
        counts.eighth[usize::from(eighth)] += 1;
        (2 << (class + 2)) + (whole << 3 | usize::from(quarter) << 1 | usize::from(eighth))
    };
    let size = size as i32 + 1;
    if is_back { -size } else { size }
}

/// Which chances references have by those above and to the left.
pub(super) mod contexts {
    /// The references of the blocks above and to the left, if there are any.
    type Near = [Option<[u8; 2]>; 2];

    /// Reports whether one of the references is another.
    fn has(own: [u8; 2], other: u8) -> usize {
        usize::from(own.contains(&other))
    }

    /// For whether a block has two references. `fixed` is the one that all
    /// pairs have.
    pub fn pair(near: Near, fixed: u8) -> usize {
        let is_fixed = |own: [u8; 2]| usize::from(own[0] == fixed);
        match near {
            [Some(a), Some(b)] => match (a[1] == 0, b[1] == 0) {
                (true, true) => is_fixed(a) ^ is_fixed(b),
                (true, false) => 2 + (is_fixed(a) | usize::from(a[0] == 0)),
                (false, true) => 2 + (is_fixed(b) | usize::from(b[0] == 0)),
                (false, false) => 4,
            },
            [Some(one), None] | [None, Some(one)] => {
                if one[1] == 0 {
                    is_fixed(one)
                } else {
                    3
                }
            }
            [None, None] => 1,
        }
    }

    /// For the other reference of a pair. `others` are those it may be and
    /// `at` is where it is in pairs.
    pub fn other(near: Near, fixed: u8, others: [u8; 2], at: usize) -> usize {
        let own = |own: [u8; 2]| if own[1] == 0 { own[0] } else { own[at] };
        let differs = |one: [u8; 2]| usize::from(own(one) != others[1]);
        match near {
            [Some([0, _]), Some([0, _])] | [None, None] => 2,
            [Some(one), Some([0, _])] | [Some([0, _]), Some(one)] => 1 + 2 * differs(one),
            [Some(a), Some(b)] => {
                let (first, second) = (own(a), own(b));
                if first == second && first == others[1] {
                    return 0;
                }
                match (a[1] == 0, b[1] == 0) {
                    (true, true) => {
                        if first == fixed && second == others[0]
                            || second == fixed && first == others[0]
                        {
                            4
                        } else if first == second {
                            3
                        } else {
                            1
                        }
                    }
                    (false, false) => {
                        if first == second {
                            4
                        } else {
                            2
                        }
                    }
                    (is_single, _) => {
                        let (single, pair) = if is_single {
                            (first, second)
                        } else {
                            (second, first)
                        };
                        if pair == others[1] && single != others[1] {
                            1
                        } else if single == others[1] && pair != others[1] {
                            2
                        } else {
                            4
                        }
                    }
                }
            }
            [Some([0, _]), None] | [None, Some([0, _])] => 2,
            [Some(one), None] | [None, Some(one)] => {
                if one[1] == 0 {
                    3 * differs(one)
                } else {
                    4 * differs(one)
                }
            }
        }
    }

    /// For whether a single reference is not the last picture.
    pub fn first(near: Near) -> usize {
        let is_last = |own: [u8; 2]| usize::from(own[0] == 1);
        match near {
            [Some([0, _]), Some([0, _])] | [None, None] => 2,
            [Some(one), Some([0, _])] | [Some([0, _]), Some(one)] => {
                if one[1] == 0 {
                    4 * is_last(one)
                } else {
                    1 + has(one, 1)
                }
            }
            [Some(a), Some(b)] => match (a[1] == 0, b[1] == 0) {
                (true, true) => 2 * is_last(a) + 2 * is_last(b),
                (false, false) => 1 + (has(a, 1) | has(b, 1)),
                (is_single, _) => {
                    let (single, pair) = if is_single { (a, b) } else { (b, a) };
                    3 * is_last(single) + has(pair, 1)
                }
            },
            [Some([0, _]), None] | [None, Some([0, _])] => 2,
            [Some(one), None] | [None, Some(one)] => {
                if one[1] == 0 {
                    4 * is_last(one)
                } else {
                    1 + has(one, 1)
                }
            }
        }
    }

    /// For which of the other two a single reference is.
    pub fn second(near: Near) -> usize {
        let is_golden = |own: [u8; 2]| usize::from(own[0] == 2);
        match near {
            [Some([0, _]), Some([0, _])] | [None, None] => 2,
            [Some(one), Some([0, _])] | [Some([0, _]), Some(one)] => match one {
                [1, 0] => 3,
                [_, 0] => 4 * is_golden(one),
                _ => 1 + 2 * has(one, 2),
            },
            [Some(a), Some(b)] => match (a[1] == 0, b[1] == 0) {
                (true, true) => match (a[0], b[0]) {
                    (1, 1) => 3,
                    (1, _) => 4 * is_golden(b),
                    (_, 1) => 4 * is_golden(a),
                    _ => 2 * is_golden(a) + 2 * is_golden(b),
                },
                (false, false) => {
                    if a == b {
                        3 * has(a, 2)
                    } else {
                        2
                    }
                }
                (is_single, _) => {
                    let (single, pair) = if is_single { (a, b) } else { (b, a) };
                    match single[0] {
                        2 => 3 + has(pair, 2),
                        3 => has(pair, 2),
                        _ => 1 + 2 * has(pair, 2),
                    }
                }
            },
            [Some([0, _] | [1, 0]), None] | [None, Some([0, _] | [1, 0])] => 2,
            [Some(one), None] | [None, Some(one)] => {
                if one[1] == 0 {
                    4 * is_golden(one)
                } else {
                    3 * has(one, 2)
                }
            }
        }
    }
}
