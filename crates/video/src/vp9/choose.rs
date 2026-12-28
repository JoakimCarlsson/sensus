//! Chooses how the blocks of a column of tiles are split and predicted, encodes
//! what is left and makes what a decoder makes of it.

use super::chances::{Chances, FILTER_TREE, MODE_TREE, PARTITION_TREE, VECTOR_MODE_TREE};
use super::encoder::Old;
use super::forward::{Prices, Quantized, Quantizer};
use super::intra::{self, Around};
use super::pixel::Pixel;
use super::put::{Block, Item, Record, Transform};
use super::tables;
use super::tile::{
    EIGHT, FAR_BORDER, GROUPS, Guess, HEIGHTS, Info, NEAR, NEAREST, NEW, Part, Place, Plan, SUMS,
    TURNS, Tile, Vector, WEIGHTS, WIDTHS, ZERO, contexts,
};
use super::tokens;
use super::transform::{ROOM, Turn};
use crate::encode::forward::forward;
use crate::encode::measure::Measure;
use crate::encode::picture::{BORDER, Input};
use crate::encode::search::{Field, Move, Search, refine};
use crate::vp8::motion::{Source, Target};
use crate::vp8::reference::Square;
use crate::vp8::writer::{price, tree_price};

/// How many samples there are in a row of the room for predictions that are
/// compared.
const SCRATCH: usize = 64;
/// How far a level of a block with references has to be beyond a step to count.
const ROUND_MOVED: f32 = 0.68;
/// The same for blocks that are predicted from their neighbours.
const ROUND_GUESSED: f32 = 0.6;
/// The modes that are tried for large blocks: mean, above, left and the last.
const PLAIN_MODES: [u8; 4] = [0, 1, 2, 9];
/// How many times the cost of a still block the prediction of a block may be off
/// for it not to be split.
const GOOD: u32 = 2;
/// The same for blocks of 16 pixels on a side, whose parts are many and rarely
/// pay.
const GOOD_SMALL: u32 = 4;

/// What all columns of tiles need to choose.
pub(super) struct Shared<'e, P> {
    /// The picture.
    pub input: &'e Input<P>,
    /// The pictures blocks may come from, by the number of the reference.
    pub olds: [Option<&'e Old<P>>; 3],
    /// How these moved, about.
    pub fields: &'e [Option<Field>; 3],
    /// What may be known about the last picture of a decoder, of which the
    /// first is what was chosen with. There are several if a receiver may drop
    /// pictures.
    pub lasts: &'e [Option<&'e [Part]>],
    /// Whether all blocks are predicted from their neighbours.
    pub is_key: bool,
    /// What tokens cost.
    pub prices: &'e Prices,
    /// The chances before the frame.
    pub chances: &'e Chances,
    /// What coefficients are multiplied with: the first and other ones, of
    /// brightness and of colour.
    pub steps: [[i32; 2]; 2],
    /// What a 256th of a bit costs in squares of differences.
    pub lambda: f32,
    /// What a bit costs in 16ths of a difference of frequencies.
    pub weight: u32,
}

/// What blocks need to know about those before them to say what is written.
#[derive(Clone)]
struct Contexts {
    /// Which transforms above had coefficients, by plane.
    above_used: [Vec<u8>; 3],
    /// Which to the left had.
    left_used: [[u8; 16]; 3],
    /// How blocks above were split.
    above_parts: Vec<u8>,
    /// How those to the left were.
    left_parts: [u8; 8],
    /// How blocks above were predicted.
    above_modes: Vec<u8>,
    /// How those to the left were.
    left_modes: [u8; 16],
}

/// What was found to be best for a block in another picture.
#[derive(Clone, Copy, Debug, Default)]
struct Pick {
    /// The reference.
    reference: u8,
    /// Where it comes from.
    vector: Vector,
    /// How it is weighed.
    filter: u8,
    /// How far the prediction is from the block.
    far: u32,
    /// That with what its bits cost.
    cost: u32,
}

/// A step of the way a square was split.
#[derive(Clone, Copy)]
enum Node {
    /// Into four.
    Split,
    /// Not at all.
    Leaf(Pick),
}

/// The vectors that are likely for a block.
#[derive(Clone, Copy, Default)]
struct Likely {
    /// The most likely and the second.
    vectors: [Vector; 2],
    /// Whether a decoder surely finds the same ones.
    is_sure: [bool; 2],
}

/// Which transforms a block is tried with and what came of it.
#[derive(Clone, Copy, Default)]
struct Sum {
    /// The squares of what is lost.
    lost: f32,
    /// The squares of what would be lost without coefficients.
    all: f32,
    /// How many bits are needed, in 256ths.
    bits: u32,
    /// Whether there are any coefficients.
    has_any: bool,
}

impl Sum {
    /// Adds one transform.
    fn add(&mut self, own: &Quantized) {
        self.lost += own.lost;
        self.all += own.all;
        self.bits += own.bits;
        self.has_any |= own.end > 0;
    }
}

/// Encodes a column of tiles.
pub(super) struct Coder<'e, P: Pixel> {
    /// What all columns need.
    shared: &'e Shared<'e, P>,
    /// What a decoder would have.
    plan: &'e Plan<'e, P>,
    /// The same as a decoder of this column has it.
    tile: Tile<'e, P>,
    /// What is known about the blocks before.
    contexts: Contexts,
    /// What is written.
    record: Record,
    /// How the current square of 64 by 64 pixels was split.
    nodes: Vec<Node>,
    /// Room for a prediction.
    scratch: Vec<P>,
    /// Room for the differences of a transform.
    differences: Box<[f32; 1024]>,
    /// Room for its frequencies.
    frequencies: Box<[f32; 1024]>,
    /// Room for its levels.
    levels: Box<[i32; 1024]>,
    /// Room for its coefficients.
    coefficients: Vec<P::Coefficient>,
    /// The first column, in 8 pixels.
    first: usize,
    /// How many columns there are.
    columns: usize,
}

