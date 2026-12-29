//! Samples that are predicted from other pictures.

use super::header::Weight;
use super::picture::Pixel;
use super::strips::Strips;
use super::wide::{fetch, has_wide, wide};

/// A plane of a picture, or every other row of it.
#[derive(Clone, Copy)]
pub struct View<'a, P> {
    /// The samples, from the first row on.
    pub samples: &'a [P],
    /// How many samples lie between the starts of two rows.
    pub stride: usize,
    /// How many samples a row has.
    pub width: usize,
    /// How many rows there are.
    pub height: usize,
    /// The strips of a picture that is still decoded, which are read instead of
    /// the samples, and the number of the plane.
    pub strips: Option<(&'a Strips, usize)>,
}

impl<'a, P: Pixel> View<'a, P> {
    /// Returns every other row of a plane, from the second one on for the
    /// bottom field.
    pub fn field(self, is_bottom: bool) -> View<'a, P> {
        View {
            samples: self
                .samples
                .get(self.stride * usize::from(is_bottom)..)
                .unwrap_or(&[]),
            stride: self.stride * 2,
            width: self.width,
            height: self.height / 2,
            ..self
        }
    }

    /// Returns samples from a place on, with their stride. Where the place is
    /// not within the plane, they are copied to `room` with those at the edges
    /// repeated. At least [`READ`] samples of a row can be read.
    #[inline(always)]
    fn window<'b>(
        &self,
        x: i32,
        y: i32,
        size: (usize, usize),
        room: &'b mut Room<P>,
    ) -> (&'b [P], usize)
    where
        'a: 'b,
    {
        let is_inside = x >= 0
            && y >= 0
            && x as usize + size.0.max(READ) <= self.width
            && y as usize + size.1 <= self.height;
        if is_inside && let Some((samples, first)) = self.samples_from(y as usize) {
            let place = (y as usize - first) * self.stride + x as usize;
            return (&samples[place..], self.stride);
        }
        self.repeat_edges(x, y, size, room);
        (&room[..], ROOM)
    }

    /// Returns the samples from a row on, or from one before it, and which row
    /// they start with.
    #[inline(always)]
    fn samples_from(&self, y: usize) -> Option<(&'a [P], usize)> {
        match self.strips {
            None => Some((self.samples, 0)),
            Some((strips, plane)) => strips.samples(plane, y),
        }
    }

    /// Asks for some samples of four rows to be brought near, if they are
    /// there.
    #[inline(always)]
    pub fn fetch(&self, at: usize, step: usize) {
        let Some((strips, plane)) = self.strips else {
            return fetch(self.samples, at, step);
        };
        let found = strips.samples_now(plane, at / self.stride.max(1));
        if let Some((samples, first)) = found {
            fetch::<P>(samples, at - first * self.stride, step);
        }
    }

    /// Copies samples from a place on that is not all within the plane. They are
    /// 0 if the picture is broken.
    #[inline(never)]
    fn repeat_edges(&self, x: i32, y: i32, size: (usize, usize), room: &mut Room<P>) {
        let last = self.width as i32 - 1;
        for (down, out) in room
            .as_chunks_mut::<ROOM>()
            .0
            .iter_mut()
            .take(size.1)
            .enumerate()
        {
            let row = (y + down as i32).clamp(0, self.height as i32 - 1) as usize;
            let out = &mut out[..size.0];
            let Some((samples, first)) = self.samples_from(row) else {
                out.fill(P::default());
                continue;
            };
            let row = (row - first) * self.stride;
            let row = &samples[row..row + self.width];
            let before = (-x).clamp(0, size.0 as i32) as usize;
            let inside = (last + 1 - x).clamp(before as i32, size.0 as i32) as usize;
            out[..before].fill(row[0]);
            if inside > before {
                let from = (x + before as i32) as usize;
                out[before..inside].copy_from_slice(&row[from..from + inside - before]);
            }
            out[inside..].fill(row[last as usize]);
        }
    }

    /// Returns whether there are no samples.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty() && self.strips.is_none()
    }
}

/// How many samples of a row can be read in any case.
const READ: usize = 24;
/// How many samples a row of [`Room`] has.
const ROOM: usize = 32;
/// Room for a block and what is around it.
pub type Room<P> = [P; ROOM * 21];

/// The largest block, which is as wide as its rows are apart.
pub type Tile<P> = [P; 256];

