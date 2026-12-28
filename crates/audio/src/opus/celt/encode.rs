//! Writes frames of the transform layer, section 5.3 of RFC 6716. The steps are
//! those of the decoder, which code in both directions.

use super::allocation::{Allocation, BIT, Shape, Wishes};
use super::analyse::{self, Course, Tone, Values};
use super::bands::{self, Frame};
use super::comb::{self, Comb};
use super::energy::{self, Energies, SILENT};
use super::seek::{self, LONGEST_PERIOD, Pitch};
use super::tables::{EDGES, MEANS, SPREAD};
use super::{BANDS, Bands, EMPHASIS, LONGEST, OVERLAP, Resolution, changes, window};
use crate::opus::imdct::Imdct;
use crate::opus::range::{Code, Writer};

/// How many past samples the pitch filter needs.
const PAST: usize = LONGEST_PERIOD + 2;

/// What a frame is to become.
#[derive(Clone, Debug)]
pub struct Goal {
    /// The bands.
    pub bands: Bands,
    /// The bytes of the whole frame, or the most if there are `bits`.
    pub bytes: usize,
    /// About how many bits this layer has if they may vary.
    pub bits: Option<f32>,
    /// The bits in a second that frames of 20 ms would need for the same.
    pub rate: f32,
    /// How much work is done, from 0 to 10.
    pub complexity: u8,
    /// Whether the frame must not rely on others.
    pub alone: bool,
}

/// What is kept of each channel.
#[derive(Clone, Debug)]
struct Track {
    /// The past samples, then those of the frame at hand.
    samples: [f32; PAST + LONGEST],
    /// The samples without their pitch: those the last frame shares with this
    /// one, then the frame.
    flat: [f32; OVERLAP + LONGEST],
    /// What is left of the last sample.
    emphasis: f32,
}

/// The encoder of the transform layer. It can be cloned to try frames.
/// The encoder of the transform layer.
#[derive(Clone)]
pub struct Encoder {
    /// The channels.
    tracks: [Track; 2],
    /// The energies of the last frame as decoders know them.
    energies: Energies,
    /// How far those were from the true ones.
    missed: Energies,
    /// The pitch filter of the last frame.
    comb: Comb,
    /// The pitch it was made for.
    pitch: Pitch,
    /// What decides how much pulses are spread.
    tone: Tone,
    /// The end of the bands that had bits for their shape.
    coded: usize,
    /// The band from which channels share a shape.
    intensity: usize,
    /// How much channels could share.
    shared: f32,
    /// How many transient frames there were in a row.
    transients: u32,
    /// By how many bits frames were larger than they should be, on average.
    drift: f32,
    /// How many frames `drift` stands for.
    known: f32,
    /// The window over shared samples.
    window: [f32; OVERLAP],
    /// The transforms for frames of 2.5 to 20 ms.
    transforms: [Imdct; 4],
    /// The coefficients of each channel.
    values: Box<Values>,
}

/// Folds the samples of a block, of which neighbors share the first and the last
/// ones, to as many as the block has coefficients. This is what the decoder does
/// after its transform, the other way round.
fn fold(samples: &[f32], window: &[f32; OVERLAP], out: &mut [f32]) {
    const HALF: usize = OVERLAP / 2;
    let length = out.len();
    let (first, rest) = samples.split_at(OVERLAP);
    let (middle, last) = rest.split_at(length - OVERLAP);
    for n in 0..HALF {
        let far = OVERLAP - 1 - n;
        out[length - HALF + n] = window[n] * first[n] - window[far] * first[far];
        out[HALF - 1 - n] = -(window[far] * last[n] + window[n] * last[far]);
    }
    for (out, x) in out[HALF..length - HALF].iter_mut().rev().zip(middle) {
        *out = -x;
    }
}

impl Encoder {
    /// Starts with silence.
    pub fn new() -> Self {
        let track = Track {
            samples: [0.0; PAST + LONGEST],
            flat: [0.0; OVERLAP + LONGEST],
            emphasis: 0.0,
        };
        Encoder {
            tracks: [track.clone(), track],
            energies: [[0.0; BANDS]; 2],
            missed: [[0.0; BANDS]; 2],
            comb: Comb::default(),
            pitch: Pitch::default(),
            tone: Tone::default(),
            coded: 0,
            intensity: 0,
            shared: 0.0,
            transients: 0,
            drift: 0.0,
            known: 0.0,
            window: window(),
            transforms: std::array::from_fn(|size| {
                Imdct::new(OVERLAP << size, 2.0 / f64::from(120 << size))
            }),
            values: Box::new([[0.0; LONGEST]; 2]),
        }
    }

