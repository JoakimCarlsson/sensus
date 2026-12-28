//! Decoded pictures and what is known about their macroblocks.

use std::sync::{Arc, Mutex, PoisonError};

use super::header::{Kind, Part};
use super::strips::Strips;
use crate::crew::{Later, Promise, Shelf};
use crate::{Frame, Samples};

/// A number of samples that are stored in 8 or 16 bits.
pub trait Pixel: Copy + Default + Send + Sync + PartialEq + 'static {
    /// A coefficient that is ready to be transformed.
    type Level: Copy + Default + Send + PartialEq + 'static;

    /// Returns the sample as a number.
    fn wide(self) -> i32;

    /// Makes a sample of a number that fits.
    fn narrow(value: i32) -> Self;

    /// Makes a coefficient, without the bits that do not fit.
    fn level(value: i32) -> Self::Level;

    /// Returns a coefficient as a number.
    fn number(level: Self::Level) -> i32;

    /// Takes the samples of a plane.
    fn wrap(samples: Vec<Self>) -> Samples;

    /// Returns the samples of a plane, or nothing if they are of another size.
    fn unwrap(samples: Samples) -> Option<Vec<Self>>;

    /// Returns the samples of a plane, or none if they are of another size.
    fn view(samples: &Samples) -> &[Self];

    /// Returns samples as bytes if they are.
    fn bytes(samples: &[Self]) -> Option<&[u8]>;

    /// Returns samples as bytes if they are.
    fn bytes_mut(samples: &mut [Self]) -> Option<&mut [u8]>;

    /// Returns coefficients as numbers of 16 bits if they are.
    fn shorts(levels: &mut [Self::Level]) -> Option<&mut [i16]>;
}

impl Pixel for u8 {
    type Level = i16;

    #[inline(always)]
    fn wide(self) -> i32 {
        i32::from(self)
    }

    #[inline(always)]
    fn narrow(value: i32) -> u8 {
        value as u8
    }

    #[inline(always)]
    fn level(value: i32) -> i16 {
        value as i16
    }

    #[inline(always)]
    fn number(level: i16) -> i32 {
        i32::from(level)
    }

    fn wrap(samples: Vec<u8>) -> Samples {
        Samples::Bytes(samples)
    }

    fn unwrap(samples: Samples) -> Option<Vec<u8>> {
        match samples {
            Samples::Bytes(samples) => Some(samples),
            Samples::Words(_) => None,
        }
    }

    fn view(samples: &Samples) -> &[u8] {
        match samples {
            Samples::Bytes(samples) => samples,
            Samples::Words(_) => &[],
        }
    }

    #[inline(always)]
    fn bytes(samples: &[u8]) -> Option<&[u8]> {
        Some(samples)
    }

    #[inline(always)]
    fn bytes_mut(samples: &mut [u8]) -> Option<&mut [u8]> {
        Some(samples)
    }

    #[inline(always)]
    fn shorts(levels: &mut [i16]) -> Option<&mut [i16]> {
        Some(levels)
    }
}

impl Pixel for u16 {
    type Level = i32;

    #[inline(always)]
    fn wide(self) -> i32 {
        i32::from(self)
    }

    #[inline(always)]
    fn narrow(value: i32) -> u16 {
        value as u16
    }

    #[inline(always)]
    fn level(value: i32) -> i32 {
        value
    }

    #[inline(always)]
    fn number(level: i32) -> i32 {
        level
    }

    fn wrap(samples: Vec<u16>) -> Samples {
        Samples::Words(samples)
    }

    fn unwrap(samples: Samples) -> Option<Vec<u16>> {
        match samples {
            Samples::Words(samples) => Some(samples),
            Samples::Bytes(_) => None,
        }
    }

    fn view(samples: &Samples) -> &[u16] {
        match samples {
            Samples::Words(samples) => samples,
            Samples::Bytes(_) => &[],
        }
    }

    #[inline(always)]
    fn bytes(_: &[u16]) -> Option<&[u8]> {
        None
    }

    #[inline(always)]
    fn bytes_mut(_: &mut [u16]) -> Option<&mut [u8]> {
        None
    }