/// Predicts a block of brightness. `x` and `y` are in quarters of samples.
#[inline(always)]
pub fn brightness<P: Pixel>(
    out: &mut [P],
    step: usize,
    from: &View<P>,
    (x, y): (i32, i32),
    size: (usize, usize),
    most: i32,
    room: &mut Room<P>,
) {
    let (right, down) = (x & 3, y & 3);
    let (x, y) = (x >> 2, y >> 2);
    if right | down == 0 {
        let (from, stride) = from.window(x, y, size, room);
        copy(out, step, from, stride, size);
        return;
    }
    let (left, more) = if right == 0 { (0, 0) } else { (2, 5) };
    let (above, high) = if down == 0 { (0, 0) } else { (2, 5) };
    let extent = (size.0 + more, size.1 + high);
    let (from, stride) = from.window(x - left, y - above, extent, room);
    let place = Place {
        from,
        stride,
        at: above as usize * stride + left as usize,
    };
    if let (Some(out), Some(from)) = (P::bytes_mut(out), P::bytes(from))
        && has_wide()
    {
        let place = Place {
            from,
            stride,
            at: place.at,
        };
        super::wide::brightness(out, step, place, (right, down), size);
        return;
    }
    wide(
        #[inline(always)]
        || quarters(out, step, place, (right, down), size, most),
    );
}

/// Where the samples of a block are.
#[derive(Clone, Copy)]
pub struct Place<'a, P> {
    /// The samples.
    pub from: &'a [P],
    /// How many samples lie between the starts of two rows.
    pub stride: usize,
    /// Where the block starts.
    pub at: usize,
}

/// Predicts a block between samples, in quarters of them.
#[inline(always)]
fn quarters<P: Pixel>(
    out: &mut [P],
    step: usize,
    place: Place<P>,
    (right, down): (i32, i32),
    size: (usize, usize),
    most: i32,
) {
    let mut other = [P::default(); 256];
    let next = Place {
        at: place.at + usize::from(right == 3),
        ..place
    };
    let below = Place {
        at: place.at + usize::from(down == 3) * place.stride,
        ..place
    };
    match (right, down) {
        (_, 0) => across(out, step, place, size, most),
        (0, _) => along(out, step, place, size, most),
        (2, _) => middle(out, step, place, size, most),
        (_, 2) => middle(out, step, place, size, most),
        _ => across(out, step, below, size, most),
    }
    match (right, down) {
        (2, 0) | (0, 2) | (2, 2) => return,
        (_, 0) => copy(&mut other, 16, &next.from[next.at..], next.stride, size),
        (0, _) => copy(&mut other, 16, &below.from[below.at..], below.stride, size),
        (2, _) => across(&mut other, 16, below, size, most),
        _ => along(&mut other, 16, next, size, most),
    }
    mean(out, step, &other, size);
}

/// Copies a block.
#[inline(always)]
fn copy<P: Pixel>(
    out: &mut [P],
    step: usize,
    from: &[P],
    stride: usize,
    (width, height): (usize, usize),
) {
    /// Copies rows of `W` samples.
    #[inline(always)]
    fn rows<P: Pixel, const W: usize>(
        out: &mut [P],
        step: usize,
        from: &[P],
        stride: usize,
        height: usize,
    ) {
        for (out, from) in out.chunks_mut(step).zip(from.chunks(stride)).take(height) {
            out[..W].copy_from_slice(&from[..W]);
        }
    }
    match width {
        16 => rows::<P, 16>(out, step, from, stride, height),
        8 => rows::<P, 8>(out, step, from, stride, height),
        4 => rows::<P, 4>(out, step, from, stride, height),
        _ => rows::<P, 2>(out, step, from, stride, height),
    }
}

/// Weights six samples so that the result lies between the middle ones.
#[inline(always)]
fn six(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32) -> i32 {
    a + f - 5 * (b + e) + 20 * (c + d)
}

/// Predicts samples half way to the right.
#[inline(always)]
fn across<P: Pixel>(
    out: &mut [P],
    step: usize,
    place: Place<P>,
    (width, height): (usize, usize),
    most: i32,
) {
    for (y, out) in out.chunks_mut(step).take(height).enumerate() {
        let from = &place.from[place.at + y * place.stride - 2..][..width + 5];
        for (out, from) in out[..width].iter_mut().zip(from.windows(6)) {
            let [a, b, c, d, e, f] = std::array::from_fn(|at| from[at].wide());
            *out = P::narrow(((six(a, b, c, d, e, f) + 16) >> 5).clamp(0, most));
        }
    }
}

/// Predicts samples half way down.
#[inline(always)]
fn along<P: Pixel>(
    out: &mut [P],
    step: usize,
    place: Place<P>,
    (width, height): (usize, usize),
    most: i32,
) {
    for (y, out) in out.chunks_mut(step).take(height).enumerate() {
        let first = place.at + y * place.stride - 2 * place.stride;
        let rows: [&[P]; 6] =
            std::array::from_fn(|at| &place.from[first + at * place.stride..][..width]);
        for (x, out) in out[..width].iter_mut().enumerate() {
            let [a, b, c, d, e, f] = std::array::from_fn(|at| rows[at][x].wide());
            *out = P::narrow(((six(a, b, c, d, e, f) + 16) >> 5).clamp(0, most));
        }
    }
}

