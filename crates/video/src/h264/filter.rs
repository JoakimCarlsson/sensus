//! The smoothing of edges between blocks.

use std::ops::Range;

use super::header::Part;
use super::picture::{Macroblock, Map, Motion, Pixel, SliceNote, field_name};
use super::sets::Sequence;
use super::slice::Canvas;
use super::tables::{ALPHA, BETA, CLIP};
use super::wide::{self, Edge, fetch, has_wide};
use crate::Layout;

/// Smooths the edges of a picture.
pub struct Filter<'a, P> {
    /// How the sequence is coded.
    pub sequence: &'a Sequence,
    /// The samples.
    pub canvas: &'a mut Canvas<P>,
    /// What is known about the macroblocks.
    pub map: &'a Map,
    /// The slices.
    pub notes: &'a [SliceNote],
    /// Which part of a frame the picture is.
    pub part: Part,
    /// Whether pairs of macroblocks chose between frame and field.
    pub is_adaptive: bool,
    /// The first plane.
    pub plane: usize,
}

/// What decides how the edges of a macroblock are smoothed.
#[derive(Clone, Copy)]
struct Sides<'a> {
    /// The macroblock.
    block: &'a Macroblock,
    /// Its motion for both lists.
    motion: [&'a [Motion; 16]; 2],
    /// The pictures its quarters are predicted from, for both lists.
    names: [[u32; 4]; 2],
    /// Whether its edges are smoothed as if it was predicted from the picture
    /// itself.
    is_intra: bool,
}

/// How strongly each quarter of an edge is smoothed: not at all, by up to one of
/// three limits, or without a limit.
type Strengths = [u8; 4];

/// Where an edge is.
#[derive(Clone, Copy)]
struct Line {
    /// The first sample behind it.
    at: usize,
    /// How many samples lie between the starts of two rows.
    step: usize,
    /// Whether it goes down rather than to the right.
    is_down: bool,
}

/// Stands for no picture.
const NOTHING: u32 = u32::MAX;

/// Returns whether two blocks move so differently that the edge between them
/// is smoothed. `most` is the difference down that is too large.
#[inline(always)]
fn differs(p: (&Sides, usize), q: (&Sides, usize), most: u16) -> bool {
    let look = |(sides, at): (&Sides, usize)| {
        let quarter = at / 8 * 2 + at % 4 / 2;
        let names = [sides.names[0][quarter], sides.names[1][quarter]];
        (names, [sides.motion[0][at], sides.motion[1][at]])
    };
    let ((names, motion), (other_names, other_motion)) = (look(p), look(q));
    let is_far = |list: usize, other: usize| {
        let (a, b) = (motion[list], other_motion[other]);
        names[list] != NOTHING && (a[0].abs_diff(b[0]) >= 4 || a[1].abs_diff(b[1]) >= most)
    };
    let is_straight = names == other_names;
    let is_crossed = names[0] == other_names[1] && names[1] == other_names[0];
    match (is_straight, is_crossed) {
        (false, false) => true,
        (true, false) => is_far(0, 0) || is_far(1, 1),
        (false, true) => is_far(0, 1) || is_far(1, 0),
        (true, true) => (is_far(0, 0) || is_far(1, 1)) && (is_far(0, 1) || is_far(1, 0)),
    }
}

/// Returns how strongly the edge between two macroblocks is smoothed that are
/// not predicted from the picture itself. `places` tells which blocks meet at
/// each quarter of it.
#[inline(always)]
fn strengths_of(
    p: &Sides,
    q: &Sides,
    most: u16,
    places: impl Fn(usize) -> (usize, usize),
) -> Strengths {
    let strength = |i: usize| {
        let (a, b) = places(i);
        match p.block.coded >> a & 1 | q.block.coded >> b & 1 {
            0 => u8::from(differs((p, a), (q, b), most)),
            _ => 2,
        }
    };
    let is_even = p.block.coded | q.block.coded == 0 && p.block.detail | q.block.detail == 0;
    if is_even {
        [strength(0); 4]
    } else {
        std::array::from_fn(strength)
    }
}

