//! AV1, as the AV1 Bitstream & Decoding Process Specification describes it.

mod area;
mod bits;
mod block;
mod cdef;
mod cdf;
mod coef;
mod compose;
mod deblock;
mod grain;
mod header;
mod inter;
mod intra;
mod mask;
mod modes;
mod motion;
mod paint;
mod residual;
mod restore;
mod shape;
mod store;
mod symbol;
mod tables;
mod threads;
mod tile;
mod transform;
mod weigh;

use crate::{Broken, Decode, Frame, Layout, Meaning};
use area::Area;
use bits::{Bits, ENDS, take_size};
use block::{Bounds, Cell, Reference};
use cdf::Chances;
use header::{Header, Kind, Restoration, Said, Sequence, Size, Slots};
use motion::Field;
use paint::Painting;
use restore::Unit;
use std::sync::Arc;
use store::{Kept, Motion, Picture, Stored};
use tile::{Done, Parts, Tile};

/// The most pixels of a frame.
const MOST_PIXELS: u64 = 1 << 28;
/// The largest motion that is kept for other frames.
const MOST_KEPT: u16 = (1 << 12) - 1;

/// What the header of a sequence says about its frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    /// The largest width.
    pub width: u32,
    /// The largest height.
    pub height: u32,
    /// The bits of samples.
    pub depth: u8,
    /// How many colour samples there are.
    pub layout: Layout,
    /// What the samples mean.
    pub meaning: Meaning,
}

/// Returns what the first header of a sequence in a packet, or in the content
/// of an `av1C` box, says, if there is one.
pub fn describe(data: &[u8]) -> Option<Description> {
    let own = Units(units_of(data))
        .map_while(Result::ok)
        .find(|unit| unit.kind == SEQUENCE)?;
    let sequence = Sequence::read(own.data).ok()?;
    Some(Description {
        width: sequence.width,
        height: sequence.height,
        depth: sequence.depth as u8,
        layout: sequence.layout,
        meaning: sequence.meaning,
    })
}

/// Skips the fields of an `av1C` box, which no unit can start with.
fn units_of(data: &[u8]) -> &[u8] {
    match data {
        [0x81, _, _, _, units @ ..] => units,
        units => units,
    }
}

/// The kind of units that hold the header of a sequence.
const SEQUENCE: u8 = 1;
/// The kind of units that hold the header of a frame.
const HEADER: u8 = 3;
/// The kind of units that hold tiles.
const TILES: u8 = 4;
/// The kind of units that hold the header of a frame and tiles.
const FRAME: u8 = 6;

/// A unit of a packet.
struct ObuUnit<'a> {
    /// The kind.
    kind: u8,
    /// The temporal and spatial layer, if it says so.
    layers: Option<[u32; 2]>,
    /// The content.
    data: &'a [u8],
}

/// Splits a packet into units.
struct Units<'a>(&'a [u8]);

impl<'a> Units<'a> {
    /// Takes the next unit off the front.
    fn take(&mut self) -> Result<ObuUnit<'a>, Broken> {
        let mut take = || {
            let (first, rest) = self.0.split_first().ok_or(ENDS)?;
            self.0 = rest;
            Ok(*first)
        };
        let first = take()?;
        if first & 0x80 != 0 {
            return Err(Broken("a unit starts with a wrong bit"));
        }
        let layers = if first & 4 != 0 {
            let own = u32::from(take()?);
            Some([own >> 5, own >> 3 & 3])
        } else {
            None
        };
        let size = if first & 2 != 0 {
            take_size(&mut self.0)?
        } else {
            self.0.len()
        };
        let (data, rest) = self.0.split_at_checked(size).ok_or(ENDS)?;
        self.0 = rest;
        Ok(ObuUnit {
            kind: first >> 3 & 15,
            layers,
            data,
        })
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = Result<ObuUnit<'a>, Broken>;

    /// Returns the next unit; none follow a broken one.
    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let unit = self.take();
        if unit.is_err() {
            self.0 = &[];
        }
        Some(unit)
    }
}

/// A frame whose tiles are collected.
struct Started<'a> {
    /// The header.
    header: Box<Header>,
    /// The data of the tiles so far.
    tiles: Vec<&'a [u8]>,
}

