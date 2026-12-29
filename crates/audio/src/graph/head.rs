//! What a head does to sound on its way to both ears: a ball that sound has to
//! go around, which makes it late and dull on the far side, and outer ears that
//! add echoes which depend on how high the source is.
//!
//! The model is the one C. P. Brown and R. O. Duda describe in "A structural
//! model for binaural sound synthesis" (1998).

use super::bus::Block;
use std::f64::consts::{FRAC_PI_2, PI};

/// The radius of the head in meters.
const RADIUS: f64 = 0.0875;
/// The speed of sound in meters a second.
const SPEED: f64 = 343.0;
/// How long an ear hears a single click, in seconds.
const LENGTH: f64 = 0.0025;
/// The echoes of the outer ear: how loud they are and the numbers that say how
/// late, in samples of 44100 a second.
const ECHOES: [(f64, f64, f64, f64); 5] = [
    (0.5, 1.0, 2.0, 1.0),
    (-1.0, 5.0, 4.0, 0.5),
    (0.5, 5.0, 7.0, 0.5),
    (-0.25, 5.0, 11.0, 0.5),
    (0.25, 5.0, 13.0, 0.5),
];
/// How loud all echoes are.
const ECHO: f64 = 0.35;

/// What an ear hears of a click.
type Answer = Vec<f32>;

/// Computes what an ear hears of a click. `azimuth` and `height` are angles to
/// the front; `side` is -1 for the left ear and 1 for the right.
fn answer(azimuth: f64, height: f64, side: f64, rate: f64) -> Answer {
    let count = ((LENGTH * rate) as usize).clamp(16, 1024);
    let mut clicks = vec![0.0; count];
    let near = (azimuth.sin() * height.cos() * side).clamp(-1.0, 1.0);
    let angle = near.acos();
    let way = if angle < FRAC_PI_2 {
        -near
    } else {
        angle - FRAC_PI_2
    };
    let first = (1.0 + way) * RADIUS / SPEED * rate;
    let mut click = |place: f64, loud: f64| {
        let before = place as usize;
        let part = place - before as f64;
        for (at, loud) in [(before, loud * (1.0 - part)), (before + 1, loud * part)] {
            if let Some(sample) = clicks.get_mut(at) {
                *sample += loud;
            }
        }
    };
    click(first, 1.0);
    let across = azimuth.cos().clamp(-1.0, 1.0).acos();
    for (loud, wide, late, steep) in ECHOES {
        let up = (steep * (FRAC_PI_2 - height)).sin();
        let late = (wide * (across / 2.0).cos() * up + late).max(0.0);
        click(first + late * rate / 44_100.0, loud * ECHO);
    }
    let least = 0.1;
    let bright =
        1.0 + least / 2.0 + (1.0 - least / 2.0) * (angle / (PI * 150.0 / 180.0) * PI).cos();
    let corner = SPEED / RADIUS / rate;
    let (b0, b1) = ((bright + corner), (corner - bright));
    let (a0, a1) = (1.0 + corner, corner - 1.0);
    let (mut x, mut y) = (0.0, 0.0);
    let filtered = clicks.iter().map(|click| {
        let out = (b0 * click + b1 * x - a1 * y) / a0;
        (x, y) = (*click, out);
        (out * std::f64::consts::FRAC_1_SQRT_2) as f32
    });
    filtered.collect()
}

/// Lets sound go around a head.
#[derive(Default)]
pub struct Head {
    /// The last samples that came for both ears.
    past: [Vec<f32>; 2],
    /// Where the source was last, in degrees, and what both ears heard of a
    /// click there.
    place: Option<((i32, i32), [Answer; 2])>,
}

/// Adds up the samples before each one, weighted.
fn sum_up(samples: &[f32], answer: &[f32], out: &mut [f32]) {
    out.fill(0.0);
    let start = samples.len() - out.len();
    for (at, factor) in answer.iter().enumerate() {
        if *factor == 0.0 {
            continue;
        }
        let from = &samples[start - at..start - at + out.len()];
        for (out, from) in out.iter_mut().zip(from) {
            *out += from * factor;
        }
    }
}

impl Head {
    /// Returns for how many seconds something is heard of the last sample.
    pub fn tail() -> f64 {
        LENGTH
    }

    /// Computes what both ears hear of a source, whose place is given as angles
    /// to the front in degrees.
    pub fn run(
        &mut self,
        input: [&Block; 2],
        out: &mut [Block],
        azimuth: f64,
        height: f64,
        rate: f64,
    ) {
        let place = (azimuth.round() as i32, height.round() as i32);
        let make = |side: f64| {
            let (azimuth, height) = (f64::from(place.0), f64::from(place.1));
            answer(azimuth.to_radians(), height.to_radians(), side, rate)
        };
        let before = match self.place.take() {
            Some((known, answers)) if known == place => {
                self.place = Some((known, answers));
                None
            }
            other => {
                self.place = Some((place, [make(-1.0), make(1.0)]));
                other
            }
        };
        let Some((_, answers)) = &self.place else {
            return;
        };
        for ear in 0..2 {
            let answer = &answers[ear];
            let past = &mut self.past[ear];
            let size = input[ear].len();
            let count = answer.len() + size;
            if past.len() != count {
                past.clear();
                past.resize(count, 0.0);
            }
            past.copy_within(size.., 0);
            past[count - size..].copy_from_slice(input[ear]);
            sum_up(past, answer, &mut out[ear]);
            if let Some((_, before)) = &before {
                let mut old = vec![0.0; size];
                sum_up(past, &before[ear], &mut old);
                for (at, (out, old)) in out[ear].iter_mut().zip(old).enumerate() {
                    let part = (at + 1) as f32 / size as f32;
                    *out = old + (*out - old) * part;
                }
            }
        }
    }
}
