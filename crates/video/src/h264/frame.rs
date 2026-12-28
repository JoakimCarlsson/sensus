//! Frames while they are decoded.

use std::sync::Arc;

use super::filter::Filter;
use super::header::{Header, Kind, Part};
use super::picture::{Map, Picture, Pixel, Reference, Rooms, SliceNote, Whole};
use super::sets::Sequence;
use super::slice::{Canvas, Data, Progress, Slice};
use super::strips::Writer;
use crate::{Broken, Frame, Layout, Plane, Samples};

/// The samples of a frame that is decoded.
enum Paint {
    /// Samples of eight bits.
    Bytes(Canvas<u8>),
    /// Samples of more bits.
    Words(Canvas<u16>),
}

impl Paint {
    /// No samples.
    const NONE: Paint = Paint::Bytes(Canvas {
        planes: [const { Vec::new() }; 3],
        strides: [0; 3],
    });
}

/// A frame that is decoded.
pub struct Open {
    /// The number of the frame.
    pub id: u32,
    /// The sequence it is of.
    pub sequence: Arc<Sequence>,
    /// The header of the first slice of the frame, or of its last field.
    pub header: Header,
    /// Whether the second of its fields is decoded.
    pub is_second: bool,
    /// When its fields are shown.
    pub order: [i32; 2],
    /// The time of its packet.
    time: i64,
    /// Its samples.
    paint: Paint,
    /// What is known about its macroblocks, for each colour that is a picture
    /// of its own.
    maps: Vec<Map>,
    /// Its slices.
    notes: Vec<SliceNote>,
    /// Memory that is used again.
    rooms: Arc<Rooms>,
    /// Whether it is a whole frame without pairs of macroblocks or colours that
    /// are pictures of their own. Its rows are smoothed while it is decoded, and
    /// it can be decoded while those it refers to still are.
    is_simple: bool,
    /// Whether slices are kept until all are there.
    is_keeping: bool,
    /// The slices that are.
    kept: Vec<KeptSlice>,
    /// Which rows are finished.
    progress: Progress,
    /// How the slices that were kept are.
    pub outcome: Outcome,
}

/// How many slices of a picture are kept at most.
const MOST_KEPT: usize = 512;

/// Makes a canvas, out of an old frame if there is one.
fn canvas<P: Pixel>(sequence: &Sequence, spare: Option<Frame>) -> Canvas<P> {
    let mut old = spare.into_iter().flat_map(|frame| frame.planes);
    let sizes = [0, 1, 2].map(|plane: usize| sequence.plane_size(plane));
    let planes = sizes.map(|(width, height)| {
        let mut samples = old
            .next()
            .and_then(|plane| P::unwrap(plane.samples))
            .unwrap_or_default();
        samples.resize(width * height, P::default());
        samples
    });
    Canvas {
        planes,
        strides: sizes.map(|size| size.0),
    }
}

/// Makes the frame that planes are shown as.
fn frame<P: Pixel>(canvas: Canvas<P>, sequence: &Sequence, time: i64) -> Frame {
    let [left, right, top, bottom] = sequence.crop;
    let layout = sequence.layout();
    let count = if layout == Layout::Gray { 1 } else { 3 };
    let planes = canvas.planes.into_iter().zip(canvas.strides).take(count);
    Frame {
        width: sequence.width * 16 - left - right,
        height: sequence.height * 16 - top - bottom,
        depth: sequence.depth.max(sequence.color_depth),
        layout,
        meaning: sequence.meaning,
        planes: planes
            .map(|(samples, stride)| Plane {
                samples: P::wrap(samples),
                stride,
            })
            .collect(),
        time,
    }
}

impl Sequence {
    /// Returns how many samples a row of a plane has, and how many rows.
    pub fn plane_size(&self, plane: usize) -> (usize, usize) {
        let (wide, high) = match plane {
            0 => (16, 16),
            _ if self.is_separate => (16, 16),
            _ => self.color_size(),
        };
        (self.width as usize * wide, self.height as usize * high)
    }

    /// Returns whether samples are bytes.
    fn has_bytes(&self) -> bool {
        self.depth.max(self.color_depth) == 8
    }

    /// Returns a frame without the samples that are cut off, and with the same
    /// number of bits for all planes.
    pub fn cut(&self, frame: &Arc<Frame>) -> Arc<Frame> {
        let [left, _, top, _] = self.crop.map(|cut| cut as usize);
        if left + top == 0 && self.depth == self.color_depth {
            return frame.clone();
        }
        let mut cut = Frame::clone(frame);
        for (at, plane) in cut.planes.iter_mut().enumerate() {
            let (right, down) = if at == 0 {
                (0, 0)
            } else {
                frame.layout.shifts()
            };
            let first = (top >> down) * plane.stride + (left >> right);
            let depth = if at == 0 {
                self.depth
            } else {
                self.color_depth
            };
            match &mut plane.samples {
                Samples::Bytes(samples) => drop(samples.drain(..first)),
                Samples::Words(samples) => {
                    samples.drain(..first);
                    for sample in samples {
                        *sample <<= frame.depth - depth;
                    }
                }
            }
        }
        Arc::new(cut)
    }
}

