//! Reads how blocks are predicted.

use super::block::{
    Cell, GLOBAL, GLOBAL_GLOBAL, ITSELF, NEAR, NEAREST, NEAREST_NEAREST, NEW, NEW_NEW, NOTHING,
    is_global, ways,
};
use super::cdf::{Cdf, MotionPart};
use super::header::{
    ALTERNATE, ALTERNATE_2, BACKWARD, GOLDEN, LAST, SEGMENT_FILTER, SEGMENT_GLOBAL,
    SEGMENT_REFERENCE, SEGMENT_SKIP, WarpKind,
};
use super::inter::{LINEAR, Warp};
use super::intra::{self, FOLLOW, LAST_DIRECTION, MEAN};
use super::mask::has_wedge;
use super::motion::{Found, Search};
use super::shape::Shape;
use super::store::Motion;
use super::symbol::Symbols;
use super::tile::{Palette, Tile};
use crate::Broken;

/// How two predictions of a block are mixed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Blend {
    /// Evenly, or there is only one.
    #[default]
    Even,
    /// By the distance of their frames.
    Distance,
    /// By a wedge, given by its number and sign.
    Wedge(usize, bool),
    /// By how much they differ, or the inverse of that.
    Difference(bool),
}

/// How a block is also predicted from its edges.
#[derive(Clone, Copy, Debug)]
pub(super) struct Edges {
    /// In which of four ways.
    pub way: usize,
    /// The number of the wedge both predictions are mixed by, if it is one.
    pub wedge: Option<usize>,
}

/// How motion of neighbours is used.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Neighbours {
    /// Not at all.
    #[default]
    None,
    /// Blocks are predicted with their motion near them, too.
    Overlap,
    /// The block is warped as they move, if that is possible.
    Warp(Option<Warp>),
}

/// A block.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Block {
    /// The row in blocks of 4 pixels.
    pub row: usize,
    /// The column in blocks of 4 pixels.
    pub column: usize,
    /// What is kept of it, and its size.
    pub cell: Cell,
    /// What is known about the block above.
    pub above: Option<Cell>,
    /// What is known about the block to the left.
    pub left: Option<Cell>,
    /// Whether it has colours.
    pub has_colours: bool,
    /// Whether it is coded without loss.
    pub is_lossless: bool,
    /// Whether it is a copy from the same frame.
    pub is_copy: bool,
    /// The changes of the angles of prediction.
    pub angles: [i8; 2],
    /// How strongly both colours follow brightness.
    pub follow: [i32; 2],
    /// The filter it is predicted with.
    pub filter: Option<u8>,
    /// How many colours the palettes of brightness and colours have.
    pub palette_sizes: [usize; 2],
    /// The palettes of all planes.
    pub palettes: [[u16; 8]; 3],
    /// How it is also predicted from its edges.
    pub edges: Option<Edges>,
    /// How motion of neighbours is used.
    pub neighbours: Neighbours,
    /// How two predictions are mixed.
    pub blend: Blend,
}

impl Block {
    /// Returns the size.
    #[inline(always)]
    pub fn shape(&self) -> Shape {
        self.cell.shape
    }

    /// Reports whether it is predicted from pixels elsewhere.
    #[inline(always)]
    pub fn is_inter(&self) -> bool {
        self.cell.is(Cell::INTER)
    }

    /// Reports whether it has no coefficients.
    #[inline(always)]
    pub fn is_skipped(&self) -> bool {
        self.cell.is(Cell::SKIP)
    }

    /// Returns the blocks above and to the left that are there.
    fn near(&self) -> impl Iterator<Item = &Cell> {
        self.above.iter().chain(&self.left)
    }

    /// Counts for how many of them something is the case.
    pub fn count(&self, is_so: impl Fn(&Cell) -> bool) -> usize {
        self.near().filter(|own| is_so(own)).count()
    }

    /// Returns which of two groups of references is used more often around
    /// the block: 0 if it is the second, 1 if both are the same and else 2.
    pub fn compare(&self, one: &[usize], other: &[usize]) -> usize {
        let count = |group: &[usize]| -> usize {
            let all = self.near().flat_map(|own| own.references);
            all.filter(|own| *own > ITSELF && group.contains(&(*own as usize)))
                .count()
        };
        match count(one).cmp(&count(other)) {
            std::cmp::Ordering::Less => 0,
            std::cmp::Ordering::Equal => 1,
            std::cmp::Ordering::Greater => 2,
        }
    }
}

/// Returns the group of a size for some chances.
pub(super) fn size_group(shape: Shape) -> usize {
    usize::from(shape.least().min(3))
}

/// Reports whether a reference is one of those shown later.
fn is_backward(reference: i8) -> bool {
    reference >= BACKWARD as i8
}

/// Reports whether a block is predicted from the frame itself.
fn is_intra(cell: &Cell) -> bool {
    cell.references[0] <= ITSELF
}

/// Returns the context a neighbour gives for the way a block of a key frame is
/// predicted from its edges.
pub(super) fn mode_context(cell: Option<Cell>) -> usize {
    const CONTEXTS: [u8; 13] = [0, 1, 2, 3, 4, 4, 4, 4, 3, 0, 1, 2, 0];
    let mode = cell.map_or(MEAN, |own| own.mode);
    CONTEXTS
        .get(usize::from(mode))
        .map_or(0, |own| usize::from(*own))
}

