//! The chances of what is written in a frame, and how they follow what was
//! counted.

use super::tables;

/// The largest number of steps after which chances change most.
const MOST_COUNT: u32 = 20;
/// How much chances change at most, out of 256.
const MOST_CHANGE: u32 = 128;

/// How blocks are split.
pub(super) const PARTITION_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];
/// How blocks are predicted from their neighbors.
pub(super) const MODE_TREE: [i8; 18] = [
    0, 2, -9, 4, -1, 6, 8, 12, -2, 10, -4, -5, -3, 14, -8, 16, -6, -7,
];
/// The segment of a block.
pub(super) const SEGMENT_TREE: [i8; 14] = [2, 4, 6, 8, 10, 12, 0, -1, -2, -3, -4, -5, -6, -7];
/// The size of transforms.
pub(super) const SIZE_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];
/// How the vector of a block is found.
pub(super) const VECTOR_MODE_TREE: [i8; 6] = [-2, 2, 0, 4, -1, -3];
/// The filter of a block.
pub(super) const FILTER_TREE: [i8; 4] = [0, 2, -1, -2];
/// Which parts of a vector change.
pub(super) const JOINT_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];
/// How much a part of a vector changes.
pub(super) const CLASS_TREE: [i8; 20] = [
    0, 2, -1, 4, 6, 8, -2, -3, 10, 12, -4, -5, -6, 14, 16, 18, -7, -8, -9, -10,
];
/// The quarter steps of a vector.
pub(super) const QUARTER_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];

/// The chances of the tokens of coefficients: by size, colour and reference
/// first, then by band and neighbors.
pub(super) type Coefficients = [[[[[[u8; 3]; 6]; 6]; 2]; 2]; 4];
/// How often tokens were counted: zeros, ones, others, ends and what is no
/// end.
pub(super) type TokenCounts = [[[u32; 5]; 6]; 6];

/// The chances of the parts of vectors, downwards and to the right.
#[derive(Clone, Copy, Debug)]
pub(super) struct VectorChances {
    /// That it grows.
    pub sign: u8,
    /// How much it changes.
    pub class: [u8; 10],
    /// The whole step of small changes.
    pub small: u8,
    /// The bits of large changes.
    pub bits: [u8; 10],
    /// The quarter steps of small changes, by the whole one.
    pub small_quarters: [[u8; 3]; 2],
    /// The quarter steps of large changes.
    pub quarters: [u8; 3],
    /// The eighth step of small changes.
    pub small_eighth: u8,
    /// The eighth step of large changes.
    pub eighth: u8,
}

/// All chances.
#[derive(Clone, Debug)]
pub(super) struct Chances {
    /// Of the sizes of transforms, by the largest and the neighbors.
    pub sizes: [[[u8; 3]; 2]; 4],
    /// Of tokens.
    pub coefficients: Coefficients,
    /// That a block has coefficients.
    pub skip: [u8; 3],
    /// Of how a vector is found.
    pub vector_modes: [[u8; 3]; 7],
    /// Of filters.
    pub filters: [[u8; 2]; 4],
    /// That a block is predicted from itself.
    pub inter: [u8; 4],
    /// That a block has one reference.
    pub pair: [u8; 5],
    /// Of single references.
    pub reference: [[u8; 2]; 5],
    /// Of the other reference of pairs.
    pub pair_reference: [u8; 5],
    /// Of the modes of brightness, by size.
    pub modes: [[u8; 9]; 4],
    /// Of the modes of colour, by that of brightness.
    pub tint_modes: [[u8; 9]; 10],
    /// Of partitions.
    pub partitions: [[u8; 3]; 16],
    /// Of which parts of a vector change.
    pub joints: [u8; 3],
    /// Of the parts of vectors.
    pub vectors: [VectorChances; 2],
}

impl Default for Chances {
    fn default() -> Chances {
        Chances {
            sizes: tables::SIZES,
            coefficients: tables::COEFFICIENTS,
            skip: tables::SKIPS,
            vector_modes: tables::VECTOR_MODES,
            filters: tables::KINDS,
            inter: tables::INTERS,
            pair: tables::PAIRS,
            reference: tables::REFERENCES,
            pair_reference: tables::PAIR_REFERENCES,
            modes: tables::MODES,
            tint_modes: tables::TINT_MODES,
            partitions: tables::PARTITIONS,
            joints: tables::JOINTS,
            vectors: std::array::from_fn(|at| VectorChances {
                sign: tables::SIGNS[at],
                class: tables::CLASSES[at],
                small: tables::SMALLS[at],
                bits: tables::BITS[at],
                small_quarters: tables::SMALL_QUARTERS[at],
                quarters: tables::QUARTERS[at],
                small_eighth: tables::SMALL_EIGHTHS[at],
                eighth: tables::EIGHTHS[at],
            }),
        }
    }
}

