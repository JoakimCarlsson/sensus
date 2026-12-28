//! Layer III, whose subbands are split into lines that prefix codes hold.

use super::Header;
use super::bank::{Slot, blend};
use super::tables;
use crate::Broken;
use crate::aac::bits::{Bits, Codes, powers, quarter};
use std::f32::consts::FRAC_1_SQRT_2;
use std::sync::LazyLock;

/// How many bytes of the frames before a frame can use.
const BACK: usize = 511;

/// The most bands there are: 8 long ones and 10 times 3 short ones, or fewer.
const BANDS: usize = 39;

/// The widths of the bands of long blocks, by the place of the rate. Quarters of
/// rates have those of 22.05 kHz but for the lowest.
const LONG: [[u8; 22]; 6] = [
    [
        4, 4, 4, 4, 4, 4, 6, 6, 8, 8, 10, 12, 16, 20, 24, 28, 34, 42, 50, 54, 76, 158,
    ],
    [
        4, 4, 4, 4, 4, 4, 6, 6, 6, 8, 10, 12, 16, 18, 22, 28, 34, 40, 46, 54, 54, 192,
    ],
    [
        4, 4, 4, 4, 4, 4, 6, 6, 8, 10, 12, 16, 20, 24, 30, 38, 46, 56, 68, 84, 102, 26,
    ],
    [
        6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54,
    ],
    [
        6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 18, 22, 26, 32, 38, 46, 54, 62, 70, 76, 36,
    ],
    [
        12, 12, 12, 12, 12, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 76, 90, 2, 2, 2, 2, 2,
    ],
];

/// The widths of the bands of short blocks. Quarters of rates have those of 16
/// kHz but for the lowest.
const SHORT: [[u8; 13]; 7] = [
    [4, 4, 4, 4, 6, 8, 10, 12, 14, 18, 22, 30, 56],
    [4, 4, 4, 4, 6, 6, 10, 12, 14, 16, 20, 26, 66],
    [4, 4, 4, 4, 6, 8, 12, 16, 20, 26, 34, 42, 12],
    [4, 4, 4, 6, 6, 8, 10, 14, 18, 26, 32, 42, 18],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 32, 44, 12],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 30, 40, 18],
    [8, 8, 8, 12, 16, 20, 24, 28, 36, 2, 2, 2, 26],
];

/// What is added to the factors of long bands when a flag says so.
const EXTRA: [u8; 22] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0,
];

/// The codes of pairs of values, by the number of their table; the last is that
/// of four values.
static CODES: LazyLock<Vec<Codes>> = LazyLock::new(|| {
    let lists: [&'static [u16]; 16] = [
        &tables::PAIRS1,
        &tables::PAIRS2,
        &tables::PAIRS3,
        &tables::PAIRS5,
        &tables::PAIRS6,
        &tables::PAIRS7,
        &tables::PAIRS8,
        &tables::PAIRS9,
        &tables::PAIRS10,
        &tables::PAIRS11,
        &tables::PAIRS12,
        &tables::PAIRS13,
        &tables::PAIRS15,
        &tables::PAIRS16,
        &tables::PAIRS24,
        &tables::QUADS,
    ];
    lists.into_iter().map(Codes::new).collect()
});

/// Returns the code of a table and how many bits more its highest value takes.
/// There is nothing for tables without values.
fn code(table: u32) -> Option<(&'static Codes, u32)> {
    /// The bits of the tables from 16 on.
    const MORE: [u8; 16] = [1, 2, 3, 4, 6, 8, 10, 13, 4, 5, 6, 7, 8, 9, 11, 13];
    let (at, more) = match table {
        1..=3 => (table - 1, 0),
        5..=13 => (table - 2, 0),
        15 => (12, 0),
        16..=31 => (13 + (table - 16) / 8, MORE[table as usize - 16]),
        _ => return None,
    };
    Some((&CODES[at as usize], u32::from(more)))
}

/// What describes one channel of a granule.
#[derive(Clone, Copy)]
struct Part {
    /// How many bits its factors and lines take.
    size: usize,
    /// How many lines come in pairs.
    paired: usize,
    /// The gain of all lines.
    gain: i32,
    /// The number that tells the sizes of the factors.
    compress: usize,
    /// The kind of its blocks: 2 is short.
    kind: usize,
    /// Whether the lowest two subbands have long blocks all the same.
    mixed: bool,
    /// The tables of the three regions of pairs.
    tables: [u32; 3],
    /// Where the first two regions end.
    ends: [usize; 2],
    /// The gains of the three short blocks.
    gains: [i32; 3],
    /// Whether the factors of high bands are raised.
    raised: bool,
    /// How many halves of a power of 2 a factor stands for: 1 or 2.
    scale: i32,
    /// Whether the lines behind the pairs are coded in plain bits.
    flat: bool,
    /// The factors of the bands; those of short blocks take turns.
    factors: [u8; BANDS],
    /// The factors that say that a band has no direction.
    limits: [u8; BANDS],
    /// The widths of the bands.
    widths: [u8; BANDS],
    /// How many bands are long.
    longs: usize,
    /// How many bands there are.
    bands: usize,
}