/// Returns the context of whether a block is predicted from other frames,
/// given the blocks above and to the left.
pub(super) fn inter_context(above: &Option<Cell>, left: &Option<Cell>) -> usize {
    match (above, left) {
        (Some(above), Some(left)) => match (is_intra(above), is_intra(left)) {
            (true, true) => 3,
            (false, false) => 0,
            _ => 1,
        },
        (Some(one), None) | (None, Some(one)) => 2 * usize::from(is_intra(one)),
        _ => 0,
    }
}

/// Undoes that a number below `count` was coded by how far it is from
/// another, called `neg_deinterleave` in the specification.
fn spread(value: i32, from: i32, count: i32) -> i32 {
    if from == 0 {
        return value;
    }
    if from >= count - 1 {
        return count - value - 1;
    }
    let near = if value & 1 == 1 {
        from + ((value + 1) >> 1)
    } else {
        from - (value >> 1)
    };
    if 2 * from < count {
        if value <= 2 * from { near } else { value }
    } else if value <= 2 * (count - from - 1) {
        near
    } else {
        count - (value + 1)
    }
}

/// Reads a change of a quantizer or of the loop filter.
fn read_change(symbols: &mut Symbols, chances: &mut Cdf<5>) -> i32 {
    let mut size = symbols.symbol(chances) as i32;
    if size == 3 {
        let bits = symbols.number(3) + 1;
        size = symbols.number(bits) as i32 + (1 << bits) + 1;
    }
    if size > 0 && symbols.bit() {
        -size
    } else {
        size
    }
}

