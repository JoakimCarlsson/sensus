//! Puts the prediction of blocks from other frames together.

use super::block::{Cell, ITSELF, SAME_SCALE, is_global};
use super::inter::{self, Mix, Pixels, Rounding, Source, Wanted, Warp};
use super::intra::{MEAN, SMOOTH, Way};
use super::mask;
use super::modes::{Blend, Block, Edges, Neighbours};
use super::paint::{Painter, Spot};
use super::shape::Shape;

/// A part of a plane that is predicted at once.
#[derive(Clone, Copy, Debug)]
struct Part {
    /// The plane.
    plane: usize,
    /// The place of the first pixel.
    place: [usize; 2],
    /// The size.
    size: [usize; 2],
}

/// Returns where a block of another frame starts in 1024ths of a pixel, half
/// a 16th added, given its place in 16ths and how much larger that frame is.
fn scaled_start(place: i64, scale: i64) -> i32 {
    let base = (place + 8) * scale - (8 << 14);
    let half = 128;
    let start = if base < 0 {
        -((half - base) >> 8)
    } else {
        (base + half) >> 8
    };
    (start + 32) as i32
}

impl Painter<'_> {
    /// Predicts a block from pixels elsewhere.
    pub fn predict_inter(&mut self, own: &Block) {
        let count = if own.has_colours { 3 } else { 1 };
        for plane in 0..count {
            let shifts = self.frame.shifts(plane);
            let shape = own.shape().halved(shifts);
            let place = [(own.column >> shifts.0) * 4, (own.row >> shifts.1) * 4];
            let whole = Part {
                plane,
                place,
                size: [shape.width(), shape.height()],
            };
            if let Some(edges) = own.edges {
                let way = [MEAN, 1, 2, SMOOTH][edges.way];
                let spot = Spot {
                    plane: plane as u8,
                    place: place.map(|own| own as u16),
                    shape,
                };
                self.predict_intra(spot, Way::Usual(way, 0), Some(false), [false; 2]);
                self.predict_over(own, &edges, &whole);
            } else if !self.predict_small(own, &whole) {
                self.predict_part(own, &whole);
            }
            if matches!(own.neighbours, Neighbours::Overlap) {
                self.overlap(own, &whole);
            }
        }
    }

    /// Predicts colours that belong to several blocks of brightness, each
    /// with the motion of its block. Reports whether that is so.
    fn predict_small(&mut self, own: &Block, whole: &Part) -> bool {
        let shifts = self.frame.shifts(whole.plane);
        let shape = own.shape();
        let across = shape.columns() >> shifts.0 == 0;
        let down = shape.rows() >> shifts.1 == 0;
        if !across && !down {
            return false;
        }
        let columns = own.column - usize::from(across)..=own.column;
        let rows = own.row - usize::from(down)..=own.row;
        let mut all = rows
            .clone()
            .flat_map(|row| columns.clone().map(move |column| (row, column)));
        if all.any(|(row, column)| self.cell(column, row).references[0] <= ITSELF) {
            return false;
        }
        let size = [shape.width() >> shifts.0, shape.height() >> shifts.1];
        for (y, row) in rows.enumerate() {
            for (x, column) in columns.clone().enumerate() {
                let cell = *self.cell(column, row);
                let part = Part {
                    place: [whole.place[0] + x * size[0], whole.place[1] + y * size[1]],
                    size,
                    ..*whole
                };
                self.predict_from(&cell, 0, &part, None, false);
                self.write_one(&part);
            }
        }
        true
    }

    /// Writes a prediction that is not mixed.
    fn write_one(&mut self, part: &Part) {
        inter::write_one(
            self.room,
            self.frame.sequence.depth,
            part.place,
            part.size,
            &mut self.planes[part.plane],
        );
    }

    /// Returns how a block is warped for a reference, if it is.
    fn warp_of(&self, own: &Block, list: usize, size: [usize; 2]) -> Option<Warp> {
        let header = self.frame.header;
        if size[0] < 8 || size[1] < 8 || header.is_whole {
            return None;
        }
        if let Neighbours::Warp(Some(warp)) = own.neighbours {
            return Some(warp);
        }
        let reference = own.cell.references[list] as usize;
        let is_scaled = self.frame.references[reference]
            .as_ref()
            .is_some_and(|own| own.is_scaled());
        self.frame.warps[reference].filter(|_| is_global(own.cell.mode) && !is_scaled)
    }

    /// Predicts a part of a block from one or two references and writes it.
    fn predict_part(&mut self, own: &Block, part: &Part) {
        let is_pair = own.cell.is_pair();
        if !is_pair && self.warp_of(own, 0, part.size).is_none() && self.copy_whole(&own.cell, part)
        {
            return;
        }
        for list in 0..1 + usize::from(is_pair) {
            let warp = self.warp_of(own, list, part.size);
            self.predict_from(&own.cell, list, part, warp, is_pair);
        }
        if !is_pair {
            self.write_one(part);
            return;
        }
        let shape = own.shape();
        let shifts = self.frame.shifts(part.plane);
        let depth = self.frame.sequence.depth;
        let mix = match own.blend {
            Blend::Even => Mix::Even,
            Blend::Distance => Mix::Distance(self.weights(&own.cell)),
            Blend::Wedge(index, is_other) => {
                Mix::Mask(mask::wedge(shape, index, is_other), shape.width(), shifts)
            }
            Blend::Difference(is_inverse) => {
                if part.plane == 0 {
                    let count = part.size[0] * part.size[1];
                    inter::difference_mask(self.room, depth, is_inverse, count, self.mask);
                }
                Mix::Mask(self.mask, shape.width(), shifts)
            }
        };
        let out = &mut self.planes[part.plane];
        inter::write_two(self.room, mix, depth, part.place, part.size, out);
    }

    /// Returns how much two references count by how far their frames are away.
    fn weights(&self, cell: &Cell) -> [i32; 2] {
        const LIMITS: [[i32; 2]; 3] = [[2, 3], [2, 5], [2, 7]];
        const WEIGHTS: [[i32; 2]; 4] = [[9, 7], [11, 5], [12, 4], [13, 3]];
        let [one, two] = cell
            .references
            .map(|own| self.frame.distances[own as usize].abs().min(31));
        let is_second_near = usize::from(two <= one);
        let is_enough = |limits: &[i32; 2]| {
            let near = two * limits[is_second_near];
            let far = one * limits[1 - is_second_near];
            if is_second_near == 1 {
                near > far
            } else {
                near < far
            }
        };
        let at = if one == 0 || two == 0 {
            3
        } else {
            LIMITS.iter().position(is_enough).unwrap_or(3)
        };
        [WEIGHTS[at][is_second_near], WEIGHTS[at][1 - is_second_near]]
    }

    /// Mixes a prediction with that from the edges, which is there already.
    fn predict_over(&mut self, own: &Block, edges: &Edges, part: &Part) {
        let warp = self.warp_of(own, 0, part.size);
        self.predict_from(&own.cell, 0, part, warp, false);
        let [width, height] = part.size;
        let depth = self.frame.sequence.depth;
        let out = &mut self.planes[part.plane];
        let mask = match edges.wedge {
            Some(index) => (
                mask::wedge(own.shape(), index, false),
                own.shape().width(),
                self.frame.shifts(part.plane),
            ),
            None => {
                mask::fade(edges.way, width, height, self.mask);
                (&self.mask[..], width, (0, 0))
            }
        };
        inter::write_over(self.room, mask, depth, part.place, part.size, out);
    }

    /// Mixes a block with what is predicted with the motion of neighbours,
    /// near these.
    fn overlap(&mut self, own: &Block, whole: &Part) {
        let shifts = self.frame.shifts(whole.plane);
        let shape = own.shape();
        let [width, height] = whole.size;
        let is_large = |shape: Shape| shape.least() >= 1 || shape.most() >= 2;
        if own.above.is_some() && is_large(shape.halved(shifts)) {
            let end = self.frame.columns.min(own.column + shape.columns());
            let most = usize::from(shape.across).min(4);
            let mut column = own.column;
            let mut count = 0;
            while count < most && column < end {
                let cell = *self.cell(column | 1, own.row - 1);
                let step = cell.shape.columns().clamp(2, 16);
                if cell.references[0] > ITSELF {
                    count += 1;
                    let part = Part {
                        plane: whole.plane,
                        place: [(column * 4) >> shifts.0, whole.place[1]],
                        size: [
                            width.min((step * 4) >> shifts.0),
                            (height / 2).min(32 >> shifts.1),
                        ],
                    };
                    self.overlap_part(&cell, &part, false);
                }
                column += step;
            }
        }
        if own.left.is_some() {
            let end = self.frame.rows.min(own.row + shape.rows());
            let most = usize::from(shape.down).min(4);
            let mut row = own.row;
            let mut count = 0;
            while count < most && row < end {
                let cell = *self.cell(own.column - 1, row | 1);
                let step = cell.shape.rows().clamp(2, 16);
                if cell.references[0] > ITSELF {
                    count += 1;
                    let part = Part {
                        plane: whole.plane,
                        place: [whole.place[0], (row * 4) >> shifts.1],
                        size: [
                            (width / 2).min(32 >> shifts.0),
                            height.min((step * 4) >> shifts.1),
                        ],
                    };
                    self.overlap_part(&cell, &part, true);
                }
                row += step;
            }
        }
    }

    /// Mixes a part of a block with what is predicted with the motion of a
    /// neighbour.
    fn overlap_part(&mut self, cell: &Cell, part: &Part, is_left: bool) {
        self.predict_from(cell, 0, part, None, false);
        inter::write_overlap(
            self.room,
            is_left,
            self.frame.sequence.depth,
            part.place,
            part.size,
            &mut self.planes[part.plane],
        );
    }

    /// Returns what is predicted from where, given how much larger the reference
    /// is.
    fn wanted(
        &self,
        cell: &Cell,
        list: usize,
        part: &Part,
        scale: [i64; 2],
        rounding: Rounding,
    ) -> Wanted {
        let shifts = self.frame.shifts(part.plane);
        let motion = cell.motion[list];
        let start = |place: usize, motion: i16, shift: u32, scale: i64| {
            let place = 16 * place as i64 + ((2 * i64::from(motion)) >> shift);
            scaled_start(place, scale)
        };
        Wanted {
            start: [
                start(part.place[0], motion.right, shifts.0, scale[0]),
                start(part.place[1], motion.down, shifts.1, scale[1]),
            ],
            step: scale.map(|scale| ((scale + 8) >> 4) as i32),
            size: part.size,
            filters: cell.filters,
            rounding,
        }
    }

    /// Copies a part from another frame if it is there as it is wanted, and
    /// reports whether that is so.
    fn copy_whole(&mut self, cell: &Cell, part: &Part) -> bool {
        let frame = self.frame;
        let at = cell.references[0].max(0) as usize;
        let Some((reference, picture)) = frame.references[at].as_ref().zip(frame.pictures[at])
        else {
            return false;
        };
        let rounding = Rounding::new(frame.sequence.depth, false);
        let wanted = self.wanted(cell, 0, part, reference.scale, rounding);
        let pixels = (&*picture.planes[part.plane], picture.strides[part.plane]);
        let size = &reference.stored.size;
        let shifts = frame.shifts(part.plane);
        let limits = [
            size.full_width.div_ceil(1 << shifts.0) as usize,
            size.height.div_ceil(1 << shifts.1) as usize,
        ];
        inter::copy(
            &wanted,
            pixels,
            limits,
            part.place,
            &mut self.planes[part.plane],
        )
    }

    /// Predicts a part from one reference of a block and leaves the result in
    /// the room.
    fn predict_from(
        &mut self,
        cell: &Cell,
        list: usize,
        part: &Part,
        warp: Option<Warp>,
        is_pair: bool,
    ) {
        let frame = self.frame;
        let shifts = frame.shifts(part.plane);
        let rounding = Rounding::new(frame.sequence.depth, is_pair);
        let last = |length: usize, shift: u32| ((length + (1 << shift) - 1) >> shift) as i32 - 1;
        let at = cell.references[list].max(0) as usize;
        let reference = frame.references[at].as_ref().zip(frame.pictures[at]);
        let (source, scale) = match reference {
            Some((reference, picture)) => {
                let size = &reference.stored.size;
                let pixels =
                    Pixels::Frame(&picture.planes[part.plane], picture.strides[part.plane]);
                let last = [
                    last(size.full_width as usize, shifts.0),
                    last(size.height as usize, shifts.1),
                ];
                (Source { pixels, last }, reference.scale)
            }
            None => {
                let first = [
                    ((self.bounds.left * 4) >> shifts.0) as i32,
                    ((self.bounds.top * 4) >> shifts.1) as i32,
                ];
                let last = [
                    last(self.bounds.right * 4, shifts.0),
                    last(self.bounds.bottom * 4, shifts.1),
                ];
                let pixels = Pixels::Same(&self.planes[part.plane], first);
                (Source { pixels, last }, [SAME_SCALE; 2])
            }
        };
        if let Some(warp) = warp {
            let to = inter::Target {
                place: part.place,
                size: part.size,
                shifts,
                rounding,
            };
            inter::predict_warped(&warp, &source, &to, self.room, list);
            return;
        }
        let wanted = self.wanted(cell, list, part, scale, rounding);
        inter::predict(&wanted, &source, self.room, list);
    }
}
