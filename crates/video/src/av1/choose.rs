//! Chooses how the blocks of a tile are predicted and writes them.

use super::area::Area;
use super::block::{Bounds, Cell, Frame, GLOBAL, ITSELF, NEAR, NEAREST, NEW, NOTHING};
use super::cdf::Chances;
use super::coef::{self, Found as Coded};
use super::header::{ALTERNATE, ALTERNATE_2, BACKWARD, GOLDEN, LAST};
use super::inter::{self, Pixels, Rounding, Source as Plane};
use super::intra::{DOWN, LAST_DIRECTION, MEAN, PAETH, SMOOTH, Way};
use super::modes::{Block, inter_context, mode_context, size_group};
use super::motion::{Found, Search};
use super::paint::{Painter, Spot, Tools};
use super::put;
use super::residual;
use super::shape::Shape;
use super::store::Motion;
use super::symbol_writer::SymbolWriter;
use super::tables;
use super::tile::{Decoded, Side, chance_of};
use super::transform::Transform;
use crate::encode::forward::forward;
use crate::encode::measure::Measure;
use crate::encode::picture::{Bordered, Input};
use crate::encode::search::{self, Field, Move};
use crate::vp8::motion::Source;
use crate::vp9::{SINE_COLUMNS, SINE_ROWS};

/// The pixels on a side of a superblock.
const SUPER: usize = 64;
/// Where the nodes of each size start in the tree of a superblock.
const LEVELS: [usize; 4] = [0, 1, 5, 21];
/// The names the three kept pictures have as references.
pub(super) const NAMES: [i8; 3] = [LAST as i8, LAST as i8 + 1, GOLDEN as i8];
/// About how many bits it takes to name each of them.
const NAME_BITS: [f32; 3] = [1.0, 4.0, 3.0];

/// A picture others may come from.
pub(super) struct Old {
    /// Its brightness with a border.
    pub bright: Bordered<u16>,
    /// The same with a quarter of the samples in each direction.
    pub quarter: Bordered<u8>,
}

/// What all tiles of a frame are chosen with.
pub(super) struct Shared<'a> {
    /// The frame as a decoder knows it.
    pub frame: &'a Frame<'a>,
    /// The picture that is encoded.
    pub input: &'a Input<u16>,
    /// The pictures that may be read, with where their blocks come from about.
    pub olds: [Option<(&'a Old, &'a Field)>; 3],
    /// The quantizers of the first coefficient and of others.
    pub quantizers: [i32; 2],
    /// What a bit costs next to a sum of frequencies of differences.
    pub lambda: f32,
    /// The filter for parts of pixels.
    pub filter: u8,
    /// Whether it is to be done soon.
    pub is_live: bool,
}

/// What was found out about a square of a superblock before it is encoded.
#[derive(Clone, Copy, Default)]
struct Node {
    /// Whether it is better split.
    is_split: bool,
    /// Where it comes from in each kept picture, in quarters of a pixel.
    motion: [Move; 3],
}

/// How a block is predicted, and what is written for that.
#[derive(Clone, Copy)]
enum Mode {
    /// From its edges, in one way for brightness and one for colours.
    Edges(u8, u8),
    /// From a kept picture: which one, which of its motions is taken, and what
    /// new motion is close to.
    Elsewhere {
        /// The number of the kept picture.
        old: usize,
        /// Which of the motions that were found.
        place: usize,
        /// The motion new motion is written next to.
        from: Motion,
    },
}

/// A block that is chosen but not written.
struct Chosen {
    /// The block.
    block: Block,
    /// How it is predicted.
    mode: Mode,
    /// The motions that were found for its reference.
    found: Found,
}

/// Chooses and writes one tile.
pub(super) struct Coder<'a> {
    /// What the frame is chosen with.
    shared: &'a Shared<'a>,
    /// Computes the pixels.
    painter: Painter<'a>,
    /// What is kept for blocks of 4 by 4 pixels.
    cells: Area<'a, Cell>,
    /// The strengths of the directional filter.
    strengths: Area<'a, i8>,
    /// Writes the symbols.
    writer: SymbolWriter,
    /// The chances of the symbols.
    chances: Box<Chances>,
    /// What is known about blocks above.
    above: Side,
    /// What is known about blocks to the left.
    left: Side,
    /// The blocks of each plane that were decoded.
    decoded: [Decoded; 3],
    /// What was found out about the superblock.
    tree: [Node; 85],
    /// The levels of the coefficients of each plane, in columns.
    levels: [Vec<i32>; 3],
    /// How many coefficients of each plane are written.
    ends: [usize; 3],
    /// Room for levels while they are written.
    room: put::Levels,
    /// Room for a predicted block.
    guess: Vec<u16>,
    /// Room for residuals.
    residual: Vec<f32>,
    /// Room for coefficients before they are rounded.
    turned: Vec<f32>,
    /// Room for coefficients as a decoder has them.
    values: Vec<i32>,
}

/// Returns a plane of pixels as [`Measure`] takes it.
fn source(samples: &[u16], stride: usize) -> Source<'_, u16> {
    Source {
        samples,
        at: 0,
        stride,
    }
}