/// Returns how many times 8 pixels a block is wide and high.
fn place_of(row: usize, column: usize, size: usize) -> Place {
    Place {
        row,
        column,
        size,
        width: (1 << WIDTHS[size] >> 1).max(1),
        height: (1 << HEIGHTS[size] >> 1).max(1),
    }
}

/// Returns the most a transform of a block can be, less two as a power of two.
fn largest(size: usize) -> u8 {
    WIDTHS[size].min(HEIGHTS[size]).min(3)
}

impl<'e, P: Pixel + Measure> Coder<'e, P> {
    /// Starts at the top of a column of tiles.
    pub fn new(shared: &'e Shared<'e, P>, plan: &'e Plan<'e, P>, tile: Tile<'e, P>) -> Self {
        let (first, columns) = (tile.part.first, tile.part.columns);
        let count = columns.next_multiple_of(8);
        Coder {
            shared,
            plan,
            tile,
            contexts: Contexts {
                above_used: std::array::from_fn(|_| vec![0; count * 2]),
                left_used: [[0; 16]; 3],
                above_parts: vec![0; count],
                left_parts: [0; 8],
                above_modes: vec![0; count * 2],
                left_modes: [0; 16],
            },
            record: Record::default(),
            nodes: Vec::new(),
            scratch: vec![P::default(); SCRATCH * SCRATCH],
            differences: Box::new([0.0; 1024]),
            frequencies: Box::new([0.0; 1024]),
            levels: Box::new([0; 1024]),
            coefficients: vec![P::Coefficient::default(); ROOM],
            first,
            columns,
        }
    }

    /// Encodes all blocks and returns what is written and known about them.
    pub fn run(mut self) -> (Record, Tile<'e, P>) {
        for row in (0..self.plan.extent.1).step_by(8) {
            self.contexts.left_used = [[0; 16]; 3];
            self.contexts.left_parts = [0; 8];
            self.contexts.left_modes = [0; 16];
            for column in (0..self.columns).step_by(8) {
                if self.shared.is_key {
                    self.square_alone(row, column, 3);
                } else {
                    self.nodes.clear();
                    self.decide(row, column, 3);
                    let nodes = std::mem::take(&mut self.nodes);
                    self.code(&mut nodes.iter(), row, column, 3);
                    self.nodes = nodes;
                }
            }
        }
        (self.record, self.tile)
    }

    /// Reports whether the lower and the right half of a square lie in the
    /// picture.
    fn halves(&self, row: usize, column: usize, level: usize) -> (bool, bool) {
        let half = 1 << level >> 1;
        (
            row + half < self.plan.extent.1,
            column + half < self.columns,
        )
    }

    /// Returns which chances the split of a square has.
    fn split_context(&self, row: usize, column: usize, level: usize) -> usize {
        let (side, bit) = (1 << level, 8 >> level);
        let any = |own: &[u8]| usize::from(own.iter().any(|own| own & bit != 0));
        let above = any(&self.contexts.above_parts[column..column + side]);
        let left = any(&self.contexts.left_parts[row % 8..row % 8 + side]);
        level * 4 + left * 2 + above
    }

    /// Returns what it costs to say how a square is split.
    fn split_bits(&self, row: usize, column: usize, level: usize, is_split: bool) -> u32 {
        let context = self.split_context(row, column, level);
        let chances = if self.shared.is_key {
            &tables::KEY_PARTITIONS[context]
        } else {
            &self.shared.chances.partitions[context]
        };
        let (has_rows, has_columns) = self.halves(row, column, level);
        match (has_rows, has_columns) {
            (true, true) => tree_price(&PARTITION_TREE, chances, if is_split { 3 } else { 0 }),
            (false, true) => price(is_split, chances[1]),
            (true, false) => price(is_split, chances[2]),
            (false, false) => 0,
        }
    }

    /// Writes down how a square is split.
    fn put_split(&mut self, row: usize, column: usize, level: usize, is_split: bool) {
        let context = self.split_context(row, column, level) as u8;
        let (has_rows, has_columns) = self.halves(row, column, level);
        self.record.items.push(Item::Partition {
            context,
            how: if is_split { 3 } else { 0 },
            has_rows,
            has_columns,
        });
    }

    /// Leaves how a square that is not split further was split.
    fn leave_split(&mut self, row: usize, column: usize, level: usize, size: usize) {
        let side = 1 << level;
        self.contexts.above_parts[column..column + side].fill(15 >> WIDTHS[size]);
        self.contexts.left_parts[row % 8..row % 8 + side].fill(15 >> HEIGHTS[size]);
    }

    /// Writes what is known about a block to all places it covers.
    fn keep(&mut self, place: Place, info: Info) {
        let end = (place.column + place.width).min(self.columns);
        let rows = place.row..(place.row + place.height).min(self.plan.extent.1);
        for row in rows {
            let at = row * self.columns;
            self.tile.part.infos[at + place.column..at + end].fill(info);
        }
    }

    /// Returns what a number of 256ths of bits weighs against differences.
    fn toll(&self, bits: u32) -> u32 {
        ((u64::from(bits) * u64::from(self.shared.weight)) >> 12) as u32
    }

    /// Returns the place of a block in the picture, in pixels.
    fn pixels(&self, place: Place) -> (usize, usize) {
        ((self.first + place.column) * 8, place.row * 8)
    }

