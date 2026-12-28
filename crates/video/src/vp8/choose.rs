//! Chooses how the blocks of VP8 are predicted and encodes what is left.

use super::blocks::{DC, HE, TM, VE, add, add_mean, predict, predict_small, spread};
use super::encoder::Old;
use super::forward::{Rounding, forward, gather};
use super::frame::{FILTERS, beyond, fetch_block, small_place};
use super::header::Chances;
use super::modes::{Guess, Info, Near, Place, SMALL, SPLIT, Side, Vector};
use super::motion::{Blend, Source, Target};
use super::put::{
    self, Choice, Likely, MOST_CHANGE, Price, kind_of, put_mode, put_moved, put_parts,
    put_reference, put_small, put_tint,
};
use super::reference::{ROOM, Reference};
use super::sample::Sample;
use super::smooth::Field;
use super::tokens::Tokens;
use crate::encode::measure::Measure;
use crate::encode::picture::Input;
use crate::encode::search::{Move, Search, refine};
use std::sync::OnceLock;

/// The modes of whole blocks.
const WHOLE_MODES: [u8; 4] = [DC, TM, VE, HE];

/// What is found for a block in another picture.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Found {
    /// Where all of it comes from, in quarters of pixels, and how far that is
    /// from it.
    pub whole: (Move, u32),
    /// The same for its four quarters.
    pub quarters: Option<[(Move, u32); 4]>,
}

/// What is found for a block in each picture it may come from.
pub(super) type Finds = [Option<Found>; 3];

/// What is found for the rows of blocks, by several threads in any order.
#[derive(Debug, Default)]
pub(super) struct Rows(Vec<OnceLock<Vec<Finds>>>);

impl Rows {
    /// Makes room for so many rows.
    pub fn new(count: usize) -> Rows {
        Rows((0..count).map(|_| OnceLock::new()).collect())
    }

    /// Returns a row, which `make` finds unless it was found or is just being.
    pub fn get(&self, y: usize, make: impl FnOnce() -> Vec<Finds>) -> &[Finds] {
        self.0.get(y).map_or(&[], |row| row.get_or_init(make))
    }
}

/// How much bits weigh against differences.
#[derive(Clone, Copy, Debug)]
pub(super) struct Weight(pub u32);

impl Weight {
    /// Returns the weight for a step of a coefficient, in 16ths of a difference
    /// of one for a bit.
    pub fn of(step: i32) -> Weight {
        Weight((step as u32 * 13 / 4).max(1))
    }

    /// Returns what a price is worth.
    #[inline]
    fn toll(self, price: Price) -> u32 {
        ((u64::from(price.0) * u64::from(self.0)) >> 12) as u32
    }
}

/// Compares a square of a picture with one of another that is moved by quarters
/// of pixels.
fn gap(own: Source<'_, u8>, old: &Old, (x, y): (i32, i32), size: usize, vector: Move) -> u32 {
    let from = old.bright.from(x + (vector.x >> 2), y + (vector.y >> 2));
    let part = |own: i32| {
        let own = (own & 3) as usize;
        (own > 0).then(|| &FILTERS[own * 4])
    };
    let (across, down) = (part(vector.x), part(vector.y));
    if across.is_none() && down.is_none() {
        return u8::satd(own, from, size, size);
    }
    let mut room = [0; 256];
    let to = Target {
        samples: &mut room,
        at: 0,
        stride: 16,
    };
    let how = Blend {
        width: size,
        height: size,
        across,
        down,
        is_mean: false,
        most: 255,
    };
    u8::blend(from, to, how);
    let guess = Source {
        samples: &room[..],
        at: 0,
        stride: 16,
    };
    u8::satd(own, guess, size, size)
}

