//! The finished rows of pictures that are still decoded, for those that refer to
//! them.

use std::sync::{Arc, OnceLock};

use super::picture::{Map, Motion, Pixel, SliceNote};
use super::sets::Sequence;
use super::slice::Canvas;
use crate::Samples;

/// How many rows of macroblocks a strip has.
const ROWS: usize = 4;
/// How many rows of brightness follow a strip, which are those the next one
/// starts with. A block that starts in a strip is read from it alone.
const MORE: usize = 24;
/// How many rows of samples may still change above a macroblock that is not
/// smoothed.
const UNSURE: usize = 4;

/// The motion of a macroblock that others are derived from.
#[derive(Clone, Copy, Debug)]
pub struct Still {
    /// The index of the picture each quarter is predicted from, or -1.
    pub indexes: [i8; 4],
    /// The names of these pictures.
    pub names: [u32; 4],
    /// The motion of blocks of four by four.
    pub motion: [Motion; 16],
}

impl Still {
    /// Returns what is known about a macroblock.
    fn new(map: &Map, notes: &[SliceNote], at: usize) -> Still {
        let mut own = Still {
            indexes: [-1; 4],
            names: [0; 4],
            motion: [[0; 2]; 16],
        };
        let slice = usize::from(map.blocks[at].slice);
        let Some(note) = slice.checked_sub(1).and_then(|at| notes.get(at)) else {
            return own;
        };
        let indexes = &map.indexes[at];
        for quarter in 0..4 {
            let list = usize::from(indexes[0][quarter] < 0);
            let index = indexes[list][quarter];
            if index < 0 {
                continue;
            }
            own.indexes[quarter] = index;
            own.names[quarter] = note.names[list][index as usize & 31];
            let first = quarter / 2 * 8 + quarter % 2 * 2;
            for at_block in [first, first + 1, first + 4, first + 5] {
                own.motion[at_block] = map.motion[list][at][at_block];
            }
        }
        own
    }
}

/// Finished rows.
struct Strip {
    /// The samples of all planes.
    planes: [Samples; 3],
    /// What is known about the macroblocks, but not in the rows that follow.
    stills: Vec<Still>,
}

/// All strips of a picture.
pub struct Strips {
    /// The strips; nothing for those that will not be there.
    all: Vec<OnceLock<Option<Strip>>>,
    /// How many macroblocks are in a row.
    width: usize,
    /// How many rows of samples of each plane belong to a row of macroblocks.
    highs: [usize; 3],
}

impl Strips {
    /// Makes room for the strips of a picture, and what fills it.
    pub fn new(sequence: &Sequence) -> (Writer, Arc<Strips>) {
        let height = sequence.height as usize;
        let mut all = Vec::new();
        all.resize_with(height.div_ceil(ROWS), OnceLock::new);
        let strips = Arc::new(Strips {
            all,
            width: sequence.width as usize,
            highs: [0, 1, 2].map(|plane| sequence.plane_size(plane).1 / height.max(1)),
        });
        let writer = Writer {
            strips: strips.clone(),
            next: 0,
        };
        (writer, strips)
    }

    /// Returns the samples of a plane from the strip on that a row is in, and
    /// which row they start with. Waits until they are there. There are
    /// at least as many rows behind that one as any block needs, unless the
    /// plane ends.
    #[inline]
    pub fn samples<P: Pixel>(&self, plane: usize, row: usize) -> Option<(&[P], usize)> {
        let rows = ROWS * self.highs[plane];
        let at = row / rows;
        let strip = self.all.get(at)?.wait().as_ref()?;
        Some((P::view(&strip.planes[plane]), at * rows))
    }

    /// Returns the same if nobody has to wait.
    #[inline]
    pub fn samples_now<P: Pixel>(&self, plane: usize, row: usize) -> Option<(&[P], usize)> {
        let rows = ROWS * self.highs[plane];
        self.all.get(row / rows)?.get()?;
        self.samples(plane, row)
    }

    /// Returns what is known about a macroblock. Waits until it is there.
    #[inline]
    pub fn still(&self, x: usize, y: usize) -> Option<&Still> {
        let strip = self.all.get(y / ROWS)?.wait().as_ref()?;
        strip.stills.get(y % ROWS * self.width + x)
    }
}

/// Fills strips. Those that are missing when it goes away stay so, and nobody
/// waits for them.
pub struct Writer {
    /// The strips.
    strips: Arc<Strips>,
    /// The number of the next one.
    next: usize,
}

impl Writer {
    /// Hands out the strips that are finished when the edges of so many rows of
    /// macroblocks are smoothed.
    pub fn publish<P: Pixel>(
        &mut self,
        canvas: &Canvas<P>,
        map: &Map,
        notes: &[SliceNote],
        rows: usize,
    ) {
        let Strips { all, width, highs } = &*self.strips;
        let height = map.blocks.len() / width.max(&1);
        while let Some(place) = all.get(self.next) {
            let first = self.next * ROWS;
            let is_sure = (first + ROWS) * 16 + MORE + UNSURE <= rows * 16;
            if rows < height && !is_sure {
                return;
            }
            let planes = std::array::from_fn(|plane| {
                let (samples, stride) = (&canvas.planes[plane], canvas.strides[plane]);
                let high = highs[plane];
                let end = (first + ROWS) * high + (MORE * high).div_ceil(16);
                let end = (end * stride).min(samples.len());
                P::wrap(samples[(first * high * stride).min(end)..end].to_vec())
            });
            let blocks = first * width..((first + ROWS) * width).min(map.blocks.len());
            let strip = Strip {
                planes,
                stills: blocks.map(|at| Still::new(map, notes, at)).collect(),
            };
            let _ = place.set(Some(strip));
            self.next += 1;
        }
    }
}

impl Drop for Writer {
    /// Lets nobody wait for what is missing.
    fn drop(&mut self) {
        for place in self.strips.all.iter().skip(self.next) {
            let _ = place.set(None);
        }
    }
}
