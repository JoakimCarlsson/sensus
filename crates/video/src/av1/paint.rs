//! Computes the pixels of tiles after these were read, several rows of
//! superblocks at once.

use super::area::Area;
use super::block::{Bounds, Cell, Frame};
use super::coef::{self, Found};
use super::inter::{self, Room};
use super::intra::{self, Follow, Way};
use super::modes::Block;
use super::shape::Shape;
use super::store::Picture;
use super::threads;
use super::transform::{self, Job, Rooms, Transform};
use std::ops::Range;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// The part of a plane a step is about.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spot {
    /// The number of the plane.
    pub plane: u8,
    /// The place of the first pixel.
    pub place: [u16; 2],
    /// The size.
    pub shape: Shape,
}

/// Something that is done to pixels.
#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    /// Predicts a block from pixels elsewhere. It has the given place in the
    /// list of blocks.
    Elsewhere(u32),
    /// Predicts from edges.
    Edges {
        /// What is predicted.
        spot: Spot,
        /// How it is predicted.
        way: Way,
        /// Whether edges are smoothed, and if so whether neighbours are smooth.
        smoothing: Option<bool>,
        /// Whether there are pixels above and to the right, and to the left
        /// and below.
        farther: [bool; 2],
    },
    /// Adds brightness to colours.
    Follow {
        /// What it is added to.
        spot: Spot,
        /// The columns and rows of brightness that were decoded.
        limits: [u32; 2],
        /// How strongly it is added, in 64ths.
        alpha: i32,
    },
    /// Takes colours from a palette.
    Palette {
        /// What is written.
        spot: Spot,
        /// The palette.
        colours: [u16; 8],
        /// Where the places in the palette start in the list of these.
        first: u32,
        /// How many of them lie between two rows.
        stride: u8,
    },
    /// Adds what coefficients stand for.
    Add {
        /// What it is added to.
        spot: Spot,
        /// The transform, or nothing for the one that loses nothing.
        transform: Option<Transform>,
        /// How many coefficients were read.
        count: u16,
        /// The columns and rows of those that are kept.
        size: [u8; 2],
        /// Where they start in the list of coefficients.
        first: u32,
    },
}

/// All that has to be done to the pixels of a tile.
#[derive(Default)]
pub(super) struct Painting {
    /// What is done, in this order.
    pub steps: Vec<Step>,
    /// How many steps there are up to the end of each superblock.
    pub ends: Vec<usize>,
    /// The blocks that are predicted from pixels elsewhere.
    pub blocks: Vec<Block>,
    /// Coefficients, column after column.
    pub coefficients: Vec<i32>,
    /// Places in palettes.
    pub maps: Vec<u8>,
}

impl Painting {
    /// Forgets everything but keeps the room.
    pub fn clear(&mut self) {
        self.steps.clear();
        self.ends.clear();
        self.blocks.clear();
        self.coefficients.clear();
        self.maps.clear();
    }

    /// Keeps the coefficients of a transform and sets them to 0 where they
    /// were read.
    pub fn add(
        &mut self,
        spot: Spot,
        transform: Option<Transform>,
        found: &Found,
        from: &mut [i32; coef::MOST],
    ) {
        self.steps.push(Step::Add {
            spot,
            transform,
            count: found.count as u16,
            size: [found.columns as u8, found.rows as u8],
            first: self.coefficients.len() as u32,
        });
        let high = spot.shape.height().min(32);
        for column in from.chunks_exact_mut(high).take(found.columns) {
            let own = &mut column[..found.rows];
            self.coefficients.extend_from_slice(own);
            own.fill(0);
        }
    }
}

/// Room that is needed to compute pixels.
pub(super) struct Tools {
    /// Coefficients, which are all 0 in between.
    coefficients: Box<[i32; coef::MOST]>,
    /// Room for transforms.
    rooms: Rooms,
    /// Room for prediction.
    room: Room,
    /// Room for masks.
    mask: Vec<u8>,
}

thread_local! {
    /// The tools of a thread that computes no pixels now.
    static TOOLS: threads::Home<Tools> = const { threads::Home::new(None) };
}