impl Part {
    /// What is not there.
    const NONE: Self = Self {
        size: 0,
        paired: 0,
        gain: 0,
        compress: 0,
        kind: 0,
        mixed: false,
        tables: [0; 3],
        ends: [0; 2],
        gains: [0; 3],
        raised: false,
        scale: 1,
        flat: false,
        factors: [0; BANDS],
        limits: [0; BANDS],
        widths: [0; BANDS],
        longs: 0,
        bands: 0,
    };

    /// Reads the description of a channel of a granule.
    fn read(bits: &mut Bits, header: &Header) -> Self {
        let low = header.low();
        let long = &LONG[match header.place {
            5..8 => 3,
            8 => 5,
            place => place,
        }];
        let mut part = Self {
            size: bits.take(12) as usize,
            paired: 2 * bits.take(9).min(288) as usize,
            gain: bits.take(8) as i32,
            compress: bits.take(if low { 9 } else { 4 }) as usize,
            ..Self::NONE
        };
        let until = |bands: usize| {
            long[..bands.min(22)]
                .iter()
                .map(|&width| usize::from(width))
                .sum()
        };
        if bits.flag() {
            part.kind = bits.take(2) as usize;
            part.mixed = bits.flag();
            part.tables = [bits.take(5), bits.take(5), 0];
            part.gains = std::array::from_fn(|_| bits.take(3) as i32);
            let first = match (part.kind, header.place) {
                (2, 8) => 72,
                (2, _) => 36,
                _ => until(8),
            };
            part.ends = [first, 576];
        } else {
            part.tables = std::array::from_fn(|_| bits.take(5));
            let first = bits.take(4) as usize + 1;
            let second = first + bits.take(3) as usize + 1;
            part.ends = [until(first), until(second)];
        }
        part.raised = !low && bits.flag();
        part.scale = 1 + bits.take(1) as i32;
        part.flat = bits.flag();
        part.lay_out(header, long);
        part
    }

    /// Finds the widths of the bands.
    fn lay_out(&mut self, header: &Header, long: &[u8; 22]) {
        let short = &SHORT[match header.place {
            6 | 7 => 5,
            8 => 6,
            place => place,
        }];
        let (longs, from) = match (self.kind, self.mixed) {
            (2, true) => (if header.low() { 6 } else { 8 }, 3),
            (2, false) => (0, 0),
            _ => (22, 13),
        };
        self.widths[..longs].copy_from_slice(&long[..longs]);
        self.longs = longs;
        self.bands = longs;
        for &width in &short[from..] {
            self.widths[self.bands..self.bands + 3].fill(width);
            self.bands += 3;
        }
    }

    /// Reads the factors at full rates. `known` are those of the granule before
    /// with flags that say which of four groups to take from there.
    fn read_factors(&mut self, bits: &mut Bits, known: Option<(&Self, u32)>) {
        /// The sizes of the factors of low and of high bands.
        const SIZES: [(u8, u8); 16] = [
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (3, 0),
            (1, 1),
            (1, 2),
            (1, 3),
            (2, 1),
            (2, 2),
            (2, 3),
            (3, 1),
            (3, 2),
            (3, 3),
            (4, 2),
            (4, 3),
        ];
        let (low, high) = SIZES[self.compress];
        self.limits = [7; BANDS];
        if self.kind == 2 {
            let split = if self.mixed { 17 } else { 18 };
            for at in 0..self.bands - 3 {
                self.factors[at] = bits.take(u32::from(if at < split { low } else { high })) as u8;
            }
            return;
        }
        for (group, bands) in [0..6, 6..11, 11..16, 16..21].into_iter().enumerate() {
            match known {
                Some((before, flags)) if flags >> (3 - group) & 1 == 1 => {
                    self.factors[bands.clone()].copy_from_slice(&before.factors[bands]);
                }
                _ => {
                    let size = u32::from(if group < 2 { low } else { high });
                    self.factors[bands].fill_with(|| bits.take(size) as u8);
                }
            }
        }
    }

