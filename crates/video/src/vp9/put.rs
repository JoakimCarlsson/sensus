//! Writes what was chosen for the blocks of a frame, counts it as a decoder
//! does, and writes how chances change.

use super::chances::{
    CLASS_TREE, Chances, Counts, FILTER_TREE, JOINT_TREE, MODE_TREE, PARTITION_TREE, QUARTER_TREE,
    SIZE_TREE, VECTOR_MODE_TREE,
};
use super::header::{ANY_FILTER, ANY_SIZE, changed};
use super::tables::{self, CHANGES};
use super::tile::{NEW, Vector};
use super::tokens::{self, LARGE, TAILS};
use crate::vp8::writer::{BIT, Writer, chance_of, price, walk};
use std::sync::LazyLock;

/// Something bits with chances are given to.
pub(super) trait Sink {
    /// Takes a bit that is 0 with a chance out of 256.
    fn bit(&mut self, bit: bool, chance: u8);

    /// Takes a way through a tree.
    #[inline]
    fn tree(&mut self, tree: &[i8], chances: &[u8], value: u8) {
        walk(tree, value, &mut |node, bit| self.bit(bit, chances[node]));
    }
}

impl Sink for Writer {
    #[inline]
    fn bit(&mut self, bit: bool, chance: u8) {
        self.put(bit, chance);
    }
}

/// Takes bits that are only counted.
pub(super) struct Nowhere;

impl Sink for Nowhere {
    #[inline]
    fn bit(&mut self, _: bool, _: u8) {}

    #[inline]
    fn tree(&mut self, _: &[i8], _: &[u8], _: u8) {}
}

/// The coefficients of one transform of a block.
#[derive(Clone, Copy, Debug)]
pub(super) struct Transform {
    /// The power of two of its size, less two.
    pub size: u8,
    /// Whether it is of colour.
    pub is_tint: bool,
    /// How it is turned.
    pub kind: u8,
    /// How many of the blocks above and to the left have any.
    pub before: u8,
    /// How many places are written.
    pub end: u16,
}

/// What was chosen for a block, with all that tells which chances it has.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Block {
    /// Its size.
    pub size: u8,
    /// Whether it has no coefficients.
    pub is_skipped: bool,
    /// Which chance that has.
    pub skip_context: u8,
    /// The power of two of the size of its transforms, less two.
    pub transform: u8,
    /// Which chances that has.
    pub transform_context: u8,
    /// Its reference, or 0 for none.
    pub reference: u8,
    /// Which chance it has that there is one.
    pub inter_context: u8,
    /// Which chances its reference has.
    pub reference_contexts: [u8; 2],
    /// How its vector is found or how it is predicted from its neighbours.
    pub mode: u8,
    /// Which chances the mode of its vector has.
    pub mode_context: u8,
    /// How it is weighed.
    pub filter: u8,
    /// Which chances that has.
    pub filter_context: u8,
    /// Its vector.
    pub vector: Vector,
    /// The most likely vector.
    pub best: Vector,
    /// The modes above and to the left, in frames without references.
    pub around: [u8; 2],
    /// The mode of colour.
    pub tint: u8,
    /// How many transforms of it are written.
    pub transforms: u16,
}

/// What is written for a column of tiles.
#[derive(Clone, Copy, Debug)]
pub(super) enum Item {
    /// How a square is split.
    Partition {
        /// Which chances it has.
        context: u8,
        /// How.
        how: u8,
        /// Whether the picture reaches into the lower half.
        has_rows: bool,
        /// The same for the right half.
        has_columns: bool,
    },
    /// A block.
    Block(Block),
}

/// All that is written for a column of tiles, in the order it is written.
#[derive(Default)]
pub(super) struct Record {
    /// Splits and blocks.
    pub items: Vec<Item>,
    /// The transforms of the blocks, one after the other.
    pub transforms: Vec<Transform>,
    /// The levels of the transforms, one after the other.
    pub levels: Vec<i32>,
}