/// How often the parts of vectors were counted.
#[derive(Clone, Debug, Default)]
pub(super) struct VectorCounts {
    /// Signs.
    pub sign: [u32; 2],
    /// Classes.
    pub class: [u32; 11],
    /// Whole steps of small changes.
    pub small: [u32; 2],
    /// Bits of large changes.
    pub bits: [[u32; 2]; 10],
    /// Quarter steps of small changes.
    pub small_quarters: [[u32; 4]; 2],
    /// Quarter steps of large changes.
    pub quarters: [u32; 4],
    /// Eighth steps of small changes.
    pub small_eighth: [u32; 2],
    /// Eighth steps of large changes.
    pub eighth: [u32; 2],
}

/// How often everything was counted.
#[derive(Clone, Debug, Default)]
pub(super) struct Counts {
    /// Sizes of transforms.
    pub sizes: [[[u32; 4]; 2]; 4],
    /// Tokens.
    pub tokens: [[[TokenCounts; 2]; 2]; 4],
    /// Blocks without coefficients.
    pub skip: [[u32; 2]; 3],
    /// How vectors were found.
    pub vector_modes: [[u32; 4]; 7],
    /// Filters.
    pub filters: [[u32; 3]; 4],
    /// Blocks that are predicted from other pictures.
    pub inter: [[u32; 2]; 4],
    /// Blocks with two references.
    pub pair: [[u32; 2]; 5],
    /// Single references.
    pub reference: [[[u32; 2]; 2]; 5],
    /// The other references of pairs.
    pub pair_reference: [[u32; 2]; 5],
    /// Modes of brightness.
    pub modes: [[u32; 10]; 4],
    /// Modes of colour.
    pub tint_modes: [[u32; 10]; 10],
    /// Partitions.
    pub partitions: [[u32; 4]; 16],
    /// Which parts of vectors changed.
    pub joints: [u32; 4],
    /// Parts of vectors.
    pub vectors: [VectorCounts; 2],
}

/// Numbers that can be added to others of the same shape.
trait Gather {
    /// Adds others.
    fn gather(&mut self, other: &Self);
}

impl Gather for u32 {
    fn gather(&mut self, other: &u32) {
        *self += other;
    }
}

impl<T: Gather, const COUNT: usize> Gather for [T; COUNT] {
    fn gather(&mut self, other: &[T; COUNT]) {
        for (own, other) in self.iter_mut().zip(other) {
            own.gather(other);
        }
    }
}

impl Gather for VectorCounts {
    fn gather(&mut self, other: &VectorCounts) {
        self.sign.gather(&other.sign);
        self.class.gather(&other.class);
        self.small.gather(&other.small);
        self.bits.gather(&other.bits);
        self.small_quarters.gather(&other.small_quarters);
        self.quarters.gather(&other.quarters);
        self.small_eighth.gather(&other.small_eighth);
        self.eighth.gather(&other.eighth);
    }
}

impl Counts {
    /// Adds what was counted elsewhere.
    pub fn add(&mut self, other: &Counts) {
        self.sizes.gather(&other.sizes);
        self.tokens.gather(&other.tokens);
        self.skip.gather(&other.skip);
        self.vector_modes.gather(&other.vector_modes);
        self.filters.gather(&other.filters);
        self.inter.gather(&other.inter);
        self.pair.gather(&other.pair);
        self.reference.gather(&other.reference);
        self.pair_reference.gather(&other.pair_reference);
        self.modes.gather(&other.modes);
        self.tint_modes.gather(&other.tint_modes);
        self.partitions.gather(&other.partitions);
        self.joints.gather(&other.joints);
        self.vectors.gather(&other.vectors);
    }
}

/// Moves a chance towards what was counted.
fn merge(chance: &mut u8, [zeros, ones]: [u32; 2], most_count: u32, most_change: u32) {
    let count = u64::from(zeros) + u64::from(ones);
    if count == 0 {
        return;
    }
    let seen = ((u64::from(zeros) * 256 + count / 2) / count).clamp(1, 255) as u32;
    let change = most_change * (count.min(u64::from(most_count)) as u32) / most_count;
    *chance = ((u32::from(*chance) * (256 - change) + seen * change + 128) >> 8) as u8;
}

