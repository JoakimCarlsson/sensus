//! Slices: which macroblocks they have, and what is around these.

use std::sync::Arc;

use super::bits::Bits;
use super::cabac::{Block, Cabac, States, first_states};
use super::filter::Filter;
use super::header::{Header, Part, Weight};
use super::inter::{Room, Tile, View};
use super::intra::Around;
use super::picture::{
    Coding, Macroblock, Map, Motion, Picture, Pixel, Reference, SliceNote, Whole, field_bits,
};
use super::sets::{Groups, Scales, Sequence, Set};
use super::strips::{Strips, Writer};
use super::tables::COLOR_QUANTIZER;
use crate::Broken;

/// Stands for a macroblock that cannot be used.
pub const NONE: u32 = u32::MAX;

/// A row of blocks of four by four in a macroblock.
#[derive(Clone, Copy)]
pub struct Spot {
    /// The macroblock, or [`NONE`].
    pub at: u32,
    /// The row.
    pub row: u8,
}

/// No row.
const NOWHERE: Spot = Spot { at: NONE, row: 0 };

/// What is around a macroblock.
#[derive(Clone, Copy)]
pub struct Near {
    /// What is left of each row of blocks.
    pub left: [Spot; 4],
    /// The macroblock above.
    pub above: u32,
    /// The macroblock above and to the right.
    pub right: u32,
    /// What is above and to the left of each row of blocks.
    pub corners: [Spot; 4],
}

/// The planes of a picture that is being decoded.
#[derive(Clone)]
pub struct Canvas<P> {
    /// The samples of the planes.
    pub planes: [Vec<P>; 3],
    /// How many samples lie between the starts of two rows, for each plane.
    pub strides: [usize; 3],
}

/// A picture that is referred to, ready to be read.
pub struct Source<'a, P> {
    /// Its planes.
    pub planes: [View<'a, P>; 3],
    /// What is known about it.
    pub picture: &'a Picture,
    /// What is known about it once it is finished.
    pub whole: Option<&'a Whole>,
    /// Its finished rows, if it is not.
    pub strips: Option<&'a Strips>,
    /// When its fields are shown.
    pub order: [i32; 2],
    /// Which part of its frame it is.
    pub part: Part,
    /// Whether it is kept long.
    pub is_long: bool,
    /// Four times the frame's number plus the bits of its fields.
    pub name: u32,
}

impl<'a, P: Pixel> Source<'a, P> {
    /// Makes a picture ready to be read, from its strips if it is still decoded.
    /// `sizes` are those of the planes of frames.
    pub fn new(
        reference: &'a Reference,
        strips: Option<&'a Strips>,
        sizes: [(usize, usize); 3],
    ) -> Source<'a, P> {
        let picture = &*reference.picture;
        let whole = match strips {
            None => picture.whole.wait(),
            Some(_) => None,
        };
        let planes = std::array::from_fn(|at| {
            let (width, height) = sizes[at];
            let plane = whole.and_then(|whole| whole.samples.planes.get(at));
            let (samples, stride) = match plane {
                Some(plane) => (P::view(&plane.samples), plane.stride),
                None if strips.is_some() => (&[][..], width),
                None => (&[][..], 0),
            };
            let whole = View {
                samples,
                stride,
                width,
                height,
                strips: strips.filter(|_| width > 0).map(|strips| (strips, at)),
            };
            match reference.part {
                Part::Frame => whole,
                part => whole.field(part == Part::Bottom),
            }
        });
        Source {
            planes,
            picture,
            whole,
            strips,
            order: reference.order,
            part: reference.part,
            is_long: reference.is_long,
            name: reference.name(),
        }
    }
}

/// Which rows of macroblocks of a picture are finished.
#[derive(Default)]
pub struct Progress {
    /// How many are decoded without a gap.
    decoded: usize,
    /// How many of them are smoothed.
    pub smoothed: usize,
    /// Hands them out, if somebody may need them.
    pub writer: Option<Writer>,
}