impl Tools {
    /// Makes room.
    pub fn new() -> Tools {
        Tools {
            coefficients: Box::new([0; coef::MOST]),
            rooms: Rooms::new(),
            room: Room::new(),
            mask: vec![0; inter::MOST * inter::MOST],
        }
    }
}

/// A part of a tile whose pixels are computed.
pub(super) struct Painter<'a> {
    /// The frame.
    pub frame: &'a Frame<'a>,
    /// Where the tile is.
    pub bounds: Bounds,
    /// What is known about all blocks of the frame.
    pub cells: &'a [Cell],
    /// The part of all planes, with the row above.
    pub planes: Vec<Area<'a>>,
    /// Room for prediction.
    pub room: &'a mut Room,
    /// Room for masks.
    pub mask: &'a mut Vec<u8>,
    /// Coefficients, which are all 0 in between.
    coefficients: &'a mut [i32; coef::MOST],
    /// Room for transforms.
    rooms: &'a mut Rooms,
}

impl Painter<'_> {
    /// Starts with a part of a tile and room to work in.
    pub fn new<'a>(
        frame: &'a Frame<'a>,
        bounds: Bounds,
        cells: &'a [Cell],
        planes: Vec<Area<'a>>,
        tools: &'a mut Tools,
    ) -> Painter<'a> {
        Painter {
            frame,
            bounds,
            cells,
            planes,
            room: &mut tools.room,
            mask: &mut tools.mask,
            coefficients: &mut tools.coefficients,
            rooms: &mut tools.rooms,
        }
    }

    /// Returns what is known about a block.
    pub fn cell(&self, column: usize, row: usize) -> &Cell {
        &self.cells[row * self.frame.columns + column]
    }

    /// Does all steps of a superblock.
    fn paint(&mut self, painting: &Painting, steps: Range<usize>) {
        for step in &painting.steps[steps] {
            match *step {
                Step::Elsewhere(at) => self.predict_inter(&painting.blocks[at as usize]),
                Step::Edges {
                    spot,
                    way,
                    smoothing,
                    farther,
                } => self.predict_intra(spot, way, smoothing, farther),
                Step::Follow {
                    spot,
                    limits,
                    alpha,
                } => {
                    let plane = usize::from(spot.plane);
                    let (light, colours) = self.planes.split_at_mut(1);
                    let follow = Follow {
                        light: &light[0],
                        shifts: self.frame.shifts(plane),
                        limits: limits.map(|own| own as usize),
                        alpha,
                        depth: self.frame.sequence.depth,
                    };
                    let place = spot.place.map(usize::from);
                    follow.apply(place, spot.shape, &mut colours[plane - 1]);
                }
                Step::Palette {
                    spot,
                    colours,
                    first,
                    stride,
                } => intra::from_palette(
                    &colours,
                    &painting.maps[first as usize..],
                    stride.into(),
                    spot.place.map(usize::from),
                    spot.shape,
                    &mut self.planes[usize::from(spot.plane)],
                ),
                Step::Add {
                    spot,
                    transform,
                    count,
                    size,
                    first,
                } => {
                    let [columns, rows] = size.map(usize::from);
                    let from = &painting.coefficients[first as usize..][..columns * rows];
                    let found = Found {
                        count: count.into(),
                        columns,
                        rows,
                        sum: 0,
                        sign: 0,
                    };
                    self.add(spot, transform, found, from);
                }
            }
        }
    }

    /// Predicts a part of a plane from its edges.
    pub fn predict_intra(
        &mut self,
        spot: Spot,
        way: Way,
        smoothing: Option<bool>,
        [has_right, has_below]: [bool; 2],
    ) {
        let plane = usize::from(spot.plane);
        let place = spot.place.map(usize::from);
        let shifts = self.frame.shifts(plane);
        let wanted = intra::Wanted {
            place,
            shape: spot.shape,
            depth: self.frame.sequence.depth,
            has_left: place[0] > (self.bounds.left * 4) >> shifts.0,
            has_above: place[1] > (self.bounds.top * 4) >> shifts.1,
            has_right,
            has_below,
            limits: [
                (self.frame.columns * 4) >> shifts.0,
                (self.frame.rows * 4) >> shifts.1,
            ],
            smoothing,
        };
        intra::predict(&wanted, way, &mut self.planes[plane]);
    }

    /// Adds what coefficients stand for.
    pub fn add(&mut self, spot: Spot, transform: Option<Transform>, found: Found, from: &[i32]) {
        let high = spot.shape.height().min(32);
        let columns = self.coefficients.chunks_exact_mut(high);
        for (to, from) in columns.zip(from.chunks_exact(found.rows)) {
            to[..found.rows].copy_from_slice(from);
        }
        let depth = self.frame.sequence.depth;
        let place = spot.place.map(usize::from);
        let out = &mut self.planes[usize::from(spot.plane)];
        let Some(transform) = transform else {
            transform::apply_lossless(depth, self.coefficients, place, out);
            return;
        };
        let mut job = Job {
            transform,
            shape: spot.shape,
            found,
            depth,
            coefficients: self.coefficients,
            place,
        };
        transform::apply(&mut job, self.rooms, out);
    }
}

