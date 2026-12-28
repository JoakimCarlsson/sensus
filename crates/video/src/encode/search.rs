//! Finds where blocks come from in other pictures.

use super::measure::Measure;
use super::picture::{BORDER, Bordered};
use crate::vp8::motion::Source;
use crate::vp8::pool::share_out;

/// How many pixels there are on a side of the blocks of a [`Field`].
pub(crate) const COARSE: usize = 32;
/// How far is looked for them, in samples of a quarter picture.
const COARSE_REACH: i32 = 12;
/// How many steps to a better place are taken at most.
const MOST_STEPS: usize = 24;
/// How many pixels a block is moved at most in each direction. VP9 and AV1 cannot
/// write that a vector differs by 2048 pixels or more from the one expected.
const REACH: i32 = 1000;

/// Where a block comes from, in whole pixels or parts of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Move {
    /// To the right.
    pub x: i32,
    /// Downwards.
    pub y: i32,
}

impl Move {
    /// Makes one.
    pub const fn new(x: i32, y: i32) -> Move {
        Move { x, y }
    }

    /// Returns about how many bits it needs when another is expected.
    #[inline(always)]
    pub fn bits(self, expected: Move) -> u32 {
        let part = |own: i32| 2 * (32 - own.unsigned_abs().leading_zeros());
        2 + part(self.x - expected.x) + part(self.y - expected.y)
    }
}

/// Looks for a block in another picture.
#[derive(Clone, Copy)]
pub(crate) struct Search<'s, P> {
    /// The block.
    pub own: Source<'s, P>,
    /// Its place, in pixels.
    pub place: (usize, usize),
    /// Samples in a row, a multiple of four.
    pub width: usize,
    /// Its rows.
    pub height: usize,
    /// The other picture.
    pub other: &'s Bordered<P>,
    /// Which move costs the fewest bits, in parts of pixels.
    pub expected: Move,
    /// How many parts of pixels there are, as a power of two.
    pub parts: u32,
    /// What a bit costs, in 16ths of a difference of one.
    pub price: u32,
}

impl<P: Measure> Search<'_, P> {
    /// Returns what a move in whole pixels costs, for which [`Search::cut`] was
    /// used.
    #[inline(always)]
    fn cost(&self, own: Move) -> u32 {
        let (x, y) = (self.place.0 as i32 + own.x, self.place.1 as i32 + own.y);
        let gap = P::sad(self.own, self.other.from(x, y), self.width, self.height);
        gap.saturating_add(self.toll(Move::new(own.x << self.parts, own.y << self.parts)))
    }

    /// Returns what the bits of a move in parts of pixels cost.
    #[inline(always)]
    pub fn toll(&self, own: Move) -> u32 {
        (own.bits(self.expected) * self.price) >> 4
    }

    /// Cuts a move in whole pixels so that the block lies in the border of the
    /// other picture, with eight samples to spare for filters, and is not moved
    /// more than [`REACH`].
    #[inline(always)]
    pub fn cut(&self, own: Move) -> Move {
        let cut = |own: i32, place: usize, size: usize, most: usize| {
            let spare = (BORDER - 8) as i32;
            let place = place as i32;
            own.clamp(-place - spare, most as i32 + spare - size as i32 - place)
                .clamp(-REACH, REACH)
        };
        Move {
            x: cut(own.x, self.place.0, self.width, self.other.width),
            y: cut(own.y, self.place.1, self.height, self.other.height),
        }
    }

    /// Finds the best move in whole pixels near some others. Returns it with
    /// what it costs: the sum of the differences and the toll of its bits.
    pub fn whole(&self, starts: &[Move]) -> (Move, u32) {
        const WIDE: [Move; 6] = [
            Move::new(-2, 0),
            Move::new(-1, -2),
            Move::new(1, -2),
            Move::new(2, 0),
            Move::new(1, 2),
            Move::new(-1, 2),
        ];
        const NEAR: [Move; 8] = [
            Move::new(0, -1),
            Move::new(-1, 0),
            Move::new(1, 0),
            Move::new(0, 1),
            Move::new(-1, -1),
            Move::new(1, -1),
            Move::new(-1, 1),
            Move::new(1, 1),
        ];
        let mut best = (Move::default(), self.cost(Move::default()));
        for (at, start) in starts.iter().enumerate() {
            let own = self.cut(*start);
            if own != Move::default() && !starts[..at].contains(start) {
                let cost = self.cost(own);
                if cost < best.1 {
                    best = (own, cost);
                }
            }
        }
        let step = |best: &mut (Move, u32), steps: &[Move]| {
            let middle = best.0;
            for step in steps {
                let own = Move::new(middle.x + step.x, middle.y + step.y);
                if self.cut(own) != own {
                    continue;
                }
                let cost = self.cost(own);
                if cost < best.1 {
                    *best = (own, cost);
                }
            }
            best.0 != middle
        };
        for _ in 0..MOST_STEPS {
            if !step(&mut best, &WIDE) {
                break;
            }
        }
        step(&mut best, &NEAR);
        best
    }
}

