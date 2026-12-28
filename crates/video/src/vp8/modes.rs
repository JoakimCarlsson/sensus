//! Reads how the blocks of VP8 are predicted.

use super::bits::Bits;
use super::blocks::{HE, TM, VE};
use super::header::{Chances, Likely};
use super::tables::SMALL_MODES;

/// Stands for a block whose small blocks have their own modes.
pub(super) const SMALL: u8 = 10;
/// Stands for a block that is moved as it is.
pub(super) const ZERO: u8 = 11;
/// Stands for a block with one vector.
pub(super) const MOVED: u8 = 12;
/// Stands for a block whose small blocks have their own vectors.
pub(super) const SPLIT: u8 = 13;

/// The way to modes of blocks in key frames.
pub(super) const KEY_TREE: [i8; 8] = [
    -(SMALL as i8),
    2,
    4,
    6,
    0,
    -(VE as i8),
    -(HE as i8),
    -(TM as i8),
];
/// The way to modes of blocks in other frames.
pub(super) const MODE_TREE: [i8; 8] = [
    0,
    2,
    4,
    6,
    -(VE as i8),
    -(HE as i8),
    -(TM as i8),
    -(SMALL as i8),
];
/// The way to modes of colour.
pub(super) const TINT_TREE: [i8; 6] = [0, 2, -(VE as i8), 4, -(HE as i8), -(TM as i8)];
/// The way to modes of small blocks.
pub(super) const SMALL_TREE: [i8; 18] = [
    0, 2, -1, 4, -2, 6, 8, 12, -3, 10, -5, -6, -4, 14, -7, 16, -8, -9,
];
/// The way to short parts of vectors.
pub(super) const SHORT_TREE: [i8; 14] = [2, 8, 4, 6, 0, -1, -2, -3, 10, 12, -4, -5, -6, -7];
/// The way to how blocks with several vectors are split.
pub(super) const SPLIT_TREE: [i8; 6] = [-3, 2, -2, 4, 0, -1];
/// The way to vectors of small blocks: those from the left, from above, none
/// or a new one.
pub(super) const PART_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];

/// The chances of modes of blocks in key frames.
pub(super) const KEY_CHANCES: [u8; 4] = [145, 156, 163, 128];
/// The chances of modes of colour in key frames.
pub(super) const KEY_TINTS: [u8; 3] = [142, 114, 183];
/// The chances of how blocks with several vectors are split.
pub(super) const SPLIT_CHANCES: [u8; 3] = [110, 111, 150];
/// The chances of modes of small blocks in frames that are no key frames.
pub(super) const SMALL_CHANCES: [u8; 9] = [120, 90, 79, 133, 87, 85, 80, 111, 151];
/// The chances of kinds of vectors by how often such are near.
pub(super) const CENSUS: [[u8; 4]; 6] = [
    [7, 1, 1, 143],
    [14, 18, 14, 107],
    [135, 64, 57, 68],
    [60, 56, 128, 65],
    [159, 134, 128, 34],
    [234, 188, 128, 28],
];
/// The chances of vectors of small blocks by those above and to the left.
pub(super) const PART_CHANCES: [[u8; 3]; 5] = [
    [147, 136, 18],
    [106, 145, 1],
    [179, 121, 1],
    [223, 1, 34],
    [208, 1, 1],
];
/// The part that each small block belongs to, by how a block is split.
pub(super) const PARTS: [[u8; 16]; 4] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1],
    [0, 0, 1, 1, 0, 0, 1, 1, 2, 2, 3, 3, 2, 2, 3, 3],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
];

/// A vector in quarters of pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Vector {
    /// Downwards.
    pub y: i32,
    /// To the right.
    pub x: i32,
}

/// How a block is predicted.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Info {
    /// The picture it comes from: 0 for none, then the last, the golden and the
    /// other one.
    pub reference: u8,
    /// How it is predicted.
    pub mode: u8,
    /// Its vector, or the one of its last small block.
    pub vector: Vector,
}

impl Info {
    /// Returns the kind of prediction that its smoothing depends on.
    pub fn kind(&self) -> usize {
        match self.mode {
            SMALL => 0,
            MOVED => 2,
            SPLIT => 3,
            _ => 1,
        }
    }

    /// Reports whether its small blocks are predicted by themselves.
    pub fn is_small(&self) -> bool {
        matches!(self.mode, SMALL | SPLIT)
    }
}

/// What blocks must know about one beside them.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Side {
    /// How it is predicted.
    pub info: Info,
    /// The modes of its four small blocks on that side.
    pub modes: [u8; 4],
    /// Their vectors.
    pub vectors: [Vector; 4],
    /// Which of them, of those of colour and of the means have coefficients.
    pub used: [u8; 9],
}

