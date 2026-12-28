//! Decodes the blocks of a frame of VP8.

use super::bits::Bits;
use super::blocks::{
    ABOVE, BANDS, LARGE, ORDER, Steps, add, add_mean, predict, predict_small, spread,
};
use super::header::{Header, Kept};
use super::modes::{Guess, Info, Modes, Place, SMALL, Side, Vector};
use super::motion::{Target, Weights};
use super::reference::{ROOM, Reference, Square};
use super::smooth::Field;

/// The weights for sixteenths of the way to the next sample, of which only
/// every second one is used.
pub(super) const FILTERS: [Weights; 16] = every_second([
    [0, 0, 0, 128, 0, 0, 0, 0],
    [0, 0, -6, 123, 12, -1, 0, 0],
    [0, 2, -11, 108, 36, -8, 1, 0],
    [0, 0, -9, 93, 50, -6, 0, 0],
    [0, 3, -16, 77, 77, -16, 3, 0],
    [0, 0, -6, 50, 93, -9, 0, 0],
    [0, 1, -8, 36, 108, -11, 2, 0],
    [0, 0, -1, 12, 123, -6, 0, 0],
]);
/// The same for frames that only mix two samples.
const PLAIN_FILTERS: [Weights; 16] = every_second([
    [0, 0, 0, 128, 0, 0, 0, 0],
    [0, 0, 0, 112, 16, 0, 0, 0],
    [0, 0, 0, 96, 32, 0, 0, 0],
    [0, 0, 0, 80, 48, 0, 0, 0],
    [0, 0, 0, 64, 64, 0, 0, 0],
    [0, 0, 0, 48, 80, 0, 0, 0],
    [0, 0, 0, 32, 96, 0, 0, 0],
    [0, 0, 0, 16, 112, 0, 0, 0],
]);

/// Spreads eight filters over sixteen places.
const fn every_second(own: [Weights; 8]) -> [Weights; 16] {
    let mut out = [[0; 8]; 16];
    let mut at = 0;
    while at < 8 {
        out[at * 2] = own[at];
        at += 1;
    }
    out
}

/// The coefficients of a block of 16 by 16 pixels.
struct Residue {
    /// Those of its 24 small blocks.
    blocks: [[i16; 16]; 24],
    /// Up to where there may be any.
    reaches: [u8; 24],
}

/// Reads the coefficients of a small block from one on and returns up to where
/// there may be any.
#[inline]
fn read_block(
    bits: &mut Bits<'_>,
    chances: &[[[u8; 11]; 3]; 8],
    before: u8,
    first: usize,
    steps: [i32; 2],
    out: &mut [i16; 16],
) -> u8 {
    let mut at = first;
    let mut own = &chances[usize::from(BANDS[at])][usize::from(before)];
    if !bits.bit(own[0]) {
        return 0;
    }
    loop {
        while !bits.bit(own[1]) {
            at += 1;
            if at == 16 {
                return 16;
            }
            own = &chances[usize::from(BANDS[at])][0];
        }
        let next = &chances[usize::from(BANDS[at + 1])];
        let value;
        if bits.bit(own[2]) {
            value = read_large(bits, own);
            own = &next[2];
        } else {
            value = 1;
            own = &next[1];
        }
        let value = if bits.flag() { -value } else { value };
        out[usize::from(ORDER[at])] = (value * steps[usize::from(at > 0)]) as i16;
        at += 1;
        if at == 16 || !bits.bit(own[0]) {
            return at as u8;
        }
    }
}

/// Reads a coefficient that is larger than one.
fn read_large(bits: &mut Bits<'_>, own: &[u8; 11]) -> i32 {
    if !bits.bit(own[3]) {
        if !bits.bit(own[4]) {
            return 2;
        }
        return 3 + i32::from(bits.bit(own[5]));
    }
    let kind = if !bits.bit(own[6]) {
        usize::from(bits.bit(own[7]))
    } else if !bits.bit(own[8]) {
        2 + usize::from(bits.bit(own[9]))
    } else {
        4 + usize::from(bits.bit(own[10]))
    };
    let (least, chances) = LARGE[kind];
    let more = |all: i32, chance: &u8| all << 1 | i32::from(bits.bit(*chance));
    least + chances.iter().fold(0, more)
}

