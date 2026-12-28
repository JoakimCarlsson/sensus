//! Line spectral frequencies and the filters they stand for, section 4.2.7.5 of
//! RFC 6716. Everything is done with whole numbers as the standard says, so that
//! filters do not drift from those of the encoder.

use super::symbols::{choice, cost};
use super::tables::*;

/// The most coefficients of a filter.
pub const MOST: usize = 16;

/// The coefficients of a prediction filter in 1/4096.
pub type Filter = [i16; MOST];

/// Returns the logarithm of a positive number, rounded down, plus one.
fn log(value: i64) -> u32 {
    64 - value.leading_zeros()
}

/// A vector of the first stage and what belongs to it.
struct Book {
    /// The frequencies in 1/256 of the band.
    places: &'static [u8],
    /// The size of a step of the second stage.
    step: i32,
    /// How much of what is above each coefficient is added to it, in 1/256.
    weights: [i32; MOST],
}

impl Book {
    /// Returns a vector by its number.
    fn new(wide: bool, first: usize) -> Self {
        let mut weights = [0; MOST];
        if wide {
            for (k, own) in weights[..15].iter_mut().enumerate() {
                *own = match LSF_PREDICT_WIDE[first][k] {
                    b'C' => LSF_WEIGHTS_C[k],
                    _ => LSF_WEIGHTS_D[k],
                };
            }
        } else {
            for (k, own) in weights[..9].iter_mut().enumerate() {
                *own = match LSF_PREDICT_NARROW[first][k] {
                    b'A' => LSF_WEIGHTS_A[k],
                    _ => LSF_WEIGHTS_B[k],
                };
            }
        }
        Book {
            places: if wide {
                &LSF_BOOK_WIDE[first]
            } else {
                &LSF_BOOK_NARROW[first]
            },
            step: if wide { 9830 } else { 11796 },
            weights,
        }
    }

    /// Returns a frequency in 1/256 of the band.
    fn place(&self, k: usize) -> i32 {
        self.places[k].into()
    }

    /// Returns how much finer the second stage is at a frequency.
    fn fineness(&self, k: usize) -> i32 {
        let here = self.place(k);
        let below = if k == 0 { 0 } else { self.place(k - 1) };
        let above = self.places.get(k + 1).map_or(256, |&next| i32::from(next));
        let square = (1024 / (here - below) + 1024 / (above - here)) << 16;
        let places = log(i64::from(square));
        let part = (square >> (places - 8)) & 127;
        let root = (if places & 1 == 1 { 32768 } else { 46214 }) >> ((32 - places) >> 1);
        root + ((213 * part * root) >> 16)
    }

    /// Returns what a number of the second stage adds.
    fn add(&self, second: i32) -> i32 {
        (((second << 10) - second.signum() * 102) * self.step) >> 16
    }
}

/// Finds the frequencies, in 1/32768 of the band, from the index of the first
/// stage and those of the second one, of which there are as many as
/// frequencies.
pub fn decode(first: usize, second: &[i32]) -> [i32; MOST] {
    let order = second.len();
    let wide = order == MOST;
    let book = Book::new(wide, first);
    let mut frequencies = [0; MOST];
    let mut after = 0;
    for k in (0..order).rev() {
        after = ((after * book.weights[k]) >> 8) + book.add(second[k]);
        let place = (book.place(k) << 7) + (after << 14) / book.fineness(k);
        frequencies[k] = place.clamp(0, 32767);
    }
    let spacing: &[i32] = if wide {
        &LSF_SPACING_WIDE
    } else {
        &LSF_SPACING_NARROW
    };
    space_out(&mut frequencies[..order], spacing);
    frequencies
}

/// How much a bit is worth beside the error of frequencies.
const PRICE: f32 = 0.005;

/// The most that the second stage can say.
const FARTHEST: i32 = 10;

/// A way to code the frequencies from the last one down to one of them.
#[derive(Clone, Copy, Debug, Default)]
struct Way {
    /// What it costs.
    cost: f32,
    /// What the second stage came to at the last frequency.
    after: i32,
    /// The last number of the second stage.
    second: i32,
    /// Which of the ways to the frequency above it goes on from.
    from: usize,
}

