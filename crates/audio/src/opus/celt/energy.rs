//! The energy of bands, section 4.3.2 of RFC 6716.

use super::BANDS;
use super::tables::ENERGY;
use crate::opus::range::Range;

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

/// Reads a whole number that is less likely the further it is from zero:
/// `zero` of 32768 is how likely that is, `decay` of 16384 how fast others get
/// less likely.
fn laplace(range: &mut Range, zero: u32, decay: u32) -> i32 {
    let (place, step) = range.place(1 << 15);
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

/// Reads energies in steps of 6 dB.
pub fn coarse(
    range: &mut Range,
    energies: &mut Energies,
    bands: std::ops::Range<usize>,
    channels: usize,
    size: usize,
    alone: bool,
) {
    let (last, below) = if alone {
        (0.0, FROM_BELOW_ALONE)
    } else {
        (FROM_LAST[size], FROM_BELOW[size])
    };
    let mut sums = [0.0; 2];
    for band in bands {
        let [zero, decay] = ENERGY[size][usize::from(alone)][band];
        for (sum, energies) in sums.iter_mut().zip(energies.iter_mut()).take(channels) {
            let left = range.total() - range.used();
            let change = if left >= 15 {
                laplace(range, u32::from(zero) << 7, u32::from(decay) << 6)
            } else if left >= 2 {
                [0, -1, 1][range.symbol(&[2, 1, 0], 2)]
            } else if left >= 1 {
                -i32::from(range.flag(1))
            } else {
                -1
            } as f32;
            energies[band] = last * energies[band].max(-9.0) + *sum + change;
            *sum += change - below * change;
        }
    }
}

/// Reads the bits that refine energies.
pub fn fine(
    range: &mut Range,
    energies: &mut Energies,
    bands: std::ops::Range<usize>,
    channels: usize,
    bits: &[i32; BANDS],
) {
    for band in bands {
        if bits[band] > 0 {
            for energies in &mut energies[..channels] {
                let part = range.bits(bits[band] as u32) as f32 + 0.5;
                energies[band] += part / (1 << bits[band]) as f32 - 0.5;
            }
        }
    }
}

/// Spends the bits that are left on finer energies, first of the bands that are
/// not `late`.
pub fn finish(
    range: &mut Range,
    energies: &mut Energies,
    bands: std::ops::Range<usize>,
    channels: usize,
    bits: &[i32; BANDS],
    late: &[bool; BANDS],
) {
    let mut left = range.total() - range.used();
    for turn in [false, true] {
        for band in bands.clone() {
            if left < channels as i32 {
                return;
            }
            if bits[band] < FINEST && late[band] == turn {
                for energies in &mut energies[..channels] {
                    let part = range.bits(1) as f32 - 0.5;
                    energies[band] += part / (2 << bits[band]) as f32;
                }
                left -= channels as i32;
            }
        }
    }
}