impl Residue {
    /// Reads the coefficients of a block and reports whether there are any.
    /// `is_small` says that there are no means apart from the rest.
    fn read(
        &mut self,
        bits: &mut Bits<'_>,
        chances: &[[[[u8; 11]; 3]; 8]; 4],
        steps: &Steps,
        is_small: bool,
        (above, left): (&mut [u8; 9], &mut [u8; 9]),
    ) -> bool {
        let mut has_any = false;
        let mut means = None;
        let (kind, first) = if is_small { (3, 0) } else { (0, 1) };
        if !is_small {
            let mut own = [0; 16];
            let before = above[8] + left[8];
            let reach = read_block(bits, &chances[1], before, 0, steps.means, &mut own);
            (above[8], left[8]) = (u8::from(reach > 0), u8::from(reach > 0));
            if reach > 0 {
                has_any = true;
                means = Some(spread(&own));
            }
        }
        for at in 0..24 {
            let (kind, first, steps, up, side) = if at < 16 {
                (kind, first, steps.bright, at % 4, at / 4)
            } else {
                let plane = 4 + (at - 16) / 4 * 2;
                (2, 0, steps.tint, plane + at % 2, plane + at % 4 / 2)
            };
            let own = &mut self.blocks[at];
            if self.reaches[at] > 0 {
                *own = [0; 16];
            }
            let before = above[up] + left[side];
            let reach = read_block(bits, &chances[kind], before, first, steps, own);
            (above[up], left[side]) = (u8::from(reach > 0), u8::from(reach > 0));
            has_any |= reach > 0;
            self.reaches[at] = reach;
            if let Some(means) = means.filter(|_| at < 16) {
                own[0] = means[at];
                self.reaches[at] = reach.max(1);
            }
        }
        has_any
    }

    /// Adds what a small block differs from its prediction.
    #[inline]
    fn add(&self, field: &mut Field<'_>, at: usize, block: usize) {
        let own = &self.blocks[block];
        match self.reaches[block] {
            0 => {}
            1 => add_mean(field.samples, field.stride, at, own[0]),
            _ => add(field.samples, field.stride, at, own),
        }
    }
}

