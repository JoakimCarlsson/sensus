//! The samples of one channel of a frame, sections 9.2 and 11 of RFC 9639.

use super::bits::Bits;
use crate::Broken;

/// A sample. Only the difference of channels of 32 bits needs more than 32.
pub trait Sample: Copy + Default {
    /// Keeps the low bits of a number.
    fn wrap(number: i64) -> Self;

    /// Returns the sample as a number.
    fn wide(self) -> i64;

    /// Adds two samples without a check.
    fn plus(self, other: Self) -> Self;

    /// Subtracts a sample without a check.
    fn minus(self, other: Self) -> Self;
}

impl Sample for i32 {
    #[inline(always)]
    fn wrap(number: i64) -> Self {
        number as i32
    }

    #[inline(always)]
    fn wide(self) -> i64 {
        self.into()
    }

    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        self.wrapping_add(other)
    }

    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        self.wrapping_sub(other)
    }
}

impl Sample for i64 {
    #[inline(always)]
    fn wrap(number: i64) -> Self {
        number
    }

    #[inline(always)]
    fn wide(self) -> i64 {
        self
    }

    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        self.wrapping_add(other)
    }

    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        self.wrapping_sub(other)
    }
}

/// Reads the samples of a channel, which have `depth` bits.
///
/// # Errors
///
/// Fails when the data is cut off or breaks the rules.
pub fn read<T: Sample>(bits: &mut Bits, depth: u32, samples: &mut [T]) -> Result<(), Broken> {
    let head = bits.read(8)?;
    if head & 0x80 != 0 {
        return Err(Broken("FLAC subframe without its zero"));
    }
    let wasted = if head & 1 == 1 { bits.zeros()? + 1 } else { 0 };
    if wasted >= depth {
        return Err(Broken("FLAC subframe without bits"));
    }
    let depth = depth - wasted;
    match head >> 1 {
        0 => {
            let sample = T::wrap(bits.signed(depth)?);
            samples.fill(sample);
        }
        1 => plain(bits, depth, samples)?,
        kind @ 8..=12 => {
            let order = kind as usize - 8;
            plain(bits, depth, start(samples, order)?)?;
            residual(bits, order, samples)?;
            fixed(order, samples);
        }
        kind @ 32.. => {
            let order = kind as usize - 31;
            plain(bits, depth, start(samples, order)?)?;
            let precision = bits.read(4)? + 1;
            let shift = bits.read(5)?;
            if precision == 16 || shift > 15 {
                return Err(Broken("FLAC predictor of an unknown kind"));
            }
            let mut factors = [0; 32];
            for factor in factors[..order].iter_mut().rev() {
                *factor = bits.signed(precision)? as i32;
            }
            residual(bits, order, samples)?;
            let narrow = depth + precision + order.ilog2() <= 31;
            predict(&factors[..order], shift, narrow, samples);
        }
        _ => return Err(Broken("FLAC subframe of an unknown kind")),
    }
    if wasted > 0 {
        for sample in samples {
            *sample = T::wrap(sample.wide() << wasted);
        }
    }
    Ok(())
}

/// Returns the samples a predictor of this order starts with.
///
/// # Errors
///
/// Fails when there are not as many.
fn start<T>(samples: &mut [T], order: usize) -> Result<&mut [T], Broken> {
    samples
        .get_mut(..order)
        .ok_or(Broken("FLAC predictor is longer than its block"))
}

/// Reads samples that are stored as they are.
///
/// # Errors
///
/// Fails when the data is cut off.
fn plain<T: Sample>(bits: &mut Bits, depth: u32, samples: &mut [T]) -> Result<(), Broken> {
    for sample in samples {
        *sample = T::wrap(bits.signed(depth)?);
    }
    Ok(())
}

/// Reads what is to be added to predictions, for all samples but the first
/// `order`.
///
/// # Errors
///
/// Fails when the data is cut off or breaks the rules.
fn residual<T: Sample>(bits: &mut Bits, order: usize, samples: &mut [T]) -> Result<(), Broken> {
    let width = match bits.read(2)? {
        0 => 4,
        1 => 5,
        _ => return Err(Broken("FLAC residual of an unknown kind")),
    };
    let parts = 1 << bits.read(4)?;
    let length = samples.len() / parts;
    if !samples.len().is_multiple_of(parts) || length < order {
        return Err(Broken("FLAC residual does not fit its block"));
    }
    let mut skip = order;
    for part in samples.chunks_exact_mut(length) {
        let part = &mut part[skip..];
        skip = 0;
        let low = bits.read(width)?;
        if low == (1 << width) - 1 {
            let depth = bits.read(5)?;
            plain(bits, depth, part)?;
        } else {
            let count = part.len();
            let mut samples = part.iter_mut();
            let put = |value: i32| {
                if let Some(sample) = samples.next() {
                    *sample = T::wrap(value.into());
                }
            };
            bits.rice(low, put, count)?;
        }
    }
    Ok(())
}

/// Adds the predictions of a polynomial of degree `order - 1`, one difference
/// at a time.
fn fixed<T: Sample>(order: usize, samples: &mut [T]) {
    let mut last = [T::default(); 4];
    let mut row: [T; 4] = [T::default(); 4];
    row[..order].copy_from_slice(&samples[..order]);
    for level in 0..order {
        last[level] = row[order - 1 - level];
        for n in 0..order - 1 - level {
            row[n] = row[n + 1].minus(row[n]);
        }
    }
    for sample in &mut samples[order..] {
        for value in last[..order].iter_mut().rev() {
            *value = value.plus(*sample);
            *sample = *value;
        }
    }
}

/// Adds predictions from the samples before with the factors, of which the last
/// belongs to the latest sample. They are `narrow` if sums fit in 32 bits.
fn predict<T: Sample>(factors: &[i32], shift: u32, narrow: bool, samples: &mut [T]) {
    match factors.len() {
        8 => run::<T, 8>(factors, shift, narrow, samples),
        12 => run::<T, 12>(factors, shift, narrow, samples),
        _ => {
            for n in factors.len()..samples.len() {
                let (before, now) = samples.split_at_mut(n);
                let before = &before[n - factors.len()..];
                now[0] = now[0].plus(expect(factors, before, shift, narrow));
            }
        }
    }
}

/// Does what [`predict`] does for a number of factors that is known.
fn run<T: Sample, const ORDER: usize>(
    factors: &[i32],
    shift: u32,
    narrow: bool,
    samples: &mut [T],
) {
    let factors: &[i32; ORDER] = factors.try_into().expect("the caller counted");
    for n in ORDER..samples.len() {
        let (before, now) = samples.split_at_mut(n);
        if let Some(before) = before.last_chunk::<ORDER>() {
            now[0] = now[0].plus(expect(factors, before, shift, narrow));
        }
    }
}

/// Predicts the next sample.
#[inline(always)]
fn expect<T: Sample>(factors: &[i32], before: &[T], shift: u32, narrow: bool) -> T {
    let pairs = factors.iter().zip(before);
    T::wrap(if narrow {
        let sum = pairs.fold(0i32, |sum, (&factor, sample)| {
            sum.wrapping_add(factor.wrapping_mul(sample.wide() as i32))
        });
        i64::from(sum >> shift)
    } else {
        let sum = pairs.fold(0i64, |sum, (&factor, sample)| {
            sum.wrapping_add(i64::from(factor).wrapping_mul(sample.wide()))
        });
        sum >> shift
    })
}