impl Picture {
    /// Makes the samples for a picture that is lost.
    pub fn gray_frame(sequence: &Sequence) -> Arc<Frame> {
        /// Makes its samples.
        fn paint<P: Pixel>(sequence: &Sequence) -> Frame {
            let mut canvas = canvas::<P>(sequence, None);
            let depths = [sequence.depth, sequence.color_depth, sequence.color_depth];
            for (plane, depth) in canvas.planes.iter_mut().zip(depths) {
                plane.fill(P::narrow(1 << (depth - 1)));
            }
            frame(canvas, sequence, 0)
        }
        Arc::new(match sequence.has_bytes() {
            true => paint::<u8>(sequence),
            false => paint::<u16>(sequence),
        })
    }

    /// Makes a picture for one that is lost.
    pub fn gray(sequence: &Sequence) -> Picture {
        let whole = Whole {
            samples: Picture::gray_frame(sequence),
            maps: Vec::new(),
            notes: Vec::new(),
            rooms: None,
        };
        Picture::finished(0, whole)
    }
}

impl Open {
    /// Starts a frame with the header of its first slice. `rooms` has memory to
    /// use.
    pub fn new(
        id: u32,
        header: &Header,
        sequence: Arc<Sequence>,
        order: [i32; 2],
        time: i64,
        rooms: Arc<Rooms>,
    ) -> Open {
        let is_simple =
            header.part == Part::Frame && !sequence.is_adaptive && !sequence.is_separate;
        Open {
            id,
            sequence,
            header: header.clone(),
            is_second: false,
            order,
            time,
            paint: Paint::NONE,
            maps: Vec::new(),
            notes: Vec::new(),
            rooms,
            is_simple,
            is_keeping: is_simple,
            kept: Vec::new(),
            progress: Progress::default(),
            outcome: Outcome::default(),
        }
    }

    /// Returns whether a slice belongs to the second field of the frame.
    pub fn is_pair(&self, header: &Header) -> bool {
        !self.is_second
            && self.header.part.fields() + header.part.fields() == 3
            && self.header.number == header.number
            && self.header.is_referred == header.is_referred
            && !header.is_key
            && !header.is_reset()
    }

    /// Starts the second field. `order` tells when it is shown.
    pub fn start_second(&mut self, header: &Header, order: [i32; 2]) {
        let at = usize::from(header.part == Part::Bottom);
        self.order[at] = order[at];
        self.header = header.clone();
        self.is_second = true;
    }

    /// Reports whether slices are kept until all are there.
    pub fn keeps_slices(&self) -> bool {
        self.is_keeping
    }

    /// Keeps a slice that refers to the pictures of two lists. If there are too
    /// many, they are decoded at once.
    pub fn keep(&mut self, slice: KeptSlice) {
        self.kept.push(slice);
        if self.kept.len() == MOST_KEPT {
            self.decode_kept(None);
        }
    }

    /// Decodes the slices that were kept, and keeps no more.
    fn decode_kept(&mut self, writer: Option<Writer>) {
        self.progress.writer = writer;
        self.is_keeping = false;
        for (data, lists, is_counted) in std::mem::take(&mut self.kept) {
            let result = self.decode(&data, &lists);
            if is_counted {
                self.outcome.add(result);
            }
        }
    }

    /// Makes room for what is decoded.
    fn prepare(&mut self) {
        if !self.maps.is_empty() {
            return;
        }
        let sequence = &*self.sequence;
        let count = (sequence.width * sequence.height) as usize;
        let wanted = if sequence.is_separate { 3 } else { 1 };
        let fits = |maps: &Vec<Map>| maps.iter().all(|map| map.blocks.len() == count);
        let mut maps = self.rooms.maps.take(fits).unwrap_or_default();
        maps.resize_with(wanted, || Map::new(count));
        for map in &mut maps {
            map.blocks.fill(Default::default());
        }
        self.maps = maps;
        let frame = self.rooms.take_frame();
        self.paint = match sequence.has_bytes() {
            true => Paint::Bytes(canvas(sequence, frame)),
            false => Paint::Words(canvas(sequence, frame)),
        };
        if !self.is_simple {
            match &mut self.paint {
                Paint::Bytes(canvas) => canvas.planes.iter_mut().for_each(|own| own.fill(0)),
                Paint::Words(canvas) => canvas.planes.iter_mut().for_each(|own| own.fill(0)),
            }
        }
    }