/// What is needed to decode the blocks of a frame.
pub(super) struct Blocks<'f, 'd> {
    /// What is written before them.
    pub header: &'f Header,
    /// What stays from frame to frame.
    pub kept: &'f Kept,
    /// The bits of the modes.
    pub bits: Bits<'d>,
    /// The bits of the coefficients.
    pub streams: Vec<Bits<'d>>,
    /// The pictures that blocks may come from.
    pub references: [Option<Reference<'f, u8>>; 3],
    /// How many blocks there are in a row and in a column.
    pub extent: (usize, usize),
}

impl Blocks<'_, '_> {
    /// Decodes all blocks and adds how each is smoothed. Returns nothing if
    /// one comes from a picture that is missing.
    pub fn decode(
        &mut self,
        fields: &mut [Field<'_>; 3],
        segments: &mut [u8],
        smooths: &mut Vec<(super::smooth::Strength, bool)>,
    ) -> Option<()> {
        let (across, down) = self.extent;
        let header = self.header;
        let mut above = vec![Side::default(); across];
        let mut residue = Residue {
            blocks: [[0; 16]; 24],
            reaches: [0; 24],
        };
        let mut room = vec![0; ROOM];
        for y in 0..down {
            let stream = y % self.streams.len();
            let mut left = Side::default();
            let mut corner = Info::default();
            for x in 0..across {
                let segment = &mut segments[y * across + x];
                if let Some(map) = &header.map {
                    *segment = self.bits.tree(&[2, 4, 0, -1, -2, -3], map);
                }
                let segment = if header.has_segments {
                    usize::from(*segment)
                } else {
                    0
                };
                let is_skipped = header.skipped.is_some_and(|chance| self.bits.bit(chance));
                let up = &mut above[x];
                let next = up.info;
                let mut modes = Modes {
                    bits: &mut self.bits,
                    chances: &self.kept.chances,
                    biases: self.kept.biases,
                };
                let (info, guess) = match header.likely {
                    None => modes.read_key(up, &mut left),
                    Some(likely) => {
                        let place = Place {
                            at: (x, y),
                            extent: self.extent,
                        };
                        modes.read(likely, place, up, &mut left, corner)
                    }
                };
                corner = next;
                let is_small = info.is_small();
                let mut has_any = false;
                if is_skipped {
                    let count = if is_small { 8 } else { 9 };
                    up.used[..count].fill(0);
                    left.used[..count].fill(0);
                } else {
                    has_any = residue.read(
                        &mut self.streams[stream],
                        &self.kept.chances.tokens,
                        &header.steps[segment],
                        is_small,
                        (&mut up.used, &mut left.used),
                    );
                }
                let residue = has_any.then_some(&residue);
                if info.reference > 0 {
                    let reference = self.references[usize::from(info.reference) - 1].as_ref()?;
                    let filters = if header.is_plain {
                        &PLAIN_FILTERS
                    } else {
                        &FILTERS
                    };
                    let how = (filters, header.is_whole);
                    fetch_block(reference, how, (x, y), (&info, &guess), fields, &mut room);
                    if let Some(residue) = residue {
                        add_bright(residue, &mut fields[0], (x, y));
                    }
                } else {
                    guess_bright(&mut fields[0], (x, y), across, &info, &guess, residue);
                    for tint in &mut fields[1..] {
                        predict(tint.samples, tint.stride, (x * 8, y * 8), 8, guess.tint);
                    }
                }
                if let Some(residue) = residue {
                    for (plane, tint) in fields[1..].iter_mut().enumerate() {
                        for at in 0..4 {
                            let row = (y * 8 + at / 2 * 4) * tint.stride;
                            residue.add(tint, row + x * 8 + at % 2 * 4, 16 + plane * 4 + at);
                        }
                    }
                }
                let strengths = &header.strengths[segment][usize::from(info.reference)];
                smooths.push((strengths[info.kind()], has_any || is_small));
            }
        }
        Some(())
    }
}

/// Predicts a block from another picture with some filters. `is_whole` says that
/// colour only comes from whole samples.
pub(super) fn fetch_block(
    reference: &Reference<'_, u8>,
    (filters, is_whole): (&[Weights; 16], bool),
    (x, y): (usize, usize),
    (info, guess): (&Info, &Guess),
    fields: &mut [Field<'_>; 3],
    room: &mut [u8],
) {
    let mut fetch = |plane: usize, (x, y): (usize, usize), size: usize, (across, down)| {
        let field = &mut fields[plane];
        let to = Target {
            at: y * field.stride + x,
            samples: field.samples,
            stride: field.stride,
        };
        let square = Square {
            x,
            y,
            width: size,
            height: size,
        };
        let halves = (plane > 0, plane > 0);
        let vector = (across, down);
        reference.predict(plane, halves, square, vector, filters, false, room, to);
    };
    let bright = |own: Vector| (own.x * 4, own.y * 4);
    let tint = |own: Vector| {
        let whole = if is_whole { !7 } else { !0 };
        ((own.x & whole) * 2, (own.y & whole) * 2)
    };
    let (left, top) = (x * 16, y * 16);
    if !info.is_small() {
        fetch(0, (left, top), 16, bright(info.vector));
        for plane in 1..3 {
            fetch(plane, (x * 8, y * 8), 8, tint(info.vector));
        }
        return;
    }
    for at in 0..4 {
        let (right, below) = (at % 2, at / 2);
        let first = below * 8 + right * 2;
        let own = [0, 1, 4, 5].map(|more| guess.vectors[first + more]);
        let place = (left + right * 8, top + below * 8);
        if guess.is_fine {
            for (part, own) in own.iter().enumerate() {
                let place = (place.0 + part % 2 * 4, place.1 + part / 2 * 4);
                fetch(0, place, 4, bright(*own));
            }
        } else {
            fetch(0, place, 8, bright(own[0]));
        }
        let mean = |get: fn(&Vector) -> i32| {
            let sum: i32 = own.iter().map(get).sum();
            (sum + if sum < 0 { -2 } else { 2 }) / 4
        };
        let own = tint(Vector {
            y: mean(|own| own.y),
            x: mean(|own| own.x),
        });
        for plane in 1..3 {
            fetch(plane, (x * 8 + right * 4, y * 8 + below * 4), 4, own);
        }
    }
}

/// Adds what the brightness of a block differs from its prediction.
fn add_bright(residue: &Residue, field: &mut Field<'_>, (x, y): (usize, usize)) {
    for at in 0..16 {
        let place = (y * 16 + at / 4 * 4) * field.stride + x * 16 + at % 4 * 4;
        residue.add(field, place, at);
    }
}

/// Predicts the brightness of a block from its neighbors and adds what it
/// differs from that. `across` is how many blocks there are in a row.
fn guess_bright(
    field: &mut Field<'_>,
    (x, y): (usize, usize),
    across: usize,
    info: &Info,
    guess: &Guess,
    residue: Option<&Residue>,
) {
    let stride = field.stride;
    if info.mode != SMALL {
        predict(field.samples, stride, (x * 16, y * 16), 16, info.mode);
        if let Some(residue) = residue {
            add_bright(residue, field, (x, y));
        }
        return;
    }
    for (at, mode) in guess.modes.iter().enumerate() {
        let place = small_place(stride, (x, y), at);
        let beyond = beyond(field, (x, y), across, at);
        let own = (place % stride, place / stride);
        predict_small(field.samples, stride, own, *mode, beyond);
        if let Some(residue) = residue {
            residue.add(field, place, at);
        }
    }
}

/// Returns where a small block of the brightness of a block starts.
pub(super) fn small_place(stride: usize, (x, y): (usize, usize), at: usize) -> usize {
    (y * 16 + at / 4 * 4) * stride + x * 16 + at % 4 * 4
}

/// Returns the four samples above to the right of a small block. `across` is how
/// many blocks there are in a row.
pub(super) fn beyond(
    field: &Field<'_>,
    (x, y): (usize, usize),
    across: usize,
    at: usize,
) -> [u8; 4] {
    let stride = field.stride;
    let four = |at: usize| std::array::from_fn(|near| field.samples[at + near]);
    if y == 0 && (at < 4 || at % 4 == 3) {
        [ABOVE; 4]
    } else if at % 4 < 3 {
        four(small_place(stride, (x, y), at) - stride + 4)
    } else {
        let above = small_place(stride, (x, y), 3) - stride;
        if x + 1 == across {
            [field.samples[above + 3]; 4]
        } else {
            four(above + 4)
        }
    }
}