/// Predicts samples half way to the right and down.
#[inline(always)]
fn middle<P: Pixel>(
    out: &mut [P],
    step: usize,
    place: Place<P>,
    (width, height): (usize, usize),
    most: i32,
) {
    let mut sums = [[0i32; 16]; 21];
    let first = place.at - 2 * place.stride - 2;
    for (y, sums) in sums[..height + 5].iter_mut().enumerate() {
        let from = &place.from[first + y * place.stride..][..width + 5];
        for (sum, from) in sums[..width].iter_mut().zip(from.windows(6)) {
            let [a, b, c, d, e, f] = std::array::from_fn(|at| from[at].wide());
            *sum = six(a, b, c, d, e, f);
        }
    }
    for (rows, out) in sums[..height + 5].windows(6).zip(out.chunks_mut(step)) {
        for (x, out) in out[..width].iter_mut().enumerate() {
            let [a, b, c, d, e, f] = std::array::from_fn(|at| rows[at][x]);
            *out = P::narrow(((six(a, b, c, d, e, f) + 512) >> 10).clamp(0, most));
        }
    }
}

/// Takes the mean of a block and another one.
#[inline(always)]
pub fn mean<P: Pixel>(
    out: &mut [P],
    step: usize,
    other: &Tile<P>,
    (width, height): (usize, usize),
) {
    if let (Some(out), Some(other)) = (P::bytes_mut(out), P::bytes(other))
        && has_wide()
        && width >= 4
    {
        super::wide::mean(out, step, other, (width, height));
        return;
    }
    for (out, other) in out
        .chunks_mut(step)
        .zip(other.as_chunks::<16>().0)
        .take(height)
    {
        for (out, other) in out[..width].iter_mut().zip(&other[..width]) {
            *out = P::narrow((out.wide() + other.wide() + 1) >> 1);
        }
    }
}

/// Predicts a block of colour. `x` and `y` are in eighths of samples.
#[inline(always)]
pub fn color<P: Pixel>(
    out: &mut [P],
    step: usize,
    from: &View<P>,
    (x, y): (i32, i32),
    size: (usize, usize),
    room: &mut Room<P>,
) {
    let (right, down) = (x & 7, y & 7);
    let extent = (size.0 + 1, size.1 + 1);
    let (from, stride) = from.window(x >> 3, y >> 3, extent, room);
    if right | down == 0 {
        copy(out, step, from, stride, size);
        return;
    }
    if let (Some(out), Some(from)) = (P::bytes_mut(out), P::bytes(from))
        && has_wide()
    {
        super::wide::color(out, step, from, stride, (right, down), size);
        return;
    }
    let (width, height) = size;
    wide(
        #[inline(always)]
        || {
            for (y, out) in out.chunks_mut(step).take(height).enumerate() {
                let above = &from[y * stride..][..width + 1];
                let below = &from[(y + 1) * stride..][..width + 1];
                for (x, out) in out[..width].iter_mut().enumerate() {
                    let above = above[x].wide() * (8 - right) + above[x + 1].wide() * right;
                    let below = below[x].wide() * (8 - right) + below[x + 1].wide() * right;
                    *out = P::narrow((above * (8 - down) + below * down + 32) >> 6);
                }
            }
        },
    );
}

/// Weights a block.
pub fn weigh<P: Pixel>(
    out: &mut [P],
    step: usize,
    (width, height): (usize, usize),
    shift: u32,
    (factor, offset): Weight,
    most: i32,
) {
    let round = if shift == 0 { 0 } else { 1 << (shift - 1) };
    wide(
        #[inline(always)]
        || {
            for out in out.chunks_mut(step).take(height) {
                for out in &mut out[..width] {
                    let value = ((out.wide() * factor + round) >> shift) + offset;
                    *out = P::narrow(value.clamp(0, most));
                }
            }
        },
    );
}

/// Weights a block and another one, and adds them up.
pub fn weigh_both<P: Pixel>(
    out: &mut [P],
    step: usize,
    other: &Tile<P>,
    (width, height): (usize, usize),
    shift: u32,
    [first, second]: [Weight; 2],
    most: i32,
) {
    let offset = (first.1 + second.1 + 1) >> 1;
    if let (Some(out), Some(other)) = (P::bytes_mut(out), P::bytes(other))
        && has_wide()
        && width >= 4
    {
        let factors = [first.0, second.0];
        super::wide::weigh_both(out, step, other, (width, height), shift, factors, offset);
        return;
    }
    wide(
        #[inline(always)]
        || {
            for (out, other) in out
                .chunks_mut(step)
                .zip(other.as_chunks::<16>().0)
                .take(height)
            {
                for (out, other) in out[..width].iter_mut().zip(&other[..width]) {
                    let sum = out.wide() * first.0 + other.wide() * second.0;
                    let value = ((sum + (1 << shift)) >> (shift + 1)) + offset;
                    *out = P::narrow(value.clamp(0, most));
                }
            }
        },
    );
}