impl<'a> Started<'a> {
    /// Adds a group of tiles. Reports whether these were the last.
    fn add(&mut self, data: &'a [u8]) -> Result<bool, Broken> {
        let tiles = &self.header.tiles;
        let count = tiles.count();
        let bits = &mut Bits::new(data);
        let (mut first, mut last) = (0, count - 1);
        if count > 1 && bits.bit()? {
            first = bits.number(tiles.bits)? as usize;
            last = bits.number(tiles.bits)? as usize;
        }
        if first != self.tiles.len() || last < first || last >= count {
            return Err(Broken("tiles are out of order"));
        }
        let mut data = bits.rest();
        for _ in first..last {
            let (size, rest) = data.split_at_checked(tiles.size_bytes).ok_or(ENDS)?;
            let size = size
                .iter()
                .rev()
                .fold(0, |sum, byte| sum << 8 | usize::from(*byte));
            let (own, rest) = rest.split_at_checked(size + 1).ok_or(ENDS)?;
            self.tiles.push(own);
            data = rest;
        }
        if data.is_empty() {
            return Err(ENDS);
        }
        self.tiles.push(data);
        Ok(last + 1 == count)
    }
}

/// Decodes AV1. Packets are temporal units.
pub struct Decoder {
    /// The sequence.
    sequence: Option<Arc<Sequence>>,
    /// The operating point.
    point: usize,
    /// The spatial layer that is shown, or nothing for the highest one.
    layer: Option<u32>,
    /// The frames others are predicted from.
    slots: Slots,
    /// Pictures whose memory can be used again.
    spare: Vec<Picture>,
    /// Room for what is known about blocks.
    cells: Vec<Cell>,
    /// Room for the strengths of the directional filter.
    strengths: Vec<i8>,
    /// Room for what has to be done to the pixels of tiles.
    paintings: Vec<Painting>,
}

impl Decoder {
    /// Starts with the content of an `av1C` box, which may be empty.
    ///
    /// # Errors
    ///
    /// Fails when the header of the sequence in it is broken.
    pub fn new(setup: &[u8]) -> Result<Decoder, Broken> {
        Decoder::with_layer(setup, 0, None)
    }

    /// Starts like [`Decoder::new`], but decodes some operating point and
    /// shows some spatial layer, or the highest one.
    ///
    /// # Errors
    ///
    /// Fails when the header of the sequence is broken.
    pub fn with_layer(setup: &[u8], point: u8, layer: Option<u8>) -> Result<Decoder, Broken> {
        let mut own = Decoder {
            sequence: None,
            point: point.into(),
            layer: layer.map(u32::from),
            slots: Slots::default(),
            spare: Vec::new(),
            cells: Vec::new(),
            strengths: Vec::new(),
            paintings: Vec::new(),
        };
        for unit in Units(units_of(setup)) {
            let unit = unit?;
            if unit.kind == SEQUENCE {
                own.sequence = Some(Arc::new(Sequence::read(unit.data)?));
            }
        }
        Ok(own)
    }

