//! Decodes a frame in two steps, which different threads may do: its tiles are
//! read first, and then its pixels are computed.

use super::area::Area;
use super::bits::ENDS;
use super::block::{self, Bounds, Cell, Reference};
use super::cdf::Chances;
use super::header::{Header, Restoration, Sequence, Size};
use super::motion::Field;
use super::paint::{self, Painting};
use super::restore::{self, Unit};
use super::store::{Kept, Motion, Picture, Pictures, Read, Stored};
use super::tile::{Done, Parts, Tile};
use super::{cdef, deblock, threads};
use crate::Broken;
use crate::crew::Shelf;
use std::ops::Range;
use std::sync::Arc;

/// The largest motion that is kept for other frames.
const MOST_KEPT: u16 = (1 << 12) - 1;

/// Room for what is known about a frame between both steps.
#[derive(Default)]
pub(super) struct Notes {
    /// What is known about blocks.
    pub cells: Vec<Cell>,
    /// The strengths of the directional filter.
    pub strengths: Vec<i8>,
    /// What has to be done to the pixels of tiles.
    paintings: Vec<Painting>,
    /// The filters of the units of all planes.
    units: [Vec<Unit>; 3],
}

/// A frame that is decoded.
pub(super) struct Task {
    /// The sequence.
    pub sequence: Arc<Sequence>,
    /// The header.
    pub header: Box<Header>,
    /// The data of all tiles.
    pub data: Vec<u8>,
    /// Where each of them is in that.
    pub tiles: Vec<Range<usize>>,
    /// The references. The first is always missing.
    pub references: [Option<Reference>; 8],
    /// The frame whose chances and segments it starts with.
    pub primary: Option<Arc<Stored>>,
    /// Memory for pictures.
    pub pictures: Arc<Pictures>,
    /// Room for notes.
    pub notes: Arc<Shelf<Notes>>,
    /// How many threads compute pixels.
    pub threads: usize,
}

/// Splits what is written into the parts of all tiles.
pub(super) fn split<'a>(
    frame: &block::Frame,
    cells: &'a mut [Cell],
    strengths: &'a mut [i8],
) -> Vec<Parts<'a>> {
    let tiles = &frame.header.tiles;
    let blocks = |starts: &[usize]| -> Vec<usize> {
        starts.iter().map(|start| start.div_ceil(16)).collect()
    };
    let cells = Area::split(cells, frame.columns, &tiles.columns, &tiles.rows);
    let (across, down) = (blocks(&tiles.columns), blocks(&tiles.rows));
    let strengths = Area::split(strengths, frame.columns.div_ceil(16), &across, &down);
    let both = cells.into_iter().zip(strengths);
    both.map(|(cells, strengths)| Parts { cells, strengths })
        .collect()
}

/// Makes room for the filters of the units of all planes.
fn count_units(frame: &block::Frame) -> [Vec<Unit>; 3] {
    let Size {
        full_width, height, ..
    } = frame.header.size;
    std::array::from_fn(|plane| {
        if frame.header.restorations[plane] == Restoration::None {
            return Vec::new();
        }
        let (across, down) = frame.shifts(plane);
        let unit = 1 << frame.header.unit_bits[plane];
        let count = |length: u32, shift: u32| {
            restore::count_units((length as usize).div_ceil(1 << shift), unit)
        };
        vec![Unit::None; count(full_width, across) * count(height, down)]
    })
}

/// Returns the motion of a frame that others may need.
fn kept_motion(frame: &block::Frame, cells: &[Cell]) -> Vec<Kept> {
    let header = frame.header;
    if header.is_intra() {
        return Vec::new();
    }
    let is_kept = |reference: i8, motion: Motion| {
        reference > block::ITSELF
            && frame.distances[reference as usize] > 0
            && motion.down.unsigned_abs() <= MOST_KEPT
            && motion.right.unsigned_abs() <= MOST_KEPT
    };
    let rows = cells.chunks_exact(frame.columns).skip(1).step_by(2);
    rows.flat_map(|row| row.iter().skip(1).step_by(2))
        .map(|cell| {
            let both = cell.references.into_iter().zip(cell.motion);
            let kept = both.rev().find(|(own, motion)| is_kept(*own, *motion));
            kept.map_or(Kept::default(), |(reference, motion)| Kept {
                motion,
                reference: reference as u8,
            })
        })
        .collect()
}