    /// Returns how far the brightness of a block is from what a vector leads to.
    fn distance(&mut self, place: Place, reference: u8, vector: Vector, filter: u8) -> u32 {
        let (x, y) = self.pixels(place);
        let (width, height) = (place.width * 8, place.height * 8);
        let own = self.shared.input.planes[0].from(x as i32, y as i32);
        let moved = self.tile.clamped(place, 0, vector);
        let number = usize::from(reference) - 1;
        let (Some(old), Some(other)) = (self.shared.olds[number], &self.plan.references[number])
        else {
            return u32::MAX / 2;
        };
        let (right, down) = (x as i32 + (moved.0 >> 4), y as i32 + (moved.1 >> 4));
        let spare = BORDER as i32 - 8;
        let is_near = right >= -spare
            && down >= -spare
            && right + width as i32 <= old.bright.width as i32 + spare
            && down + height as i32 <= old.bright.height as i32 + spare;
        if (moved.0 | moved.1) & 15 == 0 && is_near {
            return P::satd(own, old.bright.from(right, down), width, height);
        }
        let square = Square {
            x,
            y,
            width,
            height,
        };
        let to = Target {
            samples: &mut self.scratch,
            at: 0,
            stride: SCRATCH,
        };
        let weights = &tables::FILTERS[usize::from(filter)];
        other.predict(
            0,
            (false, false),
            square,
            moved,
            weights,
            false,
            &mut self.tile.room,
            to,
        );
        let guess = Source {
            samples: &self.scratch[..],
            at: 0,
            stride: SCRATCH,
        };
        P::satd(own, guess, width, height)
    }

    /// Finds the likely vectors of a block for a reference.
    fn likely(&self, place: Place, reference: u8) -> Likely {
        let find = |last: Option<&[Part]>| {
            self.tile
                .find(place, reference, None, last)
                .map(|own| self.tile.cut(place, own.rounded(true), FAR_BORDER))
        };
        let mut out = Likely {
            vectors: find(self.shared.lasts[0]),
            is_sure: [true; 2],
        };
        for last in &self.shared.lasts[1..] {
            let own = find(*last);
            for at in 0..2 {
                out.is_sure[at] &= own[at] == out.vectors[at];
            }
        }
        out
    }

    /// Returns which chances the mode of the vector of a block has.
    fn mode_context(&self, place: Place) -> u8 {
        let sum: u8 = tables::NEAR[place.size][..2]
            .iter()
            .filter_map(|near| self.tile.near(place, *near))
            .map(|info| WEIGHTS[usize::from(info.mode)])
            .sum();
        SUMS[usize::from(sum)]
    }

    /// Returns which chances the filter of a block has.
    fn filter_context(&self, near: [Option<Info>; 2]) -> u8 {
        let [above, left] = near.map(|near| match near {
            Some(near) if near.references[0] > 0 => near.filter,
            _ => 3,
        });
        if left == above || above == 3 {
            left
        } else if left == 3 {
            above
        } else {
            3
        }
    }

    /// Returns which chance a block has that it comes from another picture.
    fn inter_context(near: [Option<Info>; 2]) -> u8 {
        match near.map(|near| near.map(|near| near.references[0] == 0)) {
            [Some(true), Some(true)] => 3,
            [Some(above), Some(left)] => u8::from(above || left),
            [Some(one), None] | [None, Some(one)] => 2 * u8::from(one),
            [None, None] => 0,
        }
    }

    /// Returns which chances the reference of a block has.
    fn reference_contexts(near: [Option<Info>; 2]) -> [u8; 2] {
        let near = near.map(|near| near.map(|near| near.references));
        [contexts::first(near) as u8, contexts::second(near) as u8]
    }

    /// Returns what it costs to say which reference a block has.
    fn reference_bits(&self, contexts: [u8; 2], reference: u8) -> u32 {
        let chances = &self.shared.chances.reference;
        let first = price(reference > 1, chances[usize::from(contexts[0])][0]);
        if reference > 1 {
            first + price(reference > 2, chances[usize::from(contexts[1])][1])
        } else {
            first
        }
    }

    /// Returns about what the change of a vector costs.
    fn vector_bits(vector: Vector, best: Vector) -> u32 {
        let own = Move::new(vector.x.into(), vector.y.into());
        own.bits(Move::new(best.x.into(), best.y.into())) * 256
    }

    /// Returns the cheapest way to say a vector and what that costs, if there
    /// is one.
    fn mode_of(&self, context: u8, likely: &Likely, vector: Vector) -> Option<(u8, u32)> {
        let chances = &self.shared.chances.vector_modes[usize::from(context)];
        let [nearest, near] = likely.vectors;
        let ways = [
            (NEAREST, likely.is_sure[0] && vector == nearest),
            (NEAR, likely.is_sure[1] && vector == near),
            (ZERO, vector == Vector::default()),
            (NEW, likely.is_sure[0]),
        ];
        ways.into_iter()
            .filter(|way| way.1)
            .map(|(mode, _)| {
                let mut bits = tree_price(&VECTOR_MODE_TREE, chances, mode - NEAREST);
                if mode == NEW {
                    bits += Self::vector_bits(vector, nearest);
                }
                (mode, bits)
            })
            .min_by_key(|way| way.1)
    }

