//! Frames while they are decoded.

use std::sync::Arc;

use super::filter::Filter;
use super::header::{Header, Kind, Part};
use super::picture::{Map, Picture, Pixel, Reference, SliceNote};
use super::sets::Sequence;
use super::slice::{Canvas, Data, Slice};
use crate::{Broken, Frame, Layout, Plane, Samples};

/// The samples of a frame that is decoded.
enum Paint {
    /// Samples of eight bits.
    Bytes(Canvas<u8>),
    /// Samples of more bits.
    Words(Canvas<u16>),
}

/// A frame that is decoded.
pub struct Open {
    /// The number of the frame.
    id: u32,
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
}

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
    /// Makes a picture for one that is lost.
    pub fn gray(sequence: &Sequence) -> Picture {
        /// Makes its samples.
        fn paint<P: Pixel>(sequence: &Sequence) -> Frame {
            let mut canvas = canvas::<P>(sequence, None);
            let depths = [sequence.depth, sequence.color_depth, sequence.color_depth];
            for (plane, depth) in canvas.planes.iter_mut().zip(depths) {
                plane.fill(P::narrow(1 << (depth - 1)));
            }
            frame(canvas, sequence, 0)
        }
        let samples = match sequence.has_bytes() {
            true => paint::<u8>(sequence),
            false => paint::<u16>(sequence),
        };
        Picture {
            id: 0,
            samples: Arc::new(samples),
            maps: Vec::new(),
            notes: Vec::new(),
            has_fields: false,
            is_adaptive: false,
        }
    }
}

impl Open {
    /// Starts a frame with the header of its first slice. `spare` is memory to
    /// use.
    pub fn new(
        id: u32,
        header: &Header,
        sequence: Arc<Sequence>,
        order: [i32; 2],
        time: i64,
        (frame, mut maps): (Option<Frame>, Vec<Map>),
    ) -> Open {
        let count = (sequence.width * sequence.height) as usize;
        let wanted = if sequence.is_separate { 3 } else { 1 };
        maps.retain(|map| map.blocks.len() == count);
        maps.resize_with(wanted, || Map::new(count));
        for map in &mut maps {
            map.blocks.fill(Default::default());
        }
        let paint = match sequence.has_bytes() {
            true => Paint::Bytes(canvas(&sequence, frame)),
            false => Paint::Words(canvas(&sequence, frame)),
        };
        Open {
            id,
            sequence,
            header: header.clone(),
            is_second: false,
            order,
            time,
            paint,
            maps,
            notes: Vec::new(),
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

    /// Decodes a slice that refers to the pictures of two lists.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    pub fn decode(&mut self, data: &Data, lists: &[Vec<Reference>; 2]) -> Result<(), Broken> {
        let header = &data.header;
        let is_adaptive = self.sequence.is_adaptive && !header.part.is_field();
        if header.redundancy > 0 {
            let first = header.first as usize * (1 + usize::from(is_adaptive));
            if self.is_decoded(header, first, is_adaptive) {
                return Ok(());
            }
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
        let number = self.notes.len() as u16;
        let map = &mut self.maps[header.plane];
        match &mut self.paint {
            Paint::Bytes(canvas) => {
                Slice::new(data, lists, &self.sequence, self.order, number, canvas, map).decode()
            }
            Paint::Words(canvas) => {
                Slice::new(data, lists, &self.sequence, self.order, number, canvas, map).decode()
            }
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
    pub fn finish(&mut self, last: Option<&Frame>) {
        let part = self.header.part;
        let is_adaptive = self.sequence.is_adaptive && !part.is_field();
        for (plane, map) in self.maps.iter().enumerate() {
            match &mut self.paint {
                Paint::Bytes(canvas) => conceal(canvas, map, &self.sequence, part, plane, last),
                Paint::Words(canvas) => conceal(canvas, map, &self.sequence, part, plane, last),
            }
            /// Smooths the edges of a plane.
            fn smooth<P: Pixel>(mut filter: Filter<P>) {
                filter.run();
            }
            let (sequence, notes) = (&*self.sequence, &self.notes[..]);
            match &mut self.paint {
                Paint::Bytes(canvas) => smooth(Filter {
                    sequence,
                    canvas,
                    map,
                    notes,
                    part,
                    is_adaptive,
                    plane,
                }),
                Paint::Words(canvas) => smooth(Filter {
                    sequence,
                    canvas,
                    map,
                    notes,
                    part,
                    is_adaptive,
                    plane,
                }),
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
        self.picture(samples, maps, self.notes.clone())
    }

    /// Makes a picture of the frame.
    fn picture(&self, samples: Frame, maps: Vec<Map>, notes: Vec<SliceNote>) -> Picture {
        Picture {
            id: self.id,
            samples: Arc::new(samples),
            maps,
            notes,
            has_fields: self.header.part.is_field(),
            is_adaptive: self.sequence.is_adaptive && !self.header.part.is_field(),
        }
    }

    /// Finishes the frame. A field that is missing gets the samples of the other
    /// one.
    pub fn close(mut self) -> Picture {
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
        let empty = Paint::Bytes(Canvas {
            planes: Default::default(),
            strides: [0; 3],
        });
        let samples = match std::mem::replace(&mut self.paint, empty) {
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
        self.picture(samples, maps, notes)
    }
}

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