    /// Forgets what a decoder forgets when it starts again. The samples stay.
    pub fn reset(&mut self) {
        self.energies = [[0.0; BANDS]; 2];
        self.missed = [[0.0; BANDS]; 2];
        self.comb = Comb::default();
        self.pitch = Pitch::default();
        for track in &mut self.tracks {
            let past = &track.samples[PAST - OVERLAP..PAST];
            track.flat[..OVERLAP].copy_from_slice(past);
        }
    }

    /// Takes the samples of a frame without coding them, for one that comes
    /// later.
    pub fn skip(&mut self, input: &[&[f32]]) {
        let samples = input[0].len();
        self.take(input);
        self.comb = Comb::default();
        self.pitch = Pitch::default();
        for track in &mut self.tracks {
            track.samples.copy_within(samples..samples + PAST, 0);
            let past = &track.samples[PAST - OVERLAP..PAST];
            track.flat[..OVERLAP].copy_from_slice(past);
        }
    }

    /// Puts new samples behind the past ones, louder in high bands. A second
    /// channel that is not there follows the first.
    fn take(&mut self, input: &[&[f32]]) {
        for (n, track) in self.tracks.iter_mut().enumerate() {
            let input = input.get(n).unwrap_or(&input[0]);
            for (out, x) in track.samples[PAST..].iter_mut().zip(*input) {
                let own = x * 32768.0;
                *out = own - track.emphasis;
                track.emphasis = EMPHASIS * own;
            }
        }
    }

    /// Finds the pitch filter for a frame, as its period, gain and shape are
    /// coded.
    fn find_pitch(
        &mut self,
        shape: Shape,
        samples: usize,
        goal: &Goal,
    ) -> Option<(usize, u32, usize)> {
        let last = self.pitch;
        self.pitch = Pitch::default();
        if shape.start > 0 || goal.complexity < 5 || goal.bytes <= 12 * shape.channels {
            return None;
        }
        let tracks = self.tracks[..shape.channels].iter();
        let tracks = tracks.map(|own| &own.samples[..PAST + samples]);
        let mut own = seek::pitch(tracks, samples, last);
        own.gain *= 0.7;
        let mut least = 0.2;
        if own.period.abs_diff(last.period) * 10 > own.period {
            least += 0.2;
        }
        for (bytes, more) in [(25, 0.1), (35, 0.1)] {
            if goal.bytes < bytes {
                least += more;
            }
        }
        for (gain, less) in [(0.4, 0.1), (0.55, 0.1)] {
            if last.gain > gain {
                least -= less;
            }
        }
        if own.gain < f32::max(least, 0.2) {
            return None;
        }
        if (own.gain - last.gain).abs() < 0.1 {
            own.gain = last.gain;
        }
        let gain = (own.gain * 32.0 / 3.0 - 0.5).floor().clamp(0.0, 7.0) as u32;
        self.pitch = own;
        Some((own.period, gain, self.tone.taps))
    }

    /// Takes the pitch out of the samples of a frame.
    fn flatten(&mut self, comb: Comb, samples: usize) {
        for track in &mut self.tracks {
            let out = &mut track.flat[OVERLAP..OVERLAP + samples];
            let from = &track.samples[..PAST + samples];
            comb::remove(from, PAST, self.comb, comb, &self.window, out);
        }
        self.comb = comb;
    }

    /// Turns the samples of a frame and those it shares with the last one into
    /// coefficients.
    fn transform(&mut self, shape: Shape, transient: bool) {
        let samples = OVERLAP << shape.size;
        let (blocks, length) = if transient {
            (1 << shape.size, OVERLAP)
        } else {
            (1, samples)
        };
        let transform = &mut self.transforms[if transient { 0 } else { shape.size }];
        for (track, values) in self
            .tracks
            .iter()
            .zip(&mut *self.values)
            .take(shape.channels)
        {
            for block in 0..blocks {
                let from = &track.flat[block * length..][..length + OVERLAP];
                let mut folded = [0.0; LONGEST];
                fold(from, &self.window, &mut folded[..length]);
                let mut out = [0.0; LONGEST];
                transform.run(&folded, 1, &mut out[..length]);
                for (value, x) in values[block..]
                    .iter_mut()
                    .step_by(blocks)
                    .zip(&out[..length])
                {
                    *value = *x;
                }
            }
        }
    }

