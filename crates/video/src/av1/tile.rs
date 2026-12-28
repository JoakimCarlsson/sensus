//! Decodes tiles.

use super::area::Area;
use super::block::{Bounds, Cell, Frame};
use super::cdf::{Cdf, Chances};
use super::coef::{self, Levels};
use super::header::Restoration;
use super::paint::Painting;
use super::restore::{GUIDES, Unit};
use super::shape::Shape;
use super::symbol::Symbols;
use crate::{Broken, Layout};

/// The colours of a block that has only a few.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Palette {
    /// How many colours there are, or 0 if it has none.
    pub count: usize,
    /// The colours.
    pub colours: [u16; 8],
}

/// What is known along one side of blocks that come next.
pub(super) struct Side {
    /// How large the coefficients of each plane are.
    pub levels: [Vec<u8>; 3],
    /// The sign of the first coefficients of each plane.
    pub signs: [Vec<u8>; 3],
    /// Whether the segment was that of the frame before.
    pub segments_kept: Vec<u8>,
    /// The palettes of brightness and of the first colour plane.
    pub palettes: [Vec<Palette>; 2],
}

impl Side {
    /// Makes a side of some blocks of 4 pixels.
    pub fn new(count: usize) -> Side {
        Side {
            levels: std::array::from_fn(|_| vec![0; count]),
            signs: std::array::from_fn(|_| vec![0; count]),
            segments_kept: vec![0; count],
            palettes: std::array::from_fn(|_| vec![Palette::default(); count]),
        }
    }

    /// Forgets what is needed for the chances of coefficients and segments.
    pub fn clear(&mut self) {
        self.levels.iter_mut().for_each(|own| own.fill(0));
        self.signs.iter_mut().for_each(|own| own.fill(0));
        self.segments_kept.fill(0);
    }
}

/// The blocks of a superblock that were decoded, as one bit for each 4 by 4
/// pixels of a plane, with one more on each side.
pub(super) struct Decoded([u64; 34]);

impl Decoded {
    /// Makes one without blocks.
    pub fn new() -> Decoded {
        Decoded([0; 34])
    }

    /// Starts a superblock of `size` blocks, where `columns` and `rows` are
    /// left in the tile.
    pub fn start(&mut self, size: (usize, usize), columns: usize, rows: usize) {
        self.0[0] = (1u64 << (columns.min(size.0 + 1) + 1)) - 1;
        for (row, bits) in self.0[1..=size.1 + 1].iter_mut().enumerate() {
            *bits = u64::from(row < rows && row < size.1);
        }
    }

    /// Reports whether a block was decoded. Places start one before the
    /// superblock.
    pub fn has(&self, row: usize, column: usize) -> bool {
        self.0[row] >> column & 1 == 1
    }

    /// Marks blocks as decoded.
    pub fn add(&mut self, row: usize, column: usize, shape: Shape) {
        let bits = ((1u64 << shape.columns()) - 1) << (column + 1);
        for own in self.0.iter_mut().skip(row + 1).take(shape.rows()) {
            *own |= bits;
        }
    }
}

/// The first values of the numbers of Wiener filters.
const WIENER_START: [i32; 3] = [3, -7, 15];
/// The smallest and largest values of these numbers, and the bits they are
/// coded with.
const WIENER_RANGES: [(i32, i32, u32); 3] = [(-5, 10, 1), (-23, 8, 2), (-17, 46, 3)];
/// The first values of the numbers of guided filters.
const GUIDED_START: [i32; 2] = [-32, 31];
/// The smallest and largest values of these numbers.
const GUIDED_RANGES: [(i32, i32); 2] = [(-96, 31), (-32, 95)];

/// The parts of a frame a tile is written to.
pub(super) struct Parts<'a> {
    /// What is kept for blocks of 4 by 4 pixels.
    pub cells: Area<'a, Cell>,
    /// The strengths of the directional filter for blocks of 64 by 64 pixels.
    pub strengths: Area<'a, i8>,
}