impl Task {
    /// Collects what holds for all blocks of the frame, except for what only one
    /// of both steps needs.
    pub fn frame(&self) -> block::Frame<'_> {
        let (sequence, header) = (&*self.sequence, &*self.header);
        let orders = header.orders;
        block::Frame {
            sequence,
            header,
            columns: header.size.columns(),
            rows: header.size.rows(),
            references: &self.references,
            pictures: [None; 8],
            distances: orders.map(|order| sequence.distance(header.order, order)),
            field: None,
            segments: None,
            warps: block::Frame::find_warps(header),
        }
    }

    /// Finds the motion of the references that goes through the frame, if it is
    /// used.
    fn field(&self) -> Result<Option<Field>, Broken> {
        let [_, own @ ..] = &self.references;
        let all = own
            .each_ref()
            .map(|own| own.as_ref().map(|own| &*own.stored));
        let [
            Some(a),
            Some(b),
            Some(c),
            Some(d),
            Some(e),
            Some(f),
            Some(g),
        ] = all
        else {
            return Ok(None);
        };
        if !self.header.has_motion_field {
            return Ok(None);
        }
        Field::new(&self.sequence, &self.header, [a, b, c, d, e, f, g]).map(Some)
    }

    /// Reads all tiles. Returns what the second step needs, and what other
    /// frames need.
    ///
    /// # Errors
    ///
    /// Fails when a tile is broken, or a frame it needs.
    pub fn read(&self) -> Result<(Notes, Read), Broken> {
        let header = &*self.header;
        let primary = match &self.primary {
            Some(stored) => Some((stored, stored.read()?)),
            None => None,
        };
        let mut frame = self.frame();
        let extent = (frame.columns, frame.rows);
        frame.field = self.field()?;
        frame.segments = primary
            .filter(|(own, _)| (own.size.columns(), own.size.rows()) == extent)
            .filter(|_| header.segments.is_on)
            .map(|(_, read)| read.segments.clone());
        let frame = &frame;
        let chances = match primary {
            Some((_, read)) => read.chances.clone(),
            None => Arc::from(Chances::first(header.quantizers.base)),
        };
        let mut notes = self.room(frame);
        let parts = split(frame, &mut notes.cells, &mut notes.strengths);
        let done = self.read_tiles(frame, parts, &chances, &mut notes.paintings)?;
        notes.units = count_units(frame);
        let mut last = None;
        for (at, done) in done.into_iter().enumerate() {
            for (plane, place, unit) in done.units {
                notes.units[plane][place] = unit;
            }
            if at == header.tiles.kept {
                last = Some(done.chances);
            }
            notes.paintings.push(done.painting);
        }
        let chances = match last.filter(|_| header.keeps_chances) {
            Some(mut chances) => {
                chances.settle();
                Arc::from(chances)
            }
            None => chances,
        };
        let read = Task::known(frame, &notes, chances);
        Ok((notes, read))
    }

    /// Makes room for what is known about the blocks of a frame.
    pub fn room(&self, frame: &block::Frame) -> Notes {
        let mut notes = self.notes.take(|_| true).unwrap_or_default();
        notes
            .cells
            .resize(frame.columns * frame.rows, Cell::default());
        let blocks = frame.columns.div_ceil(16) * frame.rows.div_ceil(16);
        notes.strengths.clear();
        notes.strengths.resize(blocks, -1);
        notes
    }

    /// Returns what other frames may need once all blocks are known.
    pub fn known(frame: &block::Frame, notes: &Notes, chances: Arc<Chances>) -> Read {
        let segments = &frame.header.segments;
        let segments = if segments.is_on && !segments.has_map {
            let old = frame.segments.clone();
            old.unwrap_or_else(|| Arc::new(vec![0; notes.cells.len()]))
        } else {
            Arc::new(notes.cells.iter().map(|cell| cell.segment).collect())
        };
        Read {
            chances,
            motion: kept_motion(frame, &notes.cells),
            segments,
        }
    }

    /// Reads the tiles of a frame. Takes the room for paintings, which are in
    /// what is left of the tiles.
    fn read_tiles(
        &self,
        frame: &block::Frame,
        parts: Vec<Parts>,
        chances: &Chances,
        paintings: &mut Vec<Painting>,
    ) -> Result<Vec<Done>, Broken> {
        let tiles = &frame.header.tiles;
        let across = tiles.columns.len() - 1;
        let mut results: Vec<Result<Done, Broken>> = Vec::new();
        results.resize_with(self.tiles.len(), || Err(ENDS));
        let mut paintings = std::mem::take(paintings);
        paintings.resize_with(self.tiles.len(), Painting::default);
        let jobs = self.tiles.iter().zip(parts);
        let jobs = jobs.zip(paintings).zip(&mut results);
        threads::each(
            jobs.enumerate().collect(),
            self.threads,
            || (),
            |(), (at, (((data, parts), mut painting), result))| {
                let (row, column) = (at / across, at % across);
                let bounds = Bounds {
                    left: tiles.columns[column],
                    right: tiles.columns[column + 1],
                    top: tiles.rows[row],
                    bottom: tiles.rows[row + 1],
                };
                let chances = Box::new(chances.clone());
                let data = &self.data[data.clone()];
                painting.clear();
                *result = Tile::new(frame, bounds, data, parts, chances, painting).run();
            },
        );
        results.into_iter().collect()
    }

    /// Computes the pixels of the frame. Returns nothing if a frame it needs is
    /// broken.
    pub fn paint(&self, notes: Notes) -> Option<Picture> {
        let frame = self.painted()?;
        let layout = self.sequence.layout;
        let (width, height) = (frame.columns * 4, frame.rows * 4);
        let mut picture = Picture::new(width, height, layout, &self.pictures);
        if self.header.has_copy {
            picture.planes.iter_mut().for_each(|plane| plane.fill(0));
        }
        let (paintings, cells) = (&notes.paintings, &notes.cells);
        paint::run(&frame, paintings, cells, &mut picture, self.threads);
        Some(self.filter(&frame, picture, notes))
    }

    /// Collects what holds for all blocks of the frame, with the samples of the
    /// references. Returns nothing if one of them is broken.
    pub fn painted(&self) -> Option<block::Frame<'_>> {
        let mut frame = self.frame();
        for (own, reference) in frame.pictures.iter_mut().zip(&self.references) {
            if let Some(reference) = reference {
                *own = Some(reference.stored.picture.wait()?);
            }
        }
        Some(frame)
    }

    /// Applies all filters to a decoded picture and returns the result. The room
    /// for notes is used again.
    pub fn filter(&self, frame: &block::Frame, picture: Picture, notes: Notes) -> Picture {
        let picture = self.filtered(frame, picture, &notes);
        self.notes.put(notes);
        picture
    }

    /// Applies all filters to a decoded picture and returns the result.
    fn filtered(&self, frame: &block::Frame, mut picture: Picture, notes: &Notes) -> Picture {
        let (header, threads) = (frame.header, self.threads);
        let size = &header.size;
        let height = frame.rows * 4;
        let new = |width: usize| Picture::new(width, height, frame.sequence.layout, &self.pictures);
        deblock::run(frame, &notes.cells, &mut picture, threads);
        let cdef = &header.cdef;
        let has_strength = cdef
            .light
            .iter()
            .chain(&cdef.colour)
            .any(|own| *own != [0; 2]);
        let mut smooth = None;
        if cdef.is_on && has_strength {
            let mut out = new(frame.columns * 4);
            let (cells, strengths) = (&notes.cells, &notes.strengths);
            cdef::run(frame, cells, strengths, &picture, &mut out, threads);
            smooth = Some(out);
        }
        let is_restored = header.restorations != [Restoration::None; 3];
        if !is_restored && let Some(smooth) = smooth.take() {
            picture = smooth;
        }
        if size.width != size.full_width {
            let stretch = |picture: Picture| {
                let mut out = new(size.full_width as usize);
                restore::stretch(frame, &picture, &mut out, threads);
                out
            };
            smooth = smooth.map(stretch);
            picture = stretch(picture);
        }
        if !is_restored {
            return picture;
        }
        let mut out = new((size.full_width as usize).next_multiple_of(8));
        for (plane, kind) in header.restorations.iter().enumerate() {
            if *kind == Restoration::None {
                let from = smooth.as_mut().unwrap_or(&mut picture);
                std::mem::swap(&mut from.planes[plane], &mut out.planes[plane]);
            }
        }
        let after = smooth.as_ref().unwrap_or(&picture);
        restore::restore(frame, &notes.units, &picture, after, &mut out, threads);
        out
    }
}