    #[inline(always)]
    fn shorts(_: &mut [i32]) -> Option<&mut [i16]> {
        None
    }
}

/// Where a block comes from, in quarters of samples to the right and down.
pub type Motion = [i16; 2];

/// How a macroblock is coded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Coding {
    /// Its blocks of four by four or eight by eight are predicted each on its
    /// own from the picture.
    #[default]
    Blocks,
    /// It is predicted as a whole from the picture.
    Whole,
    /// Its samples are written.
    Plain,
    /// It matches one of an SP slice.
    Switch,
    /// It is predicted from other pictures.
    Inter,
    /// The same, without anything written.
    Skipped,
}

/// What is known about a macroblock.
#[derive(Clone, Copy, Default)]
pub struct Macroblock {
    /// The number of its slice in the picture from 1 on, or 0 if it was not
    /// decoded.
    pub slice: u16,
    /// How it is coded.
    pub coding: Coding,
    /// Whether its rows are those of a field, in a frame.
    pub is_field: bool,
    /// Whether it is transformed in blocks of eight by eight.
    pub is_wide: bool,
    /// The quantizer, or 0 where samples are written.
    pub quantizer: i8,
    /// The quantizers of the colours.
    pub color_quantizers: [i8; 2],
    /// Which blocks of eight by eight have levels, and from bit 4 on whether
    /// the colours have none, averages or all.
    pub pattern: u8,
    /// How its colours are predicted.
    pub color_mode: u8,
    /// Which blocks of eight by eight have derived motion.
    pub direct: u8,
    /// Whether motion differs within it: 0 if it does not, 1 if it does between
    /// blocks of eight by eight and 2 if it does everywhere.
    pub detail: u8,
    /// Which planes have averages.
    pub averages: u8,
    /// Which blocks of four by four have levels, for the smoothing of edges.
    pub coded: u16,
    /// How many levels the blocks have, by plane.
    pub counts: [[u8; 16]; 3],
    /// How its blocks are predicted.
    pub modes: [u8; 16],
}

impl Macroblock {
    /// Returns whether it is predicted from the picture itself.
    #[inline(always)]
    pub fn is_intra(&self) -> bool {
        !matches!(self.coding, Coding::Inter | Coding::Skipped)
    }
}

/// What is known about the macroblocks of a picture, or of one of its colours
/// if they are pictures of their own. In field pictures the macroblocks of the
/// fields take turns by rows.
#[derive(Clone, Default)]
pub struct Map {
    /// The macroblocks.
    pub blocks: Vec<Macroblock>,
    /// The motion of blocks of four by four, for both lists.
    pub motion: [Vec<[Motion; 16]>; 2],
    /// Which pictures of both lists blocks of eight by eight are predicted
    /// from, or -1.
    pub indexes: Vec<[[i8; 4]; 2]>,
    /// By how much motion differs from what was expected, for both lists.
    pub steps: [Vec<[[u8; 2]; 16]>; 2],
}

impl Map {
    /// Makes a map of so many macroblocks.
    pub fn new(count: usize) -> Map {
        Map {
            blocks: vec![Macroblock::default(); count],
            motion: std::array::from_fn(|_| vec![[[0; 2]; 16]; count]),
            indexes: vec![[[-1; 4]; 2]; count],
            steps: std::array::from_fn(|_| vec![[[0; 2]; 16]; count]),
        }
    }
}

/// What must be known about a slice when all macroblocks are there.
#[derive(Clone)]
pub struct SliceNote {
    /// The pictures of both lists: four times the frame's number plus the bits
    /// of its fields.
    pub names: [[u32; 32]; 2],
    /// How it is predicted.
    pub kind: Kind,
    /// Which edges are smoothed.
    pub filter: u32,
    /// How much the quantizer is changed to look up how edges are smoothed.
    pub filter_offsets: [i32; 2],
}

/// Returns the name of a field that a macroblock with the rows of a field
/// refers to, given the name of its frame.
pub fn field_name(frame: u32, index: usize, is_bottom: bool) -> u32 {
    frame & !3 | field_bits(index, is_bottom)
}

/// Returns the bits of the field that a macroblock with the rows of a field
/// refers to.
pub fn field_bits(index: usize, is_bottom: bool) -> u32 {
    if (index & 1 == 1) == is_bottom { 1 } else { 2 }
}

