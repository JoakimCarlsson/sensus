//! The arithmetic of the speech filters. It rounds as the reference decoder does,
//! because the filters make that noise much louder and encoders reckon with it.

use super::lsf::{Filter, MOST};

/// Multiplies with a number in 1/65536.
#[inline(always)]
pub fn times(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 16) as i32
}

/// Shifts a number to the left, or to the right if `places` is negative.
fn shift(number: i32, places: i32) -> i32 {
    if places >= 0 {
        let wide = i64::from(number) << places.min(31);
        wide.clamp(i32::MIN.into(), i32::MAX.into()) as i32
    } else {
        number >> (-places).min(31)
    }
}

/// Returns roughly `1 << 47` over a positive number.
pub fn inverse(number: i32) -> i32 {
    let places = number.leading_zeros().cast_signed() - 1;
    let number = number << places;
    let rough = (i32::MAX >> 2) / (number >> 16);
    let error = ((1 << 29) - times(number, rough)) << 3;
    let fine = (rough << 16).wrapping_add(times(error, rough));
    shift(fine, places + 47 - 61)
}

/// Returns roughly `65536 * a / b` for positive numbers.
pub fn ratio(a: i32, b: i32) -> i32 {
    let a_places = a.leading_zeros().cast_signed() - 1;
    let b_places = b.leading_zeros().cast_signed() - 1;
    let (a, b) = (a << a_places, b << b_places);
    let rough = (i32::MAX >> 2) / (b >> 16);
    let first = times(a, rough);
    let product = (i64::from(b) * i64::from(first)) >> 32;
    let error = a.wrapping_sub((product << 3) as i32);
    let fine = first.wrapping_add(times(error, rough));
    shift(fine, 16 - 29 - a_places + b_places)
}

/// Turns the coefficients of a filter around, so that the last one goes with
/// the last sample.
pub fn turn(filter: &Filter) -> [i32; MOST] {
    std::array::from_fn(|n| filter[MOST - 1 - n].into())
}

/// Subtracts from the last sample what the filter expects of the others.
#[inline(always)]
pub fn whiten(taps: &[i32; MOST], samples: &[i16]) -> i32 {
    let (last, past) = samples.split_last().unwrap_or((&0, &[]));
    let expected = past.iter().zip(taps).fold(0i32, |sum, (&sample, tap)| {
        sum.wrapping_add(i32::from(sample).wrapping_mul(*tap))
    });
    let rest = (i32::from(*last) << 12).wrapping_sub(expected);
    ((rest >> 11).wrapping_add(1) >> 1).clamp(-32768, 32767)
}

/// Runs the filter that gives sound its shape. `shaped` starts with the last
/// samples before `residual`, both are in 1/16384 before the gain. The sound
/// goes to `signal`.
pub fn shape(
    taps: &[i32; MOST],
    order: usize,
    gain: i32,
    residual: &[i32],
    shaped: &mut [i32],
    signal: &mut [i16],
) {
    for (n, (signal, value)) in signal.iter_mut().zip(residual).enumerate() {
        let past = shaped[n..n + MOST].iter().zip(taps);
        let expected = past.fold(order as i32 / 2, |sum, (&sample, &tap)| {
            sum.wrapping_add(times(sample, tap))
        });
        let sample = value.saturating_add(expected.saturating_mul(16));
        shaped[n + MOST] = sample;
        let loud = times(sample, gain >> 6);
        *signal = ((loud >> 7).wrapping_add(1) >> 1).clamp(-32768, 32767) as i16;
    }
}

/// Returns roughly the square root, which is 0 for negative numbers.
pub fn root(number: i32) -> i32 {
    if number <= 0 {
        return 0;
    }
    let zeros = number.leading_zeros();
    let part = number.cast_unsigned().rotate_left(zeros + 8) & 0x7f;
    let rough = if zeros & 1 == 1 { 32768 } else { 46214 } >> (zeros >> 1);
    rough + times(rough, 213 * part.cast_signed())
}

/// Returns the sum of the squares without its last places, and how many those
/// are, so that two places are free.
pub fn energy(samples: &[i16]) -> (i32, i32) {
    let sum = |start: u32, places: u32| {
        samples.chunks(2).fold(start, |sum, pair| {
            let square = |own: &i16| i32::from(*own).pow(2).cast_unsigned();
            sum.wrapping_add(pair.iter().map(square).fold(0, u32::wrapping_add) >> places)
        })
    };
    let count = samples.len() as u32;
    let places = 31 - count.leading_zeros();
    let rough = sum(count, places);
    let places = (places + 3).saturating_sub(rough.leading_zeros());
    (sum(0, places).cast_signed(), places.cast_signed())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both quotients are close to the true ones.
    #[test]
    fn divides() {
        for number in [81920, 210_944, 1_000_003, 115_867_648] {
            let exact = 2f64.powi(47) / f64::from(number);
            assert!((f64::from(inverse(number)) / exact - 1.0).abs() < 1e-6);
            let exact = 65536.0 * 5e6 / f64::from(number);
            assert!((f64::from(ratio(5_000_000, number)) - exact).abs() < 2.0);
        }
    }
}