impl<'a, P: Pixel> Filter<'a, P> {
    /// Smooths the edges of all macroblocks.
    pub fn run(&mut self) {
        let (width, height) = (self.sequence.width as usize, self.sequence.height as usize);
        if self.notes.iter().all(|note| note.filter == 1) {
            return;
        }
        let rows = match self.part {
            Part::Frame => (0..height).step_by(1),
            Part::Top => (0..height).step_by(2),
            Part::Bottom => (1..height).step_by(2),
        };
        if self.is_adaptive {
            for pair in 0..height / 2 {
                for x in 0..width {
                    self.smooth_block(x, pair * 2);
                    self.smooth_block(x, pair * 2 + 1);
                }
            }
            return;
        }
        for y in rows {
            for x in 0..width {
                self.smooth_block(x, y);
            }
        }
    }

    /// Smooths the edges of the macroblocks of some rows, of which those to the
    /// left and above belong to them. The rows must be those of a frame.
    pub fn smooth_rows(&mut self, rows: Range<usize>) {
        for y in rows {
            for x in 0..self.sequence.width as usize {
                self.smooth_block(x, y);
            }
        }
    }

    /// Returns what decides how a macroblock is smoothed, or nothing if it was
    /// not decoded.
    #[inline(always)]
    fn sides(&self, at: usize) -> Option<Sides<'a>> {
        let block = self.map.blocks.get(at)?;
        let note = self.notes.get(usize::from(block.slice).checked_sub(1)?)?;
        let is_intra = block.is_intra() || note.kind.is_switching();
        let mut names = [[NOTHING; 4]; 2];
        if !is_intra {
            let in_field = self.is_adaptive && block.is_field;
            for ((names, indexes), known) in
                names.iter_mut().zip(&self.map.indexes[at]).zip(&note.names)
            {
                for (name, &index) in names.iter_mut().zip(indexes) {
                    if index >= 0 {
                        let index = index as usize;
                        *name = match in_field {
                            true => field_name(known[index / 2], index, false),
                            false => known[index & 31],
                        };
                    }
                }
            }
        }
        Some(Sides {
            block,
            motion: [&self.map.motion[0][at], &self.map.motion[1][at]],
            names,
            is_intra,
        })
    }

    /// Returns where a macroblock starts in a plane, and its size there.
    #[inline(always)]
    fn place(&self, plane: usize, x: usize, y: usize, is_field: bool) -> (Line, usize, usize) {
        let stride = self.canvas.strides[plane];
        let (wide, high) = match plane == self.plane {
            true => (16, 16),
            false => self.sequence.color_size(),
        };
        let line = match is_field {
            true => Line {
                at: (y / 2 * 2 * high + (y & 1)) * stride + x * wide,
                step: 2 * stride,
                is_down: true,
            },
            false => Line {
                at: y * high * stride + x * wide,
                step: stride,
                is_down: true,
            },
        };
        (line, wide, high)
    }

    /// Smooths the edges of a macroblock.
    fn smooth_block(&mut self, x: usize, y: usize) {
        let width = self.sequence.width as usize;
        let at = y * width + x;
        let Some(own) = self.sides(at) else {
            return;
        };
        let slice = own.block.slice;
        let note = &self.notes[usize::from(slice) - 1];
        if note.filter == 1 {
            return;
        }
        let is_field = own.block.is_field;
        for plane in self.planes() {
            let (line, _, high) = self.place(plane, x, y, is_field);
            let rows = (x & 3) * high / 4;
            fetch(
                &self.canvas.planes[plane],
                line.at + rows * line.step + 64,
                line.step,
            );
        }
        let is_open = |other: &Sides| note.filter == 0 || other.block.slice == slice;
        let most = if is_field { 2 } else { 4 };
        if x > 0
            && let Some(left) = self.sides(at - 1).filter(is_open)
        {
            if self.is_adaptive && left.block.is_field != is_field {
                self.smooth_mixed_left(&own, x, y);
            } else {
                let strengths = match own.is_intra || left.is_intra {
                    true => [4; 4],
                    false => strengths_of(&left, &own, most, |i| (i * 4 + 3, i * 4)),
                };
                self.smooth(&own, &left, (x, y), 0, true, strengths);
            }
        }
        let internal = self.internal(&own, most);
        if let Some(internal) = &internal {
            for (edge, &strengths) in (1..).zip(&internal[0]) {
                self.smooth(&own, &own, (x, y), edge, true, strengths);
            }
        }
        self.smooth_above(&own, x, y, is_open, most);
        if let Some(internal) = &internal {
            for (edge, &strengths) in (1..).zip(&internal[1]) {
                self.smooth(&own, &own, (x, y), edge, false, strengths);
            }
        }
    }

    /// Returns how strongly the edges within a macroblock are smoothed, first
    /// those that go down and then those that go to the right.
    #[inline(always)]
    fn internal(&self, own: &Sides, most: u16) -> Option<[[Strengths; 3]; 2]> {
        if own.is_intra {
            return Some([[[3; 4]; 3]; 2]);
        }
        let block = own.block;
        if block.coded == 0 && block.detail == 0 {
            return None;
        }
        let mut all = [[[0; 4]; 3]; 2];
        for (direction, edges) in all.iter_mut().enumerate() {
            let (across, along) = if direction == 0 { (1, 4) } else { (4, 1) };
            for (edge, strengths) in (1..).zip(edges) {
                for (i, strength) in strengths.iter_mut().enumerate() {
                    let q = edge * across + i * along;
                    let p = q - across;
                    *strength = match block.coded >> p & 1 | block.coded >> q & 1 {
                        0 if block.detail == 0 || block.detail == 1 && edge != 2 => 0,
                        0 => u8::from(differs((own, p), (own, q), most)),
                        _ => 2,
                    };
                }
            }
        }
        Some(all)
    }

    /// Smooths the edge above a macroblock.
    #[inline(always)]
    fn smooth_above(
        &mut self,
        own: &Sides,
        x: usize,
        y: usize,
        is_open: impl Fn(&Sides) -> bool,
        most: u16,
    ) {
        let width = self.sequence.width as usize;
        let at = y * width + x;
        let is_field = own.block.is_field;
        let mut up = if is_field && !self.is_adaptive { 2 } else { 1 };
        if self.is_adaptive && (is_field || y & 1 == 0) {
            let Some(first) = (y & !1).checked_sub(2).map(|y| y * width + x) else {
                return;
            };
            let is_other_field = self.map.blocks[first].is_field;
            if !is_field && is_other_field {
                for half in 0..2 {
                    if let Some(above) = self.sides(first + half * width).filter(&is_open) {
                        let strengths = mixed_strengths(own, &above);
                        self.smooth_half(own, &above, (x, y), half, strengths);
                    }
                }
                return;
            }
            up = match is_field && is_other_field {
                true => 2,
                false => 1 + (y & 1),
            };
        }
        let Some(above) = at.checked_sub(up * width).and_then(|at| self.sides(at)) else {
            return;
        };
        if !is_open(&above) {
            return;
        }
        let strengths = if own.block.is_field != above.block.is_field {
            mixed_strengths(own, &above)
        } else if own.is_intra || above.is_intra {
            [if is_field { 3 } else { 4 }; 4]
        } else {
            strengths_of(&above, own, most, |i| (i + 12, i))
        };
        self.smooth(own, &above, (x, y), 0, false, strengths);
    }

    /// Smooths the edge above every other row of a macroblock with the rows of a
    /// frame, where those above are of fields.
    fn smooth_half(
        &mut self,
        own: &Sides,
        above: &Sides,
        (x, y): (usize, usize),
        half: usize,
        strengths: Strengths,
    ) {
        for plane in self.planes() {
            let (mut line, wide, _) = self.place(plane, x, y, false);
            line.at += half * line.step;
            line.step *= 2;
            line.is_down = false;
            let quantizer = self.quantizer(own, above, plane);
            self.smooth_plane(plane, line, wide, strengths, quantizer, own);
        }
    }

    /// Smooths the edge to the left of a macroblock where only one of both has
    /// the rows of a field.
    fn smooth_mixed_left(&mut self, own: &Sides, x: usize, y: usize) {
        let width = self.sequence.width as usize;
        let first = (y & !1) * width + x - 1;
        let half = y & 1;
        let (Some(upper), Some(lower)) = (self.sides(first), self.sides(first + width)) else {
            return;
        };
        for plane in self.planes() {
            let (line, _, high) = self.place(plane, x, y, own.block.is_field);
            for row in 0..high {
                let (is_lower, other_row) = match own.block.is_field {
                    true => ((2 * row + half) / high, (2 * row + half) % high),
                    false => ((half * high + row) % 2, (half * high + row) / 2),
                };
                let left = if is_lower == 1 { &lower } else { &upper };
                let (p, q) = (other_row * 4 / high * 4 + 3, row * 4 / high * 4);
                let is_coded = left.block.coded >> p & 1 | own.block.coded >> q & 1 != 0;
                let strength = match own.is_intra || left.is_intra {
                    true => 4,
                    false => 1 + u8::from(is_coded),
                };
                let quantizer = self.quantizer(own, left, plane);
                let line = Line {
                    at: line.at + row * line.step,
                    ..line
                };
                self.smooth_plane(plane, line, 1, [strength; 4], quantizer, own);
            }
        }
    }

    /// Returns the planes that are smoothed.
    fn planes(&self) -> std::ops::Range<usize> {
        match self.sequence.chroma {
            Layout::Gray => self.plane..self.plane + 1,
            _ => 0..3,
        }
    }

    /// Returns the mean quantizer of two macroblocks for a plane.
    #[inline(always)]
    fn quantizer(&self, own: &Sides, other: &Sides, plane: usize) -> i32 {
        let of = |sides: &Sides| match plane == self.plane {
            true => i32::from(sides.block.quantizer),
            false => i32::from(sides.block.color_quantizers[plane - 1]),
        };
        (of(own) + of(other) + 1) >> 1
    }

    /// Smooths an edge of a macroblock in all planes. `edge` counts the blocks
    /// of four by four before it.
    #[inline(always)]
    fn smooth(
        &mut self,
        own: &Sides,
        other: &Sides,
        (x, y): (usize, usize),
        edge: usize,
        is_down: bool,
        strengths: Strengths,
    ) {
        if strengths == [0; 4] {
            return;
        }
        let is_wide = own.block.is_wide && edge & 1 == 1;
        for plane in self.planes() {
            let (mut line, wide, high) = self.place(plane, x, y, own.block.is_field);
            let (size, length) = if is_down { (wide, high) } else { (high, wide) };
            let mut place = edge * 4;
            if size == 16 {
                if is_wide && wide == 16 {
                    continue;
                }
            } else {
                if edge & 1 == 1 {
                    continue;
                }
                place = edge * 2;
            }
            line.is_down = is_down;
            line.at += if is_down { place } else { place * line.step };
            let quantizer = self.quantizer(own, other, plane);
            self.smooth_plane(plane, line, length, strengths, quantizer, own);
        }
    }

    /// Smooths `length` samples along an edge in a plane.
    #[inline(always)]
    fn smooth_plane(
        &mut self,
        plane: usize,
        line: Line,
        length: usize,
        strengths: Strengths,
        quantizer: i32,
        own: &Sides,
    ) {
        let note = &self.notes[usize::from(own.block.slice) - 1];
        let [first, second] = note
            .filter_offsets
            .map(|by| (quantizer + by).clamp(0, 51) as usize);
        let (alpha, beta) = (ALPHA[first], BETA[second]);
        if alpha == 0 || beta == 0 {
            return;
        }
        let limits = (strengths[0] < 4).then(|| {
            strengths.map(|strength| match strength {
                0 => -1,
                _ => CLIP[usize::from(strength) - 1][first] as i8,
            })
        });
        let is_color = plane != self.plane && self.sequence.chroma != Layout::Full;
        let edge = Edge {
            alpha,
            beta,
            limits,
        };
        let samples = &mut self.canvas.planes[plane][..];
        if length >= 8
            && has_wide()
            && let Some(samples) = P::bytes_mut(samples)
        {
            let Line { at, step, is_down } = line;
            match (is_color, is_down) {
                (false, true) => wide::smooth_along(samples, at, step, edge),
                (false, false) => wide::smooth_across(samples, at, step, edge),
                (true, false) => wide::smooth_color_across(samples, at, step, edge),
                (true, true) if length == 8 => wide::smooth_color_along(samples, at, step, edge),
                (true, true) => {
                    let half = |from: usize| Edge {
                        limits: limits.map(|limits| {
                            [
                                limits[from],
                                limits[from],
                                limits[from + 1],
                                limits[from + 1],
                            ]
                        }),
                        ..edge
                    };
                    wide::smooth_color_along(samples, at, step, half(0));
                    wide::smooth_color_along(samples, at + 8 * step, step, half(2));
                }
            }
            return;
        }
        let depth = match plane == self.plane {
            true => self.sequence.depth,
            false => self.sequence.color_depth,
        };
        smooth_plain(samples, line, length, edge, is_color, u32::from(depth) - 8);
    }
}