/// The data of a slice.
pub struct Data {
    /// The header.
    pub header: Header,
    /// How its picture is coded.
    pub set: std::sync::Arc<Set>,
    /// What levels are multiplied with.
    pub scales: std::sync::Arc<Scales>,
    /// The bytes of its up to three parts.
    pub bytes: [Vec<u8>; 3],
    /// Where in these the macroblocks start.
    pub starts: [usize; 3],
    /// Whether it comes in parts.
    pub is_split: bool,
}

/// What is known about the blocks in and around a macroblock while its motion
/// is read. There are eight cells in a row, of which the first is left of the
/// macroblock, and the first row is above it.
pub struct Cells {
    /// Which pictures blocks are predicted from; -1 for none and -2 for blocks
    /// that cannot be used.
    pub indexes: [i8; 40],
    /// The motion of blocks.
    pub motion: [Motion; 40],
    /// By how much motion differs from what was expected.
    pub steps: [[u8; 2]; 40],
    /// Whether blocks have an index above 0 that was read.
    pub is_later: [bool; 40],
    /// What is above and to the left of the rows but the first, where this is
    /// not what is left of the row above.
    pub corners: [(i8, Motion); 4],
}

/// Decodes a slice.
pub struct Slice<'a, P: Pixel> {
    /// How the sequence is coded.
    pub sequence: &'a Sequence,
    /// How the picture is coded.
    pub set: &'a Set,
    /// What levels are multiplied with.
    pub scales: &'a Scales,
    /// The header.
    pub header: &'a Header,
    /// The pictures of both lists.
    pub lists: [Vec<Source<'a, P>>; 2],
    /// Weights that follow from distances: for frames, top and bottom fields,
    /// by the pictures of both lists.
    pub distances: [Vec<[i32; 32]>; 3],
    /// When the fields of the picture are shown.
    pub order: [i32; 2],
    /// The samples.
    pub canvas: &'a mut Canvas<P>,
    /// What is known about the macroblocks.
    pub map: &'a mut Map,
    /// The slice's number in the picture, from 1 on.
    pub number: u16,
    /// What must be known about all slices so far.
    pub notes: &'a [SliceNote],
    /// Which rows are finished, if they are smoothed on the way.
    pub progress: Option<&'a mut Progress>,
    /// Which macroblocks belong to which group.
    pub groups: Option<Vec<u8>>,
    /// Whether pairs of macroblocks choose between frame and field.
    pub is_adaptive: bool,
    /// Whether the slice comes in parts.
    pub is_split: bool,
    /// Which of its parts there are.
    pub has_part: [bool; 3],

    /// Reads codes that are not arithmetic, for each part.
    pub bits: [Bits<'a>; 3],
    /// Reads arithmetic codes.
    pub cabac: Cabac<'a>,
    /// The states of the contexts.
    pub states: States,

    /// How many macroblocks are in a row.
    pub width: usize,
    /// How many macroblocks the picture has.
    pub count: usize,
    /// The column of the macroblock.
    pub x: usize,
    /// The row of the macroblock among those of the frame.
    pub y: usize,
    /// The place of the macroblock in the map.
    pub at: usize,
    /// Whether the rows of the macroblock are those of a field.
    pub is_field: bool,
    /// What is around the macroblock.
    pub near: Near,
    /// The macroblock.
    pub block: Macroblock,
    /// The quantizer.
    pub quantizer: i32,
    /// The quantizers of the planes that levels are multiplied for.
    pub levels_at: [usize; 3],
    /// Whether the last macroblock changed the quantizer.
    pub has_changed: bool,
    /// Whether nothing is lost in the macroblock.
    pub is_lossless: bool,
    /// The motion for both lists.
    pub cells: Box<[Cells; 2]>,
    /// The levels, by plane.
    pub levels: Box<[[P::Level; 256]; 3]>,
    /// The averages, by plane.
    pub averages: [[i32; 16]; 3],
    /// Room for samples that are predicted from beyond the edges of pictures.
    pub room: Box<Room<P>>,
    /// Room for what is predicted from a second picture.
    pub tile: Tile<P>,
}

impl<'a, P: Pixel> Slice<'a, P> {
    /// Makes a slice ready to be decoded. `notes` are those of all slices of the
    /// picture up to this one, and `strips` those of the pictures of both lists
    /// that are still decoded.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        data: &'a Data,
        lists: &'a [Vec<Reference>; 2],
        strips: &'a [Option<Arc<Strips>>],
        sequence: &'a Sequence,
        order: [i32; 2],
        notes: &'a [SliceNote],
        canvas: &'a mut Canvas<P>,
        map: &'a mut Map,
        progress: Option<&'a mut Progress>,
    ) -> Slice<'a, P> {
        let number = notes.len() as u16;
        let header = &data.header;
        let width = sequence.width as usize;
        let height = sequence.height as usize;
        let sizes = [0, 1, 2].map(|plane: usize| sequence.plane_size(plane));
        let mut strips = strips.iter();
        let lists = lists.each_ref().map(|list| -> Vec<Source<P>> {
            let strips = strips.by_ref();
            let both = list.iter().zip(strips);
            both.map(|(reference, strips)| Source::new(reference, strips.as_deref(), sizes))
                .collect()
        });
        let is_field = header.part.is_field();
        let count = if is_field {
            width * height / 2
        } else {
            width * height
        };
        let bits = [0, 1, 2].map(|part: usize| {
            let mut bits = Bits::new(&data.bytes[part]);
            bits.skip(data.starts[part] as u32);
            bits
        });
        let mut slice = Slice {
            sequence,
            set: &data.set,
            scales: &data.scales,
            header,
            lists,
            distances: Default::default(),
            order,
            canvas,
            map,
            notes,
            progress,
            number,
            groups: groups_of(&data.set.groups, sequence, header),
            is_adaptive: sequence.is_adaptive && !is_field,
            is_split: data.is_split,
            has_part: [0, 1, 2].map(|part: usize| !data.bytes[part].is_empty()),
            bits,
            cabac: Cabac::new(&[]),
            states: [0; 1024],
            width,
            count,
            x: 0,
            y: 0,
            at: 0,
            is_field,
            near: Near {
                left: [NOWHERE; 4],
                above: NONE,
                right: NONE,
                corners: [NOWHERE; 4],
            },
            block: Macroblock::default(),
            quantizer: header.quantizer,
            levels_at: [0; 3],
            has_changed: false,
            is_lossless: false,
            cells: Box::new([Cells::NEW, Cells::NEW]),
            levels: Box::new([[P::Level::default(); 256]; 3]),
            averages: [[0; 16]; 3],
            room: Box::new([P::default(); _]),
            tile: [P::default(); 256],
        };
        slice.weigh_distances();
        slice
    }

    /// Decodes all macroblocks.
    ///
    /// # Errors
    ///
    /// Fails when there is something that cannot be. The macroblocks before are
    /// decoded.
    pub fn decode(&mut self) -> Result<(), Broken> {
        let first = self.header.first as usize * (1 + usize::from(self.is_adaptive));
        if first >= self.count {
            return Err(Broken("a slice starts outside of its picture"));
        }
        self.set_quantizer(self.header.quantizer);
        if self.set.is_arithmetic {
            self.bits[0].align();
            self.cabac = Cabac::new(self.bits[0].rest());
            self.states = first_states(self.header.contexts, self.header.quantizer);
            return self.decode_arithmetic(first);
        }
        self.decode_plain(first)
    }

    /// Smooths and hands out the rows that are finished, if the macroblock ends
    /// one. A row is smoothed when the one below it is decoded, since that is
    /// predicted from samples that are not smoothed.
    #[inline(always)]
    fn follow_rows(&mut self) {
        if self.x + 1 == self.width && self.progress.is_some() {
            self.smooth_rows();
        }
    }

    /// Smooths and hands out the rows that are finished.
    fn smooth_rows(&mut self) {
        let Some(progress) = &mut self.progress else {
            return;
        };
        let height = self.count / self.width;
        let rows = self.map.blocks.chunks_exact(self.width);
        let is_full = |row: &&[Macroblock]| row.iter().all(|block| block.slice != 0);
        progress.decoded += rows.skip(progress.decoded).take_while(is_full).count();
        let end = match progress.decoded {
            decoded if decoded >= height => height,
            decoded => decoded.saturating_sub(1),
        };
        let start = std::mem::replace(&mut progress.smoothed, end);
        if start == end {
            return;
        }
        let mut filter = Filter {
            sequence: self.sequence,
            canvas: self.canvas,
            map: self.map,
            notes: self.notes,
            part: Part::Frame,
            is_adaptive: false,
            plane: 0,
        };
        filter.smooth_rows(start..end);
        if let Some(writer) = &mut progress.writer {
            writer.publish(self.canvas, self.map, self.notes, end);
        }
    }

    /// Decodes macroblocks from a number on whose codes are arithmetic.
    ///
    /// # Errors
    ///
    /// Fails when there is something that cannot be.
    fn decode_arithmetic(&mut self, first: usize) -> Result<(), Broken> {
        let is_inter = self.header.kind.is_inter();
        let mut number = first;
        let mut is_next_skipped = None;
        loop {
            let is_top = self.is_adaptive && number & 1 == 0;
            if is_top {
                self.is_field = self.guess_field(number);
                is_next_skipped = None;
            }
            self.go_to(number);
            let is_skipped = is_inter
                && match is_next_skipped.take() {
                    Some(is_skipped) => is_skipped,
                    None => self.read_skipped(),
                };
            if is_skipped {
                if is_top {
                    self.mark_skipped();
                    self.go_to(number + 1);
                    let is_other_skipped = self.read_skipped();
                    if !is_other_skipped {
                        self.is_field = self.read_field(number);
                    }
                    is_next_skipped = Some(is_other_skipped);
                    self.go_to(number);
                }
                self.skip();
            } else {
                if is_top {
                    self.is_field = self.read_field(number);
                    self.go_to(number);
                }
                self.decode_block()?;
            }
            if !is_top && self.cabac.is_end() {
                return Ok(());
            }
            if self.cabac.is_over() {
                return Err(Broken("a slice is cut off"));
            }
            self.follow_rows();
            match self.after(number) {
                Some(next) => number = next,
                None => return Ok(()),
            }
        }
    }

    /// Decodes macroblocks from a number on whose codes are not arithmetic.
    ///
    /// # Errors
    ///
    /// Fails when there is something that cannot be.
    fn decode_plain(&mut self, first: usize) -> Result<(), Broken> {
        let is_inter = self.header.kind.is_inter();
        let mut number = first;
        let mut skipped = 0;
        let mut is_coded = false;
        loop {
            let is_top = self.is_adaptive && number & 1 == 0;
            if is_top {
                self.is_field = self.guess_field(number);
            }
            if is_inter && !is_coded && skipped == 0 {
                skipped = self.bits[0].number();
                if skipped as usize > self.count - number {
                    return Err(Broken("more macroblocks are skipped than there are"));
                }
                is_coded = skipped == 0;
            }
            let is_skipped = is_inter && !is_coded;
            if is_skipped {
                skipped -= 1;
                let has_more = skipped > 0 || self.bits[0].has_more();
                is_coded = skipped == 0;
                if is_top && is_coded && has_more {
                    self.is_field = self.bits[0].flag();
                }
                self.go_to(number);
                self.skip();
                if !has_more {
                    return Ok(());
                }
            } else {
                is_coded = false;
                if is_top {
                    self.is_field = self.bits[0].flag();
                }
                self.go_to(number);
                self.decode_block()?;
                if self.bits[0].is_over() {
                    return Err(Broken("a slice is cut off"));
                }
                if !self.bits[0].has_more() {
                    return Ok(());
                }
            }
            self.follow_rows();
            match self.after(number) {
                Some(next) => number = next,
                None => return Ok(()),
            }
        }
    }

    /// Returns the number of the macroblock after one, if there is one.
    fn after(&self, number: usize) -> Option<usize> {
        let mut next = number + 1;
        if let Some(groups) = &self.groups {
            while next < self.count && groups[next] != groups[number] {
                next += 1;
            }
        }
        (next < self.count).then_some(next)
    }

    /// Goes to a macroblock by its number, and finds what is around it.
    pub fn go_to(&mut self, number: usize) {
        if self.is_adaptive {
            self.x = number / 2 % self.width;
            self.y = number / 2 / self.width * 2 + (number & 1);
        } else {
            self.x = number % self.width;
            self.y = number / self.width;
            if self.header.part.is_field() {
                self.y = self.y * 2 + usize::from(self.header.part == Part::Bottom);
            }
        }
        self.at = self.y * self.width + self.x;
        self.near = if self.is_adaptive {
            self.near_pair()
        } else {
            self.near_plain()
        };
    }

    /// Returns a macroblock if it belongs to this slice.
    fn usable(&self, at: usize) -> u32 {
        match self.map.blocks.get(at) {
            Some(block) if block.slice == self.number => at as u32,
            _ => NONE,
        }
    }

    /// Finds what is around a macroblock where there are no pairs.
    fn near_plain(&self) -> Near {
        let up = if self.is_field {
            2 * self.width
        } else {
            self.width
        };
        let mut near = Near {
            left: [NOWHERE; 4],
            above: NONE,
            right: NONE,
            corners: [NOWHERE; 4],
        };
        let has_left = self.x > 0;
        if has_left {
            let at = self.usable(self.at - 1);
            near.left = [0, 1, 2, 3].map(|row| Spot { at, row });
            near.corners[1..].copy_from_slice(&near.left[..3]);
        }
        if self.at >= up {
            near.above = self.usable(self.at - up);
            if has_left {
                near.corners[0] = Spot {
                    at: self.usable(self.at - up - 1),
                    row: 3,
                };
            }
            if self.x + 1 < self.width {
                near.right = self.usable(self.at - up + 1);
            }
        }
        near
    }

    /// Finds what is around a macroblock of a pair.
    fn near_pair(&self) -> Near {
        let is_bottom = self.y & 1 == 1;
        let top = self.at - self.width * usize::from(is_bottom);
        let pair = |at: Option<usize>| at.map_or(NONE, |at| self.usable(at));
        let has_left = self.x > 0;
        let has_right = self.x + 1 < self.width;
        let above = top.checked_sub(2 * self.width);
        let left = pair(has_left.then(|| top - 1));
        let width = self.width as u32;
        let is_field = self.is_field;
        let other = |at: u32| self.map.blocks[at as usize].is_field;
        let beside = |row: i32| {
            if left == NONE {
                return NOWHERE;
            }
            let half = i32::from(is_bottom);
            let (lower, row) = match (is_field, other(left)) {
                (false, true) => {
                    let line = half * 16 + row;
                    (line & 1, line >> 1)
                }
                (true, false) => {
                    let line = row * 2 + half;
                    (line >> 4, line & 15)
                }
                _ => (half, row),
            };
            Spot {
                at: left + lower as u32 * width,
                row: row as u8 >> 2,
            }
        };
        let higher = |at: u32| match (at, is_field && !is_bottom) {
            (NONE, _) => NONE,
            (at, true) if other(at) => at,
            (at, _) => at + width,
        };
        let mut near = Near {
            left: [0, 4, 8, 12].map(beside),
            above: NONE,
            right: NONE,
            corners: [0, 3, 7, 11].map(beside),
        };
        if is_bottom && !is_field {
            near.above = top as u32;
            near.corners[0] = match left {
                NONE => NOWHERE,
                _ if other(left) => Spot {
                    at: left + width,
                    row: 1,
                },
                _ => Spot { at: left, row: 3 },
            };
            return near;
        }
        near.above = higher(pair(above));
        near.right = higher(pair(above.filter(|_| has_right).map(|at| at + 1)));
        let corner = pair(above.filter(|_| has_left).map(|at| at - 1));
        near.corners[0] = Spot {
            at: higher(corner),
            row: 3,
        };
        near
    }

    /// Returns whether a pair that does not say it has the rows of fields, from
    /// those around it.
    fn guess_field(&self, number: usize) -> bool {
        let (left, above) = self.pairs_around(number);
        let at = if left == NONE { above } else { left };
        at != NONE && self.map.blocks[at as usize].is_field
    }

    /// Returns the pairs to the left and above.
    fn pairs_around(&self, number: usize) -> (u32, u32) {
        let x = number / 2 % self.width;
        let at = number / 2 / self.width * 2 * self.width + x;
        let left = if x > 0 { self.usable(at - 1) } else { NONE };
        let above = at
            .checked_sub(2 * self.width)
            .map_or(NONE, |at| self.usable(at));
        (left, above)
    }

    /// Reads whether a pair has the rows of fields.
    fn read_field(&mut self, number: usize) -> bool {
        let (left, above) = self.pairs_around(number);
        let is_field = |at: u32| at != NONE && self.map.blocks[at as usize].is_field;
        let context = usize::from(is_field(left)) + usize::from(is_field(above));
        self.cabac.bit(&mut self.states[70 + context])
    }

    /// Returns a macroblock around this one.
    #[inline(always)]
    pub fn other(&self, at: u32) -> Option<&Macroblock> {
        if at == NONE {
            return None;
        }
        self.map.blocks.get(at as usize)
    }

    /// Sets the quantizer and those that follow from it.
    pub fn set_quantizer(&mut self, quantizer: i32) {
        self.quantizer = quantizer;
        let depths = [self.sequence.depth, self.sequence.color_depth];
        let [more, color_more] = depths.map(|depth| 6 * (i32::from(depth) - 8));
        self.block.quantizer = quantizer as i8;
        self.levels_at[0] = (quantizer + more) as usize;
        for plane in 0..2 {
            let own = color_quantizer(quantizer, self.set.color_offsets[plane], color_more);
            self.block.color_quantizers[plane] = own as i8;
            self.levels_at[plane + 1] = (own + color_more) as usize;
        }
        self.is_lossless = self.sequence.has_lossless && self.levels_at[0] == 0;
    }

    /// Returns where the macroblock starts in a plane, and how many samples lie
    /// between the starts of its rows.
    #[inline(always)]
    pub fn place(&self, plane: usize) -> (usize, usize) {
        let stride = self.canvas.strides[plane];
        let (wide, high) = match self.is_whole(plane) {
            true => (16, 16),
            false => self.sequence.color_size(),
        };
        if self.is_field {
            let from = (self.y / 2 * 2 * high + (self.y & 1)) * stride;
            (from + self.x * wide, 2 * stride)
        } else {
            (self.y * high * stride + self.x * wide, stride)
        }
    }

    /// Returns whether a plane has as many samples as that of brightness.
    #[inline(always)]
    pub fn is_whole(&self, plane: usize) -> bool {
        plane == 0 || self.sequence.color_size().0 == 16 || self.sequence.is_separate
    }

    /// Returns the plane that brightness is decoded to.
    #[inline(always)]
    pub fn bright_plane(&self) -> usize {
        self.header.plane
    }

    /// Returns the largest value samples of a plane may have.
    #[inline(always)]
    pub fn most(&self, plane: usize) -> i32 {
        (1 << self.depth(plane)) - 1
    }

    /// Returns how many bits the samples of a plane have.
    #[inline(always)]
    pub fn depth(&self, plane: usize) -> u32 {
        let is_bright = plane == 0 || self.sequence.is_separate;
        u32::from(if is_bright {
            self.sequence.depth
        } else {
            self.sequence.color_depth
        })
    }

    /// Marks the macroblock as skipped for the one below it.
    fn mark_skipped(&mut self) {
        self.map.blocks[self.at] = Macroblock {
            slice: self.number,
            coding: Coding::Skipped,
            is_field: self.is_field,
            ..Macroblock::default()
        };
    }

    /// Returns whether a macroblock can be used to predict this one from the
    /// picture itself.
    fn is_open(&self, at: u32) -> bool {
        self.other(at).is_some_and(|other| {
            !self.set.is_constrained
                || other.is_intra()
                    && (other.coding != Coding::Switch || self.block.coding == Coding::Switch)
        })
    }

    /// Returns which samples around the macroblock can be used.
    pub fn around(&self) -> Around {
        let mut left = [self.is_open(self.near.left[0].at); 2];
        if self.is_adaptive && self.near.left[0].at != NONE {
            let first = self.near.left[0].at;
            left = match (self.is_field, self.map.blocks[first as usize].is_field) {
                (false, true) => {
                    let top = self.at - self.width * (self.y & 1) - 1;
                    [self.is_open(top as u32) && self.is_open((top + self.width) as u32); 2]
                }
                (true, false) => [self.is_open(first), self.is_open(self.near.left[2].at)],
                _ => left,
            };
        }
        Around {
            left,
            above: self.is_open(self.near.above),
            corner: self.is_open(self.near.corners[0].at),
            right: self.is_open(self.near.right),
        }
    }

    /// Finds the weights that follow from distances.
    fn weigh_distances(&mut self) {
        let is_wanted = self.header.kind == super::header::Kind::B && self.set.both_weighted == 2;
        if !is_wanted {
            return;
        }
        let weight = |current: i32, first: (i32, bool), second: (i32, bool)| {
            if first.1 || second.1 {
                return 32;
            }
            distance(current, first.0, second.0)
                .map(|scale| scale >> 2)
                .filter(|weight| (-64..=128).contains(weight))
                .unwrap_or(32)
        };
        let current = super::picture::order_of(self.order, self.header.part);
        let own = |source: &Source<P>| {
            (
                super::picture::order_of(source.order, source.part),
                source.is_long,
            )
        };
        self.distances[0] = self.lists[0]
            .iter()
            .map(|first| {
                let second = |at: usize| self.lists[1].get(at).map_or((0, true), own);
                std::array::from_fn(|at| weight(current, own(first), second(at)))
            })
            .collect();
        if !self.is_adaptive {
            return;
        }
        for bottom in 0..2 {
            let field = |list: usize, at: usize| {
                self.lists[list].get(at / 2).map_or((0, true), |source| {
                    let part = field_bits(at, bottom == 1) as usize - 1;
                    (source.order[part], source.is_long)
                })
            };
            let weights = (0..2 * self.lists[0].len()).map(|first| {
                let weigh = |second| weight(self.order[bottom], field(0, first), field(1, second));
                std::array::from_fn(weigh)
            });
            self.distances[bottom + 1] = weights.collect();
        }
    }

    /// Returns the weights of up to two pictures for a plane and by how many
    /// bits they are shifted, or none if they are the usual ones.
    pub fn weights(&self, indexes: [i8; 2], plane: usize) -> Option<(u32, [Weight; 2])> {
        let is_both = indexes[0] >= 0 && indexes[1] >= 0;
        let in_field = self.is_adaptive && self.is_field;
        if let Some(weighting) = &self.header.weighting {
            let shift = weighting.shifts[usize::from(plane > 0)];
            let usual = (1 << shift, 0);
            let own = [0, 1].map(|list: usize| {
                if indexes[list] < 0 {
                    return usual;
                }
                let at = indexes[list] as usize >> u32::from(in_field);
                weighting.weights[list]
                    .get(at)
                    .map_or(usual, |weights| weights[plane])
            });
            return (own != [usual; 2]).then_some((shift, own));
        }
        if !is_both || self.distances[0].is_empty() {
            return None;
        }
        let table = if in_field { 1 + (self.y & 1) } else { 0 };
        let row = self.distances[table].get(indexes[0] as usize)?;
        let weight = row[indexes[1] as usize & 31];
        (weight != 32).then_some((5, [(64 - weight, 0), (weight, 0)]))
    }

    /// Returns how many levels the blocks left of and above one have, or none
    /// if they cannot be used.
    #[inline(always)]
    pub fn counts(&self, plane: usize, x: usize, y: usize) -> [Option<u8>; 2] {
        let is_whole = self.is_whole(plane) || self.sequence.is_separate;
        let rows = self.sequence.color_size().1 / 4;
        let own = &self.block.counts[plane];
        let last = if is_whole { 3 } else { 1 };
        let other = |spot: Spot, x: usize| {
            self.other(spot.at)
                .filter(|other| !self.is_hidden(other))
                .map(|other| other.counts[plane][usize::from(spot.row) * 4 + x])
        };
        let left = if x > 0 {
            Some(own[y * 4 + x - 1])
        } else if is_whole || rows == 4 {
            other(self.near.left[y], last)
        } else {
            let spot = self.near.left[y * 2];
            other(
                Spot {
                    row: spot.row >> 1,
                    ..spot
                },
                last,
            )
        };
        let above = if y > 0 {
            Some(own[y * 4 - 4 + x])
        } else {
            let row = if is_whole { 3 } else { rows as u8 - 1 };
            other(
                Spot {
                    at: self.near.above,
                    row,
                },
                x,
            )
        };
        [left, above]
    }

    /// Returns whether the levels of a macroblock must not matter because it is
    /// predicted from other pictures and may be missing.
    fn is_hidden(&self, other: &Macroblock) -> bool {
        self.is_split && self.set.is_constrained && self.block.is_intra() && !other.is_intra()
    }

    /// Reads whether a block has levels. `around` tells it for those beside.
    #[inline(always)]
    pub fn read_coded(&mut self, kind: Block, around: [bool; 2]) -> bool {
        let context = usize::from(around[0]) + 2 * usize::from(around[1]);
        self.cabac
            .bit(&mut self.states[(kind.coded() + context) & 1023])
    }
}