    /// Decodes a slice that refers to the pictures of two lists.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    pub fn decode(&mut self, data: &Data, lists: &[Vec<Reference>; 2]) -> Result<(), Broken> {
        self.prepare();
        let header = &data.header;
        let is_adaptive = self.sequence.is_adaptive && !header.part.is_field();
        let first = header.first as usize * (1 + usize::from(is_adaptive));
        if header.redundancy > 0 && self.is_decoded(header, first, is_adaptive) {
            return Ok(());
        }
        if first < self.progress.smoothed * self.sequence.width as usize {
            return Err(Broken("a part of a picture is there twice"));
        }
        if self.notes.len() >= usize::from(u16::MAX) {
            return Err(Broken("a picture has too many slices"));
        }
        let mut names = [[u32::MAX; 32]; 2];
        for (names, list) in names.iter_mut().zip(lists) {
            for (name, reference) in names.iter_mut().zip(list) {
                *name = reference.name();
            }
        }
        self.notes.push(SliceNote {
            names,
            kind: header.kind,
            filter: header.filter,
            filter_offsets: header.filter_offsets,
        });
        let map = &mut self.maps[header.plane];
        let (sequence, notes, order) = (&*self.sequence, &self.notes[..], self.order);
        let own = |own: &Reference| own.picture.strips().filter(|_| self.is_simple);
        let strips: Vec<_> = lists.iter().flatten().map(own).collect();
        let progress = self.is_simple.then_some(&mut self.progress);
        match &mut self.paint {
            Paint::Bytes(canvas) => Slice::new(
                data, lists, &strips, sequence, order, notes, canvas, map, progress,
            )
            .decode(),
            Paint::Words(canvas) => Slice::new(
                data, lists, &strips, sequence, order, notes, canvas, map, progress,
            )
            .decode(),
        }
    }

    /// Returns whether the macroblock with a number is decoded.
    fn is_decoded(&self, header: &Header, number: usize, is_adaptive: bool) -> bool {
        let width = self.sequence.width as usize;
        let (x, y) = match is_adaptive {
            true => (number / 2 % width, number / 2 / width * 2),
            false => (number % width, number / width),
        };
        let y = match header.part {
            Part::Frame => y,
            part => y * 2 + usize::from(part == Part::Bottom),
        };
        let block = self.maps[header.plane].blocks.get(y * width + x);
        block.is_some_and(|block| block.slice != 0)
    }

    /// Finishes a frame or field: conceals what is lost with samples of the
    /// `last` frame, and smooths edges.
    pub fn finish(&mut self, last: Option<&Picture>) {
        self.prepare();
        let part = self.header.part;
        let is_adaptive = self.sequence.is_adaptive && !part.is_field();
        let is_lost = |map: &Map| map.blocks.iter().any(|block| block.slice == 0);
        let whole = last.filter(|_| self.maps.iter().any(is_lost));
        let last = whole.and_then(|last| last.whole.wait());
        let last = last.map(|whole| &*whole.samples);
        /// Smooths the edges of a plane that were not smoothed on the way, and
        /// hands out the last rows.
        fn smooth<P: Pixel>(mut filter: Filter<P>, progress: Option<&mut Progress>) {
            let Some(progress) = progress else {
                return filter.run();
            };
            let height = filter.sequence.height as usize;
            filter.smooth_rows(progress.smoothed..height);
            if let Some(writer) = &mut progress.writer {
                writer.publish(filter.canvas, filter.map, filter.notes, height);
            }
        }
        for (plane, map) in self.maps.iter().enumerate() {
            match &mut self.paint {
                Paint::Bytes(canvas) => conceal(canvas, map, &self.sequence, part, plane, last),
                Paint::Words(canvas) => conceal(canvas, map, &self.sequence, part, plane, last),
            }
            let (sequence, notes) = (&*self.sequence, &self.notes[..]);
            let progress = self.is_simple.then_some(&mut self.progress);
            match &mut self.paint {
                Paint::Bytes(canvas) => smooth(
                    Filter {
                        sequence,
                        canvas,
                        map,
                        notes,
                        part,
                        is_adaptive,
                        plane,
                    },
                    progress,
                ),
                Paint::Words(canvas) => smooth(
                    Filter {
                        sequence,
                        canvas,
                        map,
                        notes,
                        part,
                        is_adaptive,
                        plane,
                    },
                    progress,
                ),
            }
        }
    }

    /// Returns a copy of the frame as it is, for its second field to refer to.
    pub fn copy(&self) -> Picture {
        let samples = match &self.paint {
            Paint::Bytes(canvas) => frame(canvas.clone(), &self.sequence, self.time),
            Paint::Words(canvas) => frame(canvas.clone(), &self.sequence, self.time),
        };
        let maps = match self.header.kind {
            Kind::B => self.maps.clone(),
            _ => Vec::new(),
        };
        self.picture(Whole {
            samples: Arc::new(samples),
            maps,
            notes: self.notes.clone(),
            rooms: None,
        })
    }

    /// Finishes the frame. A field that is missing gets the samples of the other
    /// one.
    pub fn close(&mut self) -> Whole {
        /// Copies rows of one field to the other.
        fn double<P: Pixel>(canvas: &mut Canvas<P>, part: Part) {
            for (plane, stride) in canvas.planes.iter_mut().zip(canvas.strides) {
                if stride > 0 {
                    for rows in plane.chunks_exact_mut(2 * stride) {
                        let (top, bottom) = rows.split_at_mut(stride);
                        match part {
                            Part::Top => bottom.copy_from_slice(top),
                            _ => top.copy_from_slice(bottom),
                        }
                    }
                }
            }
        }
        let part = self.header.part;
        let is_alone = part.is_field() && !self.is_second;
        let maps = std::mem::take(&mut self.maps);
        let notes = std::mem::take(&mut self.notes);
        let samples = match std::mem::replace(&mut self.paint, Paint::NONE) {
            Paint::Bytes(mut canvas) => {
                if is_alone {
                    double(&mut canvas, part);
                }
                frame(canvas, &self.sequence, self.time)
            }
            Paint::Words(mut canvas) => {
                if is_alone {
                    double(&mut canvas, part);
                }
                frame(canvas, &self.sequence, self.time)
            }
        };
        let samples = Arc::new(samples);
        self.rooms.put_frame(&samples);
        Whole {
            samples,
            maps,
            notes,
            rooms: Some(self.rooms.clone()),
        }
    }

    /// Makes a picture of the finished frame.
    pub fn picture(&self, whole: Whole) -> Picture {
        Picture {
            has_fields: self.header.part.is_field(),
            is_adaptive: self.sequence.is_adaptive && !self.header.part.is_field(),
            ..Picture::finished(self.id, whole)
        }
    }

    /// Does all that is to be done for a frame whose slices were kept, and
    /// returns what comes out and how the slices were. `writer` hands out rows
    /// that are finished.
    pub fn complete(mut self, writer: Option<Writer>, last: Option<&Picture>) -> (Whole, Outcome) {
        self.decode_kept(writer);
        self.finish(last);
        (self.close(), self.outcome)
    }
}