/// Moves a chance as those of everything but tokens.
fn adapt(chance: &mut u8, counts: [u32; 2]) {
    merge(chance, counts, MOST_COUNT, MOST_CHANGE);
}

/// Moves the chances of a tree from an entry on and returns how often one of
/// its values was counted.
fn adapt_tree(tree: &[i8], at: usize, chances: &mut [u8], counts: &[u32]) -> u32 {
    let mut count = |next: i8| {
        if next <= 0 {
            counts[usize::from(next.unsigned_abs())]
        } else {
            adapt_tree(tree, next as usize, chances, counts)
        }
    };
    let both = [count(tree[at]), count(tree[at + 1])];
    adapt(&mut chances[at / 2], both);
    both[0] + both[1]
}

impl Chances {
    /// Moves the chances of tokens.
    pub fn adapt_tokens(&mut self, counts: &Counts, change: u32) {
        let chances = self.coefficients.as_flattened_mut().as_flattened_mut();
        let counts = counts.tokens.as_flattened().as_flattened();
        for (chances, counts) in chances.iter_mut().zip(counts) {
            let chances = chances.as_flattened_mut();
            for (own, counts) in chances.iter_mut().zip(counts.as_flattened()) {
                let [zeros, ones, others, ends, goes] = *counts;
                merge(&mut own[0], [ends, goes], 24, change);
                merge(&mut own[1], [zeros, ones + others], 24, change);
                merge(&mut own[2], [ones, others], 24, change);
            }
        }
    }

    /// Moves all other chances.
    pub fn adapt_rest(
        &mut self,
        counts: &Counts,
        has_filters: bool,
        has_sizes: bool,
        has_fine_vectors: bool,
    ) {
        /// Moves chances one by one.
        fn each(chances: &mut [u8], counts: &[[u32; 2]]) {
            for (chance, counts) in chances.iter_mut().zip(counts) {
                adapt(chance, *counts);
            }
        }
        each(&mut self.inter, &counts.inter);
        each(&mut self.pair, &counts.pair);
        each(&mut self.pair_reference, &counts.pair_reference);
        for (own, counts) in self.reference.iter_mut().zip(&counts.reference) {
            each(own, counts);
        }
        for (own, counts) in self.vector_modes.iter_mut().zip(&counts.vector_modes) {
            adapt_tree(&VECTOR_MODE_TREE, 0, own, counts);
        }
        for (own, counts) in self.modes.iter_mut().zip(&counts.modes) {
            adapt_tree(&MODE_TREE, 0, own, counts);
        }
        for (own, counts) in self.tint_modes.iter_mut().zip(&counts.tint_modes) {
            adapt_tree(&MODE_TREE, 0, own, counts);
        }
        for (own, counts) in self.partitions.iter_mut().zip(&counts.partitions) {
            adapt_tree(&PARTITION_TREE, 0, own, counts);
        }
        each(&mut self.skip, &counts.skip);
        if has_filters {
            for (own, counts) in self.filters.iter_mut().zip(&counts.filters) {
                adapt_tree(&FILTER_TREE, 0, own, counts);
            }
        }
        if has_sizes {
            let sizes = self.sizes.iter_mut().zip(&counts.sizes);
            for (own, counts) in sizes.flat_map(|(own, counts)| own.iter_mut().zip(counts)) {
                adapt_tree(&SIZE_TREE, 0, own, counts);
            }
        }
        adapt_tree(&JOINT_TREE, 0, &mut self.joints, &counts.joints);
        for (own, counts) in self.vectors.iter_mut().zip(&counts.vectors) {
            adapt(&mut own.sign, counts.sign);
            adapt_tree(&CLASS_TREE, 0, &mut own.class, &counts.class);
            adapt(&mut own.small, counts.small);
            each(&mut own.bits, &counts.bits);
            for (own, counts) in own.small_quarters.iter_mut().zip(&counts.small_quarters) {
                adapt_tree(&QUARTER_TREE, 0, own, counts);
            }
            adapt_tree(&QUARTER_TREE, 0, &mut own.quarters, &counts.quarters);
            if has_fine_vectors {
                adapt(&mut own.small_eighth, counts.small_eighth);
                adapt(&mut own.eighth, counts.eighth);
            }
        }
    }
}