/// Finds the indices of both stages that are closest to some frequencies without
/// taking many bits. Tries `candidates` vectors of the first stage.
pub fn search(wanted: &[i32], voiced: bool, candidates: usize) -> (usize, [i32; MOST]) {
    let order = wanted.len();
    let wide = order == MOST;
    let mut weights = [0.0f32; MOST];
    for (k, weight) in weights[..order].iter_mut().enumerate() {
        let below = if k == 0 { 0 } else { wanted[k - 1] };
        let above = wanted.get(k + 1).copied().unwrap_or(32768);
        let near = |gap: i32| 1.0 / (gap.max(100) as f32 / 32768.0);
        *weight = near(wanted[k] - below) + near(above - wanted[k]);
    }
    let error = |k: usize, away: f32| weights[k] * (away / 32768.0) * (away / 32768.0);
    let table = &LSF_FIRST[2 * usize::from(wide) + usize::from(voiced)];
    let mut firsts: [(f32, usize); 32] = std::array::from_fn(|first| {
        let book = Book::new(wide, first);
        let away = |k: usize| ((book.place(k) << 7) - wanted[k]) as f32;
        let sum: f32 = (0..order).map(|k| error(k, away(k))).sum();
        (0.3 * sum + PRICE * cost(table, first), first)
    });
    firsts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut best = (f32::MAX, 0, [0; MOST]);
    for &(_, first) in &firsts[..candidates.min(32)] {
        let start = PRICE * cost(table, first);
        let book = Book::new(wide, first);
        let (cost, second) = second_stage(wanted, &book, choice(wide, first), &error);
        if cost + start < best.0 {
            best = (cost + start, first, second);
        }
    }
    (best.1, best.2)
}

/// Finds the numbers of the second stage for a vector of the first one and what
/// they cost, where `error` tells what it costs to miss a frequency.
fn second_stage(
    wanted: &[i32],
    book: &Book,
    letters: &[u8],
    error: &impl Fn(usize, f32) -> f32,
) -> (f32, [i32; MOST]) {
    const WAYS: usize = 3;
    let mut steps = [[Way::default(); WAYS]; MOST + 1];
    let mut count = 1;
    for k in (0..wanted.len()).rev() {
        let fineness = book.fineness(k);
        let away = wanted[k] - (book.place(k) << 7);
        let target = (away * fineness) >> 14;
        let table = &LSF_SECOND[usize::from(letters[k] - b'a')];
        let mut next = [Way {
            cost: f32::MAX,
            ..Way::default()
        }; WAYS];
        for (from, way) in steps[k + 1][..count].iter().enumerate() {
            let known = (way.after * book.weights[k]) >> 8;
            let low = ((target - known) * 64).div_euclid(book.step);
            let low = low.clamp(-FARTHEST, FARTHEST - 1);
            for second in low..=low + 1 {
                let after = known + book.add(second);
                let missed = (after - target) as f32 * 16384.0 / fineness as f32;
                let mut bits = cost(table, (second.clamp(-4, 4) + 4) as usize);
                if second.abs() >= 4 {
                    bits += cost(&LSF_EXTENSION, (second.abs() - 4) as usize);
                }
                let own = Way {
                    cost: way.cost + error(k, missed) + PRICE * bits,
                    after,
                    second,
                    from,
                };
                let place = next.iter().position(|other| own.cost < other.cost);
                if let Some(place) = place {
                    next.copy_within(place..WAYS - 1, place + 1);
                    next[place] = own;
                }
            }
        }
        count = (2 * count).min(WAYS);
        steps[k] = next;
    }
    let mut second = [0; MOST];
    let mut from = 0;
    for (second, step) in second.iter_mut().zip(&steps[..wanted.len()]) {
        *second = step[from].second;
        from = step[from].from;
    }
    (steps[0][0].cost, second)
}

/// Moves frequencies apart until they keep their least distances.
fn space_out(frequencies: &mut [i32], spacing: &[i32]) {
    let order = frequencies.len();
    for _ in 0..20 {
        let gap = |k: usize| {
            let below = if k == 0 { 0 } else { frequencies[k - 1] };
            let above = frequencies.get(k).copied().unwrap_or(32768);
            above - below - spacing[k]
        };
        let worst = (0..=order).min_by_key(|&k| gap(k)).unwrap_or(0);
        if gap(worst) >= 0 {
            return;
        }
        if worst == 0 {
            frequencies[0] = spacing[0];
        } else if worst == order {
            frequencies[order - 1] = 32768 - spacing[order];
        } else {
            let half = spacing[worst] >> 1;
            let low = half + spacing[..worst].iter().sum::<i32>();
            let high = 32768 - half - spacing[worst + 1..].iter().sum::<i32>();
            let center = (frequencies[worst - 1] + frequencies[worst] + 1) >> 1;
            frequencies[worst - 1] = center.min(high).max(low) - half;
            frequencies[worst] = frequencies[worst - 1] + spacing[worst];
        }
    }
    frequencies.sort_unstable();
    let mut below = 0;
    for (frequency, space) in frequencies.iter_mut().zip(spacing) {
        *frequency = (*frequency).max((below + space).min(32767));
        below = *frequency;
    }
    let mut above = 32768;
    for (frequency, space) in frequencies.iter_mut().zip(&spacing[1..]).rev() {
        *frequency = (*frequency).min(above - space);
        above = *frequency;
    }
}

