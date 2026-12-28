//! Layers I and II, whose subbands are coded as they are.

use super::Header;
use super::bank::Slot;
use crate::aac::bits::Bits;

/// The steps of layer II by the number that tells them, for the first, the
/// middle and the last subbands of each table. The first list is of the lowest
/// subbands at full rates.
const STEPS: [&[u16]; 7] = [
    &[
        0, 3, 7, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 16383, 32767, 65535,
    ],
    &[
        0, 3, 5, 7, 9, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 65535,
    ],
    &[0, 3, 5, 7, 9, 15, 31, 65535],
    &[0, 3, 5, 65535],
    &[
        0, 3, 5, 9, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 16383, 32767,
    ],
    &[0, 3, 5, 9, 15, 31, 63, 127],
    &[
        0, 3, 5, 7, 9, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 16383,
    ],
];

/// The steps for the subbands from 11 on at lower rates.
const FEW: &[u16] = &[0, 3, 5, 9];

/// Returns the factor that a number of six bits stands for.
fn factor(index: u32) -> f32 {
    (2.0 * (-f64::from(index) / 3.0).exp2()) as f32
}

/// Returns the value of one of an odd number of steps between -1 and 1.
fn level(value: u32, steps: u16) -> f32 {
    (2.0 * value as f32 + 1.0 - f32::from(steps)) / f32::from(steps)
}

/// Returns from which subband on both channels share their values.
fn bound(header: &Header) -> usize {
    match header.joint {
        Some(place) => 4 * usize::from(place) + 4,
        None if header.channels == 1 => 0,
        None => 32,
    }
}

/// Reads what a frame of layer I holds behind its header. Slots that are cut off
/// stay silent.
pub fn read_first(data: &[u8], header: &Header, slots: &mut [Vec<Slot>; 2]) {
    let bits = &mut Bits::new(data);
    let bound = bound(header);
    let mut steps = [[0u16; 32]; 2];
    for subband in 0..32 {
        for steps in &mut steps[..if subband < bound { 2 } else { 1 }] {
            let size = bits.take(4);
            if (1..15).contains(&size) {
                steps[subband] = u16::MAX >> (15 - size);
            }
        }
        if subband >= bound {
            steps[1][subband] = steps[0][subband];
        }
    }
    let mut factors = [[0.0; 32]; 2];
    for subband in 0..32 {
        for (steps, factors) in steps.iter().zip(&mut factors).take(header.channels) {
            if steps[subband] > 0 {
                factors[subband] = factor(bits.take(6));
            }
        }
    }
    for at in 0..12 {
        let mut slot = [[0.0; 32]; 2];
        for subband in 0..32 {
            let count = if subband < bound { 2 } else { 1 };
            for (steps, slot) in steps.iter().zip(&mut slot).take(count) {
                let steps = steps[subband];
                if steps > 0 {
                    slot[subband] = level(bits.take(steps.count_ones()), steps);
                }
            }
            if subband >= bound {
                slot[1][subband] = slot[0][subband];
            }
        }
        if bits.over() {
            return;
        }
        for ((slots, slot), factors) in slots.iter_mut().zip(&slot).zip(&factors) {
            if let Some(out) = slots.get_mut(at) {
                *out = std::array::from_fn(|subband| slot[subband] * factors[subband]);
            }
        }
    }
}

/// Returns the lists of steps of the subbands that have any.
fn choose(header: &Header) -> impl Fn(usize) -> &'static [u16] {
    let speed = header.speed / header.channels as u32;
    let (limit, few) = match (header.rate, speed) {
        _ if header.low() => (30, false),
        (48000, 0 | 56..) | (_, 56..=80) => (27, false),
        (_, 0 | 81..) => (30, false),
        (32000, _) => (12, true),
        _ => (8, true),
    };
    let low = header.low();
    let lists: [(usize, &[u16]); 4] = match (few, low) {
        (true, _) => [(2, STEPS[4]), (32, STEPS[5]), (32, &[]), (32, &[])],
        (_, true) => [(4, STEPS[6]), (11, STEPS[5]), (32, FEW), (32, &[])],
        _ => [
            (3, STEPS[0]),
            (11, STEPS[1]),
            (23, STEPS[2]),
            (32, STEPS[3]),
        ],
    };
    move |subband| match lists.iter().find(|&&(end, _)| subband < end.min(limit)) {
        Some(&(_, list)) => list,
        None => &STEPS[0][..1],
    }
}

/// Reads three values that follow each other in a subband.
fn read_three(bits: &mut Bits, steps: u16) -> [f32; 3] {
    let size = match steps {
        3 => 5,
        5 => 7,
        9 => 10,
        _ => return std::array::from_fn(|_| level(bits.take(steps.count_ones()), steps)),
    };
    let mut code = bits.take(size);
    let count = u32::from(steps);
    std::array::from_fn(|_| {
        let value = code % count;
        code /= count;
        level(value, steps)
    })
}

/// Reads what a frame of layer II holds behind its header. Slots that are cut off
/// stay silent.
pub fn read_second(data: &[u8], header: &Header, slots: &mut [Vec<Slot>; 2]) {
    let bits = &mut Bits::new(data);
    let bound = bound(header);
    let lists = choose(header);
    let mut steps = [[0u16; 32]; 2];
    for subband in 0..32 {
        let list = lists(subband);
        for steps in &mut steps[..if subband < bound { 2 } else { 1 }] {
            steps[subband] = list[bits.take(list.len().ilog2()) as usize];
        }
        if subband >= bound {
            steps[1][subband] = steps[0][subband];
        }
    }
    let mut shares = [[0; 32]; 2];
    for subband in 0..32 {
        for channel in 0..header.channels {
            if steps[channel][subband] > 0 {
                shares[channel][subband] = bits.take(2);
            }
        }
    }
    let mut factors = [[[0.0; 32]; 2]; 3];
    for subband in 0..32 {
        for channel in 0..header.channels {
            if steps[channel][subband] == 0 {
                continue;
            }
            let mut next = || factor(bits.take(6));
            let first = next();
            let (second, third) = match shares[channel][subband] {
                0 => (next(), next()),
                1 => (first, next()),
                2 => (first, first),
                _ => {
                    let second = next();
                    (second, second)
                }
            };
            for (part, factor) in [first, second, third].into_iter().enumerate() {
                factors[part][channel][subband] = factor;
            }
        }
    }
    for at in 0..12 {
        let mut values = [[[0.0; 3]; 32]; 2];
        for subband in 0..32 {
            for channel in 0..if subband < bound { 2 } else { 1 } {
                if steps[channel][subband] > 0 {
                    values[channel][subband] = read_three(bits, steps[channel][subband]);
                }
            }
            if subband >= bound {
                values[1][subband] = values[0][subband];
            }
        }
        if bits.over() {
            return;
        }
        for channel in 0..header.channels {
            let factors = &factors[at / 4][channel];
            for (part, slot) in slots[channel][3 * at..3 * at + 3].iter_mut().enumerate() {
                for subband in 0..32 {
                    slot[subband] = values[channel][subband][part] * factors[subband];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values lie evenly around zero.
    #[test]
    fn levels() {
        assert_eq!(
            [0, 1, 2].map(|value| level(value, 3)),
            [-2.0 / 3.0, 0.0, 2.0 / 3.0]
        );
        assert_eq!(level(7, 15), 0.0);
        assert_eq!(factor(3), 1.0);
        let bits = &mut Bits::new(&[0b1101_0000]);
        assert_eq!(read_three(bits, 3), [2.0 / 3.0; 3]);
        assert_eq!(bits.at(), 5);
    }
}