impl Tile<'_> {
    /// Reads how a block is predicted.
    pub fn read_modes(&mut self, own: &mut Block) -> Result<(), Broken> {
        let header = self.frame.header;
        let is_intra = header.is_intra();
        let segments = &header.segments;
        if segments.is_early || !is_intra {
            self.read_segment(own, true);
        }
        if !is_intra && self.may_skip_all(own) {
            let context = own.count(|own| own.is(Cell::SKIP_ALL));
            let (symbols, chances) = self.chances();
            if symbols.flag(&mut chances.modes.skip_all[context]) {
                own.cell.set(Cell::SKIP_ALL | Cell::SKIP);
            }
        }
        if !own.is_skipped() {
            let segment = usize::from(own.cell.segment);
            let is_skipped = if segments.is_early && header.feature(segment, SEGMENT_SKIP).is_some()
            {
                true
            } else {
                let context = own.count(|own| own.is(Cell::SKIP));
                let (symbols, chances) = self.chances();
                symbols.flag(&mut chances.modes.skip[context])
            };
            if is_skipped {
                own.cell.set(Cell::SKIP);
            }
        }
        if !segments.is_early {
            self.read_segment(own, false);
        }
        own.is_lossless = header.lossless[usize::from(own.cell.segment)];
        self.read_strength(own);
        self.read_changes(own);
        own.cell.references = [ITSELF, NOTHING];
        if is_intra {
            if header.has_copy {
                let (symbols, chances) = self.chances();
                own.is_copy = symbols.flag(&mut chances.modes.copy);
            }
            if own.is_copy {
                self.read_copy(own);
            } else {
                self.read_intra(own);
            }
        } else if self.read_is_inter(own) {
            self.read_inter(own)?;
        } else {
            self.read_intra(own);
        }
        own.cell.levels = self.filter_levels(own);
        Ok(())
    }

    /// Reads the segment, before or after it is known whether the block is
    /// skipped.
    fn read_segment(&mut self, own: &mut Block, is_early: bool) {
        let header = self.frame.header;
        let segments = &header.segments;
        if !segments.is_on {
            return;
        }
        if header.is_intra() {
            own.cell.segment = self.read_new_segment(own);
            return;
        }
        let kept = self.kept_segment(own);
        if !segments.has_map {
            own.cell.segment = kept;
            return;
        }
        if is_early && !segments.is_early {
            return;
        }
        let row = own.row & 31;
        let column = own.column - self.bounds.left;
        let mut is_kept = false;
        if !is_early && own.is_skipped() {
            own.cell.segment = self.read_new_segment(own);
        } else if segments.is_temporal {
            let context = self.left.segments_kept[row] + self.above.segments_kept[column];
            let (symbols, chances) = self.chances();
            is_kept = symbols.flag(&mut chances.modes.segment_kept[usize::from(context)]);
            own.cell.segment = if is_kept {
                kept
            } else {
                self.read_new_segment(own)
            };
        } else {
            own.cell.segment = self.read_new_segment(own);
            return;
        }
        let shape = own.shape();
        self.left.segments_kept[row..row + shape.rows()].fill(is_kept.into());
        self.above.segments_kept[column..column + shape.columns()].fill(is_kept.into());
    }

    /// Returns the segment the block had in the frame before.
    fn kept_segment(&self, own: &Block) -> u8 {
        let Some(segments) = &self.frame.segments else {
            return 0;
        };
        let rows = segments.chunks_exact(self.frame.columns);
        let rows = rows.skip(own.row).take(own.shape().rows());
        let end = (own.column + own.shape().columns()).min(self.frame.columns);
        rows.flat_map(|row| &row[own.column..end])
            .copied()
            .min()
            .unwrap_or_default()
            .min(7)
    }

    /// Reads the segment by comparing it with those of neighbours.
    fn read_new_segment(&mut self, own: &Block) -> u8 {
        let above = own.above.map(|own| own.segment);
        let left = own.left.map(|own| own.segment);
        let (from, context) = match (above, left) {
            (Some(above), Some(left)) => {
                let corner = self.parts.cells.at(own.column - 1, own.row - 1).segment;
                let context = if corner == above && corner == left {
                    2
                } else {
                    usize::from(corner == above || corner == left || above == left)
                };
                (if corner == above { above } else { left }, context)
            }
            (Some(one), None) | (None, Some(one)) => (one, 0),
            _ => (0, 0),
        };
        if own.is_skipped() {
            return from;
        }
        let last = self.frame.header.segments.last as i32;
        let (symbols, chances) = self.chances();
        let value = symbols.symbol(&mut chances.modes.segment[context]) as i32;
        spread(value, from.into(), last + 1).clamp(0, last) as u8
    }

    /// Reports whether the block may skip everything.
    fn may_skip_all(&self, own: &Block) -> bool {
        let header = self.frame.header;
        let segment = usize::from(own.cell.segment);
        let mut features = [SEGMENT_SKIP, SEGMENT_REFERENCE, SEGMENT_GLOBAL].into_iter();
        header.skip_pair.is_some()
            && own.shape().least() >= 1
            && !features.any(|feature| header.feature(segment, feature).is_some())
    }

    /// Reads the strength of the directional filter, if the block is the
    /// first of 64 by 64 pixels that has coefficients.
    fn read_strength(&mut self, own: &Block) {
        let header = self.frame.header;
        if own.is_skipped() || !header.cdef.is_on {
            return;
        }
        let (row, column) = (own.row / 16, own.column / 16);
        if self.parts.strengths.at(column, row) >= 0 {
            return;
        }
        let strength = self.symbols.number(header.cdef.bits) as i8;
        let rows = own.shape().rows().div_ceil(16);
        let columns = own.shape().columns().div_ceil(16);
        self.parts
            .strengths
            .fill(column, row, columns, rows, strength);
    }

    /// Reads by how much the quantizer and the loop filter change.
    fn read_changes(&mut self, own: &Block) {
        let header = self.frame.header;
        let is_first = std::mem::take(&mut self.may_change);
        let Some(shift) = header.quantizer_shift.filter(|_| is_first) else {
            return;
        };
        let power = if self.frame.sequence.is_large { 5 } else { 4 };
        if own.shape() == Shape::square(power) && own.is_skipped() {
            return;
        }
        let planes = self.frame.sequence.planes();
        let (symbols, chances) = self.chances();
        let change = read_change(symbols, &mut chances.modes.quantizer);
        let mut changes = [0; 4];
        if let Some(shift) = header.filter_shift {
            if header.has_filter_planes {
                let count = if planes > 1 { 4 } else { 2 };
                let own = changes[..count].iter_mut();
                for (own, chances) in own.zip(&mut chances.modes.loop_filters) {
                    *own = read_change(symbols, chances) << shift;
                }
            } else {
                changes[0] = read_change(symbols, &mut chances.modes.loop_filter) << shift;
            }
        }
        if change != 0 {
            self.quantizer = (self.quantizer + (change << shift)).clamp(1, 255);
        }
        for (own, change) in self.filter_deltas.iter_mut().zip(changes) {
            *own = (*own + change).clamp(-63, 63);
        }
    }

    /// Computes the strengths of the loop filter for a block.
    fn filter_levels(&self, own: &Block) -> [u8; 4] {
        let header = self.frame.header;
        let filter = &header.loop_filter;
        let segment = usize::from(own.cell.segment);
        let reference = own.cell.references[0];
        std::array::from_fn(|at| {
            let delta = self.filter_deltas[if header.has_filter_planes { at } else { 0 }];
            let mut level = (filter.levels[at] + delta).clamp(0, 63);
            if let Some(change) = header.feature(segment, SEGMENT_FILTER + at) {
                level = (level + change).clamp(0, 63);
            }
            if filter.has_deltas {
                let mut change = filter.deltas.references[reference as usize];
                if reference > ITSELF {
                    change += filter.deltas.modes[usize::from(!is_global(own.cell.mode))];
                }
                level = (level + (change << (level >> 5))).clamp(0, 63);
            }
            level as u8
        })
    }

    /// Reads how a block is predicted from its edges.
    fn read_intra(&mut self, own: &mut Block) {
        let header = self.frame.header;
        let shape = own.shape();
        let [above, left] = [own.above, own.left].map(mode_context);
        let is_key = header.is_intra();
        let can_follow = if own.is_lossless {
            shape.halved(self.frame.sequence.layout.shifts()) == Shape::SMALLEST
        } else {
            shape.most() <= 3
        };
        let has_angles = shape.least() >= 1 || shape.most() >= 2;
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        let mut read_angle = |symbols: &mut Symbols, mode: u8| {
            let is_directed = (intra::DOWN..=LAST_DIRECTION).contains(&mode);
            if is_directed && has_angles {
                symbols.symbol(&mut chances.angle[usize::from(mode - 1)]) as i8 - 3
            } else {
                0
            }
        };
        let mode = if is_key {
            symbols.symbol(&mut chances.key_light_mode[above][left])
        } else {
            symbols.symbol(&mut chances.light_mode[size_group(shape)])
        };
        own.cell.mode = mode as u8;
        own.angles[0] = read_angle(symbols, own.cell.mode);
        if own.has_colours {
            let colour = if can_follow {
                symbols.symbol(&mut chances.colour_mode_any[mode])
            } else {
                symbols.symbol(&mut chances.colour_mode[mode])
            };
            own.cell.colour_mode = colour as u8;
            if own.cell.colour_mode == FOLLOW {
                let signs = symbols.symbol(&mut chances.follow_signs) + 1;
                let signs = [signs / 3, signs % 3];
                for at in 0..2 {
                    if signs[at] > 0 {
                        let context = (signs[at] - 1) * 3 + signs[1 - at];
                        let size = symbols.symbol(&mut chances.follow[context]) as i32 + 1;
                        own.follow[at] = if signs[at] == 1 { -size } else { size };
                    }
                }
            }
            own.angles[1] = read_angle(symbols, own.cell.colour_mode);
        }
        if header.has_screen_tools && has_angles && shape.most() <= 4 {
            self.read_palettes(own);
        }
        let has_filters = self.frame.sequence.has_filter_intra;
        if has_filters && own.cell.mode == MEAN && own.palette_sizes[0] == 0 && shape.most() <= 3 {
            let (symbols, chances) = self.chances();
            let chances = &mut chances.modes;
            if symbols.flag(&mut chances.has_filter_intra[shape.index()]) {
                own.filter = Some(symbols.symbol(&mut chances.filter_intra) as u8);
            }
        }
    }

    /// Reads the palettes of a block.
    fn read_palettes(&mut self, own: &mut Block) {
        let shape = own.shape();
        let size = usize::from(shape.across + shape.down) - 2;
        let depth = self.frame.sequence.depth;
        let column = own.column - self.bounds.left;
        let row = own.row & 31;
        if own.cell.mode == MEAN {
            let has = |side: &[Vec<Palette>; 2], at: usize| usize::from(side[0][at].count > 0);
            let above = own.above.map_or(0, |_| has(&self.above.palettes, column));
            let left = own.left.map_or(0, |_| has(&self.left.palettes, row));
            let (symbols, chances) = self.chances();
            let chances = &mut chances.modes;
            if symbols.flag(&mut chances.has_palette[size][above + left]) {
                let count = symbols.symbol(&mut chances.palette_size[size]) + 2;
                own.palette_sizes[0] = count;
                own.palettes[0] = self.read_palette(own, 0, count);
            }
        }
        if !own.has_colours || own.cell.colour_mode != MEAN {
            return;
        }
        let context = usize::from(own.palette_sizes[0] > 0);
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        if !symbols.flag(&mut chances.has_colour_palette[context]) {
            return;
        }
        let count = symbols.symbol(&mut chances.colour_palette_size[size]) + 2;
        own.palette_sizes[1] = count;
        own.palettes[1] = self.read_palette(own, 1, count);
        let symbols = &mut self.symbols;
        let palette = &mut own.palettes[2][..count];
        if !symbols.bit() {
            palette.fill_with(|| symbols.number(depth) as u16);
            return;
        }
        let bits = depth - 4 + symbols.number(2);
        let mut value = symbols.number(depth) as i32;
        palette[0] = value as u16;
        for own in &mut palette[1..] {
            let change = symbols.number(bits) as i32;
            value += if change > 0 && symbols.bit() {
                -change
            } else {
                change
            };
            value &= (1 << depth) - 1;
            *own = value as u16;
        }
    }

    /// Reads the palette of brightness or of the first colour plane.
    fn read_palette(&mut self, block: &Block, plane: usize, count: usize) -> [u16; 8] {
        let depth = self.frame.sequence.depth;
        let above = &self.above.palettes[plane][block.column - self.bounds.left];
        let left = &self.left.palettes[plane][block.row & 31];
        let mut known = [0; 16];
        let mut known_count = 0;
        if block.above.is_some() && !block.row.is_multiple_of(16) {
            known[..above.count].copy_from_slice(&above.colours[..above.count]);
            known_count = above.count;
        }
        if block.left.is_some() {
            known[known_count..known_count + left.count]
                .copy_from_slice(&left.colours[..left.count]);
            known_count += left.count;
        }
        known[..known_count].sort_unstable();
        let mut last = None;
        let symbols = &mut self.symbols;
        let mut own = [0; 8];
        let mut at = 0;
        for colour in &known[..known_count] {
            if at == count {
                break;
            }
            if last.replace(*colour) == Some(*colour) {
                continue;
            }
            if symbols.bit() {
                own[at] = *colour;
                at += 1;
            }
        }
        if at < count {
            let mut value = symbols.number(depth);
            own[at] = value as u16;
            at += 1;
            let most = (1 << depth) - 1;
            let first = 1 - plane as u32;
            let mut bits = 0;
            if at < count {
                bits = depth - 3 + symbols.number(2);
            }
            while at < count {
                value = (value + symbols.number(bits) + first).min(most);
                own[at] = value as u16;
                let range = most + 1 - value - first;
                bits = bits.min(range.max(1).next_power_of_two().ilog2());
                at += 1;
            }
        }
        own[..count].sort_unstable();
        own
    }

    /// Returns what motion of a block is looked for with.
    fn search<'b>(&'b self, own: &Block) -> Search<'b> {
        let mask = if self.frame.sequence.is_large { 31 } else { 15 };
        let shape = own.shape();
        let column = (own.column & mask) + shape.columns() + 1;
        Search {
            frame: self.frame,
            cells: &self.parts.cells,
            bounds: self.bounds,
            row: own.row,
            column: own.column,
            shape,
            references: own.cell.references,
            has_right: self.decoded[0].has(own.row & mask, column),
        }
    }

    /// Reads from where a block is copied.
    fn read_copy(&mut self, own: &mut Block) {
        own.cell.set(Cell::INTER);
        own.cell.filters = [LINEAR; 2];
        let found = self.search(own).run();
        let mut motion = found.list[0][0];
        if motion == Motion::default() {
            motion = found.list[1][0];
        }
        if motion == Motion::default() {
            let size = if self.frame.sequence.is_large { 32 } else { 16 };
            if own.row < self.bounds.top + size {
                motion.right = -((size as i16 * 4 + 256) * 8);
            } else {
                motion.down = -(size as i16 * 32);
            }
        }
        let motion = self.read_motion(motion, 1);
        own.cell.motion[0] = Motion {
            down: motion.down & !7,
            right: motion.right & !7,
        };
    }

    /// Reads new motion, given what it is likely close to.
    fn read_motion(&mut self, from: Motion, kind: usize) -> Motion {
        let header = self.frame.header;
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes.motion[kind];
        let joint = symbols.symbol(&mut chances.joint);
        let mut read = |chances: &mut MotionPart, value: i16| {
            let change = read_motion_part(symbols, chances, header.is_whole, header.is_fine);
            let most = (1 << 14) - 1;
            (i32::from(value) + change).clamp(-most, most) as i16
        };
        let mut own = from;
        if joint >= 2 {
            own.down = read(&mut chances.parts[0], own.down);
        }
        if joint & 1 == 1 {
            own.right = read(&mut chances.parts[1], own.right);
        }
        own
    }

    /// Reads whether a block is predicted from other frames.
    fn read_is_inter(&mut self, own: &mut Block) -> bool {
        let header = self.frame.header;
        let segment = usize::from(own.cell.segment);
        let is_inter = if own.cell.is(Cell::SKIP_ALL) {
            true
        } else if let Some(reference) = header.feature(segment, SEGMENT_REFERENCE) {
            reference > 0
        } else if header.feature(segment, SEGMENT_GLOBAL).is_some() {
            true
        } else {
            let context = inter_context(&own.above, &own.left);
            let (symbols, chances) = self.chances();
            symbols.flag(&mut chances.modes.is_inter[context])
        };
        if is_inter {
            own.cell.set(Cell::INTER);
        }
        is_inter
    }

    /// Reads how a block is predicted from other frames.
    fn read_inter(&mut self, own: &mut Block) -> Result<(), Broken> {
        let header = self.frame.header;
        let segment = usize::from(own.cell.segment);
        own.cell.references = self.read_references(own);
        let is_pair = own.cell.is_pair();
        for reference in &own.cell.references[..1 + usize::from(is_pair)] {
            if self.frame.references[*reference as usize].is_none() {
                return Err(Broken("a reference is missing"));
            }
        }
        let is_skipping = own.cell.is(Cell::SKIP_ALL);
        let found = self.search(own).run();
        let has = |feature: usize| header.feature(segment, feature).is_some();
        own.cell.mode = if is_skipping {
            NEAREST_NEAREST
        } else if has(SEGMENT_SKIP) || has(SEGMENT_GLOBAL) {
            GLOBAL
        } else {
            self.read_way(&found, is_pair)
        };
        let ways = ways(own.cell.mode);
        let place = self.read_place(own.cell.mode, &found);
        for list in 0..1 + usize::from(is_pair) {
            let from = match ways[list] {
                GLOBAL => found.global[list],
                NEAREST => found.list[0][list],
                NEW if found.count <= 1 => found.list[0][list],
                _ => found.list[place][list],
            };
            own.cell.motion[list] = if ways[list] == NEW {
                self.read_motion(from, 0)
            } else {
                from
            };
        }
        self.read_edges(own, is_pair);
        self.read_neighbours(own, is_pair);
        self.read_blend(own, is_pair);
        self.read_filters(own, is_pair);
        Ok(())
    }

    /// Reads in which way motion is found.
    fn read_way(&mut self, found: &Found, is_pair: bool) -> u8 {
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        if is_pair {
            const CONTEXTS: [[u8; 5]; 3] = [[0, 1, 1, 1, 1], [1, 2, 3, 4, 4], [4, 4, 5, 6, 7]];
            let context = CONTEXTS[found.nearest_context >> 1][found.new_context.min(4)];
            let way = symbols.symbol(&mut chances.pair_mode[usize::from(context)]);
            return NEAREST_NEAREST + way as u8;
        }
        if !symbols.flag(&mut chances.not_new[found.new_context]) {
            NEW
        } else if !symbols.flag(&mut chances.not_global[found.global_context]) {
            GLOBAL
        } else if !symbols.flag(&mut chances.not_nearest[found.nearest_context]) {
            NEAREST
        } else {
            NEAR
        }
    }

    /// Reads which of the motions that were found is used.
    fn read_place(&mut self, mode: u8, found: &Found) -> usize {
        let first = if mode == NEW || mode == NEW_NEW {
            0
        } else if ways(mode).contains(&NEAR) {
            1
        } else {
            return 0;
        };
        let (symbols, chances) = self.chances();
        let mut place = first;
        while place < first + 2 && found.count > place + 1 {
            let context = found.next_context(place);
            if !symbols.flag(&mut chances.modes.next_motion[context]) {
                break;
            }
            place += 1;
        }
        place
    }

    /// Reads the references of a block.
    fn read_references(&mut self, own: &Block) -> [i8; 2] {
        let header = self.frame.header;
        let segment = usize::from(own.cell.segment);
        if let (true, Some(pair)) = (own.cell.is(Cell::SKIP_ALL), header.skip_pair) {
            return pair.map(|own| own as i8);
        }
        if let Some(reference) = header.feature(segment, SEGMENT_REFERENCE) {
            return [reference as i8, NOTHING];
        }
        let has = |feature: usize| header.feature(segment, feature).is_some();
        if has(SEGMENT_SKIP) || has(SEGMENT_GLOBAL) {
            return [LAST as i8, NOTHING];
        }
        const LAST_2: usize = LAST + 1;
        const LAST_3: usize = LAST + 2;
        let forward = own.compare(
            &[LAST, LAST_2, LAST_3, GOLDEN],
            &[BACKWARD, ALTERNATE_2, ALTERNATE],
        );
        let first = own.compare(&[LAST, LAST_2], &[LAST_3, GOLDEN]);
        let last = own.compare(&[LAST], &[LAST_2]);
        let golden = own.compare(&[LAST_3], &[GOLDEN]);
        let alternate = own.compare(&[BACKWARD, ALTERNATE_2], &[ALTERNATE]);
        let alternate_2 = own.compare(&[BACKWARD], &[ALTERNATE_2]);
        let may_pair = header.has_pairs && own.shape().least() >= 1;
        let pair_context = if may_pair { pair_context(own) } else { 0 };
        let sides_context = if may_pair { sides_context(own) } else { 0 };
        let same_side = own.compare(&[LAST_2], &[LAST_3, GOLDEN]);
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        if !may_pair || !symbols.flag(&mut chances.is_pair[pair_context]) {
            let single = &mut chances.single;
            let one = if symbols.flag(&mut single[forward][0]) {
                if symbols.flag(&mut single[alternate][1]) {
                    ALTERNATE
                } else if symbols.flag(&mut single[alternate_2][5]) {
                    ALTERNATE_2
                } else {
                    BACKWARD
                }
            } else if symbols.flag(&mut single[first][2]) {
                if symbols.flag(&mut single[golden][4]) {
                    GOLDEN
                } else {
                    LAST_3
                }
            } else if symbols.flag(&mut single[last][3]) {
                LAST_2
            } else {
                LAST
            };
            return [one as i8, NOTHING];
        }
        if !symbols.flag(&mut chances.both_sides[sides_context]) {
            let same = &mut chances.same_side;
            let pair = if symbols.flag(&mut same[forward][0]) {
                [BACKWARD, ALTERNATE]
            } else if !symbols.flag(&mut same[same_side][1]) {
                [LAST, LAST_2]
            } else if symbols.flag(&mut same[golden][2]) {
                [LAST, GOLDEN]
            } else {
                [LAST, LAST_3]
            };
            return pair.map(|own| own as i8);
        }
        let firsts = &mut chances.pair_first;
        let one = if symbols.flag(&mut firsts[first][0]) {
            if symbols.flag(&mut firsts[golden][2]) {
                GOLDEN
            } else {
                LAST_3
            }
        } else if symbols.flag(&mut firsts[last][1]) {
            LAST_2
        } else {
            LAST
        };
        let seconds = &mut chances.pair_second;
        let other = if symbols.flag(&mut seconds[alternate][0]) {
            ALTERNATE
        } else if symbols.flag(&mut seconds[alternate_2][1]) {
            ALTERNATE_2
        } else {
            BACKWARD
        };
        [one as i8, other as i8]
    }

    /// Reads how a block is also predicted from its edges.
    fn read_edges(&mut self, own: &mut Block, is_pair: bool) {
        let shape = own.shape();
        let is_medium =
            shape.least() >= 1 && shape.most() <= 3 && shape.across.abs_diff(shape.down) <= 1;
        let may = self.frame.sequence.has_inter_intra
            && !own.cell.is(Cell::SKIP_ALL)
            && !is_pair
            && is_medium;
        if !may {
            return;
        }
        let group = size_group(shape) - 1;
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        if !symbols.flag(&mut chances.inter_intra[group]) {
            return;
        }
        let way = symbols.symbol(&mut chances.inter_intra_mode[group]);
        let size = shape.index();
        let has_own = symbols.flag(&mut chances.inter_intra_wedge[size]);
        let wedge = has_own.then(|| symbols.symbol(&mut chances.wedge[size]));
        own.cell.references[1] = ITSELF;
        own.edges = Some(Edges { way, wedge });
    }

    /// Reads how motion of neighbours is used.
    fn read_neighbours(&mut self, own: &mut Block, is_pair: bool) {
        let header = self.frame.header;
        let shape = own.shape();
        let reference = own.cell.references[0] as usize;
        let is_warped = !header.is_whole
            && is_global(own.cell.mode)
            && header.warp_kinds[reference] > WarpKind::Move;
        if own.cell.is(Cell::SKIP_ALL)
            || !header.has_motion_modes
            || shape.least() < 1
            || is_warped
            || is_pair
            || own.edges.is_some()
        {
            return;
        }
        let search = self.search(own);
        if !search.has_overlap() {
            return;
        }
        let motion = own.cell.motion[0];
        let samples = search.find_samples(motion);
        let is_scaled = self.frame.references[reference]
            .as_ref()
            .is_some_and(|own| own.is_scaled());
        let size = shape.index();
        let can_warp = !header.is_whole && samples.count > 0 && header.has_warp && !is_scaled;
        let (symbols, chances) = self.chances();
        let kind = if can_warp {
            symbols.symbol(&mut chances.modes.motion_mode[size])
        } else {
            usize::from(symbols.flag(&mut chances.modes.overlaps[size]))
        };
        own.neighbours = match kind {
            0 => Neighbours::None,
            1 => Neighbours::Overlap,
            _ => Neighbours::Warp(self.search(own).find_warp(&samples, motion)),
        };
    }

    /// Reads how two predictions are mixed.
    fn read_blend(&mut self, own: &mut Block, is_pair: bool) {
        if own.cell.is(Cell::SKIP_ALL) || !is_pair {
            own.cell.set(Cell::EVEN);
            return;
        }
        let sequence = self.frame.sequence;
        let size = own.shape().index();
        let is_alternate = |own: &Cell| !own.is_pair() && own.references[0] == ALTERNATE as i8;
        let masked = own.count(|own| own.is_pair() && own.is(Cell::MASKED));
        let mask_context = (masked + 3 * own.count(is_alternate)).min(5);
        let distances = own
            .cell
            .references
            .map(|own| self.frame.distances[own as usize].abs());
        let even_context = 3 * usize::from(distances[0] == distances[1])
            + own.count(|own| own.is_pair() && own.is(Cell::EVEN))
            + own.count(is_alternate);
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        if !sequence.has_masks || !symbols.flag(&mut chances.has_mask[mask_context]) {
            if !sequence.has_distance || symbols.flag(&mut chances.is_even[even_context]) {
                own.cell.set(Cell::EVEN);
            } else {
                own.blend = Blend::Distance;
            }
            return;
        }
        own.cell.set(Cell::MASKED | Cell::EVEN);
        own.blend = if has_wedge(own.shape()) && !symbols.flag(&mut chances.mask[size]) {
            let index = symbols.symbol(&mut chances.wedge[size]);
            Blend::Wedge(index, symbols.bit())
        } else {
            Blend::Difference(symbols.bit())
        };
    }

    /// Reads the filters for parts of pixels.
    fn read_filters(&mut self, own: &mut Block, is_pair: bool) {
        let header = self.frame.header;
        if let Some(filter) = header.filter {
            own.cell.filters = [filter; 2];
            return;
        }
        let is_large = own.shape().least() >= 1;
        let moves =
            |list: usize| header.warp_kinds[own.cell.references[list] as usize] == WarpKind::Move;
        let has_filters = match own.cell.mode {
            _ if own.cell.is(Cell::SKIP_ALL) => false,
            _ if matches!(own.neighbours, Neighbours::Warp(_)) => false,
            GLOBAL if is_large => moves(0),
            GLOBAL_GLOBAL if is_large => moves(0) || moves(1),
            _ => true,
        };
        if !has_filters {
            return;
        }
        let has_both = self.frame.sequence.has_dual_filter;
        let reference = own.cell.references[0];
        for at in 0..1 + usize::from(has_both) {
            let kind = |cell: Option<Cell>| {
                cell.filter(|own| own.references.contains(&reference))
                    .map_or(3, |own| usize::from(own.filters[at]))
            };
            let near = match (kind(own.left), kind(own.above)) {
                (left, above) if left == above => left,
                (3, above) => above,
                (left, 3) => left,
                _ => 3,
            };
            let context = (at * 2 + usize::from(is_pair)) * 4 + near;
            let (symbols, chances) = self.chances();
            own.cell.filters[at] = symbols.symbol(&mut chances.modes.filter[context]) as u8;
        }
        if !has_both {
            own.cell.filters[1] = own.cell.filters[0];
        }
    }

    /// Reads the places in the palettes of all pixels of a block.
    pub fn read_maps(&mut self, own: &Block) {
        let shape = own.shape();
        let real = [
            shape.width().min((self.frame.columns - own.column) * 4),
            shape.height().min((self.frame.rows - own.row) * 4),
        ];
        for (which, &count) in own.palette_sizes.iter().enumerate() {
            if count == 0 {
                continue;
            }
            let (across, down) = self.frame.shifts(which);
            let fit = |length: usize, whole: usize, shift: u32| {
                (length >> shift) + if whole >> shift < 4 { 2 } else { 0 }
            };
            let size = [
                fit(shape.width(), shape.width(), across),
                fit(shape.height(), shape.height(), down),
            ];
            let real = [
                fit(real[0], shape.width(), across),
                fit(real[1], shape.height(), down),
            ];
            self.read_map(which, count, size, real);
        }
    }

    /// Reads the places in a palette, along diagonals.
    fn read_map(
        &mut self,
        which: usize,
        count: usize,
        [width, height]: [usize; 2],
        [real_width, real_height]: [usize; 2],
    ) {
        let mut maps = std::mem::take(&mut self.done.painting.maps);
        let start = maps.len();
        maps.resize(start + width * height, 0);
        let map = &mut maps[start..];
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        map[0] = symbols.below(count as u32) as u8;
        for sum in 1..real_width + real_height - 1 {
            let first = (sum + 1).saturating_sub(real_height);
            for x in (first..=sum.min(real_width - 1)).rev() {
                let y = sum - x;
                let at = y * width + x;
                let left = (x > 0).then(|| map[at - 1]);
                let above = (y > 0).then(|| map[at - width]);
                let corner = (x > 0 && y > 0).then(|| map[at - width - 1]);
                let (order, context) = colour_order(left, above, corner);
                let place = match count {
                    2 => symbols.symbol(&mut chances.palette_2[which][context]),
                    3 => symbols.symbol(&mut chances.palette_3[which][context]),
                    4 => symbols.symbol(&mut chances.palette_4[which][context]),
                    5 => symbols.symbol(&mut chances.palette_5[which][context]),
                    6 => symbols.symbol(&mut chances.palette_6[which][context]),
                    7 => symbols.symbol(&mut chances.palette_7[which][context]),
                    _ => symbols.symbol(&mut chances.palette_8[which][context]),
                };
                map[at] = order[place];
            }
        }
        for row in map.chunks_exact_mut(width).take(real_height) {
            let last = row[real_width - 1];
            row[real_width..].fill(last);
        }
        for y in real_height..height {
            map.copy_within((real_height - 1) * width..real_height * width, y * width);
        }
        self.maps[which] = start;
        self.done.painting.maps = maps;
    }
}