    /// Codes energies in steps of 6 dB, from the last ones or alone, whichever is
    /// cheaper.
    fn coarse(&mut self, range: &mut Writer, shape: Shape, target: &Energies, alone: bool) {
        let can_choose = range.used() + 3 <= range.total();
        let trial = |alone: bool| {
            let mut range = range.clone();
            let mut energies = self.energies;
            if can_choose {
                range.flag(3, alone);
            }
            let bands = shape.start..shape.end;
            let (channels, size) = (shape.channels, shape.size);
            energy::coarse(
                &mut range,
                &mut energies,
                bands.clone(),
                channels,
                size,
                alone,
                target,
            );
            let missed: f32 = (0..channels)
                .flat_map(|channel| bands.clone().map(move |band| (channel, band)))
                .map(|(n, band)| ((target[n][band] - energies[n][band]).abs() - 0.5).max(0.0))
                .sum();
            let cost = range.used_eighths() as f32 + 64.0 * missed;
            (cost, range, energies)
        };
        let mut best = trial(alone && can_choose);
        if !alone && can_choose {
            let other = trial(true);
            if best.0 > other.0 + 8.0 * shape.channels as f32 {
                best = other;
            }
        }
        (_, *range, self.energies) = best;
    }

    /// Returns how many bytes the frame gets, given what it has already.
    fn size(&mut self, goal: &Goal, shape: Shape, used: i32, needs: &Needs) -> usize {
        let Some(bits) = goal.bits else {
            return goal.bytes;
        };
        let channels = shape.channels as f32;
        let extra = (40.0 * channels + 20.0) * (1 << shape.size) as f32 / 8.0;
        let base = (bits - extra).max(0.0);
        let mut target = base;
        let coded = match self.coded {
            0 => shape.end,
            coded => coded.min(shape.end),
        };
        let bins = (EDGES[coded] << shape.size) as f32;
        if shape.channels == 2 {
            let joint = self.intensity.min(coded);
            let pairs = ((EDGES[joint] << shape.size) - joint) as f32;
            let most = 0.8 * pairs / (2.0 * bins);
            let shared = self.shared.min(1.0);
            target -= (most * target).min((shared - 0.1) * pairs).max(0.0);
        }
        target += needs.boosts as f32 / BIT as f32 - (19 << shape.size) as f32 / 8.0;
        target += (needs.uneven - 0.044) * 2.0 * target;
        target += bins * channels * 1.2 * needs.tonal;
        let floor = channels * bins * needs.depth;
        target = target.min(floor.max(target / 4.0));
        target = base + 0.67 * (target - base);
        target = target.min(2.0 * base);
        let before = if shape.start > 0 { used } else { 0 };
        let target = target + (used - before) as f32 + bits - base;
        self.known = (self.known + 1.0).min(500.0);
        self.drift += (target - bits - self.drift) / (self.known + 20.0);
        let target = target - self.drift + before as f32;
        let least = match shape.start {
            0 => used as usize / 8 + 3,
            _ => (used as usize + 37).div_ceil(8),
        } + needs.boosts as usize / 64;
        ((target / 8.0).round().max(0.0) as usize)
            .max(least)
            .min(goal.bytes)
    }

    /// Writes a frame of the samples of each coded channel. The frame is resized
    /// to the bytes that are chosen for it.
    pub fn encode(&mut self, range: &mut Writer, input: &[&[f32]], goal: &Goal) {
        let samples = input[0].len();
        let shape = Shape {
            start: goal.bands.start,
            end: goal.bands.end,
            channels: input.len(),
            size: (samples / OVERLAP).ilog2() as usize,
        };
        self.take(input);
        range.resize(goal.bytes);
        if shape.channels == 1 {
            let [first, second] = &mut self.energies;
            for (first, second) in first.iter_mut().zip(second) {
                *first = first.max(*second);
            }
        }
        let is_first = range.used() == 1;
        let is_silent = is_first && input.iter().all(|own| own.iter().all(|x| x.abs() < 1e-5));
        if is_first {
            range.flag(15, is_silent);
        }
        if is_silent {
            if goal.bits.is_some() {
                range.resize(goal.bytes.min(2));
            }
            self.flatten(Comb::default(), samples);
            self.pitch = Pitch::default();
            for energies in &mut self.energies[..shape.channels] {
                energies.fill(SILENT);
            }
        } else {
            self.frame(range, shape, samples, goal);
        }
        self.finish(shape, samples);
    }