impl Record {
    /// Returns how much there is of each, to come back to.
    pub fn mark(&self) -> (usize, usize, usize) {
        (self.items.len(), self.transforms.len(), self.levels.len())
    }

    /// Forgets what came after a mark.
    pub fn cut(&mut self, (items, transforms, levels): (usize, usize, usize)) {
        self.items.truncate(items);
        self.transforms.truncate(transforms);
        self.levels.truncate(levels);
    }
}

/// What all columns of tiles are written with.
#[derive(Clone, Copy)]
pub(super) struct Frames<'c> {
    /// The chances.
    pub chances: &'c Chances,
    /// Whether all blocks are predicted from their neighbours.
    pub is_key: bool,
    /// The bits of a sample.
    pub depth: u8,
}

/// Puts the bits of a level of five or more, whose kind is `kind`.
fn put_tail(sink: &mut impl Sink, level: i32, kind: usize, depth: u8) {
    let (least, mut chances) = TAILS[kind];
    if kind == 5 {
        chances = &chances[usize::from(12 - depth)..];
    }
    let more = level - least;
    for (at, chance) in chances.iter().enumerate() {
        sink.bit(more >> (chances.len() - 1 - at) & 1 == 1, *chance);
    }
}

/// Puts a level of two or more.
fn put_large(sink: &mut impl Sink, level: i32, chance: u8, depth: u8) {
    let chances = &LARGE[usize::from(chance)];
    sink.bit(level > 4, chances[0]);
    if level <= 4 {
        sink.bit(level > 2, chances[1]);
        if level > 2 {
            sink.bit(level > 3, chances[2]);
        }
        return;
    }
    let kind = TAILS.iter().rposition(|own| level >= own.0).unwrap_or(0);
    sink.bit(kind > 1, chances[3]);
    if kind > 1 {
        sink.bit(kind > 3, chances[5]);
        sink.bit(kind % 2 == 1, chances[6 + usize::from(kind > 3)]);
    } else {
        sink.bit(kind == 1, chances[4]);
    }
    put_tail(sink, level, kind, depth);
}

/// Puts the coefficients of a transform.
fn put_coefficients(
    sink: &mut impl Sink,
    counts: &mut Counts,
    frame: &Frames<'_>,
    own: &Transform,
    is_inter: bool,
    levels: &[i32],
) {
    let (size, tint) = (usize::from(own.size), usize::from(own.is_tint));
    let places = tokens::places_of(size, own.kind);
    let chances = &frame.chances.coefficients[size][tint][usize::from(is_inter)];
    let counts = &mut counts.tokens[size][tint][usize::from(is_inter)];
    let mut seen = [0u8; 1024];
    let mut before = usize::from(own.before);
    let mut may_end = true;
    for (at, place) in places.iter().enumerate() {
        if at > 0 {
            let [a, b] = place.near;
            let (a, b) = (seen[usize::from(a) & 1023], seen[usize::from(b) & 1023]);
            before = usize::from((1 + a + b) >> 1);
        }
        let band = usize::from(place.band);
        let (chances, counts) = (&chances[band][before], &mut counts[band][before]);
        if may_end {
            let goes = at < usize::from(own.end);
            sink.bit(goes, chances[0]);
            if !goes {
                counts[3] += 1;
                break;
            }
            counts[4] += 1;
        } else if at >= usize::from(own.end) {
            break;
        }
        let level = levels[at];
        let size = level.abs();
        may_end = size != 0;
        sink.bit(may_end, chances[1]);
        let place = usize::from(place.at) & 1023;
        if !may_end {
            counts[0] += 1;
            seen[place] = 0;
            continue;
        }
        sink.bit(size > 1, chances[2]);
        if size > 1 {
            counts[2] += 1;
            put_large(sink, size, chances[2], frame.depth);
        } else {
            counts[1] += 1;
        }
        seen[place] = match size {
            1 => 1,
            2 => 2,
            3 | 4 => 3,
            5..11 => 4,
            _ => 5,
        };
        sink.bit(level < 0, 128);
    }
}

