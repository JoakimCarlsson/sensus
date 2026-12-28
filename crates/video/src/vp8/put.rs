//! Writes how the blocks of VP8 are predicted.

use super::header::Chances;
use super::modes::{
    Guess, Info, KEY_CHANCES, KEY_TINTS, KEY_TREE, MODE_TREE, MOVED, Near, PART_TREE, PARTS, Place,
    SHORT_TREE, SMALL, SMALL_CHANCES, SMALL_TREE, SPLIT, SPLIT_CHANCES, SPLIT_TREE, Side,
    TINT_TREE, Vector, ZERO, part_chances,
};
use super::tables::{SMALL_MODES, VECTOR_UPDATES};
use super::writer::{BIT, Writer, chance_of, price, walk};

/// The longest change of a vector that can be written.
pub(super) const MOST_CHANGE: i32 = 1023;

/// What was chosen for a block.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Choice {
    /// How it is predicted.
    pub info: Info,
    /// How its parts are.
    pub guess: Guess,
    /// How it is split if it has several vectors.
    pub split: u8,
    /// Whether it has no coefficients.
    pub is_skipped: bool,
}

/// Something bits with chances are given to. Chances that may change have a
/// place; the others none.
pub(super) trait Sink {
    /// Takes a bit.
    fn take(&mut self, bit: bool, chance: u8, place: Option<usize>);
}

/// Counts bits by the place of their chance.
#[derive(Clone, Debug)]
pub(super) struct Counts([[u32; 2]; PLACES]);

/// Adds up what bits cost.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Price(pub u32);

/// The place of the chance that a block comes from another picture, before those
/// of the last and the golden one.
const REFERENCES: usize = 0;
/// The place of the chance that a block has no coefficients.
const SKIPS: usize = 3;
/// The places of the chances of modes.
const MODES: usize = 4;
/// The places of the chances of modes of colour.
const TINTS: usize = 8;
/// The places of the chances of vectors.
const VECTORS: usize = 11;
/// How many places there are.
const PLACES: usize = VECTORS + 2 * 19;

impl Default for Counts {
    fn default() -> Counts {
        Counts([[0; 2]; PLACES])
    }
}

impl Sink for Counts {
    fn take(&mut self, bit: bool, _: u8, place: Option<usize>) {
        if let Some(place) = place {
            self.0[place][usize::from(bit)] += 1;
        }
    }
}

impl Sink for Price {
    fn take(&mut self, bit: bool, chance: u8, _: Option<usize>) {
        self.0 += price(bit, chance);
    }
}

impl Sink for Writer {
    fn take(&mut self, bit: bool, chance: u8, _: Option<usize>) {
        self.put(bit, chance);
    }
}

/// The chances of a frame that are written before its blocks.
#[derive(Clone, Copy, Debug)]
pub(super) struct Likely {
    /// That a block has coefficients.
    pub skipped: u8,
    /// That it comes from no other picture, from the last one, and from the
    /// golden one of the others.
    pub references: [u8; 3],
}

impl Default for Likely {
    fn default() -> Likely {
        Likely {
            skipped: 128,
            references: [32, 220, 200],
        }
    }
}

/// Puts a value as a way through a tree.
fn put_tree(sink: &mut impl Sink, tree: &[i8], chances: &[u8], value: u8, place: Option<usize>) {
    walk(tree, value, &mut |node, bit| {
        sink.take(bit, chances[node], place.map(|place| place + node));
    });
}

/// Puts how a part of a vector changes.
fn put_change(sink: &mut impl Sink, chances: &Chances, which: usize, change: i32) {
    let own = &chances.vectors[which];
    let mut take = |bit: bool, at: usize| {
        sink.take(bit, own[at], Some(VECTORS + which * 19 + at));
    };
    let size = change.abs();
    take(size > 7, 0);
    if size > 7 {
        for at in [0, 1, 2, 9, 8, 7, 6, 5, 4] {
            take(size >> at & 1 == 1, 9 + at);
        }
        if size > 15 {
            take(size >> 3 & 1 == 1, 12);
        }
    } else {
        walk(&SHORT_TREE, size as u8, &mut |node, bit| {
            take(bit, 2 + node)
        });
    }
    if size > 0 {
        take(change < 0, 1);
    }
}

/// Puts a vector as a change of another.
pub(super) fn put_vector(sink: &mut impl Sink, chances: &Chances, own: Vector, from: Vector) {
    put_change(sink, chances, 0, own.y - from.y);
    put_change(sink, chances, 1, own.x - from.x);
}

