//! Decodes blocks: predicts them and adds what their coefficients say.

use super::block::{Cell, ITSELF};
use super::coef;
use super::header::TransformMode;
use super::intra::{FOLLOW, MEAN, Way, is_smooth};
use super::modes::Block;
use super::paint::{Spot, Step};
use super::shape::Shape;
use super::tables;
use super::tile::{Palette, Side, Tile};
use super::transform::Transform;
use crate::Broken;

/// What holds for all transforms of a plane of a block.
#[derive(Clone, Copy, Debug)]
struct Plane {
    /// The number of the plane.
    index: usize,
    /// By how many bits places are smaller.
    shifts: (u32, u32),
    /// The place of the first pixel.
    start: [usize; 2],
    /// The size of the part of the block in this plane.
    shape: Shape,
    /// The columns and rows up to whole blocks.
    limits: [usize; 2],
    /// How it is predicted from edges, if it is.
    way: Option<Way>,
    /// Whether edges are smoothed, and if so whether neighbours are smooth.
    smoothing: Option<bool>,
    /// The quantizers.
    quantizers: [i32; 2],
    /// The level of the matrix.
    matrix: usize,
}

/// The transforms of brightness predicted from edges, by the number the
/// stream has for them, for the larger and the smaller choice.
const INTRA_KINDS: [&[u8]; 2] = [&[9, 0, 10, 11, 3, 1, 2], &[9, 0, 3, 1, 2]];
/// The same for blocks predicted from other frames.
const INTER_KINDS: [&[u8]; 3] = [
    &[9, 10, 11, 12, 13, 14, 15, 0, 1, 2, 4, 5, 3, 6, 7, 8],
    &[9, 10, 11, 0, 1, 2, 4, 5, 3, 6, 7, 8],
    &[9, 0],
];

/// Returns which choice of transforms there is for a size: none, or the
/// place in the list above.
fn choice(shape: Shape, is_inter: bool, has_few: bool) -> Option<usize> {
    match (is_inter, shape.least(), shape.most()) {
        (_, _, 4) | (false, _, 3) => None,
        (true, _, 3) => Some(2),
        (true, ..) if has_few => Some(2),
        (false, ..) if has_few => Some(1),
        (_, 2, _) => Some(1),
        _ => Some(0),
    }
}

/// Returns the contexts of whether a transform has coefficients and of the
/// sign of the first one, given what is known above and to the left, the plane,
/// the row and column in it, the columns and rows of the transform inside the
/// frame, its size and that of the block.
pub(super) fn contexts(
    (above_side, left_side): (&Side, &Side),
    plane: usize,
    (row, column): (usize, usize),
    (real_columns, real_rows): (usize, usize),
    (shape, block): (Shape, Shape),
) -> (usize, usize) {
    let columns = column..column + real_columns;
    let rows = row..row + real_rows;
    let above = &above_side.levels[plane][columns.clone()];
    let left = &left_side.levels[plane][rows.clone()];
    let above_signs = &above_side.signs[plane][columns];
    let left_signs = &left_side.signs[plane][rows];
    let context = if plane == 0 {
        let most = |own: &[u8]| own.iter().copied().max().unwrap_or_default();
        let (above, left) = (most(above), most(left));
        let (least, most) = (above.min(left), above.max(left));
        match (least, most) {
            _ if shape == block => 0,
            (_, 0) => 1,
            (0, _) => 2 + usize::from(most > 3),
            (_, ..=3) => 4,
            (..=3, _) => 5,
            _ => 6,
        }
    } else {
        let has = |levels: &[u8], signs: &[u8]| {
            usize::from(levels.iter().chain(signs).any(|own| *own != 0))
        };
        let powers = |shape: Shape| shape.across + shape.down;
        let is_part = powers(block) > powers(shape);
        7 + has(above, above_signs) + has(left, left_signs) + 3 * usize::from(is_part)
    };
    let signs = above_signs.iter().chain(left_signs);
    let sum: i32 = signs
        .map(|own| match own {
            0 => 0,
            1 => -1,
            _ => 1,
        })
        .sum();
    let sign_context = match sum {
        ..0 => 1,
        0 => 0,
        _ => 2,
    };
    (context, sign_context)
}