/// Puts how one part of a vector changes.
fn put_change(
    sink: &mut impl Sink,
    counts: &mut Counts,
    chances: &Chances,
    which: usize,
    change: i32,
    has_fine: bool,
) {
    let own = &chances.vectors[which];
    let counts = &mut counts.vectors[which];
    let is_back = change < 0;
    sink.bit(is_back, own.sign);
    counts.sign[usize::from(is_back)] += 1;
    let size = change.unsigned_abs() as usize - 1;
    let class = if size < 16 {
        0
    } else {
        (size >> 3).ilog2() as usize
    };
    sink.tree(&CLASS_TREE, &own.class, class as u8);
    counts.class[class] += 1;
    let more = if class == 0 {
        size
    } else {
        size - (2 << (class + 2))
    };
    let (whole, quarter, eighth) = (more >> 3, (more >> 1 & 3) as u8, more & 1 == 1);
    if class == 0 {
        sink.bit(whole == 1, own.small);
        counts.small[whole] += 1;
        sink.tree(&QUARTER_TREE, &own.small_quarters[whole], quarter);
        counts.small_quarters[whole][usize::from(quarter)] += 1;
        if has_fine {
            sink.bit(eighth, own.small_eighth);
        }
        counts.small_eighth[usize::from(eighth || !has_fine)] += 1;
    } else {
        for at in 0..class {
            let bit = whole >> at & 1;
            sink.bit(bit == 1, own.bits[at]);
            counts.bits[at][bit] += 1;
        }
        sink.tree(&QUARTER_TREE, &own.quarters, quarter);
        counts.quarters[usize::from(quarter)] += 1;
        if has_fine {
            sink.bit(eighth, own.eighth);
        }
        counts.eighth[usize::from(eighth || !has_fine)] += 1;
    }
}

/// Puts a vector as a change of the most likely one.
fn put_vector(
    sink: &mut impl Sink,
    counts: &mut Counts,
    chances: &Chances,
    own: Vector,
    best: Vector,
) {
    let y = i32::from(own.y) - i32::from(best.y);
    let x = i32::from(own.x) - i32::from(best.x);
    let joint = u8::from(y != 0) * 2 + u8::from(x != 0);
    sink.tree(&JOINT_TREE, &chances.joints, joint);
    counts.joints[usize::from(joint)] += 1;
    let has_fine = best.is_short();
    for (which, change) in [y, x].into_iter().enumerate() {
        if change != 0 {
            put_change(sink, counts, chances, which, change, has_fine);
        }
    }
}

/// Puts all that is said of a block before its coefficients.
fn put_block(sink: &mut impl Sink, counts: &mut Counts, frame: &Frames<'_>, own: &Block) {
    let chances = frame.chances;
    let skip = usize::from(own.skip_context);
    sink.bit(own.is_skipped, chances.skip[skip]);
    counts.skip[skip][usize::from(own.is_skipped)] += 1;
    let is_inter = own.reference > 0;
    if !frame.is_key {
        let context = usize::from(own.inter_context);
        sink.bit(is_inter, chances.inter[context]);
        counts.inter[context][usize::from(is_inter)] += 1;
    }
    let size = usize::from(own.size);
    if !own.is_skipped || !is_inter {
        let most = usize::from(
            super::tile::WIDTHS[size]
                .min(super::tile::HEIGHTS[size])
                .min(3),
        );
        let context = usize::from(own.transform_context);
        for (at, chance) in chances.sizes[most][context].iter().take(most).enumerate() {
            let more = usize::from(own.transform) > at;
            sink.bit(more, *chance);
            if !more {
                break;
            }
        }
        counts.sizes[most][context][usize::from(own.transform)] += 1;
    }
    if frame.is_key {
        let [above, left] = own.around.map(usize::from);
        sink.tree(&MODE_TREE, &tables::KEY_MODES[above][left], own.mode);
        let tints = &tables::KEY_TINT_MODES[usize::from(own.mode)];
        sink.tree(&MODE_TREE, tints, own.tint);
        return;
    }
    if !is_inter {
        let group = usize::from(super::tile::GROUPS[size]);
        sink.tree(&MODE_TREE, &chances.modes[group], own.mode);
        counts.modes[group][usize::from(own.mode)] += 1;
        let mode = usize::from(own.mode);
        sink.tree(&MODE_TREE, &chances.tint_modes[mode], own.tint);
        counts.tint_modes[mode][usize::from(own.tint)] += 1;
        return;
    }
    let [first, second] = own.reference_contexts.map(usize::from);
    let is_late = own.reference > 1;
    sink.bit(is_late, chances.reference[first][0]);
    counts.reference[first][0][usize::from(is_late)] += 1;
    if is_late {
        let is_last = own.reference > 2;
        sink.bit(is_last, chances.reference[second][1]);
        counts.reference[second][1][usize::from(is_last)] += 1;
    }
    let context = usize::from(own.mode_context);
    let mode = own.mode - super::tile::NEAREST;
    sink.tree(&VECTOR_MODE_TREE, &chances.vector_modes[context], mode);
    counts.vector_modes[context][usize::from(mode)] += 1;
    let context = usize::from(own.filter_context);
    sink.tree(&FILTER_TREE, &chances.filters[context], own.filter);
    counts.filters[context][usize::from(own.filter)] += 1;
    if own.mode == NEW {
        put_vector(sink, counts, chances, own.vector, own.best);
    }
}