/// What is left when a tile is decoded.
pub(super) struct Done {
    /// The chances of symbols at the end.
    pub chances: Box<Chances>,
    /// The filters that restore units of planes: the plane, the place of the
    /// unit in it and the filter.
    pub units: Vec<(usize, usize, Unit)>,
    /// What has to be done to the pixels.
    pub painting: Painting,
}

/// A tile that is decoded.
pub(super) struct Tile<'a> {
    /// The frame.
    pub frame: &'a Frame<'a>,
    /// Where the tile is.
    pub bounds: Bounds,
    /// The symbols.
    pub symbols: Symbols<'a>,
    /// What is written.
    pub parts: Parts<'a>,
    /// What is left in the end.
    pub done: Done,
    /// What is known about blocks above, by column in the tile.
    pub above: Side,
    /// What is known about blocks to the left, by row in the superblock.
    pub left: Side,
    /// The blocks of each plane that were decoded.
    pub decoded: [Decoded; 3],
    /// The index of the quantizer.
    pub quantizer: i32,
    /// By how much the strengths of the loop filter differ from those of the
    /// frame.
    pub filter_deltas: [i32; 4],
    /// Whether the next block may change these.
    pub may_change: bool,
    /// The numbers of the last Wiener filter of each plane.
    wiener: [[[i32; 3]; 2]; 3],
    /// The numbers of the last guided filter of each plane.
    guided: [[i32; 2]; 3],
    /// Room for levels of coefficients.
    pub levels: Levels,
    /// Room for coefficients.
    pub coefficients: Box<[i32; coef::MOST]>,
    /// Where the places in the palettes of the block start, for brightness and
    /// colours.
    pub maps: [usize; 2],
    /// The transforms of blocks in the superblock.
    pub transforms: Box<[u8; 32 * 32]>,
}

/// The sizes of the parts a block can be split into, by the number the stream
/// has for it.
fn part_shape(split: usize, power: u8) -> Shape {
    let half = power.saturating_sub(1);
    match split {
        0 => Shape::square(power),
        1 | 4 | 5 => Shape::new(power, half),
        2 | 6 | 7 => Shape::new(half, power),
        3 => Shape::square(half),
        8 => Shape::new(power, power.saturating_sub(2)),
        _ => Shape::new(power.saturating_sub(2), power),
    }
}

/// Returns how likely one of some values is, out of 32768.
pub(super) fn chance_of<const L: usize>(chances: &Cdf<L>, values: &[usize]) -> u32 {
    let own = |value: usize| u32::from(chances.0[value]);
    values
        .iter()
        .map(|value| own(value - 1) - own(*value))
        .sum()
}

