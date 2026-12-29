//! Makes frequencies multiples of steps.

use super::chances::{Chances, Coefficients};
use super::tokens::Place;
use crate::vp8::writer::{BIT, price};

/// What the parts of tokens cost by the chances of a band and its neighbours:
/// that there is an end, that there is none, a zero, not a zero, a one and more
/// than one.
type Costs = [u32; 6];

/// What tokens cost by band and neighbours.
type Bands = [[Costs; 6]; 6];

/// What tokens cost by size, colour, reference, band and neighbours.
pub(super) struct Prices(Box<[[[Bands; 2]; 2]; 4]>);

impl Prices {
    /// Works out what tokens cost with some chances.
    pub fn new(chances: &Chances) -> Prices {
        let mut out: Box<[[[Bands; 2]; 2]; 4]> = Box::default();
        let all: &Coefficients = &chances.coefficients;
        let places = out.as_flattened_mut().as_flattened_mut();
        for (to, from) in places.iter_mut().zip(all.as_flattened().as_flattened()) {
            for (to, from) in to.as_flattened_mut().iter_mut().zip(from.as_flattened()) {
                let [end, zero, one] = *from;
                *to = [
                    price(false, end),
                    price(true, end),
                    price(false, zero),
                    price(true, zero),
                    price(false, one),
                    price(true, one),
                ];
            }
        }
        Prices(out)
    }

    /// Returns those of a size, colour and reference.
    pub fn of(&self, size: usize, is_tint: bool, is_inter: bool) -> &[[Costs; 6]; 6] {
        &self.0[size][usize::from(is_tint)][usize::from(is_inter)]
    }
}

/// What quantizing needs to know.
#[derive(Clone, Copy)]
pub(super) struct Quantizer<'q> {
    /// What the first and the other coefficients are multiplied with.
    pub steps: [i32; 2],
    /// What tokens cost.
    pub prices: &'q [[Costs; 6]; 6],
    /// What a bit costs in squares of differences.
    pub lambda: f32,
    /// How far beyond a step a coefficient has to be to count as the next one.
    pub rounding: f32,
    /// The largest level and the largest value of a coefficient.
    pub most: (i32, i32),
    /// Whether values are halved.
    pub is_halved: bool,
}

/// What became of a block of coefficients.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Quantized {
    /// How many places are written.
    pub end: usize,
    /// The squares of what is lost.
    pub lost: f32,
    /// The squares of what would be lost without any coefficient.
    pub all: f32,
    /// How many bits they need, in 256ths.
    pub bits: u32,
}

/// Returns about what the bits of a level of two or more cost.
fn extra(level: i32) -> u32 {
    let length = 32 - level.unsigned_abs().leading_zeros();
    match level {
        2..=4 => 2 * BIT,
        _ => (2 * length + 1) * BIT,
    }
}

impl Quantizer<'_> {
    /// Returns what a level is worth.
    #[inline]
    pub fn value(&self, level: i32, at: usize) -> i32 {
        let value = level.abs().wrapping_mul(self.steps[usize::from(at > 0)]);
        let value = if self.is_halved { value / 2 } else { value };
        if level < 0 { -value } else { value }
    }

    /// Returns what becomes of a block without any level if the squares of its
    /// differences are so small that no coefficient can reach one, so that it
    /// need not be turned into frequencies. `before` is as for [`Self::run`].
    pub fn nothing(&self, energy: f32, before: usize) -> Option<Quantized> {
        let step = self.steps[0].min(self.steps[1]) as f32;
        (energy.sqrt() * 8.0 / step + self.rounding < 0.99).then(|| Quantized {
            end: 0,
            lost: energy,
            all: energy,
            bits: self.prices[0][before][0],
        })
    }

    /// Makes coefficients levels in the order they are written. `before` is how
    /// many of the blocks above and to the left have any. Levels are chosen and
    /// cut off where that costs less.
    pub fn run(
        &self,
        own: &[f32],
        places: &[Place],
        before: usize,
        levels: &mut [i32],
    ) -> Quantized {
        let count = places.len();
        let levels = &mut levels[..count];
        let mut seen = [0u8; 1024];
        let mut lost = 0.0;
        let mut all = 0.0;
        let part = if self.is_halved { 4.0 } else { 8.0 };
        let parts = self.steps.map(|step| 8.0 / step as f32);
        let mut largest = 0.0f32;
        for place in places {
            let value = own[usize::from(place.at)];
            all += value * value;
            let which = usize::from(largest > 0.0 || place.at > 0);
            largest = largest.max(value.abs() * parts[which]);
        }
        let mut out = Quantized {
            end: 0,
            lost: all,
            all,
            bits: self.prices[0][before][0],
        };
        if largest + self.rounding < 1.0 {
            levels.fill(0);
            return out;
        }
        let mut best = all + self.lambda * out.bits as f32;
        let mut bits = 0;
        let mut rest = all;
        let mut may_end = true;
        let mut near = before;
        for (at, place) in places.iter().enumerate() {
            if at > 0 {
                let [a, b] = place.near;
                let (a, b) = (seen[usize::from(a) & 1023], seen[usize::from(b) & 1023]);
                near = usize::from((1 + a + b) >> 1);
            }
            let costs = &self.prices[usize::from(place.band)][near];
            let value = own[usize::from(place.at)];
            let step = usize::from(at > 0);
            let scaled = value.abs() * parts[step];
            let mut level = ((scaled + self.rounding) as i32).min(self.most.0);
            while level > 0 && self.value(level, at) > self.most.1 {
                level -= 1;
            }
            let square = value * value;
            rest -= square;
            let open = if may_end { costs[1] } else { 0 };
            let mut error = square;
            let mut taken = costs[2];
            if level > 0 {
                let far = value.abs() - self.value(level, at) as f32 / part;
                let cost = costs[3]
                    + BIT
                    + if level == 1 {
                        costs[4]
                    } else {
                        costs[5] + extra(level)
                    };
                if level == 1
                    && square + self.lambda * costs[2] as f32
                        <= far * far + self.lambda * cost as f32
                {
                    level = 0;
                } else {
                    error = far * far;
                    taken = cost;
                }
            }
            bits += open + taken;
            lost += error;
            may_end = level != 0;
            seen[usize::from(place.at) & 1023] = match level {
                0 => 0,
                1 => 1,
                2 => 2,
                3 | 4 => 3,
                5..11 => 4,
                _ => 5,
            };
            levels[at] = if value < 0.0 { -level } else { level };
            if level != 0 {
                let ends = match places.get(at + 1) {
                    Some(next) => {
                        let [a, b] = next.near;
                        let (a, b) = (seen[usize::from(a) & 1023], seen[usize::from(b) & 1023]);
                        self.prices[usize::from(next.band)][usize::from((1 + a + b) >> 1)][0]
                    }
                    None => 0,
                };
                let cost = lost + rest + self.lambda * (bits + ends) as f32;
                if cost < best {
                    best = cost;
                    out.end = at + 1;
                    out.lost = lost + rest;
                    out.bits = bits + ends;
                }
            }
        }
        levels[out.end..].fill(0);
        out
    }
}