    /// Reads the factors at lower rates. `directed` says that they may be
    /// directions.
    fn read_low_factors(&mut self, bits: &mut Bits, directed: bool) {
        /// How many factors there are of each of four sizes, for long, short and
        /// mixed blocks.
        const COUNTS: [[[u8; 4]; 3]; 6] = [
            [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
            [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
            [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
            [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
            [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
            [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
        ];
        let code = if directed {
            self.compress / 2
        } else {
            self.compress
        };
        let (row, sizes) = match (directed, code) {
            (false, 0..400) => (0, [code / 80, code / 16 % 5, code / 4 % 4, code % 4]),
            (false, 400..500) => (1, [(code - 400) / 20, (code - 400) / 4 % 5, code % 4, 0]),
            (false, _) => (2, [(code - 500) / 3, (code - 500) % 3, 0, 0]),
            (true, 0..180) => (3, [code / 36, code % 36 / 6, code % 6, 0]),
            (true, 180..244) => (4, [(code - 180) / 16, (code - 180) / 4 % 4, code % 4, 0]),
            (true, _) => (5, [(code - 244) / 3, (code - 244) % 3, 0, 0]),
        };
        self.raised = row == 2;
        let column = match (self.kind, self.mixed) {
            (2, false) => 1,
            (2, true) => 2,
            _ => 0,
        };
        let mut at = 0;
        for (&count, size) in COUNTS[row][column].iter().zip(sizes) {
            for _ in 0..count {
                self.factors[at] = bits.take(size as u32) as u8;
                self.limits[at] = if size == 0 { u8::MAX } else { (1 << size) - 1 };
                at += 1;
            }
        }
    }

    /// Reads the lines, which end at a place of the bits, without their gains.
    fn read_lines(&self, bits: &mut Bits, end: usize, lines: &mut [f32; 576]) {
        let powers = powers();
        let mut at = 0;
        for (table, stop) in self
            .tables
            .into_iter()
            .zip([self.ends[0], self.ends[1], 576])
        {
            let stop = stop.min(self.paired);
            let Some((codes, more)) = code(table) else {
                at = at.max(stop);
                continue;
            };
            while at < stop && bits.at() < end {
                let symbol = codes.read(bits);
                for value in [symbol / 16, symbol % 16] {
                    if value > 0 {
                        let mut value = value;
                        if value == 15 && more > 0 {
                            value += bits.take(more) as usize;
                        }
                        let power = powers[value];
                        lines[at] = if bits.flag() { -power } else { power };
                    }
                    at += 1;
                }
            }
        }
        at = self.paired;
        while at + 4 <= 576 && bits.at() < end {
            let symbol = if self.flat {
                15 - bits.take(4) as usize
            } else {
                CODES[15].read(bits)
            };
            let mut four = [0.0; 4];
            for (place, line) in four.iter_mut().enumerate() {
                if symbol >> (3 - place) & 1 == 1 {
                    *line = if bits.flag() { -1.0 } else { 1.0 };
                }
            }
            if bits.at() > end {
                return;
            }
            lines[at..at + 4].copy_from_slice(&four);
            at += 4;
        }
    }

    /// Applies the gains of the bands.
    fn scale_lines(&self, lines: &mut [f32; 576]) {
        let mut rest = &mut lines[..];
        for band in 0..self.bands {
            let long = band < self.longs;
            let extra = if self.raised && long { EXTRA[band] } else { 0 };
            let mut power = self.gain - 210;
            power -= 2 * self.scale * i32::from(self.factors[band] + extra);
            if !long {
                power -= 8 * self.gains[(band - self.longs) % 3];
            }
            let gain = quarter(power);
            let (lines, more) = rest.split_at_mut(usize::from(self.widths[band]));
            lines.iter_mut().for_each(|line| *line *= gain);
            rest = more;
        }
    }

    /// Puts the lines of short blocks next to each other that are of the same
    /// frequency.
    fn reorder(&self, lines: &mut [f32; 576]) {
        let from = *lines;
        let mut start: usize = self.widths[..self.longs]
            .iter()
            .map(|&width| usize::from(width))
            .sum();
        for band in (self.longs..self.bands).step_by(3) {
            let width = usize::from(self.widths[band]);
            for at in 0..3 * width {
                lines[start + at % width * 3 + at / width] = from[start + at];
            }
            start += 3 * width;
        }
    }

    /// Undoes what the subbands take from their neighbors.
    fn smooth(&self, lines: &mut [f32; 576]) {
        /// The factors of the lines around a border, from it on.
        const TURNS: [(f32, f32); 8] = [
            (0.857_492_9, -0.514_495_76),
            (0.881_742, -0.471_731_97),
            (0.949_628_65, -0.313_377_44),
            (0.983_314_6, -0.181_913_2),
            (0.995_517_8, -0.094_574_19),
            (0.999_160_6, -0.040_965_58),
            (0.999_899_2, -0.014_198_569),
            (0.999_993_14, -0.003_699_974_7),
        ];
        let borders = match (self.kind, self.mixed) {
            (2, false) => 0,
            (2, true) => 1,
            _ => 31,
        };
        for border in 1..=borders {
            let (below, above) = lines.split_at_mut(18 * border);
            for ((low, high), (same, other)) in below.iter_mut().rev().zip(above).zip(TURNS) {
                (*low, *high) = (*low * same - *high * other, *high * same + *low * other);
            }
        }
    }
}

/// Turns the middle and the difference of two channels into the left and the
/// right one.
fn split(left: &mut [f32], right: &mut [f32]) {
    for (left, right) in left.iter_mut().zip(right) {
        let (middle, side) = (*left * FRAC_1_SQRT_2, *right * FRAC_1_SQRT_2);
        (*left, *right) = (middle + side, middle - side);
    }
}

/// Returns the shares of the left and the right channel of a direction.
fn shares(direction: u8, part: &Part, low: bool) -> (f32, f32) {
    if low {
        let share = quarter(-(1 + (part.compress as i32 & 1)) * ((i32::from(direction) + 1) >> 1));
        return if direction % 2 == 1 {
            (share, 1.0)
        } else {
            (1.0, share)
        };
    }
    let (sine, cosine) = (f32::from(direction) * std::f32::consts::PI / 12.0).sin_cos();
    (sine / (sine + cosine), cosine / (sine + cosine))
}

/// Spreads bands of the left channel over both where the right one has nothing
/// from there on, and splits the others if `middle` says so. `part` is that of the
/// right channel.
///
/// The last band has the direction of the one before. At lower rates that is the
/// middle when the one before has none, as in the reference decoder.
fn direct(part: &Part, low: bool, middle: bool, lines: &mut [[f32; 576]; 2]) {
    let [left, right] = lines;
    let mut empty = [true; 3];
    let mut end = 576;
    for band in (0..part.bands).rev() {
        let start = end - usize::from(part.widths[band]);
        let short = band >= part.longs;
        let step = if short { 3 } else { 1 };
        let last = band + step >= part.bands;
        let from = if last { band - step } else { band };
        let before = start
            - part.widths[from..band]
                .iter()
                .map(|&width| usize::from(width))
                .sum::<usize>();
        let heard = right[before..before + usize::from(part.widths[from])]
            .iter()
            .any(|&line| line != 0.0);
        let direction = if low && last && heard {
            0
        } else {
            part.factors[from]
        };
        let (left, right) = (&mut left[start..end], &mut right[start..end]);
        end = start;
        let windows = if short {
            let window = (band - part.longs) % 3;
            window..window + 1
        } else {
            0..3
        };
        let silent = right.iter().all(|&line| line == 0.0);
        let directed = silent && empty[windows.clone()] == [true; 3][windows.clone()];
        if !directed {
            empty[windows].fill(false);
        }
        let known = if low {
            direction != part.limits[from]
        } else {
            direction < 7
        };
        if directed && known {
            let shares = shares(direction, part, low);
            for (left, right) in left.iter_mut().zip(right) {
                (*left, *right) = (*left * shares.0, *left * shares.1);
            }
        } else if middle {
            split(left, right);
        }
    }
}

/// What layer III keeps between frames.
pub struct Granules {
    /// The last bytes of the frames before, then those of the frame.
    data: Vec<u8>,
    /// What is left over of each channel for the next granule.
    past: [[Slot; 18]; 2],
}

impl Granules {
    /// Starts without any frames before.
    pub fn new() -> Self {
        Self {
            data: Vec::new(),
            past: [[[0.0; 32]; 18]; 2],
        }
    }

    /// Reads what a frame holds behind its header. Granules that need lost
    /// frames are silent.
    ///
    /// # Errors
    ///
    /// Fails when the frame ends within the description of its granules.
    pub fn read(
        &mut self,
        body: &[u8],
        header: &Header,
        slots: &mut [Vec<Slot>; 2],
    ) -> Result<(), Broken> {
        let low = header.low();
        let count = if low { 1 } else { 2 };
        let size = match (low, header.channels) {
            (false, 1) => 17,
            (true, 1) => 9,
            (true, _) => 17,
            _ => 32,
        };
        let (side, main) = body
            .split_at_checked(size)
            .ok_or(Broken("frame cut short"))?;
        let bits = &mut Bits::new(side);
        let back = bits.take(if low { 8 } else { 9 }) as usize;
        bits.skip(match (low, header.channels) {
            (false, 1) => 5,
            (false, _) => 3,
            (true, channels) => channels,
        });
        let mut flags = [0; 2];
        if !low {
            flags[..header.channels].fill_with(|| bits.take(4));
        }
        let mut parts = [[Part::NONE; 2]; 2];
        for granule in &mut parts[..count] {
            granule[..header.channels].fill_with(|| Part::read(bits, header));
        }

        let lost = back.saturating_sub(self.data.len());
        self.data.drain(..self.data.len().saturating_sub(back));
        self.data.splice(..0, std::iter::repeat_n(0, lost));
        self.data.extend_from_slice(main);
        let start = 4 + 2 * usize::from(header.checked) + size;
        let missing = header.length.saturating_sub(start + main.len());
        self.data.resize(self.data.len() + missing, 0);

        let data = std::mem::take(&mut self.data);
        let mut from = 0;
        for at in 0..count {
            let mut lines = [[0.0; 576]; 2];
            for channel in 0..header.channels {
                let (before, now) = parts.split_at_mut(at);
                let part = &mut now[0][channel];
                let end = from + part.size;
                if from >= 8 * lost && end <= 8 * data.len() {
                    let bits = &mut Bits::new(&data);
                    bits.go(from);
                    if low {
                        let directed =
                            channel == 1 && header.joint.is_some_and(|joint| joint & 1 == 1);
                        part.read_low_factors(bits, directed);
                    } else {
                        let known = before
                            .first()
                            .map(|before| (&before[channel], flags[channel]));
                        part.read_factors(bits, known);
                    }
                    part.read_lines(bits, end, &mut lines[channel]);
                    part.scale_lines(&mut lines[channel]);
                }
                from = end;
            }
            let range = 18 * at..18 * at + 18;
            self.render(
                header,
                &parts[at],
                &mut lines,
                slots.each_mut().map(|list| &mut list[range.clone()]),
            );
        }
        self.data = data;
        let kept = (self.data.len() - lost).min(BACK);
        self.data.drain(..self.data.len() - kept);
        Ok(())
    }

    /// Turns the lines of a granule into slots.
    fn render(
        &mut self,
        header: &Header,
        parts: &[Part; 2],
        lines: &mut [[f32; 576]; 2],
        slots: [&mut [Slot]; 2],
    ) {
        match header.joint {
            Some(joint) if joint & 1 == 1 => {
                direct(&parts[1], header.low(), joint & 2 == 2, lines);
            }
            Some(2) => {
                let [left, right] = lines;
                split(left, right);
            }
            _ => {}
        }
        for (channel, slots) in slots.into_iter().enumerate().take(header.channels) {
            let (part, lines) = (&parts[channel], &mut lines[channel]);
            if part.kind == 2 {
                part.reorder(lines);
            }
            part.smooth(lines);
            let used = lines
                .iter()
                .rposition(|&line| line != 0.0)
                .map_or(0, |last| last / 18 + 1);
            blend(
                lines,
                (part.kind, part.mixed),
                used,
                &mut self.past[channel],
                slots,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bands cover all lines at every rate.
    #[test]
    fn bands() {
        let sum = |list: &[u8]| list.iter().map(|&width| usize::from(width)).sum::<usize>();
        assert!(LONG.iter().all(|list| sum(list) == 576));
        assert!(SHORT.iter().all(|list| sum(list) == 192));
        for speed in [0x90, 0x94, 0x98] {
            for kind in [0xfb, 0xf3, 0xe3] {
                let header = Header::read(&[0xff, kind, speed, 0]).unwrap();
                for (kind, mixed) in [(0, false), (2, false), (2, true)] {
                    let mut data = [0; 8];
                    let size = if header.low() { 38 } else { 33 };
                    let word = 1u64 << 63 | (kind as u64) << 61 | u64::from(mixed) << 60;
                    data.copy_from_slice(&(word >> size).to_be_bytes());
                    let part = Part::read(&mut Bits::new(&data), &header);
                    assert_eq!((part.kind, part.mixed), (kind, mixed));
                    assert_eq!(sum(&part.widths[..part.bands]), 576);
                }
            }
        }
    }
}