impl Cells {
    /// Cells of which nothing is known.
    const NEW: Cells = Cells {
        indexes: [-2; 40],
        motion: [[0; 2]; 40],
        steps: [[0; 2]; 40],
        is_later: [false; 40],
        corners: [(-2, [0; 2]); 4],
    };
}

/// Returns the quantizer of a colour, given how much it differs and how much
/// lower it may be.
pub fn color_quantizer(quantizer: i32, offset: i32, more: i32) -> i32 {
    match (quantizer + offset).clamp(-more, 51) {
        own @ 0.. => i32::from(COLOR_QUANTIZER[own as usize]),
        own => own,
    }
}

/// Returns by how much motion over a distance is scaled, or nothing if there is
/// no distance.
pub fn distance(current: i32, first: i32, second: i32) -> Option<i32> {
    let all = second.wrapping_sub(first).clamp(-128, 127);
    if all == 0 {
        return None;
    }
    let part = current.wrapping_sub(first).clamp(-128, 127);
    let inverse = (16384 + (all / 2).abs()) / all;
    Some(((part * inverse + 32) >> 6).clamp(-1024, 1023))
}

/// Returns the group of each macroblock of a picture, if there are several.
fn groups_of(groups: &Groups, sequence: &Sequence, header: &Header) -> Option<Vec<u8>> {
    let width = sequence.width;
    let units = if sequence.is_progressive {
        sequence.height
    } else {
        sequence.height / 2
    };
    let map = groups.map(width, units, header.cycle)?;
    if sequence.is_progressive || header.part.is_field() {
        return Some(map);
    }
    let count = width * sequence.height;
    let unit = |at: u32| match sequence.is_adaptive {
        true => at / 2,
        false => at / (2 * width) * width + at % width,
    };
    Some((0..count).map(|at| map[unit(at) as usize]).collect())
}