/// Puts which picture a block comes from.
pub(super) fn put_reference(sink: &mut impl Sink, likely: &Likely, reference: u8) {
    let [none, last, golden] = likely.references;
    sink.take(reference > 0, none, Some(REFERENCES));
    if reference > 0 {
        sink.take(reference > 1, last, Some(REFERENCES + 1));
        if reference > 1 {
            sink.take(reference > 2, golden, Some(REFERENCES + 2));
        }
    }
}

/// Puts how the brightness of a block that comes from no other picture is
/// predicted, without what is said of its small blocks.
pub(super) fn put_mode(sink: &mut impl Sink, chances: &Chances, is_key: bool, mode: u8) {
    if is_key {
        put_tree(sink, &KEY_TREE, &KEY_CHANCES, mode, None);
    } else {
        put_tree(sink, &MODE_TREE, &chances.modes, mode, Some(MODES));
    }
}

/// Puts how the colour of a block is predicted.
pub(super) fn put_tint(sink: &mut impl Sink, chances: &Chances, is_key: bool, mode: u8) {
    if is_key {
        put_tree(sink, &TINT_TREE, &KEY_TINTS, mode, None);
    } else {
        put_tree(sink, &TINT_TREE, &chances.tints, mode, Some(TINTS));
    }
}

/// Puts how a small block is predicted. For key frames the modes of those above
/// and to the left are given.
pub(super) fn put_small(sink: &mut impl Sink, around: Option<(u8, u8)>, mode: u8) {
    let chances = around.map_or(&SMALL_CHANCES, |(up, side)| {
        &SMALL_MODES[usize::from(up)][usize::from(side)]
    });
    put_tree(sink, &SMALL_TREE, chances, mode, None);
}

/// Returns how a vector is best written: as one of those near it or as a new
/// one, with the number of ones before the zero that ends the kinds.
pub(super) fn kind_of(near: &Near, place: Place, vector: Vector) -> u8 {
    if vector == Vector::default() {
        0
    } else if vector == place.cut(near.vectors[0]) {
        1
    } else if vector == place.cut(near.vectors[1]) {
        2
    } else {
        3
    }
}

/// Puts the vector of a whole block.
pub(super) fn put_moved(
    sink: &mut impl Sink,
    chances: &Chances,
    near: &Near,
    place: Place,
    vector: Vector,
) {
    let (kind, own) = (kind_of(near, place, vector), near.chances());
    for at in 0..kind {
        sink.take(true, own[usize::from(at)], None);
    }
    sink.take(false, own[usize::from(kind)], None);
    if kind == 3 {
        put_vector(sink, chances, vector, near.best);
    }
}

/// Puts the vectors of the parts of a block.
pub(super) fn put_parts(
    sink: &mut impl Sink,
    chances: &Chances,
    near: &Near,
    (above, left): (&Side, &Side),
    (vectors, split): (&[Vector; 16], u8),
) {
    for chance in near.chances() {
        sink.take(true, chance, None);
    }
    put_tree(sink, &SPLIT_TREE, &SPLIT_CHANCES, split, None);
    let mut next = 0;
    for (at, part) in PARTS[usize::from(split)].iter().enumerate() {
        if *part != next {
            continue;
        }
        next += 1;
        let up = if at < 4 {
            above.vectors[at]
        } else {
            vectors[at - 4]
        };
        let side = if at % 4 == 0 {
            left.vectors[at / 4]
        } else {
            vectors[at - 1]
        };
        let own = vectors[at];
        let kind = if own == side {
            0
        } else if own == up {
            1
        } else if own == Vector::default() {
            2
        } else {
            3
        };
        put_tree(sink, &PART_TREE, part_chances(side, up), kind, None);
        if kind == 3 {
            put_vector(sink, chances, own, near.best);
        }
    }
}

/// Puts all that is said of the prediction of a block, and leaves what the next
/// ones must know.
pub(super) fn put_block(
    sink: &mut impl Sink,
    (chances, likely): (&Chances, &Likely),
    is_key: bool,
    place: Place,
    own: &Choice,
    (above, left, corner): (&mut Side, &mut Side, Info),
) {
    sink.take(own.is_skipped, likely.skipped, Some(SKIPS));
    let info = own.info;
    if !is_key {
        put_reference(sink, likely, info.reference);
    }
    if info.reference > 0 {
        let around = (above.info, left.info, corner);
        let near = Near::of(place, [false; 4], info.reference, around);
        if info.mode == SPLIT {
            let parts = (&own.guess.vectors, own.split);
            put_parts(sink, chances, &near, (above, left), parts);
        } else {
            put_moved(sink, chances, &near, place, info.vector);
        }
    } else {
        put_mode(sink, chances, is_key, info.mode);
        if info.mode == SMALL {
            for (at, mode) in own.guess.modes.iter().enumerate() {
                let around = (above.modes[at % 4], left.modes[at / 4]);
                put_small(sink, is_key.then_some(around), *mode);
                (above.modes[at % 4], left.modes[at / 4]) = (*mode, *mode);
            }
        }
        put_tint(sink, chances, is_key, own.guess.tint);
    }
    note(own, above, left);
}