    /// Chooses the reference, vector and filter of a block. `hint` is where a
    /// larger block around it comes from, which is then the only picture moves
    /// are looked for in. Without `is_searched` only the likely vectors are
    /// tried.
    fn pick(&mut self, place: Place, hint: Option<(u8, Vector)>, is_searched: bool) -> Pick {
        let shared = self.shared;
        let near = self.tile.neighbors(place);
        let context = self.mode_context(place);
        let contexts = Self::reference_contexts(near);
        let inter = price(
            true,
            shared.chances.inter[usize::from(Self::inter_context(near))],
        );
        let (x, y) = self.pixels(place);
        let (width, height) = (place.width * 8, place.height * 8);
        let mut best = Pick {
            cost: u32::MAX,
            ..Pick::default()
        };
        let mut found = [None; 3];
        for reference in 1..=3u8 {
            let number = usize::from(reference) - 1;
            let Some(old) = self.shared.olds[number] else {
                continue;
            };
            let likely = self.likely(place, reference);
            let fixed = inter + self.reference_bits(contexts, reference);
            let [nearest, second] = likely.vectors;
            let mut tried = [Vector::default(); 3];
            for (at, vector) in [Vector::default(), nearest, second].into_iter().enumerate() {
                tried[at] = vector;
                if tried[..at].contains(&vector) {
                    continue;
                }
                let Some((_, bits)) = self.mode_of(context, &likely, vector) else {
                    continue;
                };
                let far = self.distance(place, reference, vector, 0);
                let cost = far.saturating_add(self.toll(fixed + bits));
                if cost < best.cost {
                    best = Pick {
                        reference,
                        vector,
                        filter: 0,
                        far,
                        cost,
                    };
                }
            }
            let is_elsewhere = hint.is_some_and(|own| own.0 != reference);
            if !is_searched || is_elsewhere || !likely.is_sure[0] || best.cost < self.still(place) {
                continue;
            }
            let search = Search {
                own: self.shared.input.planes[0].from(x as i32, y as i32),
                place: (x, y),
                width,
                height,
                other: &old.bright,
                expected: Move::new(nearest.x.into(), nearest.y.into()),
                parts: 3,
                price: self.shared.weight,
            };
            let whole = |own: Vector| Move::new(i32::from(own.x) >> 3, i32::from(own.y) >> 3);
            let mut starts = [
                whole(nearest),
                whole(second),
                Move::default(),
                Move::default(),
            ];
            if let Some((_, vector)) = hint.filter(|own| own.0 == reference) {
                starts[2] = whole(vector);
            }
            if let Some(field) = &self.shared.fields[number] {
                starts[3] = field.near(x + width / 2, y + height / 2);
            }
            let (moved, cost) = search.whole(&starts);
            found[number] = Some((moved, cost, likely, fixed));
        }
        let least = found.iter().flatten().map(|own| own.1).min().unwrap_or(0);
        for (number, own) in found.into_iter().enumerate() {
            let Some((moved, cost, likely, fixed)) = own else {
                continue;
            };
            if cost > least + least / 8 {
                continue;
            }
            let reference = number as u8 + 1;
            let nearest = likely.vectors[0];
            let chances = &shared.chances.vector_modes[usize::from(context)];
            let fixed = fixed + tree_price(&VECTOR_MODE_TREE, chances, NEW - NEAREST);
            let vector_of = |own: Move| Vector {
                y: own.y as i16,
                x: own.x as i16,
            };
            let cost_of = |coder: &mut Self, own: Move| {
                let vector = vector_of(own);
                let far = coder.distance(place, reference, vector, 0);
                let bits = fixed + Self::vector_bits(vector, nearest);
                far.saturating_add(coder.toll(bits))
            };
            let start = Move::new(moved.x * 8, moved.y * 8);
            let first = (start, cost_of(self, start));
            let last = if nearest.is_short() { 1 } else { 2 };
            let (moved, cost) = refine(first, 3, last, |own| cost_of(self, own));
            if cost < best.cost {
                let vector = vector_of(moved);
                let bits = fixed + Self::vector_bits(vector, nearest);
                best = Pick {
                    reference,
                    vector,
                    filter: 0,
                    far: cost - self.toll(bits),
                    cost,
                };
            }
        }
        let filters = &shared.chances.filters[usize::from(self.filter_context(near))];
        let toll = |coder: &Self, filter: u8| coder.toll(tree_price(&FILTER_TREE, filters, filter));
        let mut cost = best.cost.saturating_add(toll(self, 0));
        let moved = self.tile.clamped(place, 0, best.vector);
        if (moved.0 | moved.1) & 15 != 0 {
            for filter in [1, 2] {
                let far = self.distance(place, best.reference, best.vector, filter);
                let bits = best.cost - best.far.min(best.cost);
                let own = far.saturating_add(bits).saturating_add(toll(self, filter));
                if own < cost {
                    (cost, best.filter) = (own, filter);
                }
            }
        } else {
            let cheapest = (0..3).min_by_key(|filter| toll(self, *filter));
            best.filter = cheapest.unwrap_or(0);
            cost = best.cost.saturating_add(toll(self, best.filter));
        }
        best.cost = cost;
        best
    }

    /// Returns a cost below which a block is not looked for any further.
    fn still(&self, place: Place) -> u32 {
        (place.width * place.height) as u32 * self.shared.weight
    }

    /// Chooses how a square with references is split. Returns what it costs.
    fn decide(&mut self, row: usize, column: usize, level: usize) -> u32 {
        self.decide_hinted(row, column, level, None)
    }

    /// The same, with where a larger square around it comes from.
    fn decide_hinted(
        &mut self,
        row: usize,
        column: usize,
        level: usize,
        hint: Option<(u8, Vector)>,
    ) -> u32 {
        if row >= self.plan.extent.1 || column >= self.columns {
            return 0;
        }
        let (has_rows, has_columns) = self.halves(row, column, level);
        let can_be_whole = level == 0 || has_rows && has_columns;
        let size = level * 3 + EIGHT;
        let place = place_of(row, column, size);
        let good = self.still(place) * if level == 1 { GOOD_SMALL } else { GOOD };
        let whole = can_be_whole
            .then(|| {
                let pick = self.pick(place, hint, level < 3);
                let cost = pick.cost + self.toll(self.split_bits(row, column, level, false));
                (pick, cost)
            })
            .filter(|own| level < 3 || own.0.far < good);
        if let Some((pick, cost)) = whole
            && (level == 0 || pick.far < good)
        {
            self.settle(place, pick);
            return cost;
        }
        let mark = self.nodes.len();
        self.nodes.push(Node::Split);
        let mut sum = self.toll(self.split_bits(row, column, level, true));
        let half = 1 << level >> 1;
        let hint = whole.map(|own| (own.0.reference, own.0.vector)).or(hint);
        for (down, right) in [(0, 0), (0, half), (half, 0), (half, half)] {
            sum += self.decide_hinted(row + down, column + right, level - 1, hint);
            if whole.is_some_and(|own| own.1 <= sum) {
                break;
            }
        }
        match whole {
            Some((pick, cost)) if cost <= sum => {
                self.nodes.truncate(mark);
                self.settle(place, pick);
                cost
            }
            _ => sum,
        }
    }