/// Returns the colours of a palette with the most likely ones first, and the
/// context for reading one, given the places of the neighbours.
fn colour_order(left: Option<u8>, above: Option<u8>, corner: Option<u8>) -> ([u8; 8], usize) {
    let mut scores = [0u8; 8];
    for (near, score) in [(left, 2), (corner, 1), (above, 2)] {
        if let Some(near) = near {
            scores[usize::from(near)] += score;
        }
    }
    let mut order = [0, 1, 2, 3, 4, 5, 6, 7];
    let mut found = [0; 3];
    for at in 0..3 {
        let mut best = at;
        for other in at + 1..8 {
            if scores[other] > scores[best] {
                best = other;
            }
        }
        scores[at..=best].rotate_right(1);
        order[at..=best].rotate_right(1);
        found[at] = scores[at];
    }
    let context = match found[0] + 2 * found[1] + 2 * found[2] {
        2 => 0,
        5 => 4,
        6 => 3,
        7 => 2,
        _ => 1,
    };
    (order, context)
}

/// Reads by how much motion in one direction differs from what was likely.
fn read_motion_part(
    symbols: &mut Symbols,
    chances: &mut MotionPart,
    is_whole: bool,
    is_fine: bool,
) -> i32 {
    let is_negative = symbols.flag(&mut chances.sign);
    let class = symbols.symbol(&mut chances.class);
    let mut whole = 0;
    let (fractions, fine) = if class == 0 {
        whole = usize::from(symbols.flag(&mut chances.small_whole));
        (&mut chances.small_fraction[whole], &mut chances.small_fine)
    } else {
        for (at, chances) in chances.bits[..class].iter_mut().enumerate() {
            whole |= usize::from(symbols.flag(chances)) << at;
        }
        (&mut chances.fraction, &mut chances.fine)
    };
    let fraction = if is_whole {
        3
    } else {
        symbols.symbol(fractions)
    };
    let is_odd = !is_fine || symbols.flag(fine);
    let start = if class == 0 { 0 } else { 2 << (class + 2) };
    let size = start + (whole << 3 | fraction << 1 | usize::from(is_odd)) as i32 + 1;
    if is_negative { -size } else { size }
}