impl<'a> Coder<'a> {
    /// Starts a tile.
    pub fn new(
        shared: &'a Shared<'a>,
        bounds: Bounds,
        planes: Vec<Area<'a>>,
        (cells, strengths): (Area<'a, Cell>, Area<'a, i8>),
        chances: Box<Chances>,
        tools: &'a mut Tools,
    ) -> Coder<'a> {
        Coder {
            shared,
            painter: Painter::new(shared.frame, bounds, &[], planes, tools),
            cells,
            strengths,
            writer: SymbolWriter::new(),
            chances,
            above: Side::new((bounds.right - bounds.left).next_multiple_of(32)),
            left: Side::new(32),
            decoded: std::array::from_fn(|_| Decoded::new()),
            tree: [Node::default(); 85],
            levels: std::array::from_fn(|_| vec![0; 1024]),
            ends: [0; 3],
            room: put::Levels::new(),
            guess: vec![0; SUPER * SUPER],
            residual: vec![0.0; 1024],
            turned: vec![0.0; 1024],
            values: vec![0; 1024],
        }
    }

    /// Returns where the tile is.
    fn bounds(&self) -> Bounds {
        self.painter.bounds
    }

    /// Chooses and writes all blocks. Returns the bytes of the tile and the
    /// chances at its end.
    pub fn run(mut self) -> (Vec<u8>, Box<Chances>) {
        let Bounds {
            left,
            right,
            top,
            bottom,
        } = self.bounds();
        for row in (top..bottom).step_by(16) {
            self.left.clear();
            for column in (left..right).step_by(16) {
                for plane in 0..3 {
                    let (across, down) = self.shared.frame.shifts(plane);
                    self.decoded[plane].start(
                        (16 >> across, 16 >> down),
                        (right - column) >> across,
                        (bottom - row) >> down,
                    );
                }
                self.analyze((row, column), (0, 0, 0), [Move::default(); 3]);
                self.square((row, column), (0, 0, 0));
            }
        }
        (self.writer.finish(), self.chances)
    }

    /// Finds out how a square of a superblock is best split. `at` is the row and
    /// column of the superblock, `node` the size and place in it, and `starts`
    /// are motions to start with. Returns about what it costs.
    fn analyze(
        &mut self,
        at: (usize, usize),
        node: (usize, usize, usize),
        starts: [Move; 3],
    ) -> f32 {
        let (level, x, y) = node;
        let blocks = 16 >> level;
        let (row, column) = (at.0 + y * blocks, at.1 + x * blocks);
        let frame = self.shared.frame;
        if row >= frame.rows || column >= frame.columns {
            return 0.0;
        }
        let index = LEVELS[level] + (y << level) + x;
        let half = blocks / 2;
        let is_whole = level == 3 || (row + half < frame.rows && column + half < frame.columns);
        let is_key = frame.header.is_intra();
        let size = SUPER >> level;
        let place = (column * 4, row * 4);
        let mut own = Node {
            is_split: false,
            motion: starts,
        };
        let mut cost = f32::MAX;
        if level == 2 && !is_key {
            cost = self.estimate(place, size, &mut own.motion, true);
        }
        let mut split = f32::MAX;
        let mut children = [usize::MAX; 4];
        let is_still = level == 2 && !is_key && cost < self.shared.lambda * 250.0;
        if level < 3 && !is_still {
            split = self.shared.lambda * 4.0;
            for (part, child) in children.iter_mut().enumerate() {
                let under = (level + 1, 2 * x + part % 2, 2 * y + part / 2);
                split += self.analyze(at, under, own.motion);
                if (under.2 * (blocks / 2) + at.0) < frame.rows
                    && (under.1 * (blocks / 2) + at.1) < frame.columns
                {
                    *child = LEVELS[under.0] + (under.2 << under.0) + under.1;
                }
            }
        }
        if is_whole {
            if is_key {
                if level > 0 {
                    cost = self.estimate_edges(place, size) + self.shared.lambda * 5.0;
                }
            } else if level == 3 {
                cost = self.estimate(place, size, &mut own.motion, false);
            } else if level < 2 {
                cost = self.combine(place, size, &children, &mut own.motion);
            }
            if !is_key && level > 0 {
                cost = cost.min(self.estimate_edges(place, size) + self.shared.lambda * 12.0);
            }
        }
        own.is_split = level < 3 && (!is_whole || split < cost);
        self.tree[index] = own;
        if own.is_split { split } else { cost }
    }

    /// Returns about what predicting a square from its edges costs, with the
    /// pixels of the picture itself as edges.
    fn estimate_edges(&mut self, (x, y): (usize, usize), size: usize) -> f32 {
        let plane = &self.shared.input.planes[0];
        let stride = plane.stride;
        let start = plane.at(x as i32, y as i32);
        let samples = &plane.samples;
        let above = &samples[start - stride..][..size];
        let mut left = [0u16; SUPER];
        for (row, own) in left[..size].iter_mut().enumerate() {
            *own = samples[start + row * stride - 1];
        }
        let sum: u32 = above
            .iter()
            .chain(&left[..size])
            .map(|&own| u32::from(own))
            .sum();
        let mean = ((sum + size as u32) / (2 * size as u32)) as u16;
        let guess = &mut self.guess[..size * size];
        let mut best = u32::MAX;
        for way in 0..3 {
            for (row, to) in guess.chunks_exact_mut(size).enumerate() {
                match way {
                    0 => to.fill(mean),
                    1 => to.copy_from_slice(above),
                    _ => to.fill(left[row]),
                }
            }
            let own = plane.from(x as i32, y as i32);
            best = best.min(u16::satd(own, source(guess, size), size, size));
        }
        best as f32
    }

    /// Does about what [`Coder::guess`] does, with a filter of two samples in
    /// each direction, for searching.
    fn sketch(&mut self, old: usize, (x, y): (usize, usize), size: usize, motion: Move) {
        let Some((kept, _)) = self.shared.olds[old] else {
            return;
        };
        let plane = &kept.bright;
        let inside = |place: usize, motion: i32, most: usize| {
            (place as i32 + (motion >> 2)).clamp(-80, most as i32 + 80 - size as i32)
        };
        let start = plane.at(
            inside(x, motion.x, plane.width),
            inside(y, motion.y, plane.height),
        );
        let samples = &plane.samples[start..];
        let stride = plane.stride;
        let guess = &mut self.guess[..size * size];
        let (right, down) = ((motion.x & 3) as u16, (motion.y & 3) as u16);
        crate::wide(
            #[inline(always)]
            || {
                let parts = [
                    (4 - right) * (4 - down),
                    right * (4 - down),
                    (4 - right) * down,
                    right * down,
                ];
                for (row, to) in guess.chunks_exact_mut(size).enumerate() {
                    let above = &samples[row * stride..][..size + 1];
                    let below = &samples[(row + 1) * stride..][..size + 1];
                    let pairs = above[..size].iter().zip(&above[1..]);
                    let under = below[..size].iter().zip(&below[1..]);
                    for ((to, (a, b)), (c, d)) in to.iter_mut().zip(pairs).zip(under) {
                        let sum = a * parts[0] + b * parts[1] + c * parts[2] + d * parts[3];
                        *to = (sum + 8) >> 4;
                    }
                }
            },
        );
    }

    /// Predicts the brightness of a square from a kept picture into the room
    /// for guesses, with motion in quarters of a pixel.
    fn guess(&mut self, old: usize, (x, y): (usize, usize), size: usize, motion: Move) {
        let frame = self.shared.frame;
        let name = NAMES[old] as usize;
        let (Some(reference), Some(picture)) = (&frame.references[name], frame.pictures[name])
        else {
            return;
        };
        let full = &reference.stored.size;
        let from = Plane {
            pixels: Pixels::Frame(&picture.planes[0], picture.strides[0]),
            last: [full.full_width as i32 - 1, full.height as i32 - 1],
        };
        let start = |place: usize, motion: i32| (16 * place as i32 + 4 * motion) * 64 + 32;
        let depth = frame.sequence.depth;
        let wanted = inter::Wanted {
            start: [start(x, motion.x), start(y, motion.y)],
            step: [1024; 2],
            size: [size, size],
            filters: [self.shared.filter; 2],
            rounding: Rounding::new(depth, false),
        };
        inter::predict(&wanted, &from, self.painter.room, 0);
        let most = (1i16 << depth) - 1;
        let made = &self.painter.room.made[0][..size * size];
        for (to, from) in self.guess.iter_mut().zip(made) {
            *to = (*from).clamp(0, most) as u16;
        }
    }

    /// Returns how much the guess differs from a square of the picture.
    fn differs(&self, (x, y): (usize, usize), size: usize) -> f32 {
        let own = self.shared.input.planes[0].from(x as i32, y as i32);
        u16::satd(own, source(&self.guess, size), size, size) as f32
    }

    /// Finds where a square comes from in the kept pictures, starting near the
    /// given motions, and leaves what was found there. `is_far` says to look at
    /// coarse motion, too. Returns about what the best one costs.
    fn estimate(
        &mut self,
        place: (usize, usize),
        size: usize,
        motion: &mut [Move; 3],
        is_far: bool,
    ) -> f32 {
        let mut best = f32::MAX;
        let lambda = self.shared.lambda;
        for (old, kept) in self.shared.olds.into_iter().enumerate() {
            let Some((kept, field)) = kept else {
                continue;
            };
            let start = motion[old];
            let whole = Move::new(start.x >> 2, start.y >> 2);
            let finder = search::Search {
                own: self.shared.input.planes[0].from(place.0 as i32, place.1 as i32),
                place,
                width: size,
                height: size,
                other: &kept.bright,
                expected: start,
                parts: 2,
                price: (lambda * 16.0) as u32,
            };
            let starts = [
                whole,
                field.near(place.0, place.1),
                field.near(place.0 + size, place.1),
                field.near(place.0, place.1 + size),
            ];
            let is_quick = !is_far;
            let found = match is_quick {
                true => Move::default(),
                false => finder.whole(&starts).0,
            };
            let price = |own: Move| (own.bits(start) as f32 * lambda) as u32;
            let mut cost = |own: Move| {
                self.sketch(old, place, size, own);
                self.differs(place, size) as u32 + price(own)
            };
            let middle = match is_quick {
                true => start,
                false => Move::new(found.x * 4, found.y * 4),
            };
            let first = (middle, cost(middle));
            let fine = match is_quick && old > 0 {
                true => first,
                false => search::refine(first, 2, 1, cost),
            };
            motion[old] = fine.0;
            best = best.min(fine.1 as f32 + NAME_BITS[old] * lambda);
        }
        best
    }

    /// Chooses for a square the best of the motions of its parts and returns
    /// about what it costs.
    fn combine(
        &mut self,
        place: (usize, usize),
        size: usize,
        children: &[usize; 4],
        motion: &mut [Move; 3],
    ) -> f32 {
        let mut best = f32::MAX;
        let lambda = self.shared.lambda;
        for old in 0..3 {
            if self.shared.olds[old].is_none() {
                continue;
            }
            let mut least = f32::MAX;
            let mut tried = [None; 4];
            for (at, &child) in children.iter().enumerate() {
                let Some(node) = self.tree.get(child) else {
                    continue;
                };
                let own = node.motion[old];
                if tried[..at].contains(&Some(own)) {
                    continue;
                }
                tried[at] = Some(own);
                self.sketch(old, place, size, own);
                let cost = self.differs(place, size) + 8.0 * lambda;
                if cost < least {
                    (least, motion[old]) = (cost, own);
                }
            }
            best = best.min(least + NAME_BITS[old] * lambda);
        }
        best
    }

    /// Writes whether a square is split.
    fn put_split(&mut self, row: usize, column: usize, power: u8, is_split: bool) {
        let cells = &self.cells;
        let bounds = self.painter.bounds;
        let mut context = 0;
        if row > bounds.top {
            context += usize::from(cells.at(column, row - 1).shape.across < power);
        }
        if column > bounds.left {
            context += 2 * usize::from(cells.at(column - 1, row).shape.down < power);
        }
        let half = 1 << power >> 1;
        let has_rows = row + half < self.shared.frame.rows;
        let has_columns = column + half < self.shared.frame.columns;
        let value = if is_split { 3 } else { 0 };
        let writer = &mut self.writer;
        let chances = &mut self.chances.modes;
        if power == 1 {
            writer.symbol(&mut chances.split_8[context], value);
            return;
        }
        let own = match power {
            4 => &mut chances.split_64[context],
            3 => &mut chances.split_32[context],
            _ => &mut chances.split_16[context],
        };
        match (has_rows, has_columns) {
            (true, true) => writer.symbol(own, value),
            (false, false) => {}
            (_, true) => writer.fixed(chance_of(own, &[2, 3, 4, 6, 7, 9]), true),
            _ => writer.fixed(chance_of(own, &[1, 3, 4, 5, 6, 8]), true),
        }
    }

    /// Chooses and writes the blocks of a square of a superblock.
    fn square(&mut self, at: (usize, usize), (level, x, y): (usize, usize, usize)) {
        let blocks = 16 >> level;
        let (row, column) = (at.0 + y * blocks, at.1 + x * blocks);
        let frame = self.shared.frame;
        if row >= frame.rows || column >= frame.columns {
            return;
        }
        let power = 4 - level as u8;
        let node = self.tree[LEVELS[level] + (y << level) + x];
        if !node.is_split {
            let chosen = self.choose((row, column), power, node.motion);
            if let Some(chosen) = chosen {
                self.put_split(row, column, power, false);
                self.commit(chosen);
                return;
            }
        }
        self.put_split(row, column, power, true);
        for part in 0..4 {
            let under = (level + 1, 2 * x + part % 2, 2 * y + part / 2);
            self.square(at, under);
        }
    }

    /// Returns where a part of a plane is, and the blocks before it that are
    /// there for prediction from edges.
    fn spot(&self, plane: usize, row: usize, column: usize, shape: Shape) -> (Spot, [bool; 2]) {
        let (across, down) = self.shared.frame.shifts(plane);
        let x = (column >> across) * 4;
        let y = (row >> down) * 4;
        let spot = Spot {
            plane: plane as u8,
            place: [x as u16, y as u16],
            shape,
        };
        let row = (row & 15) >> down;
        let column = (column & 15) >> across;
        let decoded = &self.decoded[plane];
        let farther = [
            decoded.has(row, column + shape.columns() + 1),
            decoded.has(row + shape.rows() + 1, column),
        ];
        (spot, farther)
    }

    /// Returns how much a predicted part of a plane differs from the picture.
    fn differs_at(&mut self, spot: Spot) -> u32 {
        let plane = usize::from(spot.plane);
        let [x, y] = spot.place.map(usize::from);
        let (width, height) = (spot.shape.width(), spot.shape.height());
        for (row, to) in self.guess.chunks_exact_mut(width).take(height).enumerate() {
            to.copy_from_slice(self.painter.planes[plane].row(x, y + row, width));
        }
        let own = self.shared.input.planes[plane].from(x as i32, y as i32);
        u16::satd(own, source(&self.guess, width), width, height)
    }

    /// Finds the best way to predict a block from its edges. Returns it and
    /// what it costs.
    fn choose_edges(&mut self, block: &Block, extra: f32) -> (u8, f32) {
        const ALL: [u8; 9] = [MEAN, 1, 2, SMOOTH, PAETH, 3, 4, 10, 11];
        let (spot, farther) = self.spot(0, block.row, block.column, block.shape());
        let lambda = self.shared.lambda;
        let is_key = self.shared.frame.header.is_intra();
        let count = match (is_key, self.shared.is_live) {
            (true, false) => ALL.len(),
            (true, true) => 7,
            _ => 5,
        };
        let mut best = (MEAN, f32::MAX);
        let mut last = MEAN;
        for way in &ALL[..count] {
            last = *way;
            self.painter
                .predict_intra(spot, Way::Usual(*way, 0), None, farther);
            let bits = if *way == MEAN { 1.5 } else { 3.5 };
            let cost = self.differs_at(spot) as f32 + (bits + extra) * lambda;
            if cost < best.1 {
                best = (*way, cost);
            }
        }
        if best.0 != last {
            self.painter
                .predict_intra(spot, Way::Usual(best.0, 0), None, farther);
        }
        best
    }

    /// Finds the best way to predict the colours of a block from their edges,
    /// and predicts them so.
    fn choose_colours(&mut self, block: &Block, light: u8) -> u8 {
        let shape = block.shape().halved(self.shared.frame.shifts(1)).capped(3);
        let spots = [1, 2].map(|plane| self.spot(plane, block.row, block.column, shape));
        let mut best = (MEAN, f32::MAX);
        let mut last = MEAN;
        let ways = [MEAN, light, SMOOTH, 1, 2, PAETH];
        for (at, way) in ways.into_iter().enumerate() {
            if ways[..at].contains(&way) {
                continue;
            }
            last = way;
            let bits = if way == MEAN { 1.0 } else { 3.0 };
            let mut cost = bits * self.shared.lambda;
            for (spot, farther) in spots {
                self.painter
                    .predict_intra(spot, Way::Usual(way, 0), None, farther);
                cost += self.differs_at(spot) as f32;
            }
            if cost < best.1 {
                best = (way, cost);
            }
        }
        if best.0 != last {
            for (spot, farther) in spots {
                self.painter
                    .predict_intra(spot, Way::Usual(best.0, 0), None, farther);
            }
        }
        best.0
    }

    /// Finds the best motion for a block. Returns it with what it costs.
    fn choose_motion(&mut self, block: &Block, motion: [Move; 3]) -> Option<(Chosen, f32)> {
        let place = (block.column * 4, block.row * 4);
        let size = block.shape().width();
        let lambda = self.shared.lambda;
        let mut best: Option<(Chosen, f32)> = None;
        for (old, _) in self
            .shared
            .olds
            .into_iter()
            .enumerate()
            .filter(|own| own.1.is_some())
        {
            let mut own = *block;
            own.cell.references = [NAMES[old], NOTHING];
            let has_right =
                self.decoded[0].has(own.row & 15, (own.column & 15) + own.shape().columns() + 1);
            let found = Search {
                frame: self.shared.frame,
                cells: &self.cells,
                bounds: self.painter.bounds,
                row: own.row,
                column: own.column,
                shape: own.shape(),
                references: own.cell.references,
                has_right,
            }
            .run();
            let new = Motion {
                down: (motion[old].y * 2) as i16,
                right: (motion[old].x * 2) as i16,
            };
            let apart = |from: Motion| {
                let from = Move::new(i32::from(from.right) / 2, i32::from(from.down) / 2);
                Move::new(motion[old].x, motion[old].y).bits(from)
            };
            let close = (0..found.count.clamp(1, 3))
                .min_by_key(|&at| apart(found.list[at][0]))
                .unwrap_or_default();
            let from = found.list[close][0];
            let candidates = [
                (NEAREST, found.list[0][0], 0, 2.0),
                (NEAR, found.list[1][0], 1, 3.5),
                (GLOBAL, found.global[0], 0, 3.0),
                (NEW, new, close, 2.0 + apart(from) as f32),
            ];
            let mut tried = [None; 4];
            for (at, (way, motion, rank, bits)) in candidates.into_iter().enumerate() {
                if tried[..at].contains(&Some(motion)) {
                    continue;
                }
                tried[at] = Some(motion);
                if motion.down % 2 != 0 || motion.right % 2 != 0 {
                    continue;
                }
                let quarters = Move::new(i32::from(motion.right) / 2, i32::from(motion.down) / 2);
                self.guess(old, place, size, quarters);
                let cost = self.differs(place, size) + (bits + NAME_BITS[old]) * lambda;
                if best.as_ref().is_none_or(|best| cost < best.1) {
                    let mut block = own;
                    block.cell.mode = way;
                    block.cell.motion[0] = motion;
                    block.cell.set(Cell::INTER | Cell::EVEN);
                    block.cell.filters = [self.shared.filter; 2];
                    let mode = Mode::Elsewhere {
                        old,
                        place: rank,
                        from,
                    };
                    best = Some((Chosen { block, mode, found }, cost));
                }
            }
        }
        best
    }

    /// Chooses how a block is predicted, predicts it and rounds its
    /// coefficients. Returns nothing for a block of 64 pixels that would have
    /// some, which there is no transform for.
    fn choose(
        &mut self,
        (row, column): (usize, usize),
        power: u8,
        motion: [Move; 3],
    ) -> Option<Chosen> {
        let bounds = self.bounds();
        let shape = Shape::square(power);
        let cells = &self.cells;
        let block = Block {
            row,
            column,
            cell: Cell {
                shape,
                transform: shape.capped(4),
                references: [ITSELF, NOTHING],
                levels: self
                    .shared
                    .frame
                    .header
                    .loop_filter
                    .levels
                    .map(|own| own as u8),
                ..Cell::default()
            },
            above: (row > bounds.top).then(|| cells.at(column, row - 1)),
            left: (column > bounds.left).then(|| cells.at(column - 1, row)),
            has_colours: true,
            ..Block::default()
        };
        let is_key = self.shared.frame.header.is_intra();
        let is_large = power == 4;
        let moved = (!is_key)
            .then(|| self.choose_motion(&block, motion))
            .flatten();
        let poor = self.shared.lambda * (shape.width() * shape.height()) as f32 / 24.0;
        let edges = (!is_large && moved.as_ref().is_none_or(|own| own.1 > poor))
            .then(|| self.choose_edges(&block, if is_key { 0.0 } else { 6.0 }));
        let mut chosen = match (moved, edges) {
            (Some(moved), Some(edges)) if moved.1 <= edges.1 => moved.0,
            (Some(moved), None) => moved.0,
            (_, Some((way, _))) => {
                let mut block = block;
                block.cell.mode = way;
                Chosen {
                    block,
                    mode: Mode::Edges(way, MEAN),
                    found: Found::default(),
                }
            }
            (None, None) => return None,
        };
        match chosen.mode {
            Mode::Edges(light, _) => {
                let (spot, farther) = self.spot(0, row, column, shape);
                self.painter
                    .predict_intra(spot, Way::Usual(light, 0), None, farther);
                let colours = self.choose_colours(&chosen.block, light);
                chosen.block.cell.colour_mode = colours;
                chosen.mode = Mode::Edges(light, colours);
            }
            Mode::Elsewhere { .. } => self.painter.predict_inter(&chosen.block),
        }
        let mut is_empty = true;
        for plane in 0..3 {
            let whole = shape.halved(self.shared.frame.shifts(plane));
            let part = whole.capped(3);
            let (across, down) = self.shared.frame.shifts(plane);
            for y in (0..whole.height()).step_by(part.height()) {
                for x in (0..whole.width()).step_by(part.width()) {
                    let place = [((column >> across) * 4) + x, ((row >> down) * 4) + y];
                    let kind = kind_of(&chosen.block, plane, part);
                    let is_inter = chosen.block.is_inter();
                    self.ends[plane] = self.round(plane, place, part, (kind, is_inter));
                    is_empty &= self.ends[plane] == 0;
                    if is_large && !is_empty {
                        return None;
                    }
                }
            }
        }
        if is_empty {
            chosen.block.cell.set(Cell::SKIP);
        }
        Some(chosen)
    }

    /// Transforms what is left of a part of a plane after prediction and rounds
    /// the coefficients. Returns how many are written.
    fn round(
        &mut self,
        plane: usize,
        [x, y]: [usize; 2],
        shape: Shape,
        (kind, is_inter): (Transform, bool),
    ) -> usize {
        let side = shape.width();
        let input = &self.shared.input.planes[plane];
        let mut sum = 0;
        let residual = &mut self.residual[..side * side];
        for (row, line) in residual.chunks_exact_mut(side).enumerate() {
            let start = input.at(x as i32, (y + row) as i32);
            let own = &input.samples[start..][..side];
            let made = self.painter.planes[plane].row(x, y + row, side);
            for ((to, own), made) in line.iter_mut().zip(own).zip(made) {
                let differs = i32::from(*own) - i32::from(*made);
                *to = differs as f32;
                sum += differs.unsigned_abs();
            }
        }
        let [first, other] = self.shared.quantizers;
        let zero = first.min(other) as u64 * side as u64 / 32;
        if u64::from(sum) < zero {
            return 0;
        }
        let turned = &mut self.turned[..side * side];
        let rows = if kind.0 & 2 != 0 { SINE_ROWS } else { 0 };
        let columns = if kind.0 & 1 != 0 { SINE_COLUMNS } else { 0 };
        let size = side.trailing_zeros() as usize - 2;
        forward(size, rows | columns, residual, turned);
        let bias = if is_inter { 0.2 } else { 0.38 };
        let steps = [8.0 / first as f32, 8.0 / other as f32];
        let levels = &mut self.levels[plane][..side * side];
        let (most, ones) = quantize(turned, steps[1], bias, levels);
        let start = (turned[0].abs() * steps[0] + 0.45) as i32;
        let start = start.min(1 << 14);
        let ones = ones - usize::from(levels[0] != 0) + usize::from(start != 0);
        let most = most.max(start);
        levels[0] = if turned[0] < 0.0 { -start } else { start };
        if most == 0 {
            return 0;
        }
        let bits = u32::from(shape.across) + 2;
        let end = tables::order(shape, super::tables::Direction::Both)
            .iter()
            .rposition(|&place| {
                let place = usize::from(place);
                levels[(place & (side - 1)) << bits | place >> bits] != 0
            })
            .map_or(0, |last| last + 1);
        let is_noise = is_inter && most == 1 && ones <= 1 && end > 10;
        if is_noise { 0 } else { end }
    }

    /// Marks a part of a plane as decoded.
    fn add_decoded(&mut self, plane: usize, row: usize, column: usize, shape: Shape) {
        let (across, down) = self.shared.frame.shifts(plane);
        self.decoded[plane].add((row & 15) >> down, (column & 15) >> across, shape);
    }

    /// Writes a block that was chosen and adds its coefficients to what was
    /// predicted.
    fn commit(&mut self, chosen: Chosen) {
        let Chosen { block, mode, found } = chosen;
        let shape = block.shape();
        let (row, column) = (block.row, block.column);
        let is_key = self.shared.frame.header.is_intra();
        let is_skipped = block.is_skipped();
        self.cells
            .fill(column, row, shape.columns(), shape.rows(), block.cell);
        if !is_skipped {
            self.strengths.fill(column / 16, row / 16, 1, 1, 0);
        }
        let near = || block.above.iter().chain(&block.left);
        let context = near().filter(|own| own.is(Cell::SKIP)).count();
        let chances = &mut self.chances.modes;
        let writer = &mut self.writer;
        writer.flag(&mut chances.skip[context], is_skipped);
        if !is_key {
            let context = inter_context(&block.above, &block.left);
            writer.flag(&mut chances.is_inter[context], block.is_inter());
        }
        match mode {
            Mode::Edges(light, colours) => {
                let way = usize::from(light);
                if is_key {
                    let [above, left] = [block.above, block.left].map(mode_context);
                    writer.symbol(&mut chances.key_light_mode[above][left], way);
                } else {
                    writer.symbol(&mut chances.light_mode[size_group(shape)], way);
                }
                if (DOWN..=LAST_DIRECTION).contains(&light) {
                    writer.symbol(&mut chances.angle[way - 1], 3);
                }
                let value = usize::from(colours);
                if shape.most() <= 3 {
                    writer.symbol(&mut chances.colour_mode_any[way], value);
                } else {
                    writer.symbol(&mut chances.colour_mode[way], value);
                }
                if (DOWN..=LAST_DIRECTION).contains(&colours) {
                    writer.symbol(&mut chances.angle[value - 1], 3);
                }
            }
            Mode::Elsewhere { old, place, from } => {
                self.put_reference(&block, old);
                self.put_motion(&block, &found, place, from);
            }
        }
        self.commit_residual(&block);
    }

    /// Writes which picture a block comes from.
    fn put_reference(&mut self, block: &Block, old: usize) {
        const LAST_2: usize = LAST + 1;
        const LAST_3: usize = LAST + 2;
        let forward = block.compare(
            &[LAST, LAST_2, LAST_3, GOLDEN],
            &[BACKWARD, ALTERNATE_2, ALTERNATE],
        );
        let single = &mut self.chances.modes.single;
        let writer = &mut self.writer;
        writer.flag(&mut single[forward][0], false);
        let first = block.compare(&[LAST, LAST_2], &[LAST_3, GOLDEN]);
        writer.flag(&mut single[first][2], old == 2);
        if old == 2 {
            let golden = block.compare(&[LAST_3], &[GOLDEN]);
            writer.flag(&mut single[golden][4], true);
        } else {
            let last = block.compare(&[LAST], &[LAST_2]);
            writer.flag(&mut single[last][3], old == 1);
        }
    }

    /// Writes how the motion of a block is found.
    fn put_motion(&mut self, block: &Block, found: &Found, place: usize, from: Motion) {
        let way = block.cell.mode;
        let chances = &mut self.chances.modes;
        let writer = &mut self.writer;
        writer.flag(&mut chances.not_new[found.new_context], way != NEW);
        if way != NEW {
            writer.flag(&mut chances.not_global[found.global_context], way != GLOBAL);
            if way != GLOBAL {
                writer.flag(
                    &mut chances.not_nearest[found.nearest_context],
                    way != NEAREST,
                );
            }
        }
        if way == NEW || way == NEAR {
            let first = usize::from(way == NEAR);
            let mut at = first;
            while at < first + 2 && found.count > at + 1 {
                let context = found.next_context(at);
                writer.flag(&mut chances.next_motion[context], at < place);
                if at >= place {
                    break;
                }
                at += 1;
            }
        }
        if way == NEW {
            put::motion(writer, &mut self.chances, block.cell.motion[0], from);
        }
    }

    /// Writes the coefficients of a block and adds what they stand for to its
    /// prediction.
    fn commit_residual(&mut self, block: &Block) {
        let shape = block.shape();
        let (row, column) = (block.row, block.column);
        for plane in 0..3 {
            let (across, down) = self.shared.frame.shifts(plane);
            let whole = shape.halved((across, down));
            let part = whole.capped(3);
            let at = (
                (row & 31) >> down,
                (column - self.painter.bounds.left) >> across,
            );
            if block.is_skipped() {
                self.set_context(plane, at, whole, 0, 0);
                for y in (0..whole.rows()).step_by(part.rows()) {
                    for x in (0..whole.columns()).step_by(part.columns()) {
                        self.add_decoded(plane, row + (y << down), column + (x << across), part);
                    }
                }
                continue;
            }
            self.commit_transform(block, plane, at, part);
            self.add_decoded(plane, row, column, part);
        }
    }

    /// Sets what is known about coefficients for the blocks that come next.
    fn set_context(
        &mut self,
        plane: usize,
        (row, column): (usize, usize),
        shape: Shape,
        level: u8,
        sign: u8,
    ) {
        let columns = column..column + shape.columns();
        let rows = row..row + shape.rows();
        self.above.levels[plane][columns.clone()].fill(level);
        self.above.signs[plane][columns].fill(sign);
        self.left.levels[plane][rows.clone()].fill(level);
        self.left.signs[plane][rows].fill(sign);
    }

    /// Writes the coefficients of the transform of a plane of a block and adds
    /// what they stand for.
    fn commit_transform(&mut self, block: &Block, plane: usize, at: (usize, usize), shape: Shape) {
        let frame = self.shared.frame;
        let (across, down) = frame.shifts(plane);
        let x = (block.column >> across) * 4;
        let y = (block.row >> down) * 4;
        let real = (
            shape
                .columns()
                .min(((frame.columns * 4) >> across) / 4 - x / 4),
            shape.rows().min(((frame.rows * 4) >> down) / 4 - y / 4),
        );
        let whole = block.shape().halved((across, down));
        let (context, sign_context) =
            residual::contexts((&self.above, &self.left), plane, at, real, (shape, whole));
        let end = self.ends[plane];
        let size = coef::size_context(shape);
        let chances = &mut self.chances;
        self.writer
            .flag(&mut chances.coefficients.is_empty[size][context], end == 0);
        if end == 0 {
            self.set_context(plane, at, shape, 0, 0);
            return;
        }
        let kind = kind_of(block, plane, shape);
        if plane == 0 && (block.is_inter() || shape.most() < 3) {
            let size = usize::from(shape.least());
            if block.is_inter() {
                self.writer.symbol(&mut chances.modes.transform_2[size], 1);
            } else {
                let value = [1, 3, 4, 2][usize::from(kind.0)];
                let way = usize::from(block.cell.mode);
                self.writer
                    .symbol(&mut chances.modes.transform_5[size][way], value);
            }
        }
        let wanted = put::Wanted {
            shape,
            is_colour: plane > 0,
            sign_context,
        };
        let count = shape.width() * shape.height();
        let levels = &self.levels[plane][..count];
        put::coefficients(
            &mut self.writer,
            &mut chances.coefficients,
            &mut self.room,
            &wanted,
            levels,
            end,
        );
        let [first, other] = self.shared.quantizers;
        let shift = u32::from(count > 256);
        let most = (1i32 << (7 + frame.sequence.depth)) - 1;
        let high = shape.height();
        let (mut columns, mut rows, mut sum) = (0, 0, 0u32);
        for (index, (value, &level)) in self.values.iter_mut().zip(levels).enumerate() {
            *value = 0;
            if level == 0 {
                continue;
            }
            columns = columns.max(index / high + 1);
            rows = rows.max(index % high + 1);
            sum = sum.saturating_add(level.unsigned_abs());
            let factor = if index == 0 { first } else { other };
            let size = (level.unsigned_abs().wrapping_mul(factor as u32) & 0xff_ffff) >> shift;
            let size = size.min(most as u32 + u32::from(level < 0)) as i32;
            *value = if level < 0 { -size } else { size };
        }
        let sign = match levels[0] {
            0 => 0,
            ..0 => 1,
            _ => 2,
        };
        self.set_context(plane, at, shape, sum.min(63) as u8, sign);
        let mut packed = 0;
        for column in 0..columns {
            self.values
                .copy_within(column * high..column * high + rows, packed);
            packed += rows;
        }
        let spot = Spot {
            plane: plane as u8,
            place: [x as u16, y as u16],
            shape,
        };
        let found = Coded {
            count: end,
            columns,
            rows,
            sum: 0,
            sign: 0,
        };
        self.painter
            .add(spot, Some(kind), found, &self.values[..packed]);
    }
}

/// Rounds coefficients of one step down to levels, in the same places, with
/// `bias` added to them in steps. Returns the largest size of a level and how
/// many are not 0.
fn quantize(turned: &[f32], step: f32, bias: f32, levels: &mut [i32]) -> (i32, usize) {
    crate::wide(
        #[inline(always)]
        || {
            let (mut most, mut count) = (0, 0);
            for (to, &own) in levels.iter_mut().zip(turned) {
                let level = ((own.abs() * step + bias) as i32).min(1 << 14);
                *to = if own < 0.0 { -level } else { level };
                most = most.max(level);
                count += u32::from(level != 0);
            }
            (most, count as usize)
        },
    )
}

/// Returns the transform of a plane of a block: the cosine transform, but for
/// small ones predicted from edges that which goes with the way.
fn kind_of(block: &Block, plane: usize, shape: Shape) -> Transform {
    const KINDS: [u8; 13] = [0, 1, 2, 0, 3, 1, 2, 2, 1, 3, 1, 2, 3];
    if block.is_inter() || shape.most() >= 3 {
        return Transform::COSINE;
    }
    let way = if plane == 0 {
        block.cell.mode
    } else {
        block.cell.colour_mode
    };
    Transform(KINDS[usize::from(way)])
}