/// What there is of a picture when it is finished.
pub struct Whole {
    /// All its samples.
    pub samples: Arc<Frame>,
    /// What is known about its macroblocks, for each colour that is a picture
    /// of its own.
    pub maps: Vec<Map>,
    /// Its slices.
    pub notes: Vec<SliceNote>,
    /// Where the memory of the maps goes in the end.
    pub rooms: Option<Arc<Rooms>>,
}

impl Drop for Whole {
    /// Puts the memory back.
    fn drop(&mut self) {
        if let Some(rooms) = &self.rooms {
            rooms.maps.put(std::mem::take(&mut self.maps));
        }
    }
}

/// Memory that is used again.
pub struct Rooms {
    /// Frames, also such that are still needed elsewhere.
    frames: Mutex<Vec<Arc<Frame>>>,
    /// What is known about macroblocks.
    pub maps: Shelf<Vec<Map>>,
}

/// How many frames nobody needs are kept.
const MOST_FREE: usize = 3;

impl Rooms {
    /// Makes one without any memory.
    pub fn new() -> Rooms {
        Rooms {
            frames: Mutex::default(),
            maps: Shelf::new(MOST_FREE),
        }
    }

    /// Takes a frame nobody needs.
    pub fn take_frame(&self) -> Option<Frame> {
        let mut frames = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        let mut left = MOST_FREE;
        frames.retain(|frame| {
            let is_free = Arc::strong_count(frame) == 1;
            let is_kept = !is_free || left > 0;
            left -= usize::from(is_free && is_kept);
            is_kept
        });
        let free = frames
            .iter()
            .position(|frame| Arc::strong_count(frame) == 1);
        Arc::into_inner(frames.swap_remove(free?))
    }

    /// Remembers the memory of a frame.
    pub fn put_frame(&self, frame: &Arc<Frame>) {
        let mut frames = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        frames.push(frame.clone());
    }

    /// Forgets all frames.
    pub fn clear(&self) {
        let mut frames = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        frames.clear();
    }
}

/// A picture that is decoded, or will be.
pub struct Picture {
    /// The number of the frame it is, which no other one has.
    pub id: u32,
    /// What there is of it in the end.
    pub whole: Arc<Later<Whole>>,
    /// Its finished rows while it is decoded, if others may refer to them.
    pub strips: Mutex<Option<Arc<Strips>>>,
    /// Whether it was coded as fields.
    pub has_fields: bool,
    /// Whether pairs of macroblocks chose between frame and field.
    pub is_adaptive: bool,
}

impl Picture {
    /// Makes a picture that is finished.
    pub fn finished(id: u32, whole: Whole) -> Picture {
        let (promise, later) = Promise::new();
        promise.keep(whole);
        Picture {
            id,
            whole: later,
            strips: Mutex::default(),
            has_fields: false,
            is_adaptive: false,
        }
    }

    /// Returns its finished rows if it is still decoded.
    pub fn strips(&self) -> Option<Arc<Strips>> {
        let strips = self.strips.lock().unwrap_or_else(PoisonError::into_inner);
        strips.clone()
    }

    /// Lets go of its rows, which is right once it is finished.
    pub fn drop_strips(&self) {
        let mut strips = self.strips.lock().unwrap_or_else(PoisonError::into_inner);
        strips.take();
    }
}

/// A picture that a slice may refer to.
#[derive(Clone)]
pub struct Reference {
    /// The picture.
    pub picture: Arc<Picture>,
    /// Which part of the frame it is.
    pub part: Part,
    /// When its fields are shown.
    pub order: [i32; 2],
    /// Whether it is kept long.
    pub is_long: bool,
}

impl Reference {
    /// Returns four times the frame's number plus the bits of its fields.
    pub fn name(&self) -> u32 {
        self.picture.id << 2 | u32::from(self.part.fields())
    }
}

/// Returns when a part of a frame is shown, given when its fields are.
pub fn order_of(order: [i32; 2], part: Part) -> i32 {
    match part {
        Part::Top => order[0],
        Part::Bottom => order[1],
        Part::Frame => order[0].min(order[1]),
    }
}