/// The last pixels of a row of superblocks, for the row below.
#[derive(Default)]
struct Edge {
    /// The pixels of all planes and how many superblocks they are from.
    passed: Mutex<([Vec<u16>; 3], usize)>,
    /// Told when there are more.
    more: Condvar,
}

impl Edge {
    /// Returns what is there once it is from some superblocks at least.
    fn wait(&self, count: usize) -> MutexGuard<'_, ([Vec<u16>; 3], usize)> {
        let own = self.passed.lock().unwrap_or_else(PoisonError::into_inner);
        let own = self.more.wait_while(own, |own| own.1 < count);
        own.unwrap_or_else(PoisonError::into_inner)
    }
}

/// Lets nobody wait for more of an edge when it goes away.
struct Ending<'a>(&'a Edge);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        let own = self.0.passed.lock();
        own.unwrap_or_else(PoisonError::into_inner).1 = usize::MAX;
        self.0.more.notify_all();
    }
}

/// Rows of superblocks of a tile that are computed one after another.
struct Band<'a> {
    /// What is done to the tile.
    painting: &'a Painting,
    /// Where the tile is.
    bounds: Bounds,
    /// The first row and the one behind the last, in blocks of 4 pixels.
    rows: Range<usize>,
    /// The part of all planes, with the row above.
    planes: Vec<Area<'a>>,
    /// The edge of the band above, if that is of the same tile.
    above: Option<&'a Edge>,
    /// The edge of this one.
    edge: &'a Edge,
}

impl Band<'_> {
    /// Computes the pixels.
    fn run(self, frame: &Frame, cells: &[Cell], tools: &mut Tools) {
        let _ending = Ending(self.edge);
        let size = superblock(frame);
        let Bounds {
            left, right, top, ..
        } = self.bounds;
        let across = (right - left).div_ceil(size);
        let span = |superblocks: Range<usize>, plane: usize| {
            let shift = frame.shifts(plane).0;
            let place = |at: usize| ((left + at * size).min(right) * 4) >> shift;
            place(superblocks.start)..place(superblocks.end)
        };
        let base = |plane: usize| span(0..0, plane).start;
        let line = |row: usize, plane: usize| ((row * 4) >> frame.shifts(plane).1) - 1;
        let mut painter = Painter::new(frame, self.bounds, cells, self.planes, tools);
        let first = (self.rows.start - top) / size * across;
        let count = self.rows.len().div_ceil(size) * across;
        let mut taken = 0;
        for at in 0..count {
            let wanted = (at + 2).min(across);
            if let Some(above) = self.above.filter(|_| taken < wanted) {
                let own = above.wait(wanted);
                let ready = own.1.min(across);
                for (plane, area) in painter.planes.iter_mut().enumerate() {
                    let span = span(taken..ready, plane);
                    let from = &own.0[plane][span.start - base(plane)..][..span.len()];
                    let to = area.row_mut(span.start, line(self.rows.start, plane), span.len());
                    to.copy_from_slice(from);
                }
                taken = ready;
            }
            let ends = &self.painting.ends;
            let index = first + at;
            let start = index.checked_sub(1).map_or(0, |before| ends[before]);
            painter.paint(self.painting, start..ends[index]);
            if self.rows.end == self.bounds.bottom {
                continue;
            }
            let mut own = self.edge.wait(0);
            for (plane, area) in painter.planes.iter().enumerate() {
                let span = span(at..at + 1, plane);
                let from = area.row(span.start, line(self.rows.end, plane), span.len());
                own.0[plane].extend_from_slice(from);
            }
            own.1 = at + 1;
            drop(own);
            self.edge.more.notify_all();
        }
    }
}