    /// Puts a frame into slots, given as bits.
    fn keep(&mut self, stored: &Arc<Stored>, slots: u32) {
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if slots >> at & 1 == 0 {
                continue;
            }
            let old = slot.replace(stored.clone()).and_then(Arc::into_inner);
            if let Some(picture) = old.and_then(|old| Arc::into_inner(old.picture)) {
                self.spare.push(picture);
            }
        }
        self.spare.truncate(4);
    }

    /// Returns the frame in a slot that is shown again.
    fn show_again(&mut self, slot: usize) -> Result<Arc<Stored>, Broken> {
        let stored = self.slots[slot].clone();
        let stored = stored.ok_or(Broken("a frame to show is missing"))?;
        if !stored.is_showable {
            return Err(Broken("a frame cannot be shown again"));
        }
        if stored.kind == Kind::Key {
            let mut own = Stored::clone(&stored);
            own.is_showable = false;
            self.keep(&Arc::new(own), 0xff);
        }
        Ok(stored)
    }

    /// Decodes a frame and keeps it if others need it.
    fn decode_frame(
        &mut self,
        sequence: &Sequence,
        started: &Started,
    ) -> Result<Arc<Stored>, Broken> {
        let header = &*started.header;
        let size = &header.size;
        if u64::from(size.full_width) * u64::from(size.height) > MOST_PIXELS {
            return Err(Broken("a frame is too large"));
        }
        let frame = &start_frame(sequence, header, &self.slots);
        let (columns, rows) = (frame.columns, frame.rows);
        let primary = header.primary.map(|at| header.slots[at]);
        let primary = primary.and_then(|slot| self.slots[slot].as_ref());
        let chances = match primary {
            Some(stored) => stored.chances.clone(),
            None => Arc::from(Chances::first(header.quantizers.base)),
        };
        let layout = sequence.layout;
        let mut picture = Picture::new(columns * 4, rows * 4, layout, &mut self.spare);
        self.cells.resize(columns * rows, Cell::default());
        self.strengths.clear();
        self.strengths
            .resize(columns.div_ceil(16) * rows.div_ceil(16), -1);
        let threads = threads::count(size.width as usize * size.height as usize);
        let parts = split(frame, &mut self.cells, &mut self.strengths);
        let paintings = std::mem::take(&mut self.paintings);
        let done = decode_tiles(frame, &started.tiles, parts, &chances, paintings, threads)?;
        let mut units = count_units(frame);
        let mut last = None;
        for (at, done) in done.into_iter().enumerate() {
            for (plane, place, unit) in done.units {
                units[plane][place] = unit;
            }
            if at == header.tiles.kept {
                last = Some(done.chances);
            }
            self.paintings.push(done.painting);
        }
        paint::run(frame, &self.paintings, &self.cells, &mut picture, threads);
        let chances = match last.filter(|_| header.keeps_chances) {
            Some(mut chances) => {
                chances.settle();
                Arc::from(chances)
            }
            None => chances,
        };
        let picture = self.filter(frame, picture, &units, threads);
        let segments = if header.segments.is_on && !header.segments.has_map {
            let old = frame.segments.clone();
            old.unwrap_or_else(|| Arc::new(vec![0; columns * rows]))
        } else {
            Arc::new(self.cells.iter().map(|cell| cell.segment).collect())
        };
        let stored = Arc::new(Stored {
            size: *size,
            depth: sequence.depth,
            layout,
            kind: header.kind,
            is_showable: header.is_showable,
            order: header.order,
            orders: header.orders,
            picture: Arc::new(picture),
            warps: header.warps,
            filter_deltas: header.loop_filter.deltas,
            features: header.segments.features,
            chances,
            grain: header.grain,
            motion: Arc::new(kept_motion(frame, &self.cells)),
            segments,
        });
        Ok(stored)
    }

    /// Applies all filters to a decoded picture and returns the result.
    fn filter(
        &mut self,
        frame: &block::Frame,
        mut picture: Picture,
        units: &[Vec<Unit>; 3],
        threads: usize,
    ) -> Picture {
        let header = frame.header;
        let layout = frame.sequence.layout;
        let size = &header.size;
        let spare = &mut self.spare;
        let (width, height) = (frame.columns * 4, frame.rows * 4);
        deblock::run(frame, &self.cells, &mut picture, threads);
        let cdef = &header.cdef;
        let has_strength = cdef
            .light
            .iter()
            .chain(&cdef.colour)
            .any(|own| *own != [0; 2]);
        let mut smooth = None;
        if cdef.is_on && has_strength {
            let mut out = Picture::new(width, height, layout, spare);
            let cells = &self.cells;
            cdef::run(frame, cells, &self.strengths, &picture, &mut out, threads);
            smooth = Some(out);
        }
        let is_restored = header.restorations != [Restoration::None; 3];
        if !is_restored && let Some(smooth) = smooth.take() {
            spare.push(std::mem::replace(&mut picture, smooth));
        }
        if size.width != size.full_width {
            let mut stretch = |picture: Picture| {
                let width = size.full_width as usize;
                let mut out = Picture::new(width, height, layout, spare);
                restore::stretch(frame, &picture, &mut out, threads);
                spare.push(picture);
                out
            };
            smooth = smooth.map(&mut stretch);
            picture = stretch(picture);
        }
        if !is_restored {
            return picture;
        }
        let width = (size.full_width as usize).next_multiple_of(8);
        let mut out = Picture::new(width, height, layout, spare);
        for (plane, kind) in header.restorations.iter().enumerate() {
            if *kind == Restoration::None {
                let from = smooth.as_mut().unwrap_or(&mut picture);
                std::mem::swap(&mut from.planes[plane], &mut out.planes[plane]);
            }
        }
        let after = smooth.as_ref().unwrap_or(&picture);
        restore::restore(frame, units, &picture, after, &mut out, threads);
        spare.push(picture);
        spare.extend(smooth);
        out
    }
}

/// Collects what holds for all blocks of a frame.
fn start_frame<'a>(sequence: &'a Sequence, header: &'a Header, slots: &Slots) -> block::Frame<'a> {
    let size = &header.size;
    let (columns, rows) = (size.columns(), size.rows());
    let mut references = [const { None }; 8];
    let mut field = None;
    if !header.is_intra() {
        for (reference, slot) in references[1..].iter_mut().zip(header.slots) {
            *reference = slots[slot].as_ref().map(|stored| Reference {
                stored: stored.clone(),
                scale: [
                    scale(stored.size.full_width, size.width),
                    scale(stored.size.height, size.height),
                ],
            });
        }
        let all = header.slots.map(|slot| slots[slot].as_deref());
        if header.has_motion_field
            && let [
                Some(a),
                Some(b),
                Some(c),
                Some(d),
                Some(e),
                Some(f),
                Some(g),
            ] = all
        {
            field = Some(Field::new(sequence, header, [a, b, c, d, e, f, g]));
        }
    }
    let primary = header.primary.map(|at| header.slots[at]);
    let segments = primary
        .filter(|_| header.segments.is_on)
        .and_then(|slot| slots[slot].as_ref())
        .filter(|own| (own.size.columns(), own.size.rows()) == (columns, rows))
        .map(|stored| stored.segments.clone());
    block::Frame {
        sequence,
        header,
        columns,
        rows,
        references,
        distances: header
            .orders
            .map(|order| sequence.distance(header.order, order)),
        field,
        segments,
        warps: block::Frame::find_warps(header),
    }
}