/// How the slices of a picture were.
#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    /// Whether one was not broken.
    pub is_good: bool,
    /// What was wrong with the first broken one.
    pub error: Option<Broken>,
}

impl Outcome {
    /// Adds a slice.
    pub fn add(&mut self, result: Result<(), Broken>) {
        match result {
            Ok(()) => self.is_good = true,
            Err(broken) => self.error = self.error.or(Some(broken)),
        }
    }
}

/// A slice, the pictures of both lists it refers to, and whether it counts for
/// how its picture is.
pub type KeptSlice = (Data, [Vec<Reference>; 2], bool);

/// Fills macroblocks that were not decoded with samples of the last frame, or
/// with gray.
fn conceal<P: Pixel>(
    canvas: &mut Canvas<P>,
    map: &Map,
    sequence: &Sequence,
    part: Part,
    first: usize,
    last: Option<&Frame>,
) {
    let width = sequence.width as usize;
    let planes = if sequence.is_separate {
        first..first + 1
    } else {
        0..3
    };
    for (at, _) in map
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| block.slice == 0)
    {
        let (x, y) = (at % width, at / width);
        if part.is_field() && y % 2 != usize::from(part == Part::Bottom) {
            continue;
        }
        for plane in planes.clone() {
            let (all, rows) = sequence.plane_size(plane);
            let (wide, high) = (all / width, rows / sequence.height as usize);
            let (from, step) = match part.is_field() {
                true => (y / 2 * 2 * high + y % 2, 2),
                false => (y * high, 1),
            };
            let old = last
                .and_then(|last| last.planes.get(plane))
                .map(|plane| P::view(&plane.samples));
            let depth = if plane == 0 {
                sequence.depth
            } else {
                sequence.color_depth
            };
            for row in 0..high {
                let place = (from + row * step) * all + x * wide;
                let out = &mut canvas.planes[plane][place..place + wide];
                match old.and_then(|old| old.get(place..place + wide)) {
                    Some(old) => out.copy_from_slice(old),
                    None => out.fill(P::narrow(1 << (depth - 1))),
                }
            }
        }
    }
}