/// Finds the best move in parts of pixels around one in whole pixels, step by
/// step from halves on down to a `last` step. `cost` tells what a move costs,
/// with its bits. `best` is a move in parts, with its cost.
pub(crate) fn refine(
    mut best: (Move, u32),
    parts: u32,
    last: i32,
    mut cost: impl FnMut(Move) -> u32,
) -> (Move, u32) {
    let mut step = 1 << parts >> 1;
    while step >= last.max(1) {
        let middle = best.0;
        let mut sides = [0; 4];
        let near = [(-step, 0), (step, 0), (0, -step), (0, step)];
        for (side, (x, y)) in sides.iter_mut().zip(near) {
            let own = Move::new(middle.x + x, middle.y + y);
            *side = cost(own);
            if *side < best.1 {
                best = (own, *side);
            }
        }
        let x = if sides[0] < sides[1] { -step } else { step };
        let y = if sides[2] < sides[3] { -step } else { step };
        let own = Move::new(middle.x + x, middle.y + y);
        let corner = cost(own);
        if corner < best.1 {
            best = (own, corner);
        }
        step >>= 1;
    }
    best
}

/// Where the blocks of [`COARSE`] pixels on a side come from, about.
#[derive(Clone, Debug, Default)]
pub(crate) struct Field {
    /// How many blocks there are in a row.
    pub across: usize,
    /// The moves in whole pixels, with the sum of the differences of quarter
    /// samples.
    pub moves: Vec<(Move, u32)>,
}

impl Field {
    /// Compares a quarter picture with one before it.
    pub fn of(own: &Bordered<u8>, other: &Bordered<u8>, threads: usize) -> Field {
        const SIDE: usize = COARSE / 4;
        let (across, down) = (own.width.div_ceil(SIDE), own.height.div_ceil(SIDE));
        let mut moves = vec![(Move::default(), 0); across * down];
        let jobs = moves.chunks_mut(across).enumerate();
        share_out(threads, jobs, || {
            |(y, row): (usize, &mut [(Move, u32)])| {
                for x in 0..across {
                    let place = (x * SIDE, y * SIDE);
                    let search = Search {
                        own: own.from(place.0 as i32, place.1 as i32),
                        place,
                        width: SIDE,
                        height: SIDE,
                        other,
                        expected: Move::default(),
                        parts: 0,
                        price: 24,
                    };
                    let before = if x > 0 { row[x - 1].0 } else { Move::default() };
                    let before = Move::new(before.x / 4, before.y / 4);
                    let mut best = search.whole(&[before]);
                    if best.1 > (SIDE * SIDE * 3) as u32 {
                        for y in (-COARSE_REACH..=COARSE_REACH).step_by(4) {
                            for x in (-2 * COARSE_REACH..=2 * COARSE_REACH).step_by(4) {
                                let own = search.cut(Move::new(x, y));
                                let cost = search.cost(own);
                                if cost < best.1 {
                                    best = (own, cost);
                                }
                            }
                        }
                        best = search.whole(&[best.0]);
                    }
                    let cost = best.1.saturating_sub(search.toll(best.0));
                    row[x] = (Move::new(best.0.x * 4, best.0.y * 4), cost);
                }
            }
        });
        Field { across, moves }
    }

    /// Returns the move around a pixel.
    pub fn near(&self, x: usize, y: usize) -> Move {
        let at = y / COARSE * self.across + (x / COARSE).min(self.across - 1);
        self.moves.get(at).map_or(Move::default(), |own| own.0)
    }

    /// Returns the sum of the differences that are left when all blocks are
    /// moved.
    pub fn rest(&self) -> u64 {
        self.moves.iter().map(|own| u64::from(own.1)).sum()
    }
}

/// Returns how much the samples of a quarter picture differ from their
/// neighbours, which tells how many bits a key frame needs.
pub(crate) fn detail(own: &Bordered<u8>) -> u64 {
    let mut sum = 0;
    for y in 0..own.height as i32 {
        let at = own.at(0, y);
        let row = &own.samples[at..at + own.width];
        let (left, above) = (
            &own.samples[at - 1..][..own.width],
            &own.samples[at - own.stride..][..own.width],
        );
        let all = row.iter().zip(left).zip(above);
        sum += all
            .map(|((own, left), above)| u64::from(own.abs_diff(*left).min(own.abs_diff(*above))))
            .sum::<u64>();
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Moves in very wide pictures stay short enough to be written.
    #[test]
    fn moves_are_short() {
        let mut other = Bordered::<u8>::default();
        (other.width, other.height) = (8192, 8192);
        for place in [0, 4096, 8176] {
            let search = Search {
                own: other.from(0, 0),
                place: (place, place),
                width: 16,
                height: 16,
                other: &other,
                expected: Move::default(),
                parts: 2,
                price: 16,
            };
            for far in [-5000, 5000] {
                let own = search.cut(Move::new(far, -far));
                assert!(own.x.abs() <= REACH && own.y.abs() <= REACH, "{own:?}");
            }
        }
    }
}
