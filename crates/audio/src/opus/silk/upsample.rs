//! Brings the output of the speech layer to 48 kHz with the delay that section
//! 4.2.9 of RFC 6716 asks for.

use super::LONGEST;
use super::tables::INTERPOLATE;

/// The factors of the three filters that make each even sample at twice the
/// rate.
const EVEN: [f32; 3] = [1746.0 / 65536.0, 14986.0 / 65536.0, 39083.0 / 65536.0];

/// The factors for each odd sample.
const ODD: [f32; 3] = [6854.0 / 65536.0, 25769.0 / 65536.0, 55542.0 / 65536.0];

/// How many samples at twice the rate each result is made of.
const TAPS: usize = 8;

/// The most samples that are held back.
const DELAY: usize = 7;

/// Changes the rate of one channel.
#[derive(Clone, Debug, Default)]
pub struct Upsampler {
    /// The memory of the filters for even and odd samples.
    memory: [[f32; 3]; 2],
    /// The last samples at twice the rate.
    doubled: [f32; TAPS],
    /// The samples that were held back.
    delayed: [f32; DELAY],
}

/// Runs a sample through filters that only change its phase.
#[inline(always)]
fn shift(memory: &mut [f32; 3], factors: &[f32; 3], sample: f32) -> f32 {
    let mut sample = sample;
    for (memory, factor) in memory.iter_mut().zip(factors) {
        let part = (sample - *memory) * factor;
        let shifted = *memory + part;
        *memory = sample + part;
        sample = shifted;
    }
    sample
}

impl Upsampler {
    /// Adds the samples at 48 kHz for samples at `rate` thousand a second.
    pub fn run(&mut self, input: &[f32], rate: usize, out: &mut Vec<f32>) {
        let delay = [0, 4, DELAY][rate / 4 - 2];
        let mut doubled = [0.0; 2 * LONGEST + TAPS];
        doubled[..TAPS].copy_from_slice(&self.doubled);
        let (now, later) = input.split_at(input.len() - delay);
        let samples = self.delayed[..delay].iter().chain(now);
        for (pair, &sample) in doubled[TAPS..]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(samples)
        {
            pair[0] = shift(&mut self.memory[0], &EVEN, sample).clamp(-1.0, 1.0);
            pair[1] = shift(&mut self.memory[1], &ODD, sample).clamp(-1.0, 1.0);
        }
        self.delayed[..delay].copy_from_slice(later);
        let end = 2 * input.len();
        self.doubled.copy_from_slice(&doubled[end..end + TAPS]);
        for value in self.memory.iter_mut().flatten() {
            if value.abs() < 1e-20 {
                *value = 0.0;
            }
        }
        let filters: [[f32; TAPS]; 3] = std::array::from_fn(|n| {
            let place = n * rate % 24 / 2;
            std::array::from_fn(|tap| {
                let value = if tap < 4 {
                    INTERPOLATE[place][tap]
                } else {
                    INTERPOLATE[11 - place][7 - tap]
                };
                f32::from(value) / 32768.0
            })
        });
        let period = if rate == 12 { 2 } else { 3 };
        out.extend((0..input.len() * 48 / rate).map(|n| {
            let at = n * rate / 24;
            let samples = &doubled[at..at + TAPS];
            let filter = &filters[n % period];
            let sum: f32 = samples.iter().zip(filter).map(|(a, b)| a * b).sum();
            sum.clamp(-1.0, 1.0)
        }));
    }
}
