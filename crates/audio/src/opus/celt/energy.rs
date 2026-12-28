//! The energy of bands, section 4.3.2 of RFC 6716.

use super::BANDS;
use super::tables::ENERGY;
use crate::opus::range::Code;

/// The energies of the bands of two channels as logarithms of base two, less
/// the mean of each band.
pub type Energies = [[f32; BANDS]; 2];

/// The energy of a band without sound.
pub const SILENT: f32 = -28.0;

/// The most bits that refine an energy.
pub const FINEST: i32 = 8;

/// How much of the last frame's energy is expected, by size.
const FROM_LAST: [f32; 4] = [0.898_437_5, 0.796_875, 0.648_437_5, 0.5];

/// How much of the lower bands' change is not expected, by size.
const FROM_BELOW: [f32; 4] = [
    30147.0 / 32768.0,
    22282.0 / 32768.0,
    12124.0 / 32768.0,
    6554.0 / 32768.0,
];

/// The same for frames that do not rely on the last one.
const FROM_BELOW_ALONE: f32 = 4915.0 / 32768.0;

/// How far an energy may fall below the last one when it is written.
const DEEPEST: f32 = 16.0;

/// Returns the place among 32768 of a number that [`laplace`] codes, or of the
/// closest one there is.
fn laplace_place(value: i32, zero: u32, decay: u32) -> u32 {
    if value == 0 {
        return 0;
    }
    let (mut low, mut size) = (zero, (((32736 - zero) * (16384 - decay)) >> 15) + 1);
    let mut left = value.unsigned_abs() - 1;
    while left > 0 && size > 1 {
        low += 2 * size;
        size = (((2 * size - 2) * decay) >> 15) + 1;
        left -= 1;
    }
    let least = low + 2 * left.min(1 << 15);
    let place = if value < 0 { least } else { least + size };
    let last = low + ((32767 - low) & !1) + u32::from(value > 0);
    place.min(if last > 32767 { last - 2 } else { last })
}

/// Codes a whole number that is less likely the further it is from zero:
/// `zero` of 32768 is how likely that is, `decay` of 16384 how fast others get
/// less likely.
fn laplace(range: &mut impl Code, zero: u32, decay: u32, value: i32) -> i32 {
    let within = laplace_place(value, zero, decay);
    let (place, step) = range.place(1 << 15, within);
    let (mut low, mut size, mut value) = (0, zero, 0);
    if place >= zero {
        value = 1;
        low = zero;
        size = (((32768 - 32 - zero) * (16384 - decay)) >> 15) + 1;
        while size > 1 && place >= low + 2 * size {
            low += 2 * size;
            size = (((2 * size - 2) * decay) >> 15) + 1;
            value += 1;
        }
        if size == 1 {
            let more = (place - low) >> 1;
            value += more as i32;
            low += 2 * more;
        }
        if place < low + size {
            value = -value;
        } else {
            low += size;
        }
    }
    range.take(low, (low + size).min(1 << 15), 1 << 15, step);
    value
}

/// Returns how a band is to change if it is expected at `expected`, for what
/// writes: as much as it takes but for what there are bits for.
fn change(target: f32, expected: f32, before: f32, left: i32, bands_left: i32) -> i32 {
    let mut change = (target - expected).round() as i32;
    let deepest = (before - DEEPEST).max(SILENT);
    if change < 0 && target < deepest {
        change = (change + (deepest - target) as i32).min(0);
    }
    let spare = left - 3 * bands_left;
    if spare < 24 {
        change = change.min(1);
    }
    if spare < 16 {
        change = change.max(-1);
    }
    change
}

/// Codes energies in steps of 6 dB. What writes moves them as close as it can to
/// those of `target`.
pub fn coarse<C: Code>(
    range: &mut C,
    energies: &mut Energies,
    bands: std::ops::Range<usize>,
    channels: usize,
    size: usize,
    alone: bool,
    target: &Energies,
) {
    let (last, below) = if alone {
        (0.0, FROM_BELOW_ALONE)
    } else {
        (FROM_LAST[size], FROM_BELOW[size])
    };
    let mut sums = [0.0; 2];
    let count = channels as i32;
    for band in bands.clone() {
        let [zero, decay] = ENERGY[size][usize::from(alone)][band];
        for channel in 0..channels {
            let (sum, energy) = (&mut sums[channel], &mut energies[channel][band]);
            let left = range.total() - range.used();
            let expected = last * energy.max(-9.0) + *sum;
            let mut wanted = 0;
            if C::WRITES {
                let more = if band == bands.start {
                    0
                } else {
                    count * (bands.end - band) as i32
                };
                wanted = change(target[channel][band], expected, *energy, left, more);
            }
            let change = if left >= 15 {
                laplace(range, u32::from(zero) << 7, u32::from(decay) << 6, wanted)
            } else if left >= 2 {
                let symbol = [1, 0, 2][(wanted.clamp(-1, 1) + 1) as usize];
                [0, -1, 1][range.symbol(&[2, 1, 0], 2, symbol)]
            } else if left >= 1 {
                -i32::from(range.flag(1, wanted < 0))
            } else {
                -1
            } as f32;
            *energy = expected + change;
            *sum += change - below * change;
        }
    }
}

/// Codes the bits that refine energies.
pub fn fine(
    range: &mut impl Code,
    energies: &mut Energies,
    bands: std::ops::Range<usize>,
    channels: usize,
    bits: &[i32; BANDS],
    target: &Energies,
) {
    for band in bands {
        if bits[band] > 0 {
            let steps = (1 << bits[band]) as f32;
            for (energies, target) in energies[..channels].iter_mut().zip(target) {
                let rest = target[band] - energies[band] + 0.5;
                let wanted = (rest * steps).clamp(0.0, steps - 1.0) as u32;
                let part = range.bits(bits[band] as u32, wanted) as f32 + 0.5;
                energies[band] += part / steps - 0.5;
            }
        }
    }
}

/// Spends the bits that are left on finer energies, first of the bands that are
/// not `late`.
pub fn finish(
    range: &mut impl Code,
    energies: &mut Energies,
    bands: std::ops::Range<usize>,
    channels: usize,
    bits: &[i32; BANDS],
    late: &[bool; BANDS],
    target: &Energies,
) {
    let mut left = range.total() - range.used();
    for turn in [false, true] {
        for band in bands.clone() {
            if left < channels as i32 {
                return;
            }
            if bits[band] < FINEST && late[band] == turn {
                for (energies, target) in energies[..channels].iter_mut().zip(target) {
                    let wanted = u32::from(target[band] > energies[band]);
                    let part = range.bits(1, wanted) as f32 - 0.5;
                    energies[band] += part / (2 << bits[band]) as f32;
                }
                left -= channels as i32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opus::range::{Range, Writer};

    /// Every number comes back, or the closest one there is.
    #[test]
    fn numbers_come_back() {
        for [zero, decay] in ENERGY.as_flattened().as_flattened() {
            let (zero, decay) = (u32::from(*zero) << 7, u32::from(*decay) << 6);
            for value in -40..=40 {
                let mut writer = Writer::new(8);
                let written = laplace(&mut writer, zero, decay, value);
                let bytes = writer.finish();
                assert_eq!(laplace(&mut Range::new(&bytes), zero, decay, 0), written);
                assert!((written - value).abs() <= (value.abs() - 10).max(0));
            }
        }
    }
}
