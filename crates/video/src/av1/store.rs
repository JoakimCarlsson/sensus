//! Frames that are kept for others to be predicted from.

use super::cdf::Chances;
use super::header::{FilterDeltas, Grain, Header, Kind, Sequence, Size};
use crate::crew::{Later, Shelf};
use crate::{Broken, Layout};
use std::sync::Arc;

/// Motion in eighths of a pixel, down and to the right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Motion {
    /// Down.
    pub down: i16,
    /// To the right.
    pub right: i16,
}

/// Motion that is kept for a block of 8 by 8 pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Kept {
    /// The motion.
    pub motion: Motion,
    /// The reference it leads to, or 0 if there is none.
    pub reference: u8,
}

/// The samples of all planes and how many lie between the starts of two rows of
/// each.
type Planes = ([Vec<u16>; 3], [usize; 3]);

/// Memory of pictures that is used again.
pub(super) type Pictures = Shelf<Planes>;

/// Samples of 16 bits in rows, for all planes.
#[derive(Debug)]
pub(super) struct Picture {
    /// The samples of each plane.
    pub planes: [Vec<u16>; 3],
    /// How many samples lie between the starts of two rows of each plane.
    pub strides: [usize; 3],
    /// Where the memory goes in the end.
    shelf: Arc<Pictures>,
}

impl Drop for Picture {
    /// Puts the memory back.
    fn drop(&mut self) {
        self.shelf
            .put((std::mem::take(&mut self.planes), self.strides));
    }
}

impl Picture {
    /// Makes room for a frame whose width and height are rounded up to
    /// superblocks. Takes memory from the shelf where it fits; it is not
    /// cleared.
    pub fn new(width: usize, height: usize, layout: Layout, shelf: &Arc<Pictures>) -> Picture {
        let (right, down) = layout.shifts();
        let (width, height) = (width.next_multiple_of(128), height.next_multiple_of(128));
        let mut strides = [width, width >> right, width >> right];
        let mut counts = [height, height >> down, height >> down];
        if layout == Layout::Gray {
            (strides[1], strides[2]) = (0, 0);
            (counts[1], counts[2]) = (0, 0);
        }
        let old = shelf.take(|(planes, own)| {
            *own == strides
                && (0..3).all(|plane| planes[plane].len() == strides[plane] * counts[plane])
        });
        let make = || std::array::from_fn(|plane| vec![0; strides[plane] * counts[plane]]);
        Picture {
            planes: old.map_or_else(make, |old| old.0),
            strides,
            shelf: shelf.clone(),
        }
    }

    /// Returns a row of a plane.
    #[inline(always)]
    pub fn row(&self, plane: usize, y: usize) -> &[u16] {
        let stride = self.strides[plane];
        &self.planes[plane][y * stride..(y + 1) * stride]
    }
}

/// What is known about a frame once its tiles are read.
pub(super) struct Read {
    /// The chances at the end of it.
    pub chances: Arc<Chances>,
    /// The motion of blocks of 8 by 8 pixels.
    pub motion: Vec<Kept>,
    /// The segments of blocks of 4 by 4 pixels.
    pub segments: Arc<Vec<u8>>,
}

/// A frame and all that others may need of it.
#[derive(Clone)]
pub(super) struct Stored {
    /// The size.
    pub size: Size,
    /// The bits of samples.
    pub depth: u32,
    /// How many colour samples there are.
    pub layout: Layout,
    /// How it was predicted.
    pub kind: Kind,
    /// Whether it may be shown later.
    pub is_showable: bool,
    /// The place in the order in which frames are shown.
    pub order: u32,
    /// These places of its references.
    pub orders: [u32; 8],
    /// How its references are warped.
    pub warps: [[i32; 6]; 8],
    /// How the loop filter depends on prediction.
    pub filter_deltas: FilterDeltas,
    /// The features of segments.
    pub features: [[Option<i32>; 8]; 8],
    /// The grain.
    pub grain: Option<Grain>,
    /// What its tiles say, or why they are broken.
    pub read: Arc<Later<Result<Read, Broken>>>,
    /// The samples.
    pub picture: Arc<Later<Picture>>,
}

impl Stored {
    /// Collects what the headers say of a frame, whose tiles and samples follow.
    pub fn new(
        sequence: &Sequence,
        header: &Header,
        read: Arc<Later<Result<Read, Broken>>>,
        picture: Arc<Later<Picture>>,
    ) -> Stored {
        Stored {
            size: header.size,
            depth: sequence.depth,
            layout: sequence.layout,
            kind: header.kind,
            is_showable: header.is_showable,
            order: header.order,
            orders: header.orders,
            warps: header.warps,
            filter_deltas: header.loop_filter.deltas,
            features: header.segments.features,
            grain: header.grain,
            read,
            picture,
        }
    }

    /// Waits until its tiles are read and returns what they say.
    ///
    /// # Errors
    ///
    /// Fails when they are broken or need others that are.
    pub fn read(&self) -> Result<&Read, Broken> {
        match self.read.wait() {
            Some(Ok(read)) => Ok(read),
            Some(Err(broken)) => Err(*broken),
            None => Err(Broken("a frame needs others that are broken")),
        }
    }
}