/// Leaves what the next blocks must know of one.
pub(super) fn note(own: &Choice, above: &mut Side, left: &mut Side) {
    let guess = &own.guess;
    if own.info.mode == SMALL {
        above.modes = std::array::from_fn(|at| guess.modes[12 + at]);
        left.modes = std::array::from_fn(|at| guess.modes[at * 4 + 3]);
    } else {
        (above.modes, left.modes) = ([own.info.mode; 4], [own.info.mode; 4]);
    }
    above.vectors = std::array::from_fn(|at| guess.vectors[12 + at]);
    left.vectors = std::array::from_fn(|at| guess.vectors[at * 4 + 3]);
    (above.info, left.info) = (own.info, own.info);
}

/// Returns the information of a block that is moved as a whole.
pub(super) fn moved(reference: u8, vector: Vector) -> (Info, Guess) {
    let info = Info {
        reference,
        mode: if vector == Vector::default() {
            ZERO
        } else {
            MOVED
        },
        vector,
    };
    let guess = Guess {
        vectors: [vector; 16],
        ..Guess::default()
    };
    (info, guess)
}

/// Puts the modes of all blocks of a frame.
pub(super) fn put_blocks(
    sink: &mut impl Sink,
    chances: (&Chances, &Likely),
    is_key: bool,
    extent: (usize, usize),
    choices: &[Choice],
) {
    let mut above = vec![Side::default(); extent.0];
    for (y, row) in choices.chunks_exact(extent.0).enumerate() {
        let mut left = Side::default();
        let mut corner = Info::default();
        for (x, (own, up)) in row.iter().zip(&mut above).enumerate() {
            let next = up.info;
            let place = Place { at: (x, y), extent };
            put_block(sink, chances, is_key, place, own, (up, &mut left, corner));
            corner = next;
        }
    }
}

/// Chooses a new chance if that saves bits for a frame.
fn improved(old: u8, counts: [u32; 2], update: u8) -> Option<u8> {
    let new = (chance_of(counts) >> 1 << 1).max(1);
    let cost = |chance: u8| {
        let [zeros, ones] = counts.map(u64::from);
        zeros * u64::from(price(false, chance)) + ones * u64::from(price(true, chance))
    };
    let more = 7 * BIT + price(true, update) - price(false, update);
    (new != old && cost(new) + u64::from(more) < cost(old)).then_some(new)
}

impl Counts {
    /// Returns the chances of a frame that has these counts.
    pub fn likely(&self) -> Likely {
        let own = |at: usize| chance_of(self.0[at]);
        Likely {
            skipped: own(SKIPS),
            references: std::array::from_fn(|at| own(REFERENCES + at)),
        }
    }

    /// Chooses new chances of modes and vectors where that saves bits, and puts
    /// which they are.
    pub fn improve(&self, chances: &mut Chances, bits: &mut Writer) {
        let mut some = |old: &mut [u8], from: usize| {
            let new: Vec<u8> = (0..old.len())
                .map(|at| chance_of(self.0[from + at]))
                .collect();
            let cost = |all: &[u8]| {
                let each = all.iter().zip(&self.0[from..]);
                each.map(|(chance, [zeros, ones])| {
                    zeros * price(false, *chance) + ones * price(true, *chance)
                })
                .sum::<u32>()
            };
            let is_better = cost(&new) + 8 * BIT * (new.len() as u32) < cost(old);
            bits.flag(is_better);
            if is_better {
                new.iter().for_each(|own| bits.number((*own).into(), 8));
                old.copy_from_slice(&new);
            }
        };
        some(&mut chances.modes, MODES);
        some(&mut chances.tints, TINTS);
        let old = chances.vectors.as_flattened_mut().iter_mut();
        let updates = VECTOR_UPDATES.as_flattened();
        for ((old, update), counts) in old.zip(updates).zip(&self.0[VECTORS..]) {
            let new = improved(*old, *counts, *update);
            bits.put(new.is_some(), *update);
            if let Some(new) = new {
                bits.number(u32::from(new >> 1), 7);
                *old = new;
            }
        }
    }
}