/// Puts all of a column of tiles and counts it.
pub(super) fn put_tile(
    sink: &mut impl Sink,
    counts: &mut Counts,
    frame: &Frames<'_>,
    record: &Record,
) {
    let mut transforms = record.transforms.iter();
    let mut levels = &record.levels[..];
    for item in &record.items {
        match *item {
            Item::Partition {
                context,
                how,
                has_rows,
                has_columns,
            } => {
                let context = usize::from(context);
                let chances = if frame.is_key {
                    &tables::KEY_PARTITIONS[context]
                } else {
                    &frame.chances.partitions[context]
                };
                match (has_rows, has_columns) {
                    (true, true) => sink.tree(&PARTITION_TREE, chances, how),
                    (false, true) => sink.bit(how == 3, chances[1]),
                    (true, false) => sink.bit(how == 3, chances[2]),
                    (false, false) => {}
                }
                counts.partitions[context][usize::from(how)] += 1;
            }
            Item::Block(block) => {
                put_block(sink, counts, frame, &block);
                for own in transforms.by_ref().take(block.transforms.into()) {
                    let (now, rest) = levels.split_at(own.end.into());
                    levels = rest;
                    put_coefficients(sink, counts, frame, own, block.reference > 0, now);
                }
            }
        }
    }
}

/// The number that is written for a change of one chance to another, or 255 if
/// there is none.
static DELTAS: LazyLock<Vec<[u8; 256]>> = LazyLock::new(|| {
    (0..=255u8)
        .map(|old| {
            let mut out = [255; 256];
            if old > 0 {
                for change in (0..CHANGES.len() - 1).rev() {
                    out[usize::from(changed(old, change))] = change as u8;
                }
            }
            out
        })
        .collect()
});

/// Returns how many bits the number of a change needs.
fn delta_bits(change: usize) -> u32 {
    match change {
        0..16 => 5,
        16..32 => 6,
        32..64 => 8,
        64..129 => 10,
        _ => 11,
    }
}

/// Puts the number of a change of a chance.
fn put_delta(bits: &mut Writer, change: usize) {
    match change {
        0..16 => {
            bits.flag(false);
            bits.number(change as u32, 4);
        }
        16..32 => {
            bits.number(0b10, 2);
            bits.number(change as u32 - 16, 4);
        }
        32..64 => {
            bits.number(0b110, 3);
            bits.number(change as u32 - 32, 5);
        }
        64..129 => {
            bits.number(0b111, 3);
            bits.number(change as u32 - 64, 7);
        }
        _ => {
            bits.number(0b111, 3);
            bits.number((change as u32 + 1) >> 1, 7);
            bits.flag((change + 1) & 1 == 1);
        }
    }
}

