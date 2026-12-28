//! What is known about blocks and the frame they are in.

use super::header::{Header, Sequence, WarpKind};
use super::inter::Warp;
use super::motion::{Field, shear};
use super::shape::Shape;
use super::store::{Motion, Picture, Stored};
use std::sync::Arc;

/// The motion found first.
pub(super) const NEAREST: u8 = 14;
/// Another motion that was found.
pub(super) const NEAR: u8 = 15;
/// The motion of the whole frame.
pub(super) const GLOBAL: u8 = 16;
/// New motion.
pub(super) const NEW: u8 = 17;
/// The first of the ways to find two motions: both found first.
pub(super) const NEAREST_NEAREST: u8 = 18;
/// Two others that were found.
const NEAR_NEAR: u8 = 19;
/// The one found first and a new one.
const NEAREST_NEW: u8 = 20;
/// A new one and the one found first.
const NEW_NEAREST: u8 = 21;
/// Another that was found and a new one.
const NEAR_NEW: u8 = 22;
/// A new one and another that was found.
const NEW_NEAR: u8 = 23;
/// Twice the motion of the whole frame.
pub(super) const GLOBAL_GLOBAL: u8 = 24;
/// Two new ones.
pub(super) const NEW_NEW: u8 = 25;

/// Splits a way to find two motions into the ways to find each.
pub(super) fn ways(mode: u8) -> [u8; 2] {
    match mode {
        NEAREST_NEAREST => [NEAREST, NEAREST],
        NEAR_NEAR => [NEAR, NEAR],
        NEAREST_NEW => [NEAREST, NEW],
        NEW_NEAREST => [NEW, NEAREST],
        NEAR_NEW => [NEAR, NEW],
        NEW_NEAR => [NEW, NEAR],
        GLOBAL_GLOBAL => [GLOBAL, GLOBAL],
        NEW_NEW => [NEW, NEW],
        mode => [mode, mode],
    }
}

/// Reports whether motion is found through that of the whole frame.
pub(super) fn is_global(mode: u8) -> bool {
    matches!(mode, GLOBAL | GLOBAL_GLOBAL)
}

/// Reports whether motion or a part of it is new.
pub(super) fn is_new(mode: u8) -> bool {
    matches!(mode, NEW | NEAREST_NEW..=NEW_NEAR | NEW_NEW)
}

/// The place of a frame in lists of references that stands for the frame
/// itself.
pub(super) const ITSELF: i8 = 0;
/// The number that stands for no reference.
pub(super) const NOTHING: i8 = -1;

/// What is kept for 4 by 4 pixels, for blocks behind and filters.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Cell {
    /// The motion for both references.
    pub motion: [Motion; 2],
    /// The references.
    pub references: [i8; 2],
    /// The size of the block.
    pub shape: Shape,
    /// The size of the transform of brightness.
    pub transform: Shape,
    /// How brightness is predicted.
    pub mode: u8,
    /// How colours are.
    pub colour_mode: u8,
    /// The strengths of the loop filter: across and down for brightness, and
    /// for both colour planes.
    pub levels: [u8; 4],
    /// The filters for parts of pixels, down and across.
    pub filters: [u8; 2],
    /// The segment.
    pub segment: u8,
    /// Whether some things are the case, as bits.
    pub flags: u8,
}

impl Cell {
    /// The bit of blocks that are predicted from frames.
    pub const INTER: u8 = 1;
    /// The bit of blocks without coefficients.
    pub const SKIP: u8 = 2;
    /// The bit of blocks that skip everything.
    pub const SKIP_ALL: u8 = 4;
    /// The bit of blocks that mix two predictions by a mask.
    pub const MASKED: u8 = 8;
    /// The bit of blocks that mix two predictions evenly.
    pub const EVEN: u8 = 16;

    /// Sets bits.
    pub fn set(&mut self, flags: u8) {
        self.flags |= flags;
    }

    /// Reports whether any of some bits is set.
    #[inline(always)]
    pub fn is(&self, flags: u8) -> bool {
        self.flags & flags != 0
    }

    /// Reports whether two references are used.
    #[inline(always)]
    pub fn is_pair(&self) -> bool {
        self.references[1] > ITSELF
    }
}

/// A part of a frame, in blocks of 4 pixels.
#[derive(Clone, Copy, Debug)]
pub(super) struct Bounds {
    /// The first column.
    pub left: usize,
    /// The column behind the last.
    pub right: usize,
    /// The first row.
    pub top: usize,
    /// The row behind the last.
    pub bottom: usize,
}

impl Bounds {
    /// Reports whether a place, given as row and column, is inside.
    #[inline(always)]
    pub fn has(&self, row: i32, column: i32) -> bool {
        row >= self.top as i32
            && row < self.bottom as i32
            && column >= self.left as i32
            && column < self.right as i32
    }
}

/// A frame others are predicted from.
pub(super) struct Reference {
    /// The frame.
    pub stored: Arc<Stored>,
    /// How much larger it is, in 16384ths.
    pub scale: [i64; 2],
}

/// The scale of frames of the same size.
pub(super) const SAME_SCALE: i64 = 1 << 14;

impl Reference {
    /// Reports whether it has another size.
    pub fn is_scaled(&self) -> bool {
        self.scale != [SAME_SCALE; 2]
    }
}

/// A frame that is decoded, as far as it holds for all blocks.
pub(super) struct Frame<'a> {
    /// The sequence.
    pub sequence: &'a Sequence,
    /// The header.
    pub header: &'a Header,
    /// The width in blocks of 4 pixels.
    pub columns: usize,
    /// The height in blocks of 4 pixels.
    pub rows: usize,
    /// The references. The first is always missing.
    pub references: &'a [Option<Reference>; 8],
    /// The samples of the references, once pixels are computed.
    pub pictures: [Option<&'a Picture>; 8],
    /// How far each reference is away in the order in which frames are shown.
    pub distances: [i32; 8],
    /// The motion of references, if it is used.
    pub field: Option<Field>,
    /// The segments of the frame before.
    pub segments: Option<Arc<Vec<u8>>>,
    /// The warps of the whole frame that can be used.
    pub warps: [Option<Warp>; 8],
}

impl Frame<'_> {
    /// Returns the warps of the whole frame that can be used.
    pub fn find_warps(header: &Header) -> [Option<Warp>; 8] {
        std::array::from_fn(|at| {
            if header.warp_kinds[at] <= WarpKind::Move {
                return None;
            }
            shear(header.warps[at])
        })
    }

    /// Returns by how many bits places in a plane are smaller.
    #[inline(always)]
    pub fn shifts(&self, plane: usize) -> (u32, u32) {
        if plane == 0 {
            (0, 0)
        } else {
            self.sequence.layout.shifts()
        }
    }

    /// Returns the size of transforms of colours in a block.
    pub fn colour_transform(&self, shape: Shape, segment: u8) -> Shape {
        if self.header.lossless[usize::from(segment)] {
            Shape::SMALLEST
        } else {
            shape.halved(self.sequence.layout.shifts()).capped(3)
        }
    }
}