/// How the parts of a block are predicted.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Guess {
    /// The modes of small blocks.
    pub modes: [u8; 16],
    /// The mode of colour.
    pub tint: u8,
    /// The vectors of small blocks.
    pub vectors: [Vector; 16],
    /// Whether not all four small blocks of a quarter have the same vector.
    pub is_fine: bool,
}

/// Where a block is.
#[derive(Clone, Copy)]
pub(super) struct Place {
    /// Its column and row.
    pub at: (usize, usize),
    /// How many columns and rows there are.
    pub extent: (usize, usize),
}

impl Place {
    /// Cuts a vector so that it leads at most one block out of the picture.
    pub fn cut(self, own: Vector) -> Vector {
        let cut = |own: i32, at: usize, count: usize| {
            let (at, count) = (at as i32, count as i32);
            own.clamp(-(at + 1) * 64, (count - at) * 64)
        };
        Vector {
            y: cut(own.y, self.at.1, self.extent.1),
            x: cut(own.x, self.at.0, self.extent.0),
        }
    }
}

/// The vectors of the blocks near one.
pub(super) struct Near {
    /// The one that is found most, the next one and another.
    pub vectors: [Vector; 3],
    /// How often there is none, the first and the second, and how often blocks
    /// are split.
    pub counts: [usize; 4],
    /// The one new vectors are written as a change of.
    pub best: Vector,
}

impl Near {
    /// Looks at the blocks above, to the left and above to the left of one that
    /// comes from a picture. `biases` tells which vectors are turned around.
    pub fn of(
        place: Place,
        biases: [bool; 4],
        reference: u8,
        (above, left, corner): (Info, Info, Info),
    ) -> Near {
        let mut near = [Vector::default(); 3];
        let mut counts = [0usize; 4];
        let mut last = 0;
        for (own, weight) in [(above, 2), (left, 2), (corner, 1)] {
            if own.reference == 0 {
                continue;
            }
            if own.vector == Vector::default() {
                counts[0] += weight;
                continue;
            }
            let mut vector = own.vector;
            let bias = |reference: u8| biases[usize::from(reference)];
            if bias(own.reference) != bias(reference) {
                vector = Vector {
                    y: -vector.y,
                    x: -vector.x,
                };
            }
            if last == 0 || vector != near[last - 1] {
                near[last] = vector;
                last += 1;
            }
            counts[last] += weight;
        }
        if counts[3] > 0 && near[2] == near[0] {
            counts[1] += 1;
        }
        let split = |own: Info| usize::from(own.mode == SPLIT);
        counts[3] = (split(above) + split(left)) * 2 + split(corner);
        if counts[2] > counts[1] {
            counts.swap(1, 2);
            near.swap(0, 1);
        }
        let best = if counts[1] >= counts[0] {
            place.cut(near[0])
        } else {
            Vector::default()
        };
        Near {
            vectors: near,
            counts,
            best,
        }
    }

    /// Returns the chances of the kinds of vectors.
    pub fn chances(&self) -> [u8; 4] {
        std::array::from_fn(|at| CENSUS[self.counts[at]][at])
    }
}

/// Returns which chances a vector of a small block has by those to the left and
/// above.
pub(super) fn part_chances(side: Vector, up: Vector) -> &'static [u8; 3] {
    let zero = Vector::default();
    let context = if side == up {
        3 + usize::from(up == zero)
    } else if up == zero {
        2
    } else {
        usize::from(side == zero)
    };
    &PART_CHANCES[context]
}

/// Reads modes and vectors.
pub(super) struct Modes<'b, 'd> {
    /// The bits.
    pub bits: &'b mut Bits<'d>,
    /// The chances.
    pub chances: &'b Chances,
    /// Which vectors are turned around.
    pub biases: [bool; 4],
}

impl Modes<'_, '_> {
    /// Reads how a block of a key frame is predicted and leaves what the next
    /// ones must know.
    pub fn read_key(&mut self, above: &mut Side, left: &mut Side) -> (Info, Guess) {
        let mode = self.bits.tree(&KEY_TREE, &KEY_CHANCES);
        let mut guess = Guess::default();
        if mode == SMALL {
            for at in 0..16 {
                let (up, side) = (&mut above.modes[at % 4], &mut left.modes[at / 4]);
                let chances = &SMALL_MODES[usize::from(*up)][usize::from(*side)];
                let own = self.bits.tree(&SMALL_TREE, chances);
                (*up, *side, guess.modes[at]) = (own, own, own);
            }
        } else {
            (above.modes, left.modes) = ([mode; 4], [mode; 4]);
        }
        guess.tint = self.bits.tree(&TINT_TREE, &KEY_TINTS);
        let info = Info {
            mode,
            ..Info::default()
        };
        (info, guess)
    }

