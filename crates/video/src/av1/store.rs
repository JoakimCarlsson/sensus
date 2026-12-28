//! Frames that are kept for others to be predicted from.

use super::cdf::Chances;
use super::header::{FilterDeltas, Grain, Kind, Size};
use crate::Layout;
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

/// Samples of 16 bits in rows, for all planes.
#[derive(Clone, Debug, Default)]
pub(super) struct Picture {
    /// The samples of each plane.
    pub planes: [Vec<u16>; 3],
    /// How many samples lie between the starts of two rows of each plane.
    pub strides: [usize; 3],
}

impl Picture {
    /// Makes room for a frame whose width and height are rounded up to
    /// superblocks. Takes memory from `spare` where it fits; it is not
    /// cleared.
    pub fn new(width: usize, height: usize, layout: Layout, spare: &mut Vec<Picture>) -> Picture {
        let (right, down) = layout.shifts();
        let (width, height) = (width.next_multiple_of(128), height.next_multiple_of(128));
        let mut strides = [width, width >> right, width >> right];
        let mut counts = [height, height >> down, height >> down];
        if layout == Layout::Gray {
            (strides[1], strides[2]) = (0, 0);
            (counts[1], counts[2]) = (0, 0);
        }
        let fits = |own: &Picture| {
            own.strides == strides
                && (0..3).all(|plane| own.planes[plane].len() == strides[plane] * counts[plane])
        };
        if let Some(at) = spare.iter().position(fits) {
            return spare.swap_remove(at);
        }
        spare.clear();
        Picture {
            planes: std::array::from_fn(|plane| vec![0; strides[plane] * counts[plane]]),
            strides,
        }
    }

    /// Returns a row of a plane.
    #[inline(always)]
    pub fn row(&self, plane: usize, y: usize) -> &[u16] {
        let stride = self.strides[plane];
        &self.planes[plane][y * stride..(y + 1) * stride]
    }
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
    /// The samples.
    pub picture: Arc<Picture>,
    /// How its references are warped.
    pub warps: [[i32; 6]; 8],
    /// How the loop filter depends on prediction.
    pub filter_deltas: FilterDeltas,
    /// The features of segments.
    pub features: [[Option<i32>; 8]; 8],
    /// The chances at the end of it.
    pub chances: Arc<Chances>,
    /// The grain.
    pub grain: Option<Grain>,
    /// The motion of blocks of 8 by 8 pixels.
    pub motion: Arc<Vec<Kept>>,
    /// The segments of blocks of 4 by 4 pixels.
    pub segments: Arc<Vec<u8>>,
}