/// Finds where a block comes from in another picture. `starts` are moves in whole
/// pixels to begin with, and `expected` is about what the vector is written as
/// a change of.
pub(super) fn find(
    input: &Input<u8>,
    old: &Old,
    (x, y): (usize, usize),
    starts: &[Move],
    (expected, weight): (Move, Weight),
) -> Found {
    let look = |(x, y): (usize, usize), size: usize, starts: &[Move], expected: Move| {
        let own = input.planes[0].from(x as i32, y as i32);
        let search = Search {
            own,
            place: (x, y),
            width: size,
            height: size,
            other: &old.bright,
            expected,
            parts: 2,
            price: weight.0,
        };
        let place = (x as i32, y as i32);
        let (whole, _) = search.whole(starts);
        let start = Move::new(whole.x * 4, whole.y * 4);
        let cost = |vector: Move| gap(own, old, place, size, vector) + search.toll(vector);
        let (best, cost) = refine((start, cost(start)), 2, 1, cost);
        (best, cost - search.toll(best))
    };
    let whole = look((x * 16, y * 16), 16, starts, expected);
    let is_rough = whole.1 > weight.0 * 12;
    let quarters = is_rough.then(|| {
        let start = [Move::new(whole.0.x >> 2, whole.0.y >> 2)];
        std::array::from_fn(|at| {
            let place = (x * 16 + at % 2 * 8, y * 16 + at / 2 * 8);
            look(place, 8, &start, whole.0)
        })
    });
    Found { whole, quarters }
}