/// Returns how many blocks of 4 pixels are in a row of a superblock.
fn superblock(frame: &Frame) -> usize {
    if frame.sequence.is_large { 32 } else { 16 }
}

/// Returns where parts of a plane start whose places in blocks of 4 pixels are
/// given. The last one is the end, which is that of the plane.
pub(super) fn scaled(starts: &[usize], shift: u32, end: usize) -> Vec<usize> {
    let mut starts: Vec<usize> = starts.iter().map(|at| (at * 4) >> shift).collect();
    if let Some(last) = starts.last_mut() {
        *last = end;
    }
    starts
}

/// Computes the pixels of a frame.
pub(super) fn run(
    frame: &Frame,
    paintings: &[Painting],
    cells: &[Cell],
    picture: &mut Picture,
    threads: usize,
) {
    let tiles = &frame.header.tiles;
    let across = tiles.columns.len() - 1;
    let step = if frame.header.has_copy {
        frame.rows
    } else {
        superblock(frame)
    };
    let mut bands: Vec<(usize, Range<usize>)> = Vec::new();
    for (tile, two) in tiles.rows.windows(2).enumerate() {
        let starts = (two[0]..two[1]).step_by(step);
        bands.extend(starts.map(|start| (tile, start..(start + step).min(two[1]))));
    }
    let mut starts: Vec<usize> = bands.iter().map(|(_, rows)| rows.start).collect();
    starts.push(frame.rows);
    let mut edges: Vec<Edge> = Vec::new();
    edges.resize_with(bands.len() * across, Edge::default);
    let count = frame.sequence.planes();
    let mut above: Vec<Vec<u16>> = picture.strides[..count]
        .iter()
        .map(|stride| vec![0; stride * bands.len()])
        .collect();
    let lines: Vec<usize> = (0..=bands.len()).collect();
    let mut parts: Vec<Vec<Area>> = Vec::new();
    parts.resize_with(edges.len(), || Vec::with_capacity(count));
    let planes = picture.planes.iter_mut().zip(picture.strides);
    for (index, ((plane, stride), above)) in planes.zip(&mut above).enumerate() {
        let shifts = frame.shifts(index);
        let columns = scaled(&tiles.columns, shifts.0, stride);
        let rows = scaled(&starts, shifts.1, plane.len() / stride);
        let areas = Area::split(plane, stride, &columns, &rows);
        let above = Area::split(above, stride, &columns, &lines);
        for (part, (mut area, above)) in parts.iter_mut().zip(areas.into_iter().zip(above)) {
            area.put_above(above);
            part.push(area);
        }
    }
    let jobs = parts.into_iter().enumerate().map(|(at, planes)| {
        let (tile, rows) = &bands[at / across];
        let column = at % across;
        let bounds = Bounds {
            left: tiles.columns[column],
            right: tiles.columns[column + 1],
            top: tiles.rows[*tile],
            bottom: tiles.rows[tile + 1],
        };
        Band {
            painting: &paintings[tile * across + column],
            bounds,
            rows: rows.clone(),
            planes,
            above: (rows.start > bounds.top).then(|| &edges[at - across]),
            edge: &edges[at],
        }
    });
    let start = || threads::kept(&TOOLS, |_| true, Tools::new);
    threads::each(jobs.collect(), threads, start, |tools, band| {
        band.run(frame, cells, tools);
    });
}