/// Returns the context of whether a block has two references.
fn pair_context(own: &Block) -> usize {
    let backward = |own: &Cell| is_backward(own.references[0]);
    match (&own.above, &own.left) {
        (Some(above), Some(left)) => match (above.is_pair(), left.is_pair()) {
            (false, false) => usize::from(backward(above) != backward(left)),
            (false, true) => 2 + usize::from(backward(above) || is_intra(above)),
            (true, false) => 2 + usize::from(backward(left) || is_intra(left)),
            _ => 4,
        },
        (Some(one), None) | (None, Some(one)) => {
            if one.is_pair() {
                3
            } else {
                usize::from(backward(one))
            }
        }
        _ => 1,
    }
}

/// Returns the context of whether two references lead to both sides in time.
fn sides_context(own: &Block) -> usize {
    let is_one_sided = |own: &Cell| {
        own.is_pair() && is_backward(own.references[0]) == is_backward(own.references[1])
    };
    match (&own.above, &own.left) {
        (Some(above), Some(left)) if !is_intra(above) && !is_intra(left) => {
            let is_same = is_backward(above.references[0]) == is_backward(left.references[0]);
            match (above.is_pair(), left.is_pair()) {
                (false, false) => 1 + 2 * usize::from(is_same),
                (false, true) if !is_one_sided(left) => 1,
                (true, false) if !is_one_sided(above) => 1,
                (true, true) => match (is_one_sided(above), is_one_sided(left)) {
                    (false, false) => 0,
                    (true, true) => {
                        let is_first = |own: &Cell| own.references[0] == BACKWARD as i8;
                        3 + usize::from(is_first(above) == is_first(left))
                    }
                    _ => 2,
                },
                _ => 3 + usize::from(is_same),
            }
        }
        (Some(above), Some(left)) => match (above.is_pair(), left.is_pair()) {
            (true, _) => 1 + 2 * usize::from(is_one_sided(above)),
            (_, true) => 1 + 2 * usize::from(is_one_sided(left)),
            _ => 2,
        },
        (Some(one), None) | (None, Some(one)) if one.is_pair() => {
            4 * usize::from(is_one_sided(one))
        }
        _ => 2,
    }
}