impl<'a> Tile<'a> {
    /// Starts a tile.
    pub fn new(
        frame: &'a Frame<'a>,
        bounds: Bounds,
        data: &'a [u8],
        parts: Parts<'a>,
        chances: Box<Chances>,
        painting: Painting,
    ) -> Tile<'a> {
        Tile {
            frame,
            bounds,
            symbols: Symbols::new(data, frame.header.is_adaptive),
            parts,
            done: Done {
                chances,
                units: Vec::new(),
                painting,
            },
            above: Side::new((bounds.right - bounds.left).next_multiple_of(32)),
            left: Side::new(32),
            decoded: std::array::from_fn(|_| Decoded::new()),
            quantizer: frame.header.quantizers.base,
            filter_deltas: [0; 4],
            may_change: false,
            wiener: [[WIENER_START; 2]; 3],
            guided: [GUIDED_START; 3],
            levels: Levels::new(),
            coefficients: Box::new([0; coef::MOST]),
            maps: [0; 2],
            transforms: Box::new([0; 32 * 32]),
        }
    }

    /// Returns the chances of symbols.
    #[inline(always)]
    pub fn chances(&mut self) -> (&mut Symbols<'a>, &mut Chances) {
        (&mut self.symbols, &mut self.done.chances)
    }

    /// Decodes the tile.
    ///
    /// # Errors
    ///
    /// Fails when the tile is broken.
    pub fn run(mut self) -> Result<Done, Broken> {
        let power = if self.frame.sequence.is_large { 5 } else { 4 };
        let size = 1 << power;
        let Bounds {
            left,
            right,
            top,
            bottom,
        } = self.bounds;
        for row in (top..bottom).step_by(size) {
            self.left.clear();
            for column in (left..right).step_by(size) {
                self.may_change = self.frame.header.quantizer_shift.is_some();
                for plane in 0..self.frame.sequence.planes() {
                    let (across, down) = self.frame.shifts(plane);
                    self.decoded[plane].start(
                        (size >> across, size >> down),
                        (right - column) >> across,
                        (bottom - row) >> down,
                    );
                }
                self.read_units(row, column, size);
                self.split(row, column, power)?;
                let painting = &mut self.done.painting;
                painting.ends.push(painting.steps.len());
            }
        }
        Ok(self.done)
    }

    /// Reads the filters of the units of all planes that start in a
    /// superblock.
    fn read_units(&mut self, row: usize, column: usize, size: usize) {
        let header = self.frame.header;
        if header.has_copy {
            return;
        }
        for plane in 0..self.frame.sequence.planes() {
            let kind = header.restorations[plane];
            if kind == Restoration::None {
                continue;
            }
            let (across, down) = self.frame.shifts(plane);
            let unit = 1 << header.unit_bits[plane];
            let count = |length: u32, shift: u32| {
                let length = (length as usize + (1 << shift >> 1)) >> shift;
                ((length + unit / 2) / unit).max(1)
            };
            let rows = count(header.size.height, down);
            let columns = count(header.size.full_width, across);
            let (numerator, denominator) = if header.size.full_width == header.size.width {
                (4 >> across, unit)
            } else {
                ((4 >> across) * header.size.stretch as usize, unit * 8)
            };
            let first_row = (row * (4 >> down)).div_ceil(unit);
            let end_row = ((row + size) * (4 >> down)).div_ceil(unit).min(rows);
            let first_column = (column * numerator).div_ceil(denominator);
            let end_column = ((column + size) * numerator).div_ceil(denominator);
            for unit_row in first_row..end_row {
                for unit_column in first_column..end_column.min(columns) {
                    let own = self.read_unit(plane, kind);
                    let place = unit_row * columns + unit_column;
                    self.done.units.push((plane, place, own));
                }
            }
        }
    }

    /// Reads the filter of a unit of a plane.
    fn read_unit(&mut self, plane: usize, kind: Restoration) -> Unit {
        let symbols = &mut self.symbols;
        let chances = &mut self.done.chances.modes;
        let kind = match kind {
            Restoration::Wiener if symbols.flag(&mut chances.wiener) => 1,
            Restoration::Guided if symbols.flag(&mut chances.guided) => 2,
            Restoration::Any => symbols.symbol(&mut chances.restoration),
            _ => 0,
        };
        match kind {
            0 => Unit::None,
            1 => {
                let mut own = [[0; 3]; 2];
                let first = usize::from(plane > 0);
                for (own, last) in own.iter_mut().zip(&mut self.wiener[plane]) {
                    for at in first..3 {
                        let (least, most, bits) = WIENER_RANGES[at];
                        last[at] = symbols.near(least, most, bits, last[at]);
                        own[at] = last[at];
                    }
                }
                Unit::Wiener(own)
            }
            _ => {
                let set = symbols.number(4) as usize;
                let last = &mut self.guided[plane];
                for at in 0..2 {
                    let (least, most) = GUIDED_RANGES[at];
                    last[at] = if GUIDES[set][at].0 > 0 {
                        symbols.near(least, most, 4, last[at])
                    } else if at == 1 {
                        (128 - last[0]).clamp(least, most)
                    } else {
                        0
                    };
                }
                Unit::Guided(set, *last)
            }
        }
    }

    /// Reads how a square is split.
    fn read_split(&mut self, row: usize, column: usize, power: u8) -> usize {
        let cells = &self.parts.cells;
        let is_split = |row: usize, column: usize, is_above: bool| {
            let shape = cells.at(column, row).shape;
            let own = if is_above { shape.across } else { shape.down };
            usize::from(own < power)
        };
        let mut context = 0;
        if row > self.bounds.top {
            context += is_split(row - 1, column, true);
        }
        if column > self.bounds.left {
            context += 2 * is_split(row, column - 1, false);
        }
        let half = 1 << power >> 1;
        let has_rows = row + half < self.frame.rows;
        let has_columns = column + half < self.frame.columns;
        let symbols = &mut self.symbols;
        let chances = &mut self.done.chances.modes;
        if power == 1 && has_rows && has_columns {
            return symbols.symbol(&mut chances.split_8[context]);
        }
        let split_across: &[usize] = &[2, 3, 4, 6, 7, 9];
        let split_down: &[usize] = &[1, 3, 4, 5, 6, 8];
        let values = if has_columns {
            split_across
        } else {
            split_down
        };
        if !has_rows && !has_columns {
            return 3;
        }
        let chance = if power == 5 {
            let own = &mut chances.split_128[context];
            if has_rows && has_columns {
                return symbols.symbol(own);
            }
            chance_of(own, &values[..5])
        } else {
            let own = match power {
                4 => &mut chances.split_64[context],
                3 => &mut chances.split_32[context],
                _ => &mut chances.split_16[context],
            };
            if has_rows && has_columns {
                return symbols.symbol(own);
            }
            chance_of(own, values)
        };
        match (symbols.fixed(chance), has_columns) {
            (true, _) => 3,
            (_, true) => 1,
            _ => 2,
        }
    }

    /// Decodes a square, which may be split into parts.
    fn split(&mut self, row: usize, column: usize, power: u8) -> Result<(), Broken> {
        if row >= self.frame.rows || column >= self.frame.columns {
            return Ok(());
        }
        if power == 0 {
            return self.decode_block(row, column, Shape::SMALLEST);
        }
        let split = self.read_split(row, column, power);
        let shape = part_shape(split, power);
        if self.frame.sequence.layout == Layout::HalfWide && shape.down > shape.across {
            return Err(Broken("a block is too narrow for its colours"));
        }
        let half = 1 << power >> 1;
        let quarter = half >> 1;
        let small = Shape::square(power - 1);
        let (below, right) = (row + half, column + half);
        match split {
            0 => self.decode_block(row, column, shape),
            1 => {
                self.decode_block(row, column, shape)?;
                if below < self.frame.rows {
                    self.decode_block(below, column, shape)?;
                }
                Ok(())
            }
            2 => {
                self.decode_block(row, column, shape)?;
                if right < self.frame.columns {
                    self.decode_block(row, right, shape)?;
                }
                Ok(())
            }
            3 => {
                self.split(row, column, power - 1)?;
                self.split(row, right, power - 1)?;
                self.split(below, column, power - 1)?;
                self.split(below, right, power - 1)
            }
            4 => {
                self.decode_block(row, column, small)?;
                self.decode_block(row, right, small)?;
                self.decode_block(below, column, shape)
            }
            5 => {
                self.decode_block(row, column, shape)?;
                self.decode_block(below, column, small)?;
                self.decode_block(below, right, small)
            }
            6 => {
                self.decode_block(row, column, small)?;
                self.decode_block(below, column, small)?;
                self.decode_block(row, right, shape)
            }
            7 => {
                self.decode_block(row, column, shape)?;
                self.decode_block(row, right, small)?;
                self.decode_block(below, right, small)
            }
            8 => {
                let rows = (row..self.frame.rows).step_by(quarter).take(4);
                for row in rows {
                    self.decode_block(row, column, shape)?;
                }
                Ok(())
            }
            _ => {
                let columns = (column..self.frame.columns).step_by(quarter).take(4);
                for column in columns {
                    self.decode_block(row, column, shape)?;
                }
                Ok(())
            }
        }
    }
}