/// Returns how strongly the edge above a macroblock is smoothed where only one
/// of both has the rows of a field.
fn mixed_strengths(own: &Sides, above: &Sides) -> Strengths {
    if own.is_intra || above.is_intra {
        return [3; 4];
    }
    std::array::from_fn(|i| {
        1 + u8::from(above.block.coded >> (i + 12) & 1 | own.block.coded >> i & 1 != 0)
    })
}

/// Sets a sample.
#[inline(always)]
fn set<P: Pixel>(samples: &mut [P], at: usize, value: i32) {
    samples[at] = P::narrow(value);
}

/// Smooths `length` samples along an edge one by one. `shift` is how many bits
/// more than eight they have.
fn smooth_plain<P: Pixel>(
    samples: &mut [P],
    line: Line,
    length: usize,
    edge: Edge,
    is_color: bool,
    shift: u32,
) {
    let (back, next) = if line.is_down {
        (1, line.step)
    } else {
        (line.step, 1)
    };
    let (alpha, beta) = (
        i32::from(edge.alpha) << shift,
        i32::from(edge.beta) << shift,
    );
    let most = (256 << shift) - 1;
    for along in 0..length {
        let limit = edge
            .limits
            .map(|limits| i32::from(limits[along * 4 / length]));
        if limit == Some(-1) {
            continue;
        }
        let at = line.at + along * next;
        let p = |i: usize| at - (i + 1) * back;
        let q = |i: usize| at + i * back;
        let [p0, p1, q0, q1] = [p(0), p(1), q(0), q(1)].map(|at| samples[at].wide());
        if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
            continue;
        }
        if is_color {
            match limit {
                Some(limit) => {
                    let limit = (limit << shift) + 1;
                    let step = (((q0 - p0) * 4 + (p1 - q1) + 4) >> 3).clamp(-limit, limit);
                    set(samples, p(0), (p0 + step).clamp(0, most));
                    set(samples, q(0), (q0 - step).clamp(0, most));
                }
                None => {
                    set(samples, p(0), (2 * p1 + p0 + q1 + 2) >> 2);
                    set(samples, q(0), (2 * q1 + q0 + p1 + 2) >> 2);
                }
            }
            continue;
        }
        let [p2, q2] = [p(2), q(2)].map(|at| samples[at].wide());
        let (has_p, has_q) = ((p2 - p0).abs() < beta, (q2 - q0).abs() < beta);
        let Some(limit) = limit else {
            let [p3, q3] = [p(3), q(3)].map(|at| samples[at].wide());
            let is_flat = (p0 - q0).abs() < (alpha >> 2) + 2;
            let mut side =
                |place: &dyn Fn(usize) -> usize, is_long: bool, own: [i32; 4], o: [i32; 2]| {
                    let [n0, n1, n2, n3] = own;
                    if is_long {
                        let values = [
                            (n2 + 2 * n1 + 2 * n0 + 2 * o[0] + o[1] + 4) >> 3,
                            (n2 + n1 + n0 + o[0] + 2) >> 2,
                            (2 * n3 + 3 * n2 + n1 + n0 + o[0] + 4) >> 3,
                        ];
                        for (i, value) in values.into_iter().enumerate() {
                            samples[place(i)] = P::narrow(value);
                        }
                    } else {
                        samples[place(0)] = P::narrow((2 * n1 + n0 + o[1] + 2) >> 2);
                    }
                };
            side(&p, is_flat && has_p, [p0, p1, p2, p3], [q0, q1]);
            side(&q, is_flat && has_q, [q0, q1, q2, q3], [p0, p1]);
            continue;
        };
        let limit = limit << shift;
        let whole = limit + i32::from(has_p) + i32::from(has_q);
        let step = (((q0 - p0) * 4 + (p1 - q1) + 4) >> 3).clamp(-whole, whole);
        let mean = (p0 + q0 + 1) >> 1;
        if has_p {
            set(
                samples,
                p(1),
                p1 + ((p2 + mean - 2 * p1) >> 1).clamp(-limit, limit),
            );
        }
        if has_q {
            set(
                samples,
                q(1),
                q1 + ((q2 + mean - 2 * q1) >> 1).clamp(-limit, limit),
            );
        }
        set(samples, p(0), (p0 + step).clamp(0, most));
        set(samples, q(0), (q0 - step).clamp(0, most));
    }
}
