//! Pictures that are encoded, and such that others are compared with.

use crate::vp8::motion::Source;
use crate::vp8::sample::Sample;
use crate::{Broken, Frame, Layout, Plane};

/// How many samples there are around a plane that repeat its edges.
pub(crate) const BORDER: usize = 96;

/// A plane whose edges are repeated around it, so that blocks can be compared
/// that lie partly outside.
#[derive(Clone, Debug, Default)]
pub(crate) struct Bordered<P> {
    /// The samples, from the first one of the border on.
    pub samples: Vec<P>,
    /// How many lie between two rows.
    pub stride: usize,
    /// Samples in a row without the border.
    pub width: usize,
    /// Rows without the border.
    pub height: usize,
}

impl<P: Sample> Bordered<P> {
    /// Returns where a sample lies. Both numbers may be up to [`BORDER`] less
    /// than zero.
    #[inline(always)]
    pub fn at(&self, x: i32, y: i32) -> usize {
        let base = (BORDER * self.stride + BORDER) as isize;
        (base + y as isize * self.stride as isize + x as isize) as usize
    }

    /// Returns the samples from a place on.
    #[inline(always)]
    pub fn from(&self, x: i32, y: i32) -> Source<'_, P> {
        Source {
            samples: &self.samples,
            at: self.at(x, y),
            stride: self.stride,
        }
    }

    /// Gives it a size, with room for the border and for loading whole
    /// registers behind each row.
    fn resize(&mut self, width: usize, height: usize) {
        let stride = (width + 2 * BORDER).next_multiple_of(32);
        let count = stride * (height + 2 * BORDER) + 64;
        if self.samples.len() != count || self.stride != stride {
            self.samples = vec![P::default(); count];
        }
        (self.stride, self.width, self.height) = (stride, width, height);
    }

    /// Takes the first `shown` samples and rows of a plane and repeats the last
    /// ones up to a size and in the border.
    ///
    /// # Panics
    ///
    /// Panics if the plane has fewer samples.
    pub fn fill(&mut self, plane: &Plane, shown: (usize, usize), size: (usize, usize)) {
        self.fill_from(P::of(&plane.samples), plane.stride, shown, size);
    }

    /// Does what [`Bordered::fill`] does, with samples whose rows are `from`
    /// apart.
    ///
    /// # Panics
    ///
    /// Panics if there are fewer samples.
    pub fn fill_from(
        &mut self,
        own: &[P],
        from: usize,
        shown: (usize, usize),
        size: (usize, usize),
    ) {
        self.resize(size.0, size.1);
        let stride = self.stride;
        for y in 0..shown.1 {
            let from = &own[y * from..][..shown.0];
            let to = &mut self.samples[(BORDER + y) * stride..][..stride];
            to[BORDER..][..shown.0].copy_from_slice(from);
        }
        self.repeat(shown);
    }

    /// Repeats the edges of the first `shown` samples and rows.
    pub fn repeat(&mut self, shown: (usize, usize)) {
        let stride = self.stride;
        for row in self.samples[BORDER * stride..]
            .chunks_exact_mut(stride)
            .take(shown.1)
        {
            let (first, last) = (row[BORDER], row[BORDER + shown.0 - 1]);
            row[..BORDER].fill(first);
            row[BORDER + shown.0..].fill(last);
        }
        let first = BORDER * stride;
        for y in 0..BORDER {
            self.samples.copy_within(first..first + stride, y * stride);
        }
        let last = (BORDER + shown.1 - 1) * stride;
        for y in BORDER + shown.1..self.height + 2 * BORDER {
            self.samples.copy_within(last..last + stride, y * stride);
        }
    }

    /// Makes a plane with a quarter of the samples in each direction.
    pub fn quarter(&self, to: &mut Bordered<u8>, depth: u8) {
        let (width, height) = (self.width.div_ceil(4), self.height.div_ceil(4));
        to.resize(width, height);
        let more = u32::from(depth) - 8 + 4;
        crate::wide(
            #[inline(always)]
            || {
                for y in 0..height {
                    let rows: [&[P]; 4] = std::array::from_fn(|row| {
                        let at = self.at(0, (y * 4 + row) as i32);
                        &self.samples[at..at + width * 4]
                    });
                    let at = to.at(0, y as i32);
                    for (x, place) in to.samples[at..at + width].iter_mut().enumerate() {
                        let mut sum = 0i32;
                        for row in rows {
                            for near in 0..4 {
                                sum += row[x * 4 + near].into();
                            }
                        }
                        *place = (sum >> more) as u8;
                    }
                }
            },
        );
        to.repeat((width, height));
    }
}

/// A picture that is encoded, filled up to whole blocks.
#[derive(Clone, Debug, Default)]
pub(crate) struct Input<P> {
    /// Brightness, blue and red.
    pub planes: [Bordered<P>; 3],
    /// Brightness with a quarter of the samples in each direction.
    pub quarter: Bordered<u8>,
}

/// What pictures an encoder takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    /// Pixels in a row.
    pub width: usize,
    /// Rows.
    pub height: usize,
    /// The bits of a sample.
    pub depth: u8,
    /// How many colour samples there are.
    pub layout: Layout,
    /// Up to a multiple of how many pixels the edges are repeated.
    pub unit: usize,
}

impl<P: Sample> Input<P> {
    /// Takes a picture. The room of the one before is used again.
    ///
    /// # Errors
    ///
    /// Fails if it does not have the shape or fewer samples than it says.
    pub fn take(&mut self, frame: &Frame, shape: &Shape) -> Result<(), Broken> {
        let is_alike = (frame.width as usize, frame.height as usize) == (shape.width, shape.height)
            && frame.depth == shape.depth
            && frame.layout == shape.layout
            && frame.planes.len() == 3;
        if !is_alike {
            return Err(Broken("the picture has another shape"));
        }
        let (right, below) = shape.layout.shifts();
        for (at, (own, plane)) in self.planes.iter_mut().zip(&frame.planes).enumerate() {
            let (right, below) = if at == 0 { (0, 0) } else { (right, below) };
            let shown = (
                shape.width.div_ceil(1 << right),
                shape.height.div_ceil(1 << below),
            );
            let size = (
                shape.width.next_multiple_of(shape.unit) >> right,
                shape.height.next_multiple_of(shape.unit) >> below,
            );
            let least = (shown.1 - 1) * plane.stride + shown.0;
            if plane.stride < shown.0 || P::of(&plane.samples).len() < least {
                return Err(Broken("the picture is cut off"));
            }
            own.fill(plane, shown, size);
        }
        self.planes[0].quarter(&mut self.quarter, shape.depth);
        Ok(())
    }
}
