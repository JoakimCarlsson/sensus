//! What is done to spectral lines before they become samples.

use super::bits::quarter;
use super::stream::{Bands, Filter, INTENSITY, INTENSITY_AWAY, Info, NOISE, Sequence, Stream};
use std::ops::Range;

/// How many lines the main profile predicts at most.
const PREDICTED: usize = 672;

/// Which bands of a pair store their sum and difference: a bit for each band of
/// each group.
pub(crate) type Middle = u128;

impl Filter {
    /// Returns the lines it works on.
    fn lines(&self, bands: &Bands, info: &Info) -> Range<usize> {
        let (starts, most) = match info.sequence {
            Sequence::Short => (&bands.short, bands.shaped.1),
            _ => (&bands.long, bands.shaped.0),
        };
        let first = self.window * bands.lines / 8;
        let line = |band: usize| first + usize::from(starts[band.min(most).min(info.bands)]);
        line(self.bands.0)..line(self.bands.1)
    }

    /// Shapes the lines of a frame.
    pub fn run(&self, lines: &mut [f32], bands: &Bands, info: &Info) {
        let lines = &mut lines[self.lines(bands, info)];
        let factors = &self.factors[..self.order];
        if self.down {
            lines.reverse();
        }
        for at in 0..lines.len() {
            let past = lines[..at].iter().rev();
            let sum: f32 = past.zip(factors).map(|(line, factor)| line * factor).sum();
            lines[at] -= sum;
        }
        if self.down {
            lines.reverse();
        }
    }

    /// Does the opposite of `run`.
    pub fn undo(&self, lines: &mut [f32], bands: &Bands, info: &Info) {
        let lines = &mut lines[self.lines(bands, info)];
        let factors = &self.factors[..self.order];
        if self.down {
            lines.reverse();
        }
        for at in (0..lines.len()).rev() {
            let past = lines[..at].iter().rev();
            let sum: f32 = past.zip(factors).map(|(line, factor)| line * factor).sum();
            lines[at] += sum;
        }
        if self.down {
            lines.reverse();
        }
    }
}

/// Turns bands that store the sum and the difference of two channels into left
/// and right, and gives noise that is the same for both to the right channel.
pub(crate) fn split_middle(left: &mut Stream, right: &mut Stream, bands: &Bands, middle: Middle) {
    let info = left.info.clone();
    info.each(bands, |place, lines| {
        if middle >> place & 1 == 0 {
            return;
        }
        let pairs = left.lines[lines.clone()]
            .iter_mut()
            .zip(&mut right.lines[lines]);
        match (left.books[place], right.books[place]) {
            (NOISE, NOISE) => {
                let steps = i32::from(right.scales[place]) - i32::from(left.scales[place]);
                let gain = quarter(steps);
                pairs.for_each(|(left, right)| *right = *left * gain);
            }
            (..NOISE, ..NOISE) => pairs.for_each(|(left, right)| {
                (*left, *right) = (*left + *right, *left - *right);
            }),
            _ => {}
        }
    });
}

/// Fills the bands of the right channel that are made of the left one.
pub(crate) fn copy_left(left: &Stream, right: &mut Stream, bands: &Bands, middle: Middle) {
    let info = right.info.clone();
    info.each(bands, |place, lines| {
        let away = match right.books[place] {
            INTENSITY => false,
            INTENSITY_AWAY => true,
            _ => return,
        };
        let gain = quarter(-i32::from(right.scales[place]));
        let turned = away != (middle >> place & 1 == 1);
        let gain = if turned { -gain } else { gain };
        let left = &left.lines[lines.clone()];
        for (right, left) in right.lines[lines].iter_mut().zip(left) {
            *right = left * gain;
        }
    });
}

/// Predicts one line of the main profile from those of the frames before.
#[derive(Clone, Copy)]
struct Predictor {
    /// The state of the lattice.
    state: [f32; 2],
    /// How the state and the line go together.
    joint: [f32; 2],
    /// How large the state is.
    power: [f32; 2],
}

/// Where predictors start.
const FRESH: Predictor = Predictor {
    state: [0.0; 2],
    joint: [0.0; 2],
    power: [1.0; 2],
};

/// Cuts a number to the 16 bits that predictors keep.
fn cut(number: f32) -> f32 {
    f32::from_bits(number.to_bits() & 0xffff_0000)
}

/// Rounds a number to 16 bits, halves away from zero.
fn round_up(number: f32) -> f32 {
    f32::from_bits(number.to_bits().wrapping_add(0x8000) & 0xffff_0000)
}

/// Rounds a number to 16 bits, halves to even.
fn round_even(number: f32) -> f32 {
    let bits = number.to_bits();
    f32::from_bits(bits.wrapping_add(0x7fff + (bits >> 16 & 1)) & 0xffff_0000)
}

impl Predictor {
    /// Learns from a line, and adds the prediction to it before if `used`.
    fn run(&mut self, line: &mut f32, used: bool) {
        /// How much of the state is kept.
        const KEEP: f32 = 0.953125;
        /// How much of the averages is kept.
        const AVERAGE: f32 = 0.90625;
        let factor = |at: usize| match self.power[at] > 1.0 {
            true => self.joint[at] * round_even(KEEP / self.power[at]),
            false => 0.0,
        };
        let factors = [factor(0), factor(1)];
        let [first, second] = self.state;
        if used {
            *line += round_up(factors[0] * first + factors[1] * second);
        }
        let errors = [*line, *line - factors[0] * first];
        for at in 0..2 {
            let (state, error) = (self.state[at], errors[at]);
            self.joint[at] = cut(AVERAGE * self.joint[at] + state * error);
            let power = 0.5 * (state * state + error * error);
            self.power[at] = cut(AVERAGE * self.power[at] + power);
        }
        self.state = [
            cut(KEEP * errors[0]),
            cut(KEEP * (first - factors[0] * errors[0])),
        ];
    }
}

/// The predictors of one channel of the main profile.
pub(crate) struct Predictors(Vec<Predictor>);

impl Predictors {
    /// Starts without having heard anything.
    pub fn new() -> Self {
        Self(vec![FRESH; PREDICTED])
    }

    /// Runs the predictors over a frame.
    pub fn run(&mut self, stream: &mut Stream, bands: &Bands) {
        let info = &stream.info;
        if info.sequence == Sequence::Short {
            self.0.fill(FRESH);
            return;
        }
        let level = stream.level(bands);
        for band in 0..bands.predicted {
            let lines = usize::from(bands.long[band])..usize::from(bands.long[band + 1]);
            let book = match band < info.bands {
                true => stream.books[band],
                false => 0,
            };
            let used = info.predicted >> band & 1 == 1 && book < NOISE;
            let places = stream.lines[lines.clone()].iter_mut();
            for (line, predictor) in places.zip(&mut self.0[lines.clone()]) {
                let mut value = match book {
                    NOISE => 0.0,
                    _ if line.is_finite() => (*line / level).clamp(-1e12, 1e12),
                    _ => 0.0,
                };
                predictor.run(&mut value, used);
                if used {
                    *line = value * level;
                }
            }
            if book == NOISE {
                self.0[lines].fill(FRESH);
            }
        }
        if info.fresh > 0 {
            let group = self.0.iter_mut().skip(info.fresh - 1).step_by(30);
            group.for_each(|predictor| *predictor = FRESH);
        }
    }
}