    /// Takes a choice for a block, for those after it to see.
    fn settle(&mut self, place: Place, pick: Pick) {
        self.nodes.push(Node::Leaf(pick));
        let context = self.mode_context(place);
        let likely = self.likely(place, pick.reference);
        let mode = self.mode_of(context, &likely, pick.vector);
        let info = Info {
            vectors: [pick.vector, Vector::default()],
            references: [pick.reference, 0],
            size: place.size as u8,
            transform: largest(place.size),
            mode: mode.map_or(ZERO, |own| own.0),
            filter: pick.filter,
            segment: 0,
            is_skipped: false,
        };
        self.keep(place, info);
    }

    /// Encodes a square with references as it was chosen.
    fn code(
        &mut self,
        nodes: &mut std::slice::Iter<'_, Node>,
        row: usize,
        column: usize,
        level: usize,
    ) {
        if row >= self.plan.extent.1 || column >= self.columns {
            return;
        }
        match nodes.next() {
            Some(Node::Split) => {
                self.put_split(row, column, level, true);
                let half = 1 << level >> 1;
                for (down, right) in [(0, 0), (0, half), (half, 0), (half, half)] {
                    self.code(nodes, row + down, column + right, level - 1);
                }
            }
            Some(Node::Leaf(pick)) => {
                self.put_split(row, column, level, false);
                let size = level * 3 + EIGHT;
                let place = place_of(row, column, size);
                self.block(place, *pick);
                self.leave_split(row, column, level, size);
            }
            None => {}
        }
    }

    /// Returns the samples of the picture around a square, as if a decoder had
    /// made them.
    fn source_around(&self, plane: usize, x: usize, y: usize, side: usize) -> Around<P> {
        let own = &self.shared.input.planes[plane];
        let right = if plane == 0 {
            0
        } else {
            usize::from(self.plan.kept.format.halves.0)
        };
        let has_left = x > (self.first * 8) >> right;
        let has_above = y > 0;
        let base = (self.plan.most + 1) / 2;
        let mut out = Around {
            above: [P::cut(base - 1, self.plan.most); 64],
            left: [P::cut(base + 1, self.plan.most); 32],
            corner: P::cut(base - 1, self.plan.most),
            has_above,
            has_left,
        };
        if has_above {
            let from = own.at(x as i32, y as i32 - 1);
            out.above[..2 * side].copy_from_slice(&own.samples[from..from + 2 * side]);
            out.corner = if has_left {
                own.samples[from - 1]
            } else {
                P::cut(base + 1, self.plan.most)
            };
        }
        if has_left {
            let from = own.at(x as i32 - 1, y as i32);
            for (at, place) in out.left[..side].iter_mut().enumerate() {
                *place = own.samples[from + at * own.stride];
            }
        }
        out
    }

    /// Returns how far a plane of a block is from what a mode predicts from the
    /// picture itself.
    fn guess_distance(&mut self, place: Place, plane: usize, mode: u8) -> u32 {
        let (right, below) = self.shifts(plane);
        let (x, y) = self.pixels(place);
        let (x, y) = (x >> right, y >> below);
        let (width, height) = ((place.width * 8) >> right, (place.height * 8) >> below);
        let side = width.min(height).min(32);
        let size = side.ilog2() as usize - 2;
        let mut sum = 0;
        for down in (0..height).step_by(side) {
            for along in (0..width).step_by(side) {
                let around = self.source_around(plane, x + along, y + down, side);
                let to = Target {
                    samples: &mut self.scratch,
                    at: 0,
                    stride: SCRATCH,
                };
                intra::predict(to, size, mode, &around, self.plan.most);
                let own = &self.shared.input.planes[plane];
                let guess = Source {
                    samples: &self.scratch[..],
                    at: 0,
                    stride: SCRATCH,
                };
                let from = own.from((x + along) as i32, (y + down) as i32);
                sum += P::satd(from, guess, side, side);
            }
        }
        sum
    }

    /// Chooses the modes of a block that is predicted from its neighbours.
    /// Returns those of brightness and colour and what brightness costs.
    fn guess_modes(&mut self, place: Place, chances: [&[u8; 9]; 2]) -> (u8, u8, u32) {
        let all: [u8; 10] = std::array::from_fn(|at| at as u8);
        let modes: &[u8] = if place.size <= EIGHT + 3 {
            &all
        } else {
            &PLAIN_MODES
        };
        let mut best = (u32::MAX, 0);
        for &mode in modes {
            let bits = tree_price(&MODE_TREE, chances[0], mode);
            let cost = self
                .guess_distance(place, 0, mode)
                .saturating_add(self.toll(bits));
            best = best.min((cost, mode));
        }
        let mut tint = (u32::MAX, 0);
        for mode in PLAIN_MODES.into_iter().chain([best.1]) {
            let bits = tree_price(&MODE_TREE, chances[1], mode);
            let cost = self.guess_distance(place, 1, mode)
                + self.guess_distance(place, 2, mode)
                + self.toll(bits);
            tint = tint.min((cost, mode));
        }
        (best.1, tint.1, best.0)
    }