    /// Reads how a block of another frame is predicted and leaves what the next
    /// ones must know. `corner` is the block above to the left.
    pub fn read(
        &mut self,
        likely: Likely,
        place: Place,
        above: &mut Side,
        left: &mut Side,
        corner: Info,
    ) -> (Info, Guess) {
        let mut info = Info::default();
        let mut guess = Guess::default();
        if self.bits.bit(likely.none) {
            info.reference = 1;
            if self.bits.bit(likely.last) {
                info.reference = 2 + u8::from(self.bits.bit(likely.golden));
            }
            self.read_vectors(place, &mut info, &mut guess, (above, left, corner));
        } else {
            info.mode = self.bits.tree(&MODE_TREE, &self.chances.modes);
            if info.mode == SMALL {
                let bits = &mut *self.bits;
                guess.modes = std::array::from_fn(|_| bits.tree(&SMALL_TREE, &SMALL_CHANCES));
            }
            guess.tint = self.bits.tree(&TINT_TREE, &self.chances.tints);
        }
        above.vectors = std::array::from_fn(|at| guess.vectors[12 + at]);
        left.vectors = std::array::from_fn(|at| guess.vectors[at * 4 + 3]);
        (above.info, left.info) = (info, info);
        (info, guess)
    }

    /// Reads the vectors of a block.
    fn read_vectors(
        &mut self,
        place: Place,
        info: &mut Info,
        guess: &mut Guess,
        (above, left, corner): (&Side, &Side, Info),
    ) {
        let near = Near::of(
            place,
            self.biases,
            info.reference,
            (above.info, left.info, corner),
        );
        let chances = near.chances();
        let mut is_next = |at: usize| self.bits.bit(chances[at]);
        if !is_next(0) {
            info.mode = ZERO;
            return;
        }
        info.mode = MOVED;
        let vector = if !is_next(1) {
            place.cut(near.vectors[0])
        } else if !is_next(2) {
            place.cut(near.vectors[1])
        } else if !is_next(3) {
            self.read_vector(near.best)
        } else {
            info.mode = SPLIT;
            self.read_parts(near.best, guess, above, left);
            info.vector = guess.vectors[15];
            return;
        };
        info.vector = vector;
        guess.vectors = [vector; 16];
    }

    /// Reads the vectors of the parts of a block.
    fn read_parts(&mut self, best: Vector, guess: &mut Guess, above: &Side, left: &Side) {
        let how = self.bits.tree(&SPLIT_TREE, &SPLIT_CHANCES);
        guess.is_fine = how == 3;
        let parts = &PARTS[usize::from(how)];
        let mut next = 0;
        for at in 0..16 {
            if parts[at] != next {
                continue;
            }
            let up = if at < 4 {
                above.vectors[at]
            } else {
                guess.vectors[at - 4]
            };
            let side = if at % 4 == 0 {
                left.vectors[at / 4]
            } else {
                guess.vectors[at - 1]
            };
            let zero = Vector::default();
            let vector = match self.bits.tree(&PART_TREE, part_chances(side, up)) {
                0 => side,
                1 => up,
                2 => zero,
                _ => self.read_vector(best),
            };
            for (own, part) in guess.vectors.iter_mut().zip(parts) {
                if *part == next {
                    *own = vector;
                }
            }
            next += 1;
        }
    }

    /// Reads how a vector differs from another.
    fn read_vector(&mut self, from: Vector) -> Vector {
        let y = from.y + self.read_change(0);
        let x = from.x + self.read_change(1);
        Vector { y, x }
    }

    /// Reads how a part of a vector changes.
    fn read_change(&mut self, which: usize) -> i32 {
        let [is_long, is_back, chances @ ..] = &self.chances.vectors[which];
        let (short, long) = chances.split_at(7);
        let bits = &mut *self.bits;
        let mut size = 0;
        if bits.bit(*is_long) {
            for at in [0, 1, 2, 9, 8, 7, 6, 5, 4] {
                size |= i32::from(bits.bit(long[at])) << at;
            }
            if size < 16 || bits.bit(long[3]) {
                size |= 8;
            }
        } else {
            size = bits.tree(&SHORT_TREE, short).into();
        }
        if size > 0 && bits.bit(*is_back) {
            -size
        } else {
            size
        }
    }
}