/// Returns how much larger a length of a reference is, in 16384ths.
fn scale(from: u32, to: u32) -> i64 {
    ((i64::from(from) << 14) + i64::from(to / 2)) / i64::from(to)
}

/// Splits what is written into the parts of all tiles.
fn split<'a>(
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

/// Decodes all tiles of a frame.
fn decode_tiles(
    frame: &block::Frame,
    data: &[&[u8]],
    parts: Vec<Parts>,
    chances: &Chances,
    mut paintings: Vec<Painting>,
    threads: usize,
) -> Result<Vec<Done>, Broken> {
    let tiles = &frame.header.tiles;
    let across = tiles.columns.len() - 1;
    let mut results: Vec<Result<Done, Broken>> = Vec::new();
    results.resize_with(data.len(), || Err(ENDS));
    paintings.resize_with(data.len(), Painting::default);
    let jobs = data.iter().zip(parts).zip(paintings).zip(&mut results);
    threads::each(
        jobs.enumerate().collect(),
        threads,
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
            painting.clear();
            *result = Tile::new(frame, bounds, data, parts, chances, painting).run();
        },
    );
    results.into_iter().collect()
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

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        let mut started: Option<Started> = None;
        let mut highest: Option<(u32, Arc<Stored>)> = None;
        for unit in Units(data) {
            let unit = unit?;
            if unit.kind == SEQUENCE {
                let sequence = Sequence::read(unit.data)?;
                if self.sequence.as_deref() != Some(&sequence) {
                    self.sequence = Some(Arc::new(sequence));
                }
                continue;
            }
            if !matches!(unit.kind, HEADER | TILES | FRAME) {
                continue;
            }
            let sequence = self.sequence.clone();
            let sequence = sequence.ok_or(Broken("the header of the sequence is missing"))?;
            let wanted = sequence.layers(self.point);
            let layers = unit.layers.unwrap_or_default();
            let is_in = wanted >> layers[0] & wanted >> (layers[1] + 8) & 1 == 1;
            if wanted != 0 && unit.layers.is_some() && !is_in {
                continue;
            }
            let mut tiles = unit.data;
            let mut shown = None;
            if unit.kind != TILES {
                if started.is_some() {
                    continue;
                }
                let mut bits = Bits::new(unit.data);
                match Header::read(&mut bits, &sequence, &self.slots, layers)? {
                    Said::Show(slot) => shown = Some(self.show_again(slot)?),
                    Said::New(header) => {
                        started = Some(Started {
                            header,
                            tiles: Vec::new(),
                        });
                    }
                }
                tiles = bits.rest();
            }
            if unit.kind != HEADER && shown.is_none() {
                let own = started.as_mut();
                let own = own.ok_or(Broken("the header of a frame is missing"))?;
                if own.add(tiles)? {
                    let stored = self.decode_frame(&sequence, own)?;
                    self.keep(&stored, own.header.refresh);
                    if own.header.is_shown {
                        shown = Some(stored);
                    }
                    started = None;
                }
            }
            let Some(shown) = shown else {
                continue;
            };
            if self.layer.is_some_and(|layer| layer != layers[1]) {
                continue;
            }
            if wanted >> 9 == 0 {
                let frame = grain::shown(&shown, sequence.meaning, time)?;
                out.push(Arc::new(frame));
            } else if highest.as_ref().is_none_or(|own| own.0 <= layers[1]) {
                highest = Some((layers[1], shown));
            }
        }
        if let (Some((_, shown)), Some(sequence)) = (highest, &self.sequence) {
            let frame = grain::shown(&shown, sequence.meaning, time)?;
            out.push(Arc::new(frame));
        }
        if started.is_some() {
            return Err(ENDS);
        }
        Ok(())
    }

    fn flush(&mut self, _out: &mut Vec<Arc<Frame>>) {}

    fn reset(&mut self) {
        self.slots = Slots::default();
    }
}