    /// Returns by how many bits places in a plane are smaller.
    fn shifts(&self, plane: usize) -> (usize, usize) {
        let halves = self.plan.kept.format.halves;
        if plane == 0 {
            (0, 0)
        } else {
            (usize::from(halves.0), usize::from(halves.1))
        }
    }

    /// Returns what quantizes the transforms of some size of a plane.
    fn quantizer(&self, size: usize, plane: usize, is_inter: bool) -> Quantizer<'e> {
        let depth = self.plan.kept.format.depth;
        let prices: &'e Prices = self.shared.prices;
        Quantizer {
            steps: self.shared.steps[usize::from(plane > 0)],
            prices: prices.of(size, plane > 0, is_inter),
            lambda: self.shared.lambda,
            rounding: 1.0 - if is_inter { ROUND_MOVED } else { ROUND_GUESSED },
            most: (
                66 + (1 << (14 + i32::from(depth) - 8)),
                if depth == 8 { 32767 } else { 1 << 23 },
            ),
            is_halved: size == 3,
        }
    }

    /// Encodes the transforms of one plane of a block and writes them down.
    /// With a mode the block is predicted from its neighbours, one transform
    /// after the other, and made what a decoder makes of it.
    fn plane(&mut self, place: Place, plane: usize, size: usize, mode: Option<u8>, sum: &mut Sum) {
        let (right, below) = self.shifts(plane);
        let step = 1 << size;
        let side = 4 << size;
        let (left, top) = ((place.column * 2) >> right, (place.row * 2) >> below);
        let (width, height) = ((place.width * 2) >> right, (place.height * 2) >> below);
        let first = (self.first * 2) >> right;
        let end = ((self.plan.extent.0 * 2) >> right) - first;
        let bottom = (self.plan.extent.1 * 2) >> below;
        let kind = match mode {
            Some(mode) if plane == 0 && size < 3 => TURNS[usize::from(mode)],
            _ => 0,
        };
        let places = tokens::places_of(size, kind);
        let quantizer = self.quantizer(size, plane, mode.is_none());
        for y in (0..height.min(bottom - top)).step_by(step) {
            for x in (0..width.min(end - left)).step_by(step) {
                let at = (left + x, top + y);
                if let Some(mode) = mode {
                    let around = self
                        .tile
                        .around(plane, at, (end, bottom), step, x + step < width);
                    let canvas = &mut self.tile.planes[plane];
                    let to = Target {
                        at: (at.1 * canvas.stride + at.0) * 4,
                        samples: canvas.samples,
                        stride: canvas.stride,
                    };
                    intra::predict(to, size, mode, &around, self.plan.most);
                }
                let canvas = &self.tile.planes[plane];
                let own = &self.shared.input.planes[plane];
                let from = own.at(((first + at.0) * 4) as i32, (at.1 * 4) as i32);
                let mut energy = 0;
                for (down, row) in self.differences[..side * side]
                    .chunks_exact_mut(side)
                    .enumerate()
                {
                    let own = &own.samples[from + down * own.stride..][..side];
                    let made = (at.1 * 4 + down) * canvas.stride + at.0 * 4;
                    let made = &canvas.samples[made..][..side];
                    for ((place, own), made) in row.iter_mut().zip(own).zip(made) {
                        let far: i32 = (*own).into() - (*made).into();
                        energy += i64::from(far) * i64::from(far);
                        *place = far as f32;
                    }
                }
                let beside = at.1 % (16 >> below);
                let is_used = |own: &[u8]| usize::from(own.iter().any(|own| *own > 0));
                let before = is_used(&self.contexts.above_used[plane][at.0..at.0 + step])
                    + is_used(&self.contexts.left_used[plane][beside..beside + step]);
                let own = quantizer.nothing(energy as f32, before).unwrap_or_else(|| {
                    forward(size, kind, &self.differences[..], &mut self.frequencies[..]);
                    quantizer.run(&self.frequencies[..], places, before, &mut self.levels[..])
                });
                sum.add(&own);
                let is_used = u8::from(own.end > 0);
                let above = &mut self.contexts.above_used[plane][at.0..at.0 + step];
                for (place, own) in above.iter_mut().enumerate() {
                    *own = if at.0 + place < end { is_used } else { 0 };
                }
                let left = &mut self.contexts.left_used[plane][beside..beside + step];
                for (place, own) in left.iter_mut().enumerate() {
                    *own = if at.1 + place < bottom { is_used } else { 0 };
                }
                let transform = Transform {
                    size: size as u8,
                    is_tint: plane > 0,
                    kind,
                    before: before as u8,
                    end: own.end as u16,
                };
                self.record.transforms.push(transform);
                self.record.levels.extend(&self.levels[..own.end]);
                if mode.is_some() && own.end > 0 {
                    let from = self.record.levels.len() - own.end;
                    self.rebuild(plane, at, &transform, from);
                }
            }
        }
        if width > end - left {
            self.contexts.above_used[plane][end.max(left)..left + width].fill(0);
        }
        if height > bottom - top {
            let beside = top % (16 >> below);
            self.contexts.left_used[plane][beside + (bottom - top)..beside + height].fill(0);
        }
    }

    /// Adds what the levels of a transform stand for to a prediction. `from` is
    /// where its levels start.
    fn rebuild(&mut self, plane: usize, at: (usize, usize), own: &Transform, from: usize) {
        let size = usize::from(own.size);
        let places = tokens::places_of(size, own.kind);
        let quantizer = self.quantizer(size, plane, true);
        let levels = &self.record.levels[from..from + usize::from(own.end)];
        for (number, (level, place)) in levels.iter().zip(places).enumerate() {
            if *level != 0 {
                self.coefficients[usize::from(place.at)] =
                    P::coefficient(quantizer.value(*level, number));
            }
        }
        let canvas = &mut self.tile.planes[plane];
        let to = Target {
            at: (at.1 * canvas.stride + at.0) * 4,
            samples: canvas.samples,
            stride: canvas.stride,
        };
        let turn = Turn {
            size,
            kind: own.kind,
            reach: places[usize::from(own.end) - 1].reach.into(),
            is_lossless: false,
            most: self.plan.most,
        };
        P::inverse(&mut self.coefficients, to, turn);
    }

    /// Adds what was written down for a block from a mark on to its prediction.
    fn rebuild_all(&mut self, place: Place, (_, transforms, levels): (usize, usize, usize)) {
        let (mut next, mut from) = (transforms, levels);
        for plane in 0..3 {
            let (right, below) = self.shifts(plane);
            let (left, top) = ((place.column * 2) >> right, (place.row * 2) >> below);
            let (width, height) = ((place.width * 2) >> right, (place.height * 2) >> below);
            let end = ((self.plan.extent.0 * 2) >> right) - ((self.first * 2) >> right);
            let bottom = (self.plan.extent.1 * 2) >> below;
            let Some(first) = self.record.transforms.get(next) else {
                return;
            };
            let step = 1 << first.size;
            for y in (0..height.min(bottom - top)).step_by(step) {
                for x in (0..width.min(end - left)).step_by(step) {
                    let own = self.record.transforms[next];
                    next += 1;
                    if own.end > 0 {
                        self.rebuild(plane, (left + x, top + y), &own, from);
                        from += usize::from(own.end);
                    }
                }
            }
        }
    }

    /// Notes that a block has no coefficients.
    fn clear_used(&mut self, place: Place) {
        for plane in 0..3 {
            let (right, below) = self.shifts(plane);
            let (x, y) = ((place.column * 2) >> right, (place.row % 8 * 2) >> below);
            let (width, height) = ((place.width * 2) >> right, (place.height * 2) >> below);
            self.contexts.above_used[plane][x..x + width].fill(0);
            self.contexts.left_used[plane][y..y + height].fill(0);
        }
    }

    /// Returns which chances the sizes of the transforms of a block have.
    fn transform_context(near: [Option<Info>; 2], most: u8) -> u8 {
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
        u8::from(above + left > most)
    }

    /// Returns what it costs to say a size of transforms.
    fn transform_bits(&self, most: u8, context: u8, size: u8) -> u32 {
        let chances = &self.shared.chances.sizes[usize::from(most)][usize::from(context)];
        (0..(size + 1).min(most))
            .map(|at| price(size > at, chances[usize::from(at)]))
            .sum()
    }

    /// Encodes what a block with references or without them differs from its
    /// prediction, with the size of transforms that costs the least. `modes`
    /// are those of brightness and colour of a block without references, which
    /// is predicted here. Returns the size and whether there are any
    /// coefficients, what it costs in squares of differences and what it would
    /// without any coefficient.
    fn residue(
        &mut self,
        place: Place,
        info: &Info,
        modes: Option<(u8, u8)>,
        context: u8,
    ) -> (u8, bool, f32, f32) {
        let most = largest(place.size);
        let lambda = self.shared.lambda;
        let mark = self.record.mark();
        let before = self.contexts.clone();
        let halves = self.plan.kept.format.halves;
        let mut best = (f32::MAX, most);
        let mut without = 0.0;
        let mut last = most;
        let least = most.saturating_sub(1);
        for size in (least..=most).rev() {
            self.record.cut(mark);
            self.contexts.clone_from(&before);
            let mut sum = Sum::default();
            self.plane(place, 0, size.into(), modes.map(|own| own.0), &mut sum);
            let own = Info {
                transform: size,
                ..*info
            };
            let tint = usize::from(own.tint_transform(halves));
            for plane in 1..3 {
                self.plane(place, plane, tint, modes.map(|own| own.1), &mut sum);
            }
            let bits = sum.bits + self.transform_bits(most, context, size);
            let cost = sum.lost + lambda * bits as f32;
            without = sum.all;
            last = size;
            if cost < best.0 {
                best = (cost, size);
            }
            if !sum.has_any {
                break;
            }
        }
        if best.1 != last {
            self.record.cut(mark);
            self.contexts.clone_from(&before);
        }
        let mut sum = Sum::default();
        if best.1 != last {
            self.plane(place, 0, best.1.into(), modes.map(|own| own.0), &mut sum);
            let own = Info {
                transform: best.1,
                ..*info
            };
            let tint = usize::from(own.tint_transform(halves));
            for plane in 1..3 {
                self.plane(place, plane, tint, modes.map(|own| own.1), &mut sum);
            }
        }
        let has_any = self.record.transforms[mark.1..]
            .iter()
            .any(|own| own.end > 0);
        (best.1, has_any, best.0, without)
    }

    /// Encodes a block of a frame with references.
    fn block(&mut self, place: Place, pick: Pick) {
        let near = self.tile.neighbors(place);
        let inter_context = Self::inter_context(near);
        let likely = self.likely(place, pick.reference);
        let mode_context = self.mode_context(place);
        let mut vector = pick.vector;
        let (mode, _) = self
            .mode_of(mode_context, &likely, vector)
            .unwrap_or_else(|| {
                vector = Vector::default();
                (ZERO, 0)
            });
        if mode == NEW && !likely.vectors[0].is_short() {
            vector.y -= vector.y % 2;
            vector.x -= vector.x % 2;
        }
        let group = usize::from(GROUPS[place.size]);
        let chances = self.shared.chances;
        let mut guessed = None;
        if pick.far > self.still(place) * 2 || vector != pick.vector {
            let modes = [&chances.modes[group], &chances.tint_modes[0]];
            let (own, tint, cost) = self.guess_modes(place, modes);
            let inter = chances.inter[usize::from(inter_context)];
            let cost = cost.saturating_add(self.toll(price(false, inter) + 3 * 256));
            let moved = if vector == pick.vector {
                pick.cost
            } else {
                self.distance(place, pick.reference, vector, pick.filter)
            };
            if cost < moved {
                guessed = Some((own, tint));
            }
        }
        let transform_context = Self::transform_context(near, largest(place.size));
        let filter_context = self.filter_context(near);
        let mut info = Info {
            vectors: [vector, Vector::default()],
            references: [pick.reference, 0],
            size: place.size as u8,
            transform: largest(place.size),
            mode,
            filter: pick.filter,
            segment: 0,
            is_skipped: false,
        };
        if let Some((own, _)) = guessed {
            info = Info {
                size: info.size,
                transform: info.transform,
                mode: own,
                ..Info::default()
            };
        } else {
            let guess = Guess {
                vectors: [info.vectors; 4],
                ..Guess::default()
            };
            self.tile.predict(place, &info, &guess);
        }
        let skip_context = near.iter().flatten().filter(|near| near.is_skipped).count();
        let skip = chances.skip[skip_context];
        let mark = self.record.mark();
        let (size, has_any, cost, all) = self.residue(place, &info, guessed, transform_context);
        let mut is_skipped = !has_any;
        let lambda = self.shared.lambda;
        if guessed.is_none() && has_any {
            let without = all + lambda * price(true, skip) as f32;
            is_skipped = without <= cost + lambda * price(false, skip) as f32;
        }
        if is_skipped {
            self.record.cut(mark);
            self.clear_used(place);
            info.transform = if guessed.is_some() {
                size
            } else {
                largest(place.size)
            };
        } else {
            info.transform = size;
            if guessed.is_none() {
                self.rebuild_all(place, mark);
            }
        }
        info.is_skipped = is_skipped;
        let block = Block {
            size: place.size as u8,
            is_skipped,
            skip_context: skip_context as u8,
            transform: info.transform,
            transform_context,
            reference: info.references[0],
            inter_context,
            reference_contexts: Self::reference_contexts(near),
            mode: info.mode,
            mode_context,
            filter: info.filter,
            filter_context,
            vector,
            best: likely.vectors[0],
            around: [0; 2],
            tint: guessed.map_or(0, |own| own.1),
            transforms: (self.record.transforms.len() - mark.1) as u16,
        };
        self.record.items.push(Item::Block(block));
        self.keep(place, info);
    }

    /// in squares of differences.
    fn block_alone(&mut self, place: Place) -> f32 {
        let near = self.tile.neighbors(place);
        let (x, y) = (place.column * 2, place.row % 8 * 2);
        let around = [self.contexts.above_modes[x], self.contexts.left_modes[y]];
        let chances = &tables::KEY_MODES[usize::from(around[0])][usize::from(around[1])];
        let (mode, tint, _) = self.guess_modes(place, [chances, &tables::KEY_TINT_MODES[0]]);
        let transform_context = Self::transform_context(near, largest(place.size));
        let skip_context = near.iter().flatten().filter(|near| near.is_skipped).count();
        let info = Info {
            size: place.size as u8,
            transform: largest(place.size),
            mode,
            ..Info::default()
        };
        let mark = self.record.mark();
        let (size, has_any, cost, _) =
            self.residue(place, &info, Some((mode, tint)), transform_context);
        if !has_any {
            self.record.cut(mark);
            self.clear_used(place);
        }
        let block = Block {
            size: place.size as u8,
            is_skipped: !has_any,
            skip_context: skip_context as u8,
            transform: size,
            transform_context,
            mode,
            around,
            tint,
            transforms: (self.record.transforms.len() - mark.1) as u16,
            ..Block::default()
        };
        self.record.items.push(Item::Block(block));
        self.keep(
            place,
            Info {
                transform: size,
                is_skipped: !has_any,
                ..info
            },
        );
        self.contexts.above_modes[x..x + place.width * 2].fill(mode);
        self.contexts.left_modes[y..y + place.height * 2].fill(mode);
        let bits = price(!has_any, self.shared.chances.skip[skip_context])
            + tree_price(&MODE_TREE, chances, mode);
        cost + self.shared.lambda * bits as f32
    }

    /// Encodes a square of a frame without references, split where that costs
    /// less. Returns what it costs.
    fn square_alone(&mut self, row: usize, column: usize, level: usize) -> f32 {
        if row >= self.plan.extent.1 || column >= self.columns {
            return 0.0;
        }
        let (has_rows, has_columns) = self.halves(row, column, level);
        let can_be_whole = level == 0 || has_rows && has_columns;
        let size = level * 3 + EIGHT;
        let place = place_of(row, column, size);
        let mark = self.record.mark();
        let before = self.contexts.clone();
        let lambda = self.shared.lambda;
        let whole = |coder: &mut Self| {
            let bits = coder.split_bits(row, column, level, false);
            coder.put_split(row, column, level, false);
            let cost = coder.block_alone(place);
            coder.leave_split(row, column, level, size);
            cost + lambda * bits as f32
        };
        let mut cost = f32::MAX;
        if can_be_whole {
            cost = whole(self);
            if level == 0 {
                return cost;
            }
        }
        self.record.cut(mark);
        self.contexts.clone_from(&before);
        let mut sum = lambda * self.split_bits(row, column, level, true) as f32;
        self.put_split(row, column, level, true);
        let half = 1 << level >> 1;
        for (down, right) in [(0, 0), (0, half), (half, 0), (half, half)] {
            if sum >= cost {
                break;
            }
            sum += self.square_alone(row + down, column + right, level - 1);
        }
        if sum < cost {
            return sum;
        }
        self.record.cut(mark);
        self.contexts.clone_from(&before);
        whole(self)
    }
}