/// Finds the filter that belongs to frequencies.
pub fn filter(frequencies: &[i32]) -> Filter {
    let order = frequencies.len();
    let places: &[usize] = if order == MOST {
        &LSF_ORDER_WIDE
    } else {
        &LSF_ORDER_NARROW
    };
    let mut cosines = [0i64; MOST];
    for (&frequency, &place) in frequencies.iter().zip(places) {
        let at = (frequency >> 8) as usize;
        let (here, next) = (i64::from(COSINE[at]), i64::from(COSINE[at + 1]));
        cosines[place] = (here * 256 + (next - here) * i64::from(frequency & 255) + 4) >> 3;
    }
    let even = product(&cosines[..order], 0);
    let odd = product(&cosines[..order], 1);
    let mut wide = [0i64; MOST];
    for k in 0..order / 2 {
        let sum = even[k + 1] + even[k];
        let difference = odd[k + 1] - odd[k];
        wide[k] = -difference - sum;
        wide[order - 1 - k] = difference - sum;
    }
    let wide = &mut wide[..order];
    limit_range(wide);
    for round in 0..16 {
        let filter = narrow(wide);
        if inverse_gain(&filter[..order]).is_some() {
            return filter;
        }
        expand(wide, 65536 - (2 << round));
    }
    [0; MOST]
}

/// Multiplies the factors of every other cosine from `start` and returns the
/// first half of the coefficients.
fn product(cosines: &[i64], start: usize) -> [i64; MOST / 2 + 1] {
    let mut poly = [0i64; MOST / 2 + 1];
    poly[0] = 1 << 16;
    poly[1] = -cosines[start];
    for k in 1..cosines.len() / 2 {
        let cosine = cosines[2 * k + start];
        let last = poly;
        poly[k + 1] = 2 * last[k - 1] - ((cosine * last[k] + 32768) >> 16);
        for j in 1..=k {
            let before = if j > 1 { last[j - 2] } else { 0 };
            poly[j] = last[j] + before - ((cosine * last[j - 1] + 32768) >> 16);
        }
    }
    poly
}

/// Makes a filter less sharp: each coefficient is multiplied with a higher power
/// of `chirp`, which is in 1/65536.
fn expand(wide: &mut [i64], chirp: i64) {
    let mut power = chirp;
    for coefficient in wide {
        *coefficient = (*coefficient * power) >> 16;
        power = (chirp * power + 32768) >> 16;
    }
}

/// Makes a filter less sharp until its coefficients fit in 16 bits.
fn limit_range(wide: &mut [i64]) {
    for _ in 0..10 {
        let (mut place, mut most) = (0, 0);
        for (k, coefficient) in wide.iter().enumerate() {
            if coefficient.abs() > most {
                (place, most) = (k as i64, coefficient.abs());
            }
        }
        let most = ((most + 16) >> 5).min(163_838);
        if most <= 32767 {
            return;
        }
        expand(
            wide,
            65470 - ((most - 32767) << 14) / ((most * (place + 1)) >> 2),
        );
    }
    for coefficient in wide {
        *coefficient = ((*coefficient + 16) >> 5).clamp(-32768, 32767) << 5;
    }
}

/// Rounds coefficients to 1/4096.
fn narrow(wide: &[i64]) -> Filter {
    let mut filter = [0; MOST];
    for (narrow, wide) in filter.iter_mut().zip(wide) {
        *narrow = ((wide + 16) >> 5).clamp(-32768, 32767) as i16;
    }
    filter
}

/// Returns one over the energy a filter makes of a single pulse, in `1 >> 30`,
/// or nothing if the filter is not stable.
pub fn inverse_gain(filter: &[i16]) -> Option<i64> {
    if filter.iter().map(|&a| i32::from(a)).sum::<i32>() > 4096 {
        return None;
    }
    let mut row = [0i64; MOST];
    for (wide, &a) in row.iter_mut().zip(filter) {
        *wide = i64::from(a) << 12;
    }
    let mut gain = 1i64 << 30;
    for k in (0..filter.len()).rev() {
        if row[k].abs() > 16_773_022 {
            return None;
        }
        let reflection = -row[k] << 7;
        let rest = (1 << 30) - ((reflection * reflection) >> 32);
        gain = ((gain * rest) >> 32) << 2;
        if gain < 107_374 {
            return None;
        }
        let places = log(rest);
        let rough = ((1 << 29) - 1) / (rest >> (places - 15));
        let error = (1 << 29) - (((rest << (31 - places)) * rough) >> 16);
        let inverse = (rough << 16) + ((error * rough) >> 13);
        let last = row;
        for n in 0..k {
            let above = last[n] - ((last[k - n - 1] * reflection + (1 << 30)) >> 31);
            let above = above.clamp(i32::MIN.into(), i32::MAX.into());
            let next = (above * inverse + (1 << (places - 1))) >> places;
            i32::try_from(next).ok()?;
            row[n] = next;
        }
    }
    Some(gain)
}

/// Makes a filter less sharp, as [`expand`] does.
pub fn soften(filter: &mut [i16], chirp: i32) {
    let mut power = chirp;
    for coefficient in filter {
        *coefficient = ((power * i32::from(*coefficient) + 32768) >> 16) as i16;
        power += (power * (chirp - 65536) + 32768) >> 16;
    }
}
