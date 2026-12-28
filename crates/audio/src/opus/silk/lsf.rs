//! Line spectral frequencies and the filters they stand for, section 4.2.7.5 of
//! RFC 6716. Everything is done with whole numbers as the standard says, so that
//! filters do not drift from those of the encoder.

use super::tables::*;

/// The most coefficients of a filter.
pub const MOST: usize = 16;

/// The coefficients of a prediction filter in 1/4096.
pub type Filter = [i16; MOST];

/// Returns the logarithm of a positive number, rounded down, plus one.
fn log(value: i64) -> u32 {
    64 - value.leading_zeros()
}

/// Finds the frequencies, in 1/32768 of the band, from the index of the first
/// stage and those of the second one, of which there are as many as
/// frequencies.
pub fn decode(first: usize, second: &[i32]) -> [i32; MOST] {
    let order = second.len();
    let wide = order == MOST;
    let (book, step, spacing): (&[u8], _, &[i32]) = if wide {
        (&LSF_BOOK_WIDE[first], 9830, &LSF_SPACING_WIDE)
    } else {
        (&LSF_BOOK_NARROW[first], 11796, &LSF_SPACING_NARROW)
    };
    let mut frequencies = [0; MOST];
    let mut after = 0;
    for k in (0..order).rev() {
        let predicted = if k + 1 == order {
            0
        } else {
            let weight = if wide {
                match LSF_PREDICT_WIDE[first][k] {
                    b'C' => LSF_WEIGHTS_C[k],
                    _ => LSF_WEIGHTS_D[k],
                }
            } else {
                match LSF_PREDICT_NARROW[first][k] {
                    b'A' => LSF_WEIGHTS_A[k],
                    _ => LSF_WEIGHTS_B[k],
                }
            };
            (after * weight) >> 8
        };
        after = predicted + ((((second[k] << 10) - second[k].signum() * 102) * step) >> 16);
        let here = i32::from(book[k]);
        let below = if k == 0 { 0 } else { i32::from(book[k - 1]) };
        let above = book.get(k + 1).map_or(256, |&next| i32::from(next));
        let square = (1024 / (here - below) + 1024 / (above - here)) << 16;
        let places = log(i64::from(square));
        let part = (square >> (places - 8)) & 127;
        let root = (if places & 1 == 1 { 32768 } else { 46214 }) >> ((32 - places) >> 1);
        let weight = root + ((213 * part * root) >> 16);
        frequencies[k] = ((here << 7) + (after << 14) / weight).clamp(0, 32767);
    }
    space_out(&mut frequencies[..order], spacing);
    frequencies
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
