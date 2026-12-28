//! Predicts squares from other pictures, also from such of another size.

use super::motion::{Blend, MOST_SIDE, SLACK, Source, Target, Weights};
use super::sample::Sample;

/// How many samples there are in a row of the room for copies of samples.
const ROOM_STRIDE: usize = 160;
/// The most rows of a square and those around it, when the other picture is
/// twice as high.
const ROOM_ROWS: usize = 2 * MOST_SIDE + 8;
/// The room for copies of samples.
pub(crate) const ROOM: usize = ROOM_STRIDE * ROOM_ROWS + SLACK;

/// A square of samples.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Square {
    /// Its first column.
    pub x: usize,
    /// Its first row.
    pub y: usize,
    /// Samples in a row.
    pub width: usize,
    /// Rows.
    pub height: usize,
}

/// A plane of another picture.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layer<'f, P> {
    /// The samples.
    pub samples: &'f [P],
    /// How many lie between two rows.
    pub stride: usize,
    /// Samples in a row that count.
    pub width: usize,
    /// Rows that count.
    pub height: usize,
}

/// Another picture.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reference<'f, P> {
    /// Its planes.
    pub layers: [Layer<'f, P>; 3],
    /// How large it is, in 16384ths of the picture that is predicted, if it
    /// has another size.
    pub scale: Option<(i64, i64)>,
    /// The largest sample.
    pub most: i32,
}

/// Returns the weights for sixteenths of the way to the next sample.
fn weights(filter: &[Weights; 16], part: i32) -> Option<&Weights> {
    let part = (part & 15) as usize;
    (part > 0).then(|| &filter[part])
}

impl<P: Sample> Layer<'_, P> {
    /// Copies rows, of which samples may lie outside of the plane. Those are
    /// like the closest one inside.
    fn copy(&self, (x, y): (i32, i32), (width, height): (usize, usize), room: &mut [P]) {
        let before = (-x).clamp(0, width as i32) as usize;
        let from = x.clamp(0, self.width as i32 - 1) as usize;
        let count = (self.width - from).min(width - before.min(width));
        for (row, place) in room.chunks_mut(ROOM_STRIDE).take(height).enumerate() {
            let row = (y + row as i32).clamp(0, self.height as i32 - 1) as usize;
            let own = &self.samples[row * self.stride..][..self.width];
            let place = &mut place[..width];
            place[..before].fill(own[0]);
            place[before..before + count].copy_from_slice(&own[from..from + count]);
            place[before + count..].fill(own[self.width - 1]);
        }
    }
}

impl<P: Sample> Reference<'_, P> {
    /// Predicts a square of a plane. The vector counts sixteenths of samples.
    #[allow(clippy::too_many_arguments)]
    pub fn predict(
        &self,
        plane: usize,
        halves: (bool, bool),
        square: Square,
        vector: (i32, i32),
        filter: &[Weights; 16],
        is_mean: bool,
        room: &mut [P],
        to: Target<'_, P>,
    ) {
        if let Some(scale) = self.scale {
            let step = ((scale.0 * 16) >> 14, (scale.1 * 16) >> 14);
            let start = |at: usize, vector: i32, is_half: bool, scale: i64| {
                let base = (at as i64 * scale) >> 14;
                let part = (((at as i64) << u32::from(is_half)) * 16 * scale) >> 14 & 15;
                let start = (base << 4) + ((i64::from(vector) * scale) >> 14) + part;
                start as i32
            };
            let place = (
                start(square.x, vector.0, halves.0, scale.0),
                start(square.y, vector.1, halves.1, scale.1),
            );
            let step = (step.0 as usize, step.1 as usize);
            return self.predict_scaled(plane, square, (place, step), filter, is_mean, room, to);
        }
        let layer = &self.layers[plane];
        let (across, down) = (weights(filter, vector.0), weights(filter, vector.1));
        let (left, right) = if across.is_some() { (3, 4) } else { (0, 0) };
        let (above, below) = if down.is_some() { (3, 4) } else { (0, 0) };
        let x = square.x as i32 + (vector.0 >> 4) - left;
        let y = square.y as i32 + (vector.1 >> 4) - above;
        let width = square.width + (left + right) as usize;
        let height = square.height + (above + below) as usize;
        let is_inside = x >= 0
            && y >= 0
            && x as usize + width <= layer.width
            && y as usize + height <= layer.height;
        let from = if is_inside {
            Source {
                samples: layer.samples,
                at: (y + above) as usize * layer.stride + (x + left) as usize,
                stride: layer.stride,
            }
        } else {
            layer.copy((x, y), (width, height), room);
            Source {
                samples: room,
                at: above as usize * ROOM_STRIDE + left as usize,
                stride: ROOM_STRIDE,
            }
        };
        let how = Blend {
            width: square.width,
            height: square.height,
            across,
            down,
            is_mean,
            most: self.most,
        };
        P::blend(from, to, how);
    }

    /// Predicts a square from a picture of another size. `place` and `step`
    /// count sixteenths of samples of that.
    #[allow(clippy::too_many_arguments)]
    fn predict_scaled(
        &self,
        plane: usize,
        square: Square,
        (place, step): ((i32, i32), (usize, usize)),
        filter: &[Weights; 16],
        is_mean: bool,
        room: &mut [P],
        to: Target<'_, P>,
    ) {
        let (part_x, part_y) = ((place.0 & 15) as usize, (place.1 & 15) as usize);
        let width = ((part_x + (square.width - 1) * step.0) >> 4) + 8;
        let height = ((part_y + (square.height - 1) * step.1) >> 4) + 8;
        let start = ((place.0 >> 4) - 3, (place.1 >> 4) - 3);
        self.layers[plane].copy(start, (width, height), room);
        let mut middle = [[P::default(); MOST_SIDE]; ROOM_ROWS];
        let mix = |own: [P; 8], part: usize| {
            let own = own.into_iter().zip(&filter[part & 15]);
            let sum: i32 = own
                .map(|(own, weight)| own.into() * i32::from(*weight))
                .sum();
            P::cut((sum + 64) >> 7, self.most)
        };
        for (row, own) in middle[..height].iter_mut().zip(room.chunks(ROOM_STRIDE)) {
            for (x, place) in row[..square.width].iter_mut().enumerate() {
                let at = part_x + x * step.0;
                *place = mix(std::array::from_fn(|near| own[(at >> 4) + near]), at);
            }
        }
        for y in 0..square.height {
            let at = part_y + y * step.1;
            let rows = &middle[at >> 4..][..8];
            let places = &mut to.samples[to.at + y * to.stride..][..square.width];
            for (x, place) in places.iter_mut().enumerate() {
                let own = mix(std::array::from_fn(|near| rows[near][x]), at);
                *place = if is_mean {
                    P::cut(((*place).into() + own.into() + 1) >> 1, self.most)
                } else {
                    own
                };
            }
        }
    }
}
