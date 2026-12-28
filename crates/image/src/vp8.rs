//! Key frames of VP8, which are the pictures of WebP that lose detail.

use crate::vp8_tables::{CHANCES, FIRST_STEPS, SMALL_MODES, STEPS, UPDATES};
use crate::{Bitmap, Broken};

/// Which chances a coefficient has, by where it is.
pub const BANDS: [u8; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
/// Where the coefficients of a block go, in the order they are written.
pub const ORDER: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
/// The least value and the chances of the bits of large coefficients.
pub const LARGE: [(i32, &[u8]); 6] = [
    (5, &[159]),
    (7, &[165, 145]),
    (11, &[173, 148, 140]),
    (19, &[176, 155, 140, 135]),
    (35, &[180, 157, 141, 134, 130]),
    (67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129]),
];

/// Predicts the mean of the neighbors.
pub const DC: u8 = 0;
/// Predicts from the slope between the neighbors.
pub const TM: u8 = 1;
/// Predicts from above.
pub const VE: u8 = 2;
/// Predicts from the left.
pub const HE: u8 = 3;
/// Stands for a block whose small blocks have their own modes.
const SMALL: u8 = 10;

/// The chances of tokens, by kind of block, place and what came before.
type Chances = [[[[u8; 11]; 3]; 8]; 4];

/// Reads bits that have chances.
struct Bits<'d> {
    /// The bytes that are left.
    data: &'d [u8],
    /// What was read ahead.
    value: u64,
    /// How many bits were read ahead.
    count: i32,
    /// How wide the range is.
    range: u32,
}