/// Returns what bits cost with a chance, by how often they were 0 and 1.
fn cost([zeros, ones]: [u32; 2], chance: u8) -> u64 {
    u64::from(zeros) * u64::from(price(false, chance))
        + u64::from(ones) * u64::from(price(true, chance))
}

/// Returns the new chance and the number for it if a change saves bits, and how
/// many it saves, in 256ths.
fn better(old: u8, counts: [u32; 2]) -> Option<(u8, usize, u64)> {
    if counts == [0, 0] {
        return None;
    }
    let new = chance_of(counts);
    let change = usize::from(DELTAS[usize::from(old)][usize::from(new)]);
    if new == old || change == 255 {
        return None;
    }
    let more = delta_bits(change) * BIT + price(true, 252) - price(false, 252);
    let saved = cost(counts, old).checked_sub(cost(counts, new) + u64::from(more))?;
    (saved > 0).then_some((new, change, saved))
}

/// Changes a chance if that saves bits, and puts whether and how.
fn update(bits: &mut Writer, chance: &mut u8, counts: [u32; 2]) {
    let found = better(*chance, counts);
    bits.put(found.is_some(), 252);
    if let Some((new, change, _)) = found {
        put_delta(bits, change);
        *chance = new;
    }
}

/// Returns how often each node of a tree went either way. `out` has a place for
/// each node.
fn nodes(tree: &[i8], at: usize, counts: &[u32], out: &mut [[u32; 2]]) -> u32 {
    let mut count = |next: i8| {
        if next <= 0 {
            counts[usize::from(next.unsigned_abs())]
        } else {
            nodes(tree, next as usize, counts, out)
        }
    };
    let both = [count(tree[at]), count(tree[at + 1])];
    out[at / 2] = both;
    both[0] + both[1]
}

/// Changes the chances of a tree where that saves bits.
fn update_tree(bits: &mut Writer, tree: &[i8], chances: &mut [u8], counts: &[u32]) {
    let mut own = [[0; 2]; 10];
    nodes(tree, 0, counts, &mut own);
    for (chance, counts) in chances.iter_mut().zip(own) {
        update(bits, chance, counts);
    }
}

/// Puts how the chances of coefficients of one size change.
fn update_coefficients(bits: &mut Writer, chances: &mut Chances, counts: &Counts, size: usize) {
    let own = chances.coefficients[size]
        .as_flattened_mut()
        .as_flattened_mut()
        .as_flattened_mut();
    let counted = counts.tokens[size]
        .as_flattened()
        .as_flattened()
        .as_flattened();
    let each = |counts: &[u32; 5]| {
        let [zeros, ones, others, ends, goes] = *counts;
        [[ends, goes], [zeros, ones + others], [ones, others]]
    };
    let is_there = |at: usize| !(at / 6).is_multiple_of(6) || at % 6 < 3;
    let saved: u64 = own
        .iter()
        .zip(counted)
        .enumerate()
        .filter(|(at, _)| is_there(*at))
        .flat_map(|(_, (chances, counts))| chances.iter().zip(each(counts)))
        .filter_map(|(chance, counts)| better(*chance, counts))
        .map(|found| found.2)
        .sum();
    let has_any = saved > u64::from(price(false, 252)) * 3 * own.len() as u64 + u64::from(BIT);
    bits.flag(has_any);
    if !has_any {
        return;
    }
    for (at, (chances, counts)) in own.iter_mut().zip(counted).enumerate() {
        if !is_there(at) {
            continue;
        }
        for (chance, counts) in chances.iter_mut().zip(each(counts)) {
            update(bits, chance, counts);
        }
    }
}

/// Changes a chance of vectors if that saves bits.
fn replace(bits: &mut Writer, chance: &mut u8, counts: [u32; 2]) {
    let new = chance_of(counts) | 1;
    let more = 7 * BIT + price(true, 252) - price(false, 252);
    let is_better = counts != [0, 0] && cost(counts, new) + u64::from(more) < cost(counts, *chance);
    bits.put(is_better, 252);
    if is_better {
        bits.number(u32::from(new >> 1), 7);
        *chance = new;
    }
}