    /// Moves the past on and keeps the energies as a decoder does.
    fn finish(&mut self, shape: Shape, samples: usize) {
        if shape.channels == 1 {
            self.energies[1] = self.energies[0];
            self.missed[1] = self.missed[0];
        }
        for energies in self.energies.iter_mut().chain(&mut self.missed) {
            energies[..shape.start].fill(0.0);
            energies[shape.end..].fill(0.0);
        }
        for track in &mut self.tracks {
            track.samples.copy_within(samples..samples + PAST, 0);
            track.flat.copy_within(samples..samples + OVERLAP, 0);
        }
    }

    /// Writes a frame that is not silent.
    fn frame(&mut self, range: &mut Writer, shape: Shape, samples: usize, goal: &Goal) {
        let total = range.total();
        let found = self.find_pitch(shape, samples, goal);
        let mut comb = Comb::default();
        if shape.start == 0
            && range.used() + 16 <= total
            && range.flag(1, found.is_some())
            && let Some((period, gain, taps)) = found
        {
            comb = Comb::code(range, period, gain, taps);
        }
        self.flatten(comb, samples);
        let mut course = Course::default();
        if goal.complexity >= 1 && shape.size > 0 {
            let tracks = self.tracks[..shape.channels].iter();
            course = analyse::course(tracks.map(|own| &own.flat[..samples + OVERLAP]));
        }
        course.transient &= range.used() + 3 <= total;
        let mut calm = None;
        if course.transient {
            if goal.complexity >= 8 {
                self.transform(shape, false);
                let mut own = analyse::energies(shape, &self.values);
                for energy in own.iter_mut().flatten() {
                    *energy += 0.5 * shape.size as f32;
                }
                calm = Some(own);
            }
            self.transients += 1;
        } else {
            self.transients = 0;
        }
        self.transform(shape, course.transient);
        let mut energies = analyse::energies(shape, &self.values);
        for values in self.values.iter_mut().zip(&energies).take(shape.channels) {
            normalize(shape, values.0, values.1);
        }
        for (channel, energies) in energies.iter_mut().enumerate().take(shape.channels) {
            for (band, energy) in energies.iter_mut().enumerate() {
                if (*energy - self.energies[channel][band]).abs() < 2.0 {
                    *energy -= 0.25 * self.missed[channel][band];
                }
            }
        }
        if shape.size > 0 && range.used() + 3 <= total {
            range.flag(3, course.transient);
        }
        let needs = self.needs(shape, &energies, calm.as_ref(), &course, goal);
        let bytes = self.size(goal, shape, range.used(), &needs);
        range.resize(bytes);
        self.write(range, shape, &energies, &course, &needs, goal);
    }

    /// Finds out what the frame needs.
    fn needs(
        &mut self,
        shape: Shape,
        energies: &Energies,
        calm: Option<&Energies>,
        course: &Course,
        goal: &Goal,
    ) -> Needs {
        let most = match goal.bytes > 50 && goal.complexity >= 3 {
            true => goal.bytes as i32 * 8 * BIT * 2 / 3,
            false => 0,
        };
        let is_even = goal.bits.is_none();
        let calm = calm.unwrap_or(energies);
        let peaks = analyse::peaks(shape, energies, calm, course.transient, is_even, most);
        let mut likeness = analyse::Likeness::default();
        if shape.channels == 2 && shape.start == 0 {
            likeness = analyse::likeness(shape, &self.values, self.shared);
            self.shared = likeness.shared;
        }
        self.intensity = match shape.channels {
            1 => 0,
            _ => analyse::intensity(goal.rate, self.intensity).clamp(shape.start, shape.end),
        };
        let trim = match shape.start {
            0 => analyse::trim(shape, energies, goal.rate, likeness.tilt, course.uneven),
            _ => 5,
        };
        Needs {
            wishes: Wishes {
                boosts: peaks.boosts,
                trim,
                coded: self.coded,
                loudest: peaks.loudest,
                intensity: self.intensity,
                dual: likeness.dual,
            },
            boosts: peaks.bits,
            uneven: course.uneven,
            depth: peaks.depth,
            tonal: match self.pitch.gain {
                gain if shape.start == 0 && !course.transient => 0.12 * (gain - 0.35).max(0.0),
                _ => 0.0,
            },
        }
    }