impl<'d> Bits<'d> {
    /// Starts at some bytes.
    fn new(data: &'d [u8]) -> Bits<'d> {
        Bits {
            data,
            value: 0,
            count: -8,
            range: 255,
        }
    }

    /// Takes a bit that is 0 with a chance out of 256.
    #[inline]
    fn bit(&mut self, chance: u8) -> bool {
        while self.count < 0 {
            let byte = if let [byte, rest @ ..] = self.data {
                self.data = rest;
                *byte
            } else {
                0
            };
            self.value = self.value << 8 | u64::from(byte);
            self.count += 8;
        }
        let split = 1 + ((self.range - 1) * u32::from(chance) >> 8);
        let large = u64::from(split) << self.count;
        let bit = self.value >= large;
        if bit {
            self.value -= large;
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() - 24;
        self.range <<= shift;
        self.count -= shift as i32;
        bit
    }

    /// Takes a bit that is as likely 0 as 1.
    fn flag(&mut self) -> bool {
        self.bit(128)
    }

    /// Takes a number.
    fn number(&mut self, count: u32) -> i32 {
        (0..count).fold(0, |number, _| number << 1 | i32::from(self.flag()))
    }

    /// Takes a number with a sign behind it.
    fn signed(&mut self, count: u32) -> i32 {
        let number = self.number(count);
        if self.flag() { -number } else { number }
    }

    /// Takes a number with a sign, if a bit says that there is one.
    fn maybe(&mut self, count: u32) -> Option<i32> {
        self.flag().then(|| self.signed(count))
    }

    /// Takes the mode of a small block.
    fn small_mode(&mut self, chances: &[u8; 9]) -> u8 {
        if !self.bit(chances[0]) {
            DC
        } else if !self.bit(chances[1]) {
            TM
        } else if !self.bit(chances[2]) {
            VE
        } else if !self.bit(chances[3]) {
            if !self.bit(chances[4]) {
                HE
            } else {
                5 + u8::from(self.bit(chances[5]))
            }
        } else if !self.bit(chances[6]) {
            4
        } else if !self.bit(chances[7]) {
            7
        } else {
            8 + u8::from(self.bit(chances[8]))
        }
    }

    /// Takes the coefficients of a block from one on and returns how many
    /// there may be.
    fn block(
        &mut self,
        chances: &[[[u8; 11]; 3]; 8],
        before: usize,
        first: usize,
        steps: [i32; 2],
        out: &mut [i32],
    ) -> usize {
        let mut at = first;
        let mut own = &chances[usize::from(BANDS[at])][before];
        if at == 16 || !self.bit(own[0]) {
            return 0;
        }
        loop {
            while !self.bit(own[1]) {
                at += 1;
                if at == 16 {
                    return 16;
                }
                own = &chances[usize::from(BANDS[at])][0];
            }
            let next = &chances[usize::from(BANDS[at + 1])];
            let value;
            if self.bit(own[2]) {
                value = self.large(own);
                own = &next[2];
            } else {
                value = 1;
                own = &next[1];
            }
            let value = if self.flag() { -value } else { value };
            out[usize::from(ORDER[at])] = value * steps[usize::from(at > 0)];
            at += 1;
            if at == 16 || !self.bit(own[0]) {
                return at;
            }
        }
    }

    /// Takes a coefficient that is larger than one.
    fn large(&mut self, own: &[u8; 11]) -> i32 {
        if !self.bit(own[3]) {
            if !self.bit(own[4]) {
                return 2;
            }
            return 3 + i32::from(self.bit(own[5]));
        }
        let kind = if !self.bit(own[6]) {
            usize::from(self.bit(own[7]))
        } else if !self.bit(own[8]) {
            2 + usize::from(self.bit(own[9]))
        } else {
            4 + usize::from(self.bit(own[10]))
        };
        let (least, chances) = LARGE[kind];
        let bits = |bits: i32, chance: &u8| bits << 1 | i32::from(self.bit(*chance));
        least + chances.iter().fold(0, bits)
    }
}

/// The samples of a color with a row above, a column to the left and some
/// columns to the right of them.
pub struct Plane {
    /// Samples in a row.
    stride: usize,
    /// The samples.
    pub samples: Vec<u8>,
}

impl Plane {
    /// Makes a plane whose edges have what predictions expect there.
    pub fn new(width: usize, height: usize) -> Plane {
        let stride = width + 5;
        let mut samples = vec![0; stride * (height + 1)];
        samples[..stride].fill(127);
        samples[stride..]
            .iter_mut()
            .step_by(stride)
            .for_each(|sample| *sample = 129);
        Plane { stride, samples }
    }

    /// Returns where a sample is.
    pub fn at(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.stride + x + 1
    }

    /// Predicts a square from its neighbors.
    pub fn predict(&mut self, x: usize, y: usize, size: usize, mode: u8) {
        let (at, stride) = (self.at(x, y), self.stride);
        let above = at - stride;
        match mode {
            DC => {
                let top: u32 = self.samples[above..above + size]
                    .iter()
                    .map(|it| u32::from(*it))
                    .sum();
                let left: u32 = (0..size)
                    .map(|row| u32::from(self.samples[at + row * stride - 1]))
                    .sum();
                let half = size as u32 / 2;
                let shift = size.trailing_zeros();
                let mean = match (x > 0, y > 0) {
                    (true, true) => (top + left + size as u32) >> (shift + 1),
                    (true, false) => (left + half) >> shift,
                    (false, true) => (top + half) >> shift,
                    (false, false) => 128,
                };
                for row in 0..size {
                    self.samples[at + row * stride..][..size].fill(mean as u8);
                }
            }
            VE => {
                for row in 0..size {
                    self.samples
                        .copy_within(above..above + size, at + row * stride);
                }
            }
            HE => {
                for row in 0..size {
                    let from = at + row * stride;
                    let left = self.samples[from - 1];
                    self.samples[from..from + size].fill(left);
                }
            }
            _ => self.slope(at, size),
        }
    }

    /// Predicts a square from the slope between its neighbors.
    fn slope(&mut self, at: usize, size: usize) {
        let above = at - self.stride;
        let corner = i32::from(self.samples[above - 1]);
        for row in 0..size {
            let from = at + row * self.stride;
            let base = i32::from(self.samples[from - 1]) - corner;
            for x in 0..size {
                let value = base + i32::from(self.samples[above + x]);
                self.samples[from + x] = value.clamp(0, 255) as u8;
            }
        }
    }

    /// Predicts a small block. `right` are the four samples above to the right
    /// of it.
    fn predict_small(&mut self, at: usize, mode: u8, right: [u8; 4]) {
        let stride = self.stride;
        if mode == TM {
            return self.slope(at, 4);
        }
        let mut edge = [0u32; 13];
        for row in 0..4 {
            edge[3 - row] = u32::from(self.samples[at + row * stride - 1]);
        }
        for x in 0..5 {
            edge[4 + x] = u32::from(self.samples[at - stride + x - 1]);
        }
        for x in 0..4 {
            edge[9 + x] = u32::from(right[x]);
        }
        let two = |at: usize| (edge[at] + edge[at + 1] + 1) >> 1;
        let three = |a: usize, b: usize, c: usize| (edge[a] + edge[b] * 2 + edge[c] + 2) >> 2;
        let next = |at: usize| three(at, at + 1, at + 2);
        let own: [[u32; 4]; 4] = match mode {
            DC => {
                let sum: u32 = edge[..4].iter().chain(&edge[5..9]).sum();
                [[(sum + 4) >> 3; 4]; 4]
            }
            VE => [[next(4), next(5), next(6), next(7)]; 4],
            HE => [
                [next(2); 4],
                [next(1); 4],
                [next(0); 4],
                [three(1, 0, 0); 4],
            ],
            4 => std::array::from_fn(|y| {
                std::array::from_fn(|x| three(5 + x + y, 6 + x + y, (7 + x + y).min(12)))
            }),
            5 => std::array::from_fn(|y| std::array::from_fn(|x| next(3 + x - y))),
            6 => [
                [two(4), two(5), two(6), two(7)],
                [next(3), next(4), next(5), next(6)],
                [next(2), two(4), two(5), two(6)],
                [next(1), next(3), next(4), next(5)],
            ],
            7 => [
                [two(5), two(6), two(7), two(8)],
                [next(5), next(6), next(7), next(8)],
                [two(6), two(7), two(8), next(9)],
                [next(6), next(7), next(8), next(10)],
            ],
            8 => [
                [two(3), next(3), next(4), next(5)],
                [two(2), next(2), two(3), next(3)],
                [two(1), next(1), two(2), next(2)],
                [two(0), next(0), two(1), next(1)],
            ],
            _ => {
                let last = edge[0];
                [
                    [two(2), next(1), two(1), next(0)],
                    [two(1), next(0), two(0), three(1, 0, 0)],
                    [two(0), three(1, 0, 0), last, last],
                    [last; 4],
                ]
            }
        };
        for (row, values) in own.iter().enumerate() {
            for (x, value) in values.iter().enumerate() {
                self.samples[at + row * stride + x] = *value as u8;
            }
        }
    }

    /// Adds what a small block differs from its prediction.
    pub fn add(&mut self, at: usize, own: &[i32]) {
        let one = |value: i32| (value * 20091 >> 16) + value;
        let two = |value: i32| value * 35468 >> 16;
        let mut middle = [0; 16];
        for x in 0..4 {
            let (a, b) = (own[x] + own[x + 8], own[x] - own[x + 8]);
            let c = two(own[x + 4]) - one(own[x + 12]);
            let d = one(own[x + 4]) + two(own[x + 12]);
            for (y, value) in [a + d, b + c, b - c, a - d].into_iter().enumerate() {
                middle[y * 4 + x] = value;
            }
        }
        for y in 0..4 {
            let row = &middle[y * 4..y * 4 + 4];
            let (a, b) = (row[0] + 4 + row[2], row[0] + 4 - row[2]);
            let c = two(row[1]) - one(row[3]);
            let d = one(row[1]) + two(row[3]);
            let places = &mut self.samples[at + y * self.stride..][..4];
            for (place, value) in places.iter_mut().zip([a + d, b + c, b - c, a - d]) {
                *place = (i32::from(*place) + (value >> 3)).clamp(0, 255) as u8;
            }
        }
    }

    /// Smooths an edge. `step` leads across it and `along` to its next sample.
    fn smooth(&mut self, at: usize, step: usize, along: usize, count: usize, how: Smooth) {
        let most = how.edge * 2 + 1;
        for index in 0..count {
            let at = at + index * along;
            let get = |place: isize| {
                i32::from(self.samples[at.wrapping_add_signed(place * step as isize)])
            };
            let [p1, p0, q0, q1] = [get(-2), get(-1), get(0), get(1)];
            if (p0 - q0).abs() * 4 + (p1 - q1).abs() > most {
                continue;
            }
            let mut is_rough = true;
            if let Some((inner, rough)) = how.inner {
                let [p3, p2, q2, q3] = [get(-4), get(-3), get(2), get(3)];
                let gaps = [p3 - p2, p2 - p1, p1 - p0, q1 - q0, q2 - q1, q3 - q2];
                if gaps.iter().any(|gap| gap.abs() > inner) {
                    continue;
                }
                is_rough = (p1 - p0).abs() > rough || (q1 - q0).abs() > rough;
            }
            let cut = |value: i32| value.clamp(-128, 127);
            let mut change = |place: isize, by: i32| {
                let place = &mut self.samples[at.wrapping_add_signed(place * step as isize)];
                *place = (i32::from(*place) + by).clamp(0, 255) as u8;
            };
            if is_rough {
                let sum = 3 * (q0 - p0) + cut(p1 - q1);
                change(-1, cut(sum + 3) >> 3);
                change(0, -(cut(sum + 4) >> 3));
            } else if how.is_wide {
                let sum = cut(3 * (q0 - p0) + cut(p1 - q1));
                for (far, weight) in [(0, 27), (1, 18), (2, 9)] {
                    let by = (weight * sum + 63) >> 7;
                    change(-1 - far, by);
                    change(far, -by);
                }
            } else {
                let sum = 3 * (q0 - p0);
                let by = cut(sum + 4) >> 3;
                change(-1, cut(sum + 3) >> 3);
                change(0, -by);
                change(-2, (by + 1) >> 1);
                change(1, -((by + 1) >> 1));
            }
        }
    }
}

/// How an edge is smoothed.
#[derive(Clone, Copy)]
struct Smooth {
    /// The largest step across the edge that is smoothed.
    edge: i32,
    /// The largest step beside the edge and above which step it is rough, or
    /// nothing for the simple way.
    inner: Option<(i32, i32)>,
    /// Whether three samples on each side change.
    is_wide: bool,
}

/// How the blocks of a segment are smoothed.
#[derive(Clone, Copy, Default)]
struct Strength {
    /// The largest step across an edge.
    edge: i32,
    /// The largest step beside it.
    inner: i32,
    /// Above which step it is rough.
    rough: i32,
}

/// What coefficients of a segment are multiplied with.
#[derive(Clone, Copy, Default)]
pub struct Steps {
    /// Those of brightness.
    pub bright: [i32; 2],
    /// Those of the means of brightness.
    pub means: [i32; 2],
    /// Those of color differences.
    pub tint: [i32; 2],
}

impl Steps {
    /// Returns those of a coarseness from 0 to 127, to which gaps are added.
    pub fn at(own: i32, gaps: [i32; 5]) -> Steps {
        let at = |gap: i32| (own + gap).clamp(0, 127) as usize;
        let first = |gap: i32| i32::from(FIRST_STEPS[at(gap)]);
        let other = |gap: i32| i32::from(STEPS[at(gap)]);
        Steps {
            bright: [first(gaps[0]), other(0)],
            means: [first(gaps[1]) * 2, (other(gaps[2]) * 155 / 100).max(8)],
            tint: [first(gaps[3]).min(132), other(gaps[4])],
        }
    }
}

/// Reads a frame and returns its size and the brightness and color planes as
/// pixels without transparency.
pub fn read(data: &[u8]) -> Result<Bitmap, Broken> {
    const DAMAGED: Broken = Broken("the frame is damaged");
    let &[a, b, c, 0x9d, 1, 0x2a, w1, w2, h1, h2, ref rest @ ..] = data else {
        return Err(DAMAGED);
    };
    if a & 1 != 0 {
        return Err(DAMAGED);
    }
    let size = usize::from(a >> 5) | usize::from(b) << 3 | usize::from(c) << 11;
    let width = usize::from(w1) | usize::from(w2 & 63) << 8;
    let height = usize::from(h1) | usize::from(h2 & 63) << 8;
    let mut out = Bitmap::new(width as u32, height as u32, [0, 0, 0, 255])?;
    let (head, rest) = rest.split_at_checked(size).ok_or(DAMAGED)?;
    let mut bits = Bits::new(head);
    bits.number(2);

    let mut has_map = false;
    let mut is_absolute = false;
    let mut quality = [0; 4];
    let mut levels = [0; 4];
    let mut map = [255; 3];
    let has_segments = bits.flag();
    if has_segments {
        has_map = bits.flag();
        if bits.flag() {
            is_absolute = bits.flag();
            quality = std::array::from_fn(|_| bits.maybe(7).unwrap_or(0));
            levels = std::array::from_fn(|_| bits.maybe(6).unwrap_or(0));
        }
        if has_map {
            map = std::array::from_fn(|_| {
                if bits.flag() {
                    bits.number(8) as u8
                } else {
                    255
                }
            });
        }
    }
    let is_simple = bits.flag();
    let level = bits.number(6);
    let sharpness = bits.number(3);
    let mut deltas = [0; 8];
    if bits.flag() && bits.flag() {
        deltas = std::array::from_fn(|_| bits.maybe(6).unwrap_or(0));
    }
    let count = 1usize << bits.number(2);
    let base = bits.number(7);
    let gaps: [i32; 5] = std::array::from_fn(|_| bits.maybe(4).unwrap_or(0));
    bits.flag();
    let steps: [Steps; 4] = std::array::from_fn(|segment| {
        let own = match (has_segments, is_absolute) {
            (false, _) => base,
            (true, true) => quality[segment],
            (true, false) => base + quality[segment],
        };
        Steps::at(own, gaps)
    });
    let strengths: [[Strength; 2]; 4] = std::array::from_fn(|segment| {
        let own = match (has_segments, is_absolute) {
            (false, _) => level,
            (true, true) => levels[segment],
            (true, false) => level + levels[segment],
        };
        std::array::from_fn(|is_small| {
            let own = (own + deltas[0] + deltas[4] * is_small as i32).clamp(0, 63);
            if own == 0 {
                return Strength::default();
            }
            let mut inner = own;
            if sharpness > 0 {
                inner >>= if sharpness > 4 { 2 } else { 1 };
                inner = inner.min(9 - sharpness);
            }
            let inner = inner.max(1);
            Strength {
                edge: own * 2 + inner,
                inner,
                rough: i32::from(own >= 15) + i32::from(own >= 40),
            }
        })
    });
    let mut chances: Box<Chances> = Box::new(CHANCES);
    for (own, updates) in chances
        .iter_mut()
        .flatten()
        .flatten()
        .zip(UPDATES.iter().flatten().flatten())
    {
        for (chance, update) in own.iter_mut().zip(updates) {
            if bits.bit(*update) {
                *chance = bits.number(8) as u8;
            }
        }
    }
    let skipped = bits.flag().then(|| bits.number(8) as u8);

    let (sizes, mut body) = rest.split_at_checked((count - 1) * 3).ok_or(DAMAGED)?;
    let mut streams = Vec::with_capacity(count);
    for size in sizes.as_chunks::<3>().0 {
        let size = usize::from(size[0]) | usize::from(size[1]) << 8 | usize::from(size[2]) << 16;
        let (own, rest) = body.split_at(size.min(body.len()));
        streams.push(Bits::new(own));
        body = rest;
    }
    streams.push(Bits::new(body));

    let (across, down) = (width.div_ceil(16), height.div_ceil(16));
    let mut planes = [
        Plane::new(across * 16, down * 16),
        Plane::new(across * 8, down * 8),
        Plane::new(across * 8, down * 8),
    ];
    let mut modes_above = vec![DC; across * 4];
    let mut used_above = vec![[0u8; 9]; across];
    let mut smooths = Vec::with_capacity(across * down);
    let mut own = [0i32; 400];
    for y in 0..down {
        let stream = &mut streams[y % count];
        let mut modes_left = [DC; 4];
        let mut used_left = [0u8; 9];
        for x in 0..across {
            let segment = if has_map {
                if bits.bit(map[0]) {
                    2 + usize::from(bits.bit(map[2]))
                } else {
                    usize::from(bits.bit(map[1]))
                }
            } else {
                0
            };
            let is_skipped = skipped.is_some_and(|chance| bits.bit(chance));
            let mode = if !bits.bit(145) {
                SMALL
            } else if !bits.bit(156) {
                if bits.bit(163) { VE } else { DC }
            } else if bits.bit(128) {
                TM
            } else {
                HE
            };
            let above = &mut modes_above[x * 4..x * 4 + 4];
            let mut modes = [mode; 16];
            if mode == SMALL {
                for at in 0..16 {
                    let (row, column) = (at / 4, at % 4);
                    let likely =
                        &SMALL_MODES[usize::from(above[column])][usize::from(modes_left[row])];
                    modes[at] = bits.small_mode(likely);
                    above[column] = modes[at];
                    modes_left[row] = modes[at];
                }
            } else {
                above.fill(mode);
                modes_left.fill(mode);
            }
            let tint = if !bits.bit(142) {
                DC
            } else if !bits.bit(114) {
                VE
            } else if bits.bit(183) {
                TM
            } else {
                HE
            };
            let mut has_any = false;
            let used = &mut used_above[x];
            if is_skipped {
                let means = (used[8], used_left[8]);
                (*used, used_left) = ([0; 9], [0; 9]);
                if mode == SMALL {
                    (used[8], used_left[8]) = means;
                }
            } else {
                own.fill(0);
                has_any = residue(
                    stream,
                    &chances,
                    &steps[segment],
                    mode == SMALL,
                    used,
                    &mut used_left,
                    &mut own,
                );
            }
            let [bright, blue, red] = &mut planes;
            if mode == SMALL {
                let from = bright.at(x * 16, y * 16);
                let above = from - bright.stride;
                let corner: [u8; 4] = if x + 1 == across && y > 0 {
                    [bright.samples[above + 15]; 4]
                } else {
                    std::array::from_fn(|at| bright.samples[above + 16 + at])
                };
                for (at, mode) in modes.iter().enumerate() {
                    let place = from + at / 4 * 4 * bright.stride + at % 4 * 4;
                    let right = if at % 4 == 3 {
                        corner
                    } else {
                        let above = place - bright.stride + 4;
                        std::array::from_fn(|at| bright.samples[above + at])
                    };
                    bright.predict_small(place, *mode, right);
                    if has_any {
                        bright.add(place, &own[at * 16..at * 16 + 16]);
                    }
                }
            } else {
                bright.predict(x * 16, y * 16, 16, mode);
                if has_any {
                    for at in 0..16 {
                        let place = bright.at(x * 16 + at % 4 * 4, y * 16 + at / 4 * 4);
                        bright.add(place, &own[at * 16..at * 16 + 16]);
                    }
                }
            }
            for (plane, first) in [(blue, 16), (red, 20)] {
                plane.predict(x * 8, y * 8, 8, tint);
                if has_any {
                    for at in 0..4 {
                        let place = plane.at(x * 8 + at % 2 * 4, y * 8 + at / 2 * 4);
                        plane.add(place, &own[(first + at) * 16..(first + at) * 16 + 16]);
                    }
                }
            }
            let strength = strengths[segment][usize::from(mode == SMALL)];
            smooths.push((strength, has_any || mode == SMALL));
        }
    }
    if level > 0 || has_segments {
        for (at, (strength, is_inner)) in smooths.iter().enumerate() {
            if strength.edge > 0 {
                smooth_block(
                    &mut planes,
                    (at % across, at / across),
                    *strength,
                    *is_inner,
                    is_simple,
                );
            }
        }
    }
    color(&planes, &mut out);
    Ok(out)
}

/// Reads the coefficients of a block of 16 by 16 pixels and reports whether
/// there are any. The last of its 25 parts are the means of brightness.
fn residue(
    bits: &mut Bits<'_>,
    chances: &Chances,
    steps: &Steps,
    is_small: bool,
    above: &mut [u8; 9],
    left: &mut [u8; 9],
    own: &mut [i32; 400],
) -> bool {
    let mut has_any = false;
    let (kind, first) = if is_small { (3, 0) } else { (0, 1) };
    if !is_small {
        let before = usize::from(above[8] + left[8]);
        let mut means = [0; 16];
        let count = bits.block(&chances[1], before, 0, steps.means, &mut means);
        (above[8], left[8]) = (u8::from(count > 0), u8::from(count > 0));
        has_any |= count > 0;
        spread(&means, own);
    }
    for at in 0..16 {
        let (row, column) = (at / 4, at % 4);
        let before = usize::from(above[column] + left[row]);
        let out = &mut own[at * 16..at * 16 + 16];
        let count = bits.block(&chances[kind], before, first, steps.bright, out);
        (above[column], left[row]) = (u8::from(count > 0), u8::from(count > 0));
        has_any |= count > 0;
    }
    for at in 0..8 {
        let (plane, row, column) = (at / 4, at % 4 / 2, at % 2);
        let (up, side) = (4 + plane * 2 + column, 4 + plane * 2 + row);
        let before = usize::from(above[up] + left[side]);
        let out = &mut own[(16 + at) * 16..(17 + at) * 16];
        let count = bits.block(&chances[2], before, 0, steps.tint, out);
        (above[up], left[side]) = (u8::from(count > 0), u8::from(count > 0));
        has_any |= count > 0;
    }
    has_any
}

/// Gives every small block its mean.
pub fn spread(means: &[i32; 16], own: &mut [i32]) {
    let mut middle = [0; 16];
    for x in 0..4 {
        let (a, b) = (means[x] + means[x + 12], means[x + 4] + means[x + 8]);
        let (c, d) = (means[x + 4] - means[x + 8], means[x] - means[x + 12]);
        (middle[x], middle[x + 8]) = (a + b, a - b);
        (middle[x + 4], middle[x + 12]) = (d + c, d - c);
    }
    for y in 0..4 {
        let row = &middle[y * 4..y * 4 + 4];
        let (a, b) = (row[0] + 3 + row[3], row[1] + row[2]);
        let (c, d) = (row[1] - row[2], row[0] + 3 - row[3]);
        for (x, value) in [a + b, d + c, a - b, d - c].into_iter().enumerate() {
            own[(y * 4 + x) * 16] = value >> 3;
        }
    }
}

/// Smooths the edges of a block of 16 by 16 pixels.
fn smooth_block(
    planes: &mut [Plane; 3],
    (x, y): (usize, usize),
    own: Strength,
    is_inner: bool,
    is_simple: bool,
) {
    let how = |edge: i32, is_wide: bool| Smooth {
        edge,
        inner: (!is_simple).then_some((own.inner, own.rough)),
        is_wide,
    };
    for (number, plane) in planes.iter_mut().enumerate() {
        let size = if number == 0 { 16 } else { 8 };
        if number > 0 && is_simple {
            return;
        }
        let (at, stride) = (plane.at(x * size, y * size), plane.stride);
        if x > 0 {
            plane.smooth(at, 1, stride, size, how(own.edge + 4, true));
        }
        if is_inner {
            for inner in (4..size).step_by(4) {
                plane.smooth(at + inner, 1, stride, size, how(own.edge, false));
            }
        }
        if y > 0 {
            plane.smooth(at, stride, 1, size, how(own.edge + 4, true));
        }
        if is_inner {
            for inner in (4..size).step_by(4) {
                plane.smooth(at + inner * stride, stride, 1, size, how(own.edge, false));
            }
        }
    }
}

/// Mixes the planes to colors. Color differences are mixed with those of the
/// neighbors.
fn color(planes: &[Plane; 3], out: &mut Bitmap) {
    let (width, height) = (out.width as usize, out.height as usize);
    let (across, down) = (width.div_ceil(2), height.div_ceil(2));
    let mut tints = [vec![0i32; width], vec![0i32; width]];
    for (y, row) in out.pixels.chunks_exact_mut(width).enumerate() {
        let near = y / 2;
        let far = if y % 2 == 0 {
            near.saturating_sub(1)
        } else {
            (near + 1).min(down - 1)
        };
        for (tint, plane) in tints.iter_mut().zip(&planes[1..]) {
            let near = &plane.samples[plane.at(0, near)..][..across];
            let far = &plane.samples[plane.at(0, far)..][..across];
            let sum = |x: usize| i32::from(near[x]) * 3 + i32::from(far[x]);
            for (x, place) in tint.iter_mut().enumerate() {
                let own = x / 2;
                let other = if x % 2 == 0 {
                    own.saturating_sub(1)
                } else {
                    (own + 1).min(across - 1)
                };
                *place = (sum(own) * 3 + sum(other) + 8) >> 4;
            }
        }
        let bright = &planes[0].samples[planes[0].at(0, y)..][..width];
        let cut = |value: i32| (value >> 6).clamp(0, 255) as u8;
        for (x, place) in row.iter_mut().enumerate() {
            let own = i32::from(bright[x]) * 19077 >> 8;
            let (blue, red) = (tints[0][x], tints[1][x]);
            *place = [
                cut(own + (red * 26149 >> 8) - 14234),
                cut(own - (blue * 6419 >> 8) - (red * 13320 >> 8) + 8708),
                cut(own + (blue * 33050 >> 8) - 17685),
                255,
            ];
        }
    }
}