/// Puts how the chances of a tree of vectors change.
fn replace_tree(bits: &mut Writer, tree: &[i8], chances: &mut [u8], counts: &[u32]) {
    let mut own = [[0; 2]; 10];
    nodes(tree, 0, counts, &mut own);
    for (chance, counts) in chances.iter_mut().zip(own) {
        replace(bits, chance, counts);
    }
}

/// Puts how the chances of vectors change.
fn update_vectors(bits: &mut Writer, chances: &mut Chances, counts: &Counts) {
    replace_tree(bits, &JOINT_TREE, &mut chances.joints, &counts.joints);
    for (own, counts) in chances.vectors.iter_mut().zip(&counts.vectors) {
        replace(bits, &mut own.sign, counts.sign);
        replace_tree(bits, &CLASS_TREE, &mut own.class, &counts.class);
        replace(bits, &mut own.small, counts.small);
        for (chance, counts) in own.bits.iter_mut().zip(counts.bits) {
            replace(bits, chance, counts);
        }
    }
    for (own, counts) in chances.vectors.iter_mut().zip(&counts.vectors) {
        for (own, counts) in own.small_quarters.iter_mut().zip(&counts.small_quarters) {
            replace_tree(bits, &QUARTER_TREE, own, counts);
        }
        replace_tree(bits, &QUARTER_TREE, &mut own.quarters, &counts.quarters);
    }
    for (own, counts) in chances.vectors.iter_mut().zip(&counts.vectors) {
        replace(bits, &mut own.small_eighth, counts.small_eighth);
        replace(bits, &mut own.eighth, counts.eighth);
    }
}

/// Writes how the chances of a frame change and changes them. `most` is the
/// largest size of transforms, or [`ANY_SIZE`] if every block says its own.
/// Frames with references let every block say its filter and have vectors with
/// eighth steps, as [`ANY_FILTER`] and the header say.
pub(super) fn put_chances(
    chances: &mut Chances,
    counts: &Counts,
    is_intra: bool,
    most: u8,
) -> Vec<u8> {
    let mut bits = Writer::new(Vec::new());
    let bits = &mut bits;
    bits.flag(false);
    bits.number(u32::from(most.min(3)), 2);
    if most >= 3 {
        bits.number(u32::from(most - 3), 1);
    }
    if most == ANY_SIZE {
        for (largest, sizes) in chances.sizes.iter_mut().enumerate().skip(1) {
            for (own, counts) in sizes.iter_mut().zip(&counts.sizes[largest]) {
                update_tree(bits, &SIZE_TREE, &mut own[..largest], counts);
            }
        }
    }
    for size in 0..=usize::from(most.min(3)) {
        update_coefficients(bits, chances, counts, size);
    }
    for (chance, counts) in chances.skip.iter_mut().zip(counts.skip) {
        update(bits, chance, counts);
    }
    if !is_intra {
        for (own, counts) in chances.vector_modes.iter_mut().zip(&counts.vector_modes) {
            update_tree(bits, &VECTOR_MODE_TREE, own, counts);
        }
        debug_assert_eq!(ANY_FILTER, 4);
        for (own, counts) in chances.filters.iter_mut().zip(&counts.filters) {
            update_tree(bits, &FILTER_TREE, own, counts);
        }
        for (chance, counts) in chances.inter.iter_mut().zip(counts.inter) {
            update(bits, chance, counts);
        }
        for (own, counts) in chances.reference.iter_mut().zip(&counts.reference) {
            for (chance, counts) in own.iter_mut().zip(counts) {
                update(bits, chance, *counts);
            }
        }
        for (own, counts) in chances.modes.iter_mut().zip(&counts.modes) {
            update_tree(bits, &MODE_TREE, own, counts);
        }
        for (own, counts) in chances.partitions.iter_mut().zip(&counts.partitions) {
            update_tree(bits, &PARTITION_TREE, own, counts);
        }
        update_vectors(bits, chances, counts);
    }
    std::mem::replace(bits, Writer::new(Vec::new())).finish()
}