impl Tile<'_> {
    /// Decodes a block.
    pub fn decode_block(&mut self, row: usize, column: usize, shape: Shape) -> Result<(), Broken> {
        let (across, down) = self.frame.sequence.layout.shifts();
        let is_part = (shape.rows() == 1 && down == 1 && row & 1 == 0)
            || (shape.columns() == 1 && across == 1 && column & 1 == 0);
        let cells = &self.parts.cells;
        let mut own = Block {
            row,
            column,
            cell: Cell {
                shape,
                ..Cell::default()
            },
            above: (row > self.bounds.top).then(|| cells.at(column, row - 1)),
            left: (column > self.bounds.left).then(|| cells.at(column - 1, row)),
            has_colours: self.frame.sequence.planes() > 1 && !is_part,
            ..Block::default()
        };
        self.read_modes(&mut own)?;
        if self.frame.header.has_screen_tools {
            self.read_maps(&own);
            self.keep_palettes(&own);
        }
        let transform = if own.is_lossless {
            Shape::SMALLEST
        } else {
            shape.capped(4)
        };
        own.cell.transform = transform;
        self.parts
            .cells
            .fill(column, row, shape.columns(), shape.rows(), own.cell);
        self.read_transforms(&mut own);
        if own.is_skipped() {
            self.clear_context(&own);
        }
        let mut planes = [None; 3];
        for (index, plane) in planes.iter_mut().enumerate() {
            if index == 0 || own.has_colours {
                *plane = Some(self.plane(&own, index));
            }
        }
        if own.is_inter() {
            let painting = &mut self.done.painting;
            painting
                .steps
                .push(Step::Elsewhere(painting.blocks.len() as u32));
            painting.blocks.push(own);
        }
        self.decode_residual(&own, &planes)
    }

    /// Keeps the palettes of a block for those that come next.
    fn keep_palettes(&mut self, own: &Block) {
        let row = own.row & 31;
        let column = own.column - self.bounds.left;
        let shape = own.shape();
        for which in 0..2 {
            let palette = Palette {
                count: own.palette_sizes[which],
                colours: own.palettes[which],
            };
            self.above.palettes[which][column..column + shape.columns()].fill(palette);
            self.left.palettes[which][row..row + shape.rows()].fill(palette);
        }
    }

    /// Marks a block as one without coefficients for those that come next.
    fn clear_context(&mut self, own: &Block) {
        let count = if own.has_colours { 3 } else { 1 };
        for plane in 0..count {
            let (across, down) = self.frame.shifts(plane);
            let shape = own.shape().halved((across, down));
            let row = (own.row & 31) >> down;
            let column = (own.column - self.bounds.left) >> across;
            self.set_context(plane, row, column, shape, 0, 0);
        }
    }

    /// Sets what is known about coefficients for the blocks that come next.
    fn set_context(
        &mut self,
        plane: usize,
        row: usize,
        column: usize,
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

    /// Collects what holds for all transforms of a plane.
    fn plane(&self, own: &Block, index: usize) -> Plane {
        let header = self.frame.header;
        let shifts = self.frame.shifts(index);
        let which = usize::from(index > 0);
        let mode = if index == 0 {
            own.cell.mode
        } else {
            own.cell.colour_mode
        };
        let way = match own.filter {
            _ if own.is_inter() => None,
            Some(filter) if index == 0 => Some(Way::Filter(filter)),
            _ if mode == FOLLOW => Some(Way::Usual(MEAN, 0)),
            _ => Some(Way::Usual(mode, own.angles[which])),
        };
        let smoothing = self
            .frame
            .sequence
            .has_edge_filter
            .then(|| self.is_near_smooth(own, index));
        let segment = usize::from(own.cell.segment);
        let quantizer = header.quantizer_of(segment, self.quantizer);
        let depth = self.frame.sequence.depth;
        let changes = &header.quantizers;
        let matrix = match changes.matrices {
            Some(levels) if !own.is_lossless => levels[index],
            _ => 15,
        };
        Plane {
            index,
            shifts,
            start: [(own.column >> shifts.0) * 4, (own.row >> shifts.1) * 4],
            shape: own.shape().halved(shifts),
            limits: [
                (self.frame.columns * 4) >> shifts.0,
                (self.frame.rows * 4) >> shifts.1,
            ],
            way,
            smoothing,
            quantizers: [
                tables::quantizer(quantizer + changes.first[index], depth, true),
                tables::quantizer(quantizer + changes.other[index], depth, false),
            ],
            matrix,
        }
    }

    /// Reports whether a neighbour is predicted by a smooth mix.
    fn is_near_smooth(&self, own: &Block, plane: usize) -> bool {
        if plane == 0 {
            let near = own.above.iter().chain(&own.left);
            return near.into_iter().any(|own| is_smooth(own.mode));
        }
        let (across, down) = self.frame.shifts(plane);
        let (across, down) = (across as usize, down as usize);
        let has_smooth = |cell: Cell| cell.references[0] <= ITSELF && is_smooth(cell.colour_mode);
        let (row, column) = (own.row >> down << down, own.column >> across << across);
        let cells = &self.parts.cells;
        (row > self.bounds.top && has_smooth(cells.at(column + across, row - 1)))
            || (column > self.bounds.left && has_smooth(cells.at(column - 1, row + down)))
    }

    /// Returns the width of the transform or block above a place and the
    /// height of that to the left, as powers.
    fn near_transforms(&self, own: &Block, row: usize, column: usize) -> [Option<u8>; 2] {
        let cells = &self.parts.cells;
        let size = |cell: Cell, is_outside: bool| {
            if is_outside && cell.is(Cell::INTER) && cell.is(Cell::SKIP) {
                cell.shape
            } else {
                cell.transform
            }
        };
        let above =
            (row > self.bounds.top).then(|| size(cells.at(column, row - 1), row == own.row).across);
        let left = (column > self.bounds.left)
            .then(|| size(cells.at(column - 1, row), column == own.column).down);
        [above, left]
    }

    /// Reads the sizes of transforms.
    fn read_transforms(&mut self, own: &mut Block) {
        let is_chosen = self.frame.header.transform_mode == TransformMode::Chosen;
        let shape = own.shape();
        if !is_chosen || own.is_lossless || shape == Shape::SMALLEST {
            return;
        }
        let largest = shape.capped(4);
        if own.is_inter() {
            if own.is_skipped() {
                return;
            }
            for row in (0..shape.rows()).step_by(largest.rows()) {
                for column in (0..shape.columns()).step_by(largest.columns()) {
                    self.read_transform(own, own.row + row, own.column + column, largest, 0);
                }
            }
            return;
        }
        let [above, left] = self.near_transforms(own, own.row, own.column);
        let above = match own.above {
            Some(cell) if cell.is(Cell::INTER) => Some(cell.shape.across),
            _ => above,
        };
        let left = match own.left {
            Some(cell) if cell.is(Cell::INTER) => Some(cell.shape.down),
            _ => left,
        };
        let context = usize::from(above.is_some_and(|own| own >= largest.across))
            + usize::from(left.is_some_and(|own| own >= largest.down));
        let (symbols, chances) = self.chances();
        let chances = &mut chances.modes;
        let depth = match shape.most() {
            0 | 1 => symbols.symbol(&mut chances.depth_8[context]),
            2 => symbols.symbol(&mut chances.depth_16[context]),
            3 => symbols.symbol(&mut chances.depth_32[context]),
            _ => symbols.symbol(&mut chances.depth_64[context]),
        };
        for _ in 0..depth {
            own.cell.transform = own.cell.transform.split();
        }
        self.keep_transform(own.row, own.column, shape, own.cell.transform);
    }

    /// Keeps the size of the transform of some blocks.
    fn keep_transform(&mut self, row: usize, column: usize, shape: Shape, transform: Shape) {
        let end = (row + shape.rows()).min(self.bounds.bottom);
        let count = shape.columns().min(self.bounds.right - column);
        for row in row..end {
            for cell in self.parts.cells.row_mut(column, row, count) {
                cell.transform = transform;
            }
        }
    }

    /// Reads whether a transform is split.
    fn read_transform(
        &mut self,
        own: &Block,
        row: usize,
        column: usize,
        shape: Shape,
        depth: usize,
    ) {
        if row >= self.frame.rows || column >= self.frame.columns {
            return;
        }
        let is_split = if shape == Shape::SMALLEST || depth == 2 {
            false
        } else {
            let [above, left] = self.near_transforms(own, row, column);
            let most = own.shape().most().min(4);
            let context = usize::from(shape.most() != most) * 3
                + usize::from(4 - most) * 6
                + usize::from(above.is_some_and(|own| own < shape.across))
                + usize::from(left.is_some_and(|own| own < shape.down));
            let (symbols, chances) = self.chances();
            symbols.flag(&mut chances.modes.transform_split[context])
        };
        if !is_split {
            self.keep_transform(row, column, shape, shape);
            return;
        }
        let small = shape.split();
        for down in (0..shape.rows()).step_by(small.rows()) {
            for across in (0..shape.columns()).step_by(small.columns()) {
                self.read_transform(own, row + down, column + across, small, depth + 1);
            }
        }
    }

    /// Decodes all transforms of a block, in parts of 64 by 64 pixels.
    fn decode_residual(&mut self, own: &Block, planes: &[Option<Plane>; 3]) -> Result<(), Broken> {
        let shape = own.shape();
        let part = shape.capped(4);
        for row in (0..shape.rows()).step_by(16) {
            for column in (0..shape.columns()).step_by(16) {
                for plane in planes.iter().flatten() {
                    let part = part.halved(plane.shifts);
                    let start = [
                        plane.start[0] + ((column * 4) >> plane.shifts.0),
                        plane.start[1] + ((row * 4) >> plane.shifts.1),
                    ];
                    if plane.index == 0 && own.is_inter() && !own.is_lossless {
                        self.decode_tree(own, plane, start, part);
                        continue;
                    }
                    let transform = if plane.index == 0 {
                        own.cell.transform
                    } else {
                        self.frame.colour_transform(shape, own.cell.segment)
                    };
                    for y in (0..part.height()).step_by(transform.height()) {
                        for x in (0..part.width()).step_by(transform.width()) {
                            let place = [start[0] + x, start[1] + y];
                            self.decode_transform(own, plane, place, transform);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Decodes the transforms of brightness of a part of a block, which may
    /// have different sizes.
    fn decode_tree(&mut self, own: &Block, plane: &Plane, [x, y]: [usize; 2], shape: Shape) {
        if x >= plane.limits[0] || y >= plane.limits[1] {
            return;
        }
        let transform = self.parts.cells.at(x / 4, y / 4).transform;
        if shape.across <= transform.across && shape.down <= transform.down {
            self.decode_transform(own, plane, [x, y], shape);
            return;
        }
        let small = shape.split();
        for down in (0..shape.height()).step_by(small.height()) {
            for across in (0..shape.width()).step_by(small.width()) {
                self.decode_tree(own, plane, [x + across, y + down], small);
            }
        }
    }

    /// Predicts the part of a block that belongs to a transform from its edges.
    fn predict(&mut self, plane: &Plane, way: Way, spot: Spot, row: usize, column: usize) {
        let decoded = &self.decoded[plane.index];
        let shape = spot.shape;
        self.done.painting.steps.push(Step::Edges {
            spot,
            way,
            smoothing: plane.smoothing,
            farther: [
                decoded.has(row, column + shape.columns() + 1),
                decoded.has(row + shape.rows() + 1, column),
            ],
        });
    }

    /// Decodes a transform.
    fn decode_transform(&mut self, own: &Block, plane: &Plane, place: [usize; 2], shape: Shape) {
        let [x, y] = place;
        if x >= plane.limits[0] || y >= plane.limits[1] {
            return;
        }
        let which = usize::from(plane.index > 0);
        let spot = Spot {
            plane: plane.index as u8,
            place: [x as u16, y as u16],
            shape,
        };
        let mask = if self.frame.sequence.is_large { 31 } else { 15 };
        let row = (((y << plane.shifts.1) / 4) & mask) >> plane.shifts.1;
        let column = (((x << plane.shifts.0) / 4) & mask) >> plane.shifts.0;
        if let Some(way) = plane.way {
            if own.palette_sizes[which] > 0 {
                let stride = plane.shape.width();
                let first = (y - plane.start[1]) * stride + x - plane.start[0];
                self.done.painting.steps.push(Step::Palette {
                    spot,
                    colours: own.palettes[plane.index],
                    first: (self.maps[which] + first) as u32,
                    stride: stride as u8,
                });
            } else {
                self.predict(plane, way, spot, row, column);
                if plane.index > 0 && own.cell.colour_mode == FOLLOW {
                    self.follow_brightness(own, plane, spot);
                }
            }
        }
        if !own.is_skipped() {
            self.decode_coefficients(own, plane, spot);
        }
        self.decoded[plane.index].add(row, column, shape);
    }

    /// Adds brightness to a predicted part of a colour plane.
    fn follow_brightness(&mut self, own: &Block, plane: &Plane, spot: Spot) {
        let transform = own.cell.transform;
        let end = |start: usize, whole: usize, size: usize, limit: usize| {
            let real = whole.min(limit * 4 - start);
            (start + real.next_multiple_of(size)) as u32
        };
        let limits = [
            end(
                own.column * 4,
                own.shape().width(),
                transform.width(),
                self.frame.columns,
            ),
            end(
                own.row * 4,
                own.shape().height(),
                transform.height(),
                self.frame.rows,
            ),
        ];
        self.done.painting.steps.push(Step::Follow {
            spot,
            limits,
            alpha: own.follow[plane.index - 1],
        });
    }

    /// Reads the coefficients of a transform.
    fn decode_coefficients(&mut self, own: &Block, plane: &Plane, spot: Spot) {
        let shape = spot.shape;
        let [x, y] = spot.place.map(|own| usize::from(own) / 4);
        let which = usize::from(plane.index > 0);
        let column = x - (self.bounds.left >> plane.shifts.0);
        let row = y & (31 >> plane.shifts.1);
        let real_columns = shape.columns().min(plane.limits[0] / 4 - x);
        let real_rows = shape.rows().min(plane.limits[1] / 4 - y);
        let (context, sign_context) = contexts(
            (&self.above, &self.left),
            plane.index,
            (row, column),
            (real_columns, real_rows),
            (shape, plane.shape),
        );
        let size = coef::size_context(shape);
        let (symbols, chances) = self.chances();
        let is_empty = symbols.flag(&mut chances.coefficients.is_empty[size][context]);
        let transform = self.read_kind(own, plane, [x, y], shape, is_empty);
        if is_empty {
            self.set_context(plane.index, row, column, shape, 0, 0);
            return;
        }
        let matrix = if transform.0 < Transform::SAME.0 {
            tables::matrix(plane.matrix, which == 1, shape)
        } else {
            None
        };
        let depth = self.frame.sequence.depth;
        let wanted = coef::Wanted {
            shape,
            direction: transform.direction(),
            is_colour: which == 1,
            sign_context,
            quantizers: plane.quantizers,
            matrix,
            depth,
        };
        let (symbols, chances) = (&mut self.symbols, &mut self.done.chances.coefficients);
        let coefficients = &mut *self.coefficients;
        let found = coef::read(symbols, chances, &mut self.levels, &wanted, coefficients);
        self.set_context(plane.index, row, column, shape, found.sum, found.sign);
        let transform = (!own.is_lossless).then_some(transform);
        let painting = &mut self.done.painting;
        painting.add(spot, transform, &found, &mut self.coefficients);
    }

    /// Reads or finds out the kind of a transform. That of brightness is kept
    /// for the colours.
    fn read_kind(
        &mut self,
        own: &Block,
        plane: &Plane,
        [x, y]: [usize; 2],
        shape: Shape,
        is_empty: bool,
    ) -> Transform {
        let header = self.frame.header;
        let choice = choice(shape, own.is_inter(), header.has_few_transforms);
        if plane.index > 0 {
            return self.colour_kind(own, plane, [x, y], shape, choice);
        }
        let segment = usize::from(own.cell.segment);
        let has_kind = header.quantizer_of(segment, header.quantizers.base) > 0;
        let transform = match choice.filter(|_| !is_empty && has_kind) {
            None => Transform::COSINE,
            Some(choice) => {
                let size = usize::from(shape.least());
                let (symbols, chances) = self.chances();
                let chances = &mut chances.modes;
                let way = match own.filter {
                    Some(filter) => [0, 1, 2, 6, 0][usize::from(filter)],
                    None => usize::from(own.cell.mode),
                };
                let kind = match (own.is_inter(), choice) {
                    (false, 0) => symbols.symbol(&mut chances.transform_7[size][way]),
                    (false, _) => symbols.symbol(&mut chances.transform_5[size][way]),
                    (true, 0) => symbols.symbol(&mut chances.transform_16[size]),
                    (true, 1) => symbols.symbol(&mut chances.transform_12),
                    _ => symbols.symbol(&mut chances.transform_2[size]),
                };
                Transform(if own.is_inter() {
                    INTER_KINDS[choice][kind]
                } else {
                    INTRA_KINDS[choice][kind]
                })
            }
        };
        let (row, column) = (y & 31, x & 31);
        for row in self
            .transforms
            .as_chunks_mut::<32>()
            .0
            .iter_mut()
            .skip(row)
            .take(shape.rows())
        {
            row[column..column + shape.columns()].fill(transform.0);
        }
        transform
    }

    /// Finds out the kind of a transform of colours.
    fn colour_kind(
        &self,
        own: &Block,
        plane: &Plane,
        [x, y]: [usize; 2],
        shape: Shape,
        choice: Option<usize>,
    ) -> Transform {
        if own.is_lossless || shape.most() > 3 {
            return Transform::COSINE;
        }
        let (kind, kinds) = if own.is_inter() {
            let column = own.column.max(x << plane.shifts.0) & 31;
            let row = own.row.max(y << plane.shifts.1) & 31;
            let kind = self.transforms[row * 32 + column];
            (kind, choice.map(|choice| INTER_KINDS[choice]))
        } else {
            const KINDS: [u8; 14] = [0, 1, 2, 0, 3, 1, 2, 2, 1, 3, 1, 2, 3, 0];
            let kind = KINDS[usize::from(own.cell.colour_mode)];
            (kind, choice.map(|choice| INTRA_KINDS[choice]))
        };
        if kinds.is_some_and(|kinds| kinds.contains(&kind)) {
            Transform(kind)
        } else {
            Transform::COSINE
        }
    }
}