    /// Writes the energies and shapes of all bands.
    fn write(
        &mut self,
        range: &mut Writer,
        shape: Shape,
        target: &Energies,
        course: &Course,
        needs: &Needs,
        goal: &Goal,
    ) {
        let total = range.total();
        let bands = shape.start..shape.end;
        let bytes = total as usize / 8;
        self.coarse(range, shape, target, goal.alone);
        let transient = course.transient;
        let resolution = if bytes >= 15 * shape.channels && goal.complexity >= 2 && shape.start == 0
        {
            let price = (20480 / bytes as i32 + 2).max(80);
            let values = &self.values[course.channel];
            analyse::resolution(shape, values, transient, course.uneven, price)
        } else {
            Resolution {
                flags: [transient; BANDS],
                choice: false,
            }
        };
        let changes = changes(range, shape, transient, &resolution);
        let mut spread = 2;
        if range.used() + 4 <= total {
            if shape.start == 0
                && !transient
                && goal.complexity >= 3
                && bytes >= 10 * shape.channels
            {
                self.tone.learn(shape, &self.values);
                spread = self.tone.spread;
            } else if goal.complexity == 0 {
                spread = 0;
            }
            range.symbol(&SPREAD, 5, spread);
        }
        let (allocation, reserved) = Allocation::code(range, shape, transient, &needs.wishes);
        self.coded = allocation.coded;
        let (fine, late) = (&allocation.fine, &allocation.late);
        let (channels, energies) = (shape.channels, &mut self.energies);
        energy::fine(range, energies, bands.clone(), channels, fine, target);
        let frame = Frame {
            shape,
            allocation: &allocation,
            changes: &changes,
            transient,
            spread,
            bits: total * BIT - reserved,
            energies: &target_with_means(target),
        };
        bands::code(range, frame, &mut 0, &mut self.values);
        if reserved > 0 {
            range.bits(1, u32::from(self.transients < 2));
        }
        energy::finish(range, energies, bands, channels, fine, late, target);
        for (missed, (energies, target)) in self.missed.iter_mut().zip(energies.iter().zip(target))
        {
            for (missed, (own, target)) in missed.iter_mut().zip(energies.iter().zip(target)) {
                *missed = (own - target).clamp(-0.5, 0.5);
            }
        }
    }
}

/// What a frame needs.
#[derive(Clone, Copy, Debug)]
struct Needs {
    /// How its bits are to be shared.
    wishes: Wishes,
    /// How many eighths of bits go to bands that stand out.
    boosts: i32,
    /// How uneven it is in time.
    uneven: f32,
    /// How far the loudest band is above what cannot be heard.
    depth: f32,
    /// How many more bits each coefficient needs because it is like a tone.
    tonal: f32,
}

/// Returns energies with the mean of each band.
fn target_with_means(energies: &Energies) -> Energies {
    energies
        .map(|energies| std::array::from_fn(|band| energies[band] + f32::from(MEANS[band]) / 16.0))
}

/// Gives all bands of a channel an energy of 1.
fn normalize(shape: Shape, values: &mut [f32], energies: &[f32; BANDS]) {
    for band in 0..shape.end {
        let scale = (-(energies[band] + f32::from(MEANS[band]) / 16.0)).exp2();
        let from = EDGES[band] << shape.size;
        for value in &mut values[from..from + shape.width(band)] {
            *value *= scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::range::Range;
    use super::super::Transform;
    use super::*;

    /// A decoder ends each frame in the state of the encoder, for all bands and
    /// lengths and for as few bytes as extra frames have.
    #[test]
    fn decoders_follow() {
        let mut seed = 1u32;
        let mut noise = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let hiss = (seed >> 16) as f32 / 65536.0 - 0.5;
            (n as f32 * 0.02).sin() * 0.3 + hiss * 0.1
        };
        for end in [13, 17, 19, 21] {
            for samples in [120, 240, 480, 960] {
                for bytes in [2, 3, 5, 8, 9, 10, 11, 12, 14, 20, 40, 160] {
                    for channels in [1, 2] {
                        let (mut encoder, mut decoder) = (Encoder::new(), Transform::new(2));
                        for frame in 0..6 {
                            let input: Vec<f32> = (0..samples).map(&mut noise).collect();
                            let goal = Goal {
                                bands: 0..end,
                                bytes,
                                bits: None,
                                rate: 8000.0,
                                complexity: 9,
                                alone: false,
                            };
                            let mut writer = Writer::new(bytes);
                            encoder.encode(&mut writer, &vec![&input[..]; channels], &goal);
                            let state = writer.state();
                            let data = writer.finish();
                            let mut range = Range::new(&data);
                            let mut out = Default::default();
                            decoder.decode(&mut range, 0..end, channels, samples, &mut out);
                            let place = (end, samples, bytes, channels, frame);
                            assert_eq!(range.state(), state, "{place:?}");
                        }
                    }
                }
            }
        }
    }
}