/// Tells how much the coefficients of a small block are worth, of which none is
/// larger than one: few when they are far apart.
fn worth((own, end): &([i16; 16], usize)) -> u32 {
    const RUNS: [u32; 16] = [3, 2, 2, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let (mut sum, mut run) = (0, 0);
    for value in &own[..*end] {
        match value.abs() {
            0 => run += 1,
            1 => {
                sum += RUNS[run];
                run = 0;
            }
            _ => return 100,
        }
    }
    sum
}

/// Multiples of the steps of a small block, with how many count.
type Levels = ([i16; 16], usize);

/// What a block has left after its prediction.
struct Rest {
    /// The means of its brightness, unless its small blocks have their own.
    means: Option<Levels>,
    /// The 16 small blocks of brightness and the 8 of colour.
    blocks: [Levels; 24],
}

impl Rest {
    /// Makes an empty one.
    fn new() -> Rest {
        Rest {
            means: None,
            blocks: [([0; 16], 0); 24],
        }
    }

    /// Reports whether nothing is left.
    fn is_empty(&self) -> bool {
        self.means.is_none_or(|own| own.1 == 0) && self.blocks.iter().all(|own| own.1 == 0)
    }
}

/// Encodes the blocks of a frame one after the other.
pub(super) struct Coder<'e> {
    /// The picture.
    pub input: &'e Input<u8>,
    /// What a decoder gets.
    pub fields: [Field<'e>; 3],
    /// The pictures blocks may come from.
    pub olds: [Option<&'e Old>; 3],
    /// The same for predicting.
    pub references: [Option<Reference<'e, u8>>; 3],
    /// What was found in them for each block, row by row; there is nothing for key
    /// frames.
    pub found: &'e Rows,
    /// The row that is encoded.
    pub row: &'e [Finds],
    /// Whether no others are needed.
    pub is_key: bool,
    /// How many blocks there are in a row and in a column.
    pub extent: (usize, usize),
    /// How coefficients of brightness, of its means and of colour are rounded.
    pub roundings: [Rounding; 3],
    /// How much bits weigh.
    pub weight: Weight,
    /// The chances before the frame.
    pub chances: &'e Chances,
    /// About how likely references are.
    pub likely: Likely,
    /// The coefficients.
    pub tokens: Tokens,
    /// What was chosen.
    pub choices: Vec<Choice>,
}

impl Coder<'_> {
    /// Encodes all blocks.
    pub fn encode(&mut self, find: impl Fn(usize) -> Vec<Finds>) {
        let mut above = vec![Side::default(); self.extent.0];
        let mut room = vec![0; ROOM];
        for y in 0..self.extent.1 {
            let mut left = Side::default();
            let mut corner = Info::default();
            let rows = self.found;
            self.row = rows.get(y, || find(y));
            for (x, up) in above.iter_mut().enumerate() {
                let next = up.info;
                let choice = self.block((x, y), (up, &mut left, corner), &mut room);
                put::note(&choice, up, &mut left);
                self.choices.push(choice);
                corner = next;
            }
        }
    }

    /// Encodes a block and returns how.
    fn block(
        &mut self,
        (x, y): (usize, usize),
        (above, left, corner): (&mut Side, &mut Side, Info),
        room: &mut [u8],
    ) -> Choice {
        let mut choice = Choice::default();
        let mut best = u32::MAX;
        if !self.is_key {
            (choice, best) = self.move_block((x, y), (above, left, corner));
        }
        let mut rest = Rest::new();
        let is_near = best < self.weight.0 * 8;
        let is_inside =
            !is_near && self.guess_block((x, y), best, (above, left), &mut choice, &mut rest);
        if !is_inside {
            self.fetch((x, y), &choice, room);
            self.code_bright((x, y), &choice.info, &mut rest);
        }
        self.code_tints((x, y), !is_inside, &mut rest);
        choice.is_skipped = rest.is_empty();
        if choice.is_skipped {
            let count = if choice.info.is_small() { 8 } else { 9 };
            above.used[..count].fill(0);
            left.used[..count].fill(0);
        } else {
            self.keep(&rest, above, left);
        }
        choice
    }

    /// Adds the coefficients of a block to those of the frame.
    fn keep(&mut self, rest: &Rest, above: &mut Side, left: &mut Side) {
        let (mut kind, mut first) = (3, 0);
        if let Some(means) = &rest.means {
            let before = above.used[8] + left.used[8];
            let has_any = self.tokens.block(1, before, 0, means);
            (above.used[8], left.used[8]) = (has_any.into(), has_any.into());
            (kind, first) = (0, 1);
        }
        for (at, own) in rest.blocks.iter().enumerate() {
            let (kind, first, up, side) = if at < 16 {
                (kind, first, at % 4, at / 4)
            } else {
                let plane = 4 + (at - 16) / 4 * 2;
                (2, 0, plane + at % 2, plane + at % 4 / 2)
            };
            let before = above.used[up] + left.used[side];
            let has_any = self.tokens.block(kind, before, first, own);
            (above.used[up], left.used[side]) = (has_any.into(), has_any.into());
        }
    }

    /// Chooses which picture a block comes from and where. Returns that with what
    /// it costs.
    fn move_block(
        &self,
        at: (usize, usize),
        (above, left, corner): (&Side, &Side, Info),
    ) -> (Choice, u32) {
        let place = Place {
            at,
            extent: self.extent,
        };
        let from = (at.0 as i32 * 16, at.1 as i32 * 16);
        let own = self.input.planes[0].from(from.0, from.1);
        let mut best = (Choice::default(), u32::MAX);
        for (number, found) in self.row[at.0].iter().enumerate() {
            let (Some(found), Some(old)) = (found, self.olds[number]) else {
                continue;
            };
            let reference = number as u8 + 1;
            let near = Near::of(
                place,
                [false; 4],
                reference,
                (above.info, left.info, corner),
            );
            let mut fixed = Price(0);
            put_reference(&mut fixed, &self.likely, reference);
            let spot = found.whole.0;
            let others = [
                Vector::default(),
                place.cut(near.vectors[0]),
                place.cut(near.vectors[1]),
            ];
            let spot = Vector {
                y: spot.y,
                x: spot.x,
            };
            let mut consider = |vector: Vector, far: Option<u32>| {
                let change = (vector.y - near.best.y)
                    .abs()
                    .max((vector.x - near.best.x).abs());
                if kind_of(&near, place, vector) == 3 && change > MOST_CHANGE {
                    return;
                }
                let own_move = Move::new(vector.x, vector.y);
                let far = far.or_else(|| {
                    let whole = Move::new(vector.x >> 2, vector.y >> 2);
                    old.holds(from, whole)
                        .then(|| gap(own, old, from, 16, own_move))
                });
                let mut price = fixed;
                put_moved(&mut price, self.chances, &near, place, vector);
                if let Some(far) = far {
                    let cost = far + self.weight.toll(price);
                    if cost < best.1 {
                        let (info, guess) = put::moved(reference, vector);
                        best = (
                            Choice {
                                info,
                                guess,
                                ..Choice::default()
                            },
                            cost,
                        );
                    }
                }
            };
            consider(spot, Some(found.whole.1));
            for (at, vector) in others.into_iter().enumerate() {
                if vector != spot && !others[..at].contains(&vector) {
                    consider(vector, None);
                }
            }
            let Some(quarters) = &found.quarters else {
                continue;
            };
            let far: u32 = quarters.iter().map(|own| own.1).sum();
            let moves = quarters.map(|own| Vector {
                y: own.0.y,
                x: own.0.x,
            });
            let is_far = |own: &Vector| {
                (own.y - near.best.y).abs().max((own.x - near.best.x).abs()) > MOST_CHANGE
            };
            if far >= best.1 || moves.iter().any(is_far) {
                continue;
            }
            let split = match moves {
                [a, b, c, d] if a == b && c == d => 0,
                [a, b, c, d] if a == c && b == d => 1,
                _ => 2,
            };
            let vectors = std::array::from_fn(|at| moves[at / 8 * 2 + at % 4 / 2]);
            let mut price = fixed;
            let parts = (&vectors, split);
            put_parts(&mut price, self.chances, &near, (above, left), parts);
            let cost = far + self.weight.toll(price);
            if cost < best.1 {
                let choice = Choice {
                    info: Info {
                        reference,
                        mode: SPLIT,
                        vector: vectors[15],
                    },
                    guess: Guess {
                        vectors,
                        ..Guess::default()
                    },
                    split,
                    is_skipped: false,
                };
                best = (choice, cost);
            }
        }
        best
    }

    /// Predicts a block from another picture.
    fn fetch(&mut self, at: (usize, usize), choice: &Choice, room: &mut [u8]) {
        let number = usize::from(choice.info.reference.max(1)) - 1;
        if let Some(reference) = &self.references[number] {
            let own = (&choice.info, &choice.guess);
            fetch_block(
                reference,
                (&FILTERS, false),
                at,
                own,
                &mut self.fields,
                room,
            );
        }
    }

    /// Returns what a square of a plane is predicted as, and what it should be.
    fn pair(&self, plane: usize, x: usize, y: usize) -> (Source<'_, u8>, Source<'_, u8>) {
        let field = &self.fields[plane];
        let guess = Source {
            samples: &*field.samples,
            at: y * field.stride + x,
            stride: field.stride,
        };
        (self.input.planes[plane].from(x as i32, y as i32), guess)
    }

    /// Predicts the brightness of a block from its neighbours if that is better
    /// than what costs `most`, and encodes what is left. Reports whether it
    /// is; else the prediction must be made again.
    fn guess_block(
        &mut self,
        (x, y): (usize, usize),
        most: u32,
        (above, left): (&Side, &Side),
        choice: &mut Choice,
        rest: &mut Rest,
    ) -> bool {
        let mut fixed = Price(0);
        if !self.is_key {
            put_reference(&mut fixed, &self.likely, 0);
        }
        let mut best = (u32::MAX, DC);
        for mode in WHOLE_MODES {
            let field = &mut self.fields[0];
            predict(field.samples, field.stride, (x * 16, y * 16), 16, mode);
            let (own, guess) = self.pair(0, x * 16, y * 16);
            let mut price = fixed;
            put_mode(&mut price, self.chances, self.is_key, mode);
            let cost = u8::satd(own, guess, 16, 16) + self.weight.toll(price);
            best = best.min((cost, mode));
        }
        let limit = most.saturating_add(most / 8);
        let is_whole_better = best.0 < most;
        let small = (best.0 < limit)
            .then(|| self.guess_small((x, y), best.0.min(most), fixed, (above, left), rest))
            .flatten();
        let info = |mode: u8| Info {
            mode,
            ..Info::default()
        };
        if let Some(modes) = small {
            choice.info = info(SMALL);
            choice.guess = Guess {
                modes,
                ..Guess::default()
            };
        } else if is_whole_better {
            choice.info = info(best.1);
            choice.guess = Guess::default();
            let field = &mut self.fields[0];
            predict(field.samples, field.stride, (x * 16, y * 16), 16, best.1);
            self.code_bright((x, y), &choice.info, rest);
        } else {
            return false;
        }
        choice.guess.tint = self.guess_tints((x, y));
        true
    }

    /// Predicts every small block of the brightness of a block by itself and
    /// encodes what is left. Returns the modes unless that costs more than
    /// `most`.
    fn guess_small(
        &mut self,
        (x, y): (usize, usize),
        most: u32,
        mut price: Price,
        (above, left): (&Side, &Side),
        rest: &mut Rest,
    ) -> Option<[u8; 16]> {
        put_mode(&mut price, self.chances, self.is_key, SMALL);
        let mut sum = self.weight.toll(price);
        let mut modes = [0; 16];
        let (mut ups, mut sides) = (above.modes, left.modes);
        let mut made = Rest::new();
        for at in 0..16 {
            let stride = self.fields[0].stride;
            let place = small_place(stride, (x, y), at);
            let beyond = beyond(&self.fields[0], (x, y), self.extent.0, at);
            let spot = (x * 16 + at % 4 * 4, y * 16 + at / 4 * 4);
            let around = self.is_key.then_some((ups[at % 4], sides[at / 4]));
            let mut best = (u32::MAX, DC);
            for mode in 0..10 {
                predict_small(self.fields[0].samples, stride, spot, mode, beyond);
                let (own, guess) = self.pair(0, spot.0, spot.1);
                let mut price = Price(0);
                put_small(&mut price, around, mode);
                let cost = u8::satd(own, guess, 4, 4) + self.weight.toll(price);
                best = best.min((cost, mode));
            }
            sum += best.0;
            if sum >= most {
                return None;
            }
            let mode = best.1;
            (ups[at % 4], sides[at / 4], modes[at]) = (mode, mode, mode);
            predict_small(self.fields[0].samples, stride, spot, mode, beyond);
            let mut own = [[0; 16]];
            let (from, guess) = self.pair(0, spot.0, spot.1);
            forward(from, guess, 4, &mut own);
            made.blocks[at] = self.roundings[0].round(&mut own[0], 0);
            if made.blocks[at].1 > 0 {
                add(self.fields[0].samples, stride, place, &own[0]);
            }
        }
        *rest = made;
        Some(modes)
    }

    /// Predicts the colour of a block from its neighbours and returns how.
    fn guess_tints(&mut self, (x, y): (usize, usize)) -> u8 {
        let guess = |own: &mut Self, mode: u8| {
            for field in &mut own.fields[1..] {
                predict(field.samples, field.stride, (x * 8, y * 8), 8, mode);
            }
        };
        let mut best = (u32::MAX, DC);
        for mode in WHOLE_MODES {
            guess(self, mode);
            let mut price = Price(0);
            put_tint(&mut price, self.chances, self.is_key, mode);
            let mut cost = self.weight.toll(price);
            for plane in 1..3 {
                let (own, guess) = self.pair(plane, x * 8, y * 8);
                cost += u8::satd(own, guess, 8, 8);
            }
            best = best.min((cost, mode));
        }
        guess(self, best.1);
        best.1
    }

    /// Encodes what the brightness of a block differs from its prediction, unless
    /// its small blocks are predicted from their neighbours.
    fn code_bright(&mut self, (x, y): (usize, usize), info: &Info, rest: &mut Rest) {
        let mut own = [[0; 16]; 16];
        let (from, guess) = self.pair(0, x * 16, y * 16);
        forward(from, guess, 16, &mut own);
        let is_small = info.mode == SPLIT;
        let stride = self.fields[0].stride;
        let mut means = [0; 16];
        let first = usize::from(!is_small);
        if !is_small {
            means = gather(&own);
            rest.means = Some(self.roundings[1].round(&mut means, 0));
        }
        let mut sum = 0;
        for (own, levels) in own.iter_mut().zip(&mut rest.blocks) {
            *levels = self.roundings[0].round(own, first);
            sum += worth(levels);
        }
        if info.reference > 0 && sum < 6 {
            rest.blocks[..16].fill(([0; 16], 0));
            own.fill([0; 16]);
        }
        let means = spread(&means);
        let field = &mut self.fields[0];
        for (at, own) in own.iter_mut().enumerate() {
            let place = small_place(stride, (x, y), at);
            if !is_small {
                own[0] = means[at];
            }
            if rest.blocks[at].1 > 0 {
                add(field.samples, stride, place, own);
            } else if own[0] != 0 {
                add_mean(field.samples, stride, place, own[0]);
            }
        }
    }

    /// Encodes what the colour of a block differs from its prediction.
    fn code_tints(&mut self, (x, y): (usize, usize), is_moved: bool, rest: &mut Rest) {
        for plane in 1..3 {
            let mut own = [[0; 16]; 4];
            let (from, guess) = self.pair(plane, x * 8, y * 8);
            forward(from, guess, 8, &mut own);
            let levels = &mut rest.blocks[12 + plane * 4..][..4];
            let (mut sum, mut has_mean) = (0, false);
            for (own, levels) in own.iter_mut().zip(&mut *levels) {
                *levels = self.roundings[2].round(own, 0);
                sum += worth(levels);
                has_mean |= levels.0[0] != 0;
            }
            if is_moved && sum < 6 && !has_mean {
                levels.fill(([0; 16], 0));
                continue;
            }
            let field = &mut self.fields[plane];
            for (at, (own, levels)) in own.iter().zip(levels).enumerate() {
                let place = (y * 8 + at / 2 * 4) * field.stride + x * 8 + at % 2 * 4;
                match levels.1 {
                    0 => {}
                    1 => add_mean(field.samples, field.stride, place, own[0]),
                    _ => add(field.samples, field.stride, place, own),
                }
            }
        }
    }
}
