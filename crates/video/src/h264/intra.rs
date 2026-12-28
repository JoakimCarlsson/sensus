//! Samples that are predicted from those around them.

use super::picture::Pixel;

/// Which samples around a block are known.
#[derive(Clone, Copy, Debug, Default)]
pub struct Around {
    /// Those to the left, for the upper and the lower half.
    pub left: [bool; 2],
    /// Those above.
    pub above: bool,
    /// That above and to the left.
    pub corner: bool,
    /// Those above and to the right.
    pub right: bool,
}

/// Repeats what is above.
pub const VERTICAL: u8 = 0;
/// Repeats what is to the left.
pub const HORIZONTAL: u8 = 1;
/// Takes the mean of what is around.
pub const MEAN: u8 = 2;
/// How many ways there are to predict small blocks.
pub const MODES: u8 = 9;

/// Predicts whole macroblocks from the slopes above and to the left.
pub const PLANE: u8 = 3;

/// A block of samples in a plane.
pub struct Block<'a, P> {
    /// The plane.
    pub plane: &'a mut [P],
    /// Where the block starts.
    pub at: usize,
    /// How many samples lie between the starts of two rows.
    pub step: usize,
    /// How many bits samples have.
    pub depth: u32,
}

impl<P: Pixel> Block<'_, P> {
    /// Returns a row.
    #[inline(always)]
    fn row<const WIDTH: usize>(&mut self, y: usize) -> &mut [P; WIDTH] {
        let from = self.at + y * self.step;
        (&mut self.plane[from..from + WIDTH])
            .try_into()
            .expect("the length is the same")
    }

    /// Returns the samples above from a place on, or the middle value.
    #[inline(always)]
    fn above<const WIDTH: usize>(&self, is_known: bool) -> [i32; WIDTH] {
        if !is_known {
            return [1 << (self.depth - 1); WIDTH];
        }
        let from = self.at - self.step;
        let row: &[P; WIDTH] = self.plane[from..from + WIDTH]
            .try_into()
            .expect("the length is the same");
        row.map(P::wide)
    }

    /// Returns the samples to the left, or the middle value.
    #[inline(always)]
    fn left<const HEIGHT: usize>(&self, is_known: bool) -> [i32; HEIGHT] {
        if !is_known {
            return [1 << (self.depth - 1); HEIGHT];
        }
        std::array::from_fn(|y| self.plane[self.at + y * self.step - 1].wide())
    }

    /// Returns the sample above and to the left, or the middle value.
    #[inline(always)]
    fn corner(&self, is_known: bool) -> i32 {
        match is_known {
            true => self.plane[self.at - self.step - 1].wide(),
            false => 1 << (self.depth - 1),
        }
    }

    /// Sets all samples.
    #[inline(always)]
    fn fill<const WIDTH: usize>(&mut self, height: usize, value: i32) {
        for y in 0..height {
            *self.row::<WIDTH>(y) = [P::narrow(value); WIDTH];
        }
    }

    /// Predicts four by four samples.
    pub fn small(&mut self, mode: u8, around: Around) {
        let is_beside = around.left[0];
        if mode <= MEAN {
            self.simple::<4>(mode, around, self.above(around.above), self.left(is_beside));
            return;
        }
        let mut above = [0; 8];
        if around.right {
            above = self.above(around.above);
        } else {
            above[..4].copy_from_slice(&self.above::<4>(around.above));
            let last = above[3];
            above[4..].fill(last);
        }
        let left = self.left::<4>(is_beside);
        let corner = self.corner(around.corner);
        self.slanted::<4>(mode, &above, &left, corner);
    }

    /// Predicts eight by eight samples from smoothed ones.
    pub fn wide(&mut self, mode: u8, around: Around) {
        let is_beside = around.left[0];
        let mut above = [0; 16];
        if around.right {
            above = self.above(around.above);
        } else {
            above[..8].copy_from_slice(&self.above::<8>(around.above));
            let last = above[7];
            above[8..].fill(last);
        }
        let left = self.left::<8>(is_beside);
        let corner = self.corner(around.corner);
        let mean = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
        let mut smooth_above = [0; 16];
        let first = if around.corner { corner } else { above[0] };
        smooth_above[0] = mean(first, above[0], above[1]);
        for at in 1..15 {
            smooth_above[at] = mean(above[at - 1], above[at], above[at + 1]);
        }
        smooth_above[15] = mean(above[14], above[15], above[15]);
        let mut smooth_left = [0; 8];
        let first = if around.corner { corner } else { left[0] };
        smooth_left[0] = mean(first, left[0], left[1]);
        for at in 1..7 {
            smooth_left[at] = mean(left[at - 1], left[at], left[at + 1]);
        }
        smooth_left[7] = mean(left[6], left[7], left[7]);
        let smooth_corner = match (around.above, is_beside) {
            (true, true) => mean(above[0], corner, left[0]),
            (true, false) => mean(corner, corner, above[0]),
            (false, true) => mean(corner, corner, left[0]),
            (false, false) => corner,
        };
        if mode <= MEAN {
            let above = std::array::from_fn(|at| smooth_above[at]);
            self.simple::<8>(mode, around, above, smooth_left);
            return;
        }
        self.slanted::<8>(mode, &smooth_above, &smooth_left, smooth_corner);
    }

    /// Repeats samples above or to the left, or takes the mean of them.
    #[inline(always)]
    fn simple<const SIZE: usize>(
        &mut self,
        mode: u8,
        around: Around,
        above: [i32; SIZE],
        left: [i32; SIZE],
    ) {
        match mode {
            VERTICAL => {
                let above = above.map(P::narrow);
                for y in 0..SIZE {
                    *self.row(y) = above;
                }
            }
            HORIZONTAL => {
                for (y, value) in left.into_iter().enumerate() {
                    *self.row(y) = [P::narrow(value); SIZE];
                }
            }
            _ => {
                let size = SIZE as i32;
                let sums = (above.iter().sum::<i32>(), left.iter().sum::<i32>());
                let mean = match (around.above, around.left[0]) {
                    (true, true) => (sums.0 + sums.1 + size) / (2 * size),
                    (true, false) => (sums.0 + size / 2) / size,
                    (false, true) => (sums.1 + size / 2) / size,
                    (false, false) => 1 << (self.depth - 1),
                };
                self.fill::<SIZE>(SIZE, mean);
            }
        }
    }

    /// Continues samples in a slanted direction.
    #[inline(always)]
    fn slanted<const SIZE: usize>(&mut self, mode: u8, above: &[i32], left: &[i32], corner: i32) {
        let last = 2 * SIZE - 1;
        let mean = |a: i32, b: i32, c: i32| P::narrow((a + 2 * b + c + 2) >> 2);
        let half = |a: i32, b: i32| P::narrow((a + b + 1) >> 1);
        let mut edge = [0; 17];
        for at in 0..SIZE {
            edge[SIZE - 1 - at] = left[at];
            edge[SIZE + 1 + at] = above[at];
        }
        edge[SIZE] = corner;
        let bend = |at: usize| mean(edge[at - 1], edge[at], edge[at + 1]);
        match mode {
            3 => {
                let line: [P; 16] = std::array::from_fn(|at| {
                    let next = |at: usize| above[at.min(last)];
                    mean(next(at), next(at + 1), next(at + 2))
                });
                for y in 0..SIZE {
                    self.row::<SIZE>(y).copy_from_slice(&line[y..y + SIZE]);
                }
            }
            4 => {
                for y in 0..SIZE {
                    *self.row::<SIZE>(y) = std::array::from_fn(|x| bend(SIZE + x - y));
                }
            }
            5 => {
                for y in 0..SIZE {
                    *self.row::<SIZE>(y) = std::array::from_fn(|x| {
                        let place = SIZE + x - y / 2;
                        match (2 * x + 1).cmp(&y) {
                            std::cmp::Ordering::Less => bend(SIZE + 1 + 2 * x - y),
                            std::cmp::Ordering::Equal => bend(SIZE),
                            _ if y % 2 == 0 => half(edge[place], edge[place + 1]),
                            _ => bend(place),
                        }
                    });
                }
            }
            6 => {
                for y in 0..SIZE {
                    *self.row::<SIZE>(y) = std::array::from_fn(|x| {
                        let place = SIZE - 1 + x / 2 - y;
                        match (2 * y + 1).cmp(&x) {
                            std::cmp::Ordering::Less => bend(SIZE - 1 + x - 2 * y),
                            std::cmp::Ordering::Equal => bend(SIZE),
                            _ if x % 2 == 0 => half(edge[place], edge[place + 1]),
                            _ => bend(place + 1),
                        }
                    });
                }
            }
            7 => {
                for y in 0..SIZE {
                    *self.row::<SIZE>(y) = std::array::from_fn(|x| {
                        let at = x + y / 2;
                        match y % 2 {
                            0 => half(above[at], above[at + 1]),
                            _ => mean(above[at], above[at + 1], above[at + 2]),
                        }
                    });
                }
            }
            _ => {
                for y in 0..SIZE {
                    *self.row::<SIZE>(y) = std::array::from_fn(|x| {
                        let at = y + x / 2;
                        let next = |at: usize| left[at.min(SIZE - 1)];
                        match x % 2 {
                            0 => half(next(at), next(at + 1)),
                            _ => mean(next(at), next(at + 1), next(at + 2)),
                        }
                    });
                }
            }
        }
    }

    /// Predicts 16 by 16 samples.
    pub fn whole(&mut self, mode: u8, around: Around) {
        let is_beside = around.left == [true; 2];
        let above = self.above::<16>(around.above);
        let left = self.left::<16>(is_beside);
        if mode == PLANE {
            let corner = self.corner(around.corner);
            self.plane::<16>(&above, &left, corner);
            return;
        }
        let around = Around {
            left: [is_beside; 2],
            ..around
        };
        self.simple::<16>(mode, around, above, left);
    }

    /// Predicts the colour of a macroblock: from the mean, the left, above or
    /// the slopes.
    pub fn color(&mut self, mode: u8, around: Around, height: usize) {
        let is_beside = around.left == [true; 2];
        match mode {
            0 => self.color_means(around, height),
            1 => {
                for y in 0..height {
                    let value = match is_beside {
                        true => self.plane[self.at + y * self.step - 1],
                        false => P::narrow(1 << (self.depth - 1)),
                    };
                    *self.row(y) = [value; 8];
                }
            }
            2 => {
                let above = self.above::<8>(around.above).map(P::narrow);
                for y in 0..height {
                    *self.row(y) = above;
                }
            }
            _ => {
                let above = self.above::<8>(around.above);
                let corner = self.corner(around.corner);
                if height == 8 {
                    self.plane::<8>(&above, &self.left::<8>(is_beside), corner);
                } else {
                    self.plane::<8>(&above, &self.left::<16>(is_beside), corner);
                }
            }
        }
    }

    /// Predicts each four by four samples of colour from the mean of those
    /// beside them.
    fn color_means(&mut self, around: Around, height: usize) {
        let above = self.above::<8>(around.above);
        for down in 0..height / 4 {
            let is_beside = around.left[down * 8 / height];
            let mut left = 0;
            if is_beside {
                let from = self.at + down * 4 * self.step;
                left = (0..4)
                    .map(|y| self.plane[from + y * self.step - 1].wide())
                    .sum();
            }
            for right in 0..2 {
                let above: i32 = above[right * 4..right * 4 + 4].iter().sum();
                let is_mixed = (right == 0) == (down == 0);
                let mean = match (around.above, is_beside) {
                    (true, true) if is_mixed => (above + left + 4) >> 3,
                    (true, true) if down == 0 => (above + 2) >> 2,
                    (true, true) => (left + 2) >> 2,
                    (true, false) => (above + 2) >> 2,
                    (false, true) => (left + 2) >> 2,
                    (false, false) => 1 << (self.depth - 1),
                };
                for y in down * 4..down * 4 + 4 {
                    let from = self.at + y * self.step + right * 4;
                    self.plane[from..from + 4].fill(P::narrow(mean));
                }
            }
        }
    }

    /// Continues the slopes above and to the left.
    fn plane<const WIDTH: usize>(&mut self, above: &[i32], left: &[i32], corner: i32) {
        let slope = |line: &[i32]| -> i32 {
            let half = line.len() / 2;
            let before = |at: usize| {
                if at < half - 1 {
                    line[half - 2 - at]
                } else {
                    corner
                }
            };
            (0..half)
                .map(|at| (at as i32 + 1) * (line[half + at] - before(at)))
                .sum()
        };
        let scale = |size: usize, slope: i32| match size {
            8 => (34 * slope + 32) >> 6,
            _ => (5 * slope + 32) >> 6,
        };
        let height = left.len();
        let across = scale(WIDTH, slope(above));
        let down = scale(height, slope(left));
        let middle = 16 * (above[WIDTH - 1] + left[height - 1]);
        let most = (1 << self.depth) - 1;
        let first = middle + 16 - across * (WIDTH as i32 / 2 - 1) - down * (height as i32 / 2 - 1);
        for y in 0..height {
            let start = first + down * y as i32;
            *self.row::<WIDTH>(y) = std::array::from_fn(|x| {
                P::narrow(((start + across * x as i32) >> 5).clamp(0, most))
            });
        }
    }
}
