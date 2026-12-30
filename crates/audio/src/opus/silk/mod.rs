//! The speech layer, section 4.2 of RFC 6716. All but the replacement of lost
//! frames and the last steps are computed with whole numbers, as the reference
//! decoder does it.

pub mod analyse;
mod conceal;
pub mod downsample;
pub mod encode;
mod fixed;
mod lsf;
mod quantize;
mod symbols;
mod tables;
mod upsample;

use super::range::{Code, Range};
use fixed::times;
use lsf::MOST;
use symbols::{Codes, Coding, Kind, Symbols};
use tables::REDUNDANT;
use upsample::Upsampler;

/// The most samples of a frame of 20 ms.
const LONGEST: usize = 320;

/// How many past samples are kept.
const PAST: usize = LONGEST;

/// The most subframes of a frame.
const SUBFRAMES: usize = 4;

/// The most frames in a frame of the outer format.
const FRAMES: usize = 3;

/// Where the sound comes from.
pub enum Source<'r, 'd> {
    /// The frames coded for this time.
    Frames(&'r mut Range<'d>),
    /// The copies of the frames before, which the next packet has.
    Copies(&'r mut Range<'d>),
    /// Nothing arrived.
    Lost,
}

/// How a frame is laid out.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// The thousands of samples in a second.
    pub rate: usize,
    /// How many channels are coded.
    pub channels: usize,
    /// How many milliseconds it lasts: 10, 20, 40 or 60.
    pub time: usize,
}

/// Turns the code of a gain into the gain in 1/65536.
fn gain(code: i32) -> i32 {
    let log = ((0x1d_1c71 * code) >> 16) + 2090;
    let (whole, part) = (log >> 7, log & 127);
    let power = 1 << whole;
    power + (((-174 * part * (128 - part)) >> 16) + part) * (power >> 7)
}

/// The decoder of the middle or the side channel.
#[derive(Clone, Debug)]
struct Channel {
    /// The thousands of samples in a second, 0 before the first frame.
    rate: usize,
    /// How many coefficients filters have.
    order: usize,
    /// What parsing remembers.
    parser: symbols::Memory,
    /// Whether nothing was decoded since the last reset.
    fresh: bool,
    /// The code of the last gain.
    gain: i32,
    /// The frequencies of the last frame.
    frequencies: [i32; MOST],
    /// The past samples, then the frame at hand.
    signal: [i16; PAST + LONGEST],
    /// The last samples before they were limited, in 1/16384 before the gain.
    tail: [i32; MOST],
    /// The gain that `tail` goes with, in 1/65536.
    level: i32,
    /// What the last frame sounded like.
    kind: Kind,
    /// The last pitch lag.
    lag: usize,
    /// How many frames were lost in a row.
    lost: usize,
    /// What is needed to replace lost frames.
    memory: conceal::Memory,
    /// The noise of the background.
    background: conceal::Background,
}

impl Channel {
    /// Starts with silence.
    fn new(rate: usize) -> Self {
        let order = if rate == 16 { 16 } else { 10 };
        Channel {
            rate,
            order,
            parser: symbols::Memory::default(),
            fresh: true,
            gain: 10,
            frequencies: [0; MOST],
            signal: [0; PAST + LONGEST],
            tail: [0; MOST],
            level: 65536,
            kind: Kind::Inactive,
            lag: 100,
            lost: 0,
            memory: conceal::Memory::new(rate),
            background: conceal::Background::new(order),
        }
    }

    /// Forgets the sound, as it is not known for the time that was left out.
    fn clear(&mut self) {
        self.signal = [0; PAST + LONGEST];
        self.tail = [0; MOST];
        self.lag = 100;
        self.gain = 10;
        self.kind = Kind::Inactive;
        self.fresh = true;
    }

    /// Finds the gains of the subframes in 1/65536.
    fn gains(&mut self, codes: &[i32], coding: Coding) -> [i32; SUBFRAMES] {
        let mut gains = [0; SUBFRAMES];
        for (n, (value, &code)) in gains.iter_mut().zip(codes).enumerate() {
            self.gain = if n == 0 && coding != Coding::Relative {
                code.max(self.gain - 16)
            } else {
                (2 * code - 16).max(self.gain + code - 4).clamp(0, 63)
            };
            *value = gain(self.gain);
        }
        gains
    }

    /// Makes the sound of a frame of `length` samples from its symbols.
    fn decode(&mut self, symbols: &mut Symbols, coding: Coding, length: usize) {
        let subframe = 5 * self.rate;
        let count = length / subframe;
        let gains = self.gains(&symbols.gains[..count], coding);
        let frequencies = lsf::decode(symbols.first, &symbols.second[..self.order]);
        let last = lsf::filter(&frequencies[..self.order]);
        let between = if self.fresh { 4 } else { symbols.between };
        let mut filters = [last; 2];
        if between < 4 {
            let mut middle = self.frequencies;
            for (middle, now) in middle.iter_mut().zip(&frequencies) {
                *middle += (between * (now - *middle)) >> 2;
            }
            filters[0] = lsf::filter(&middle[..self.order]);
        }
        self.frequencies = frequencies;
        if self.lost > 0 {
            for filter in &mut filters {
                lsf::soften(&mut filter[..self.order], 63570);
            }
        }
        let ease = self.lost > 0 && self.kind == Kind::Voiced && symbols.kind != Kind::Voiced;
        if ease {
            for n in 0..2 {
                symbols.pitch.taps[n] = [0, 0, 4096, 0, 0];
                symbols.pitch.lags[n] = self.lag;
            }
        }
        let mut voice = [0; PAST + LONGEST];
        let mut shaped = [0; MOST + LONGEST];
        shaped[..MOST].copy_from_slice(&self.tail);
        for (n, &gain) in gains[..count].iter().enumerate() {
            let taps = fixed::turn(&filters[n / 2]);
            let at = n * subframe;
            let start = PAST + at;
            let shaped = &mut shaped[at..][..MOST + subframe];
            let change = (gain != self.level).then(|| fixed::ratio(self.level, gain));
            self.level = gain;
            if let Some(change) = change {
                for value in &mut shaped[..MOST] {
                    *value = times(*value, change);
                }
            }
            let mut residual = [0; LONGEST / 4];
            let residual = &mut residual[..subframe];
            residual.copy_from_slice(&symbols.excitation[at..at + subframe]);
            if symbols.kind == Kind::Voiced || ease && n < 2 {
                let lag = symbols.pitch.lags[n];
                let past = start - lag - 2..start;
                if n == 0 || n == 2 && between < 4 {
                    let mut unit = fixed::inverse(gain);
                    if n == 0 {
                        unit = times(unit, symbols.pitch.scale) << 2;
                    }
                    for at in past {
                        let rest = fixed::whiten(&taps, &self.signal[at - MOST..=at]);
                        voice[at] = times(unit, rest);
                    }
                } else if let Some(change) = change {
                    for value in &mut voice[past] {
                        *value = times(*value, change);
                    }
                }
                let pitch_taps = &symbols.pitch.taps[n];
                for (at, value) in (start..).zip(residual.iter_mut()) {
                    let past = &voice[at - lag - 2..=at - lag + 2];
                    let voiced = past.iter().rev().zip(pitch_taps);
                    let voiced = voiced.fold(2i32, |sum, (&value, &tap)| {
                        sum.wrapping_add(times(value, tap))
                    });
                    *value = value.wrapping_add(voiced.wrapping_mul(2));
                    voice[at] = value.wrapping_mul(2);
                }
            }
            let signal = &mut self.signal[start..start + subframe];
            fixed::shape(&taps, self.order, gain, residual, shaped, signal);
        }
        self.tail.copy_from_slice(&shaped[length..length + MOST]);
        let (gains, pitch) = (&gains[..count], &symbols.pitch);
        self.memory.learn(
            symbols.kind,
            pitch,
            &symbols.excitation,
            gains,
            &filters[1],
            subframe,
        );
        self.kind = symbols.kind;
        self.lag = pitch.lags[count - 1];
        self.lost = 0;
        self.fresh = false;
        if self.kind == Kind::Inactive {
            self.background
                .learn(&symbols.excitation, gains, &frequencies, subframe);
        }
    }

    /// Ends a frame: copies its samples to `out` and moves them to the past.
    fn finish(&mut self, out: &mut [f32]) {
        let length = out.len();
        let mut samples = [0; LONGEST];
        let samples = &mut samples[..length];
        samples.copy_from_slice(&self.signal[PAST..PAST + length]);
        self.signal.copy_within(length..PAST + length, 0);
        self.blend(samples);
        for (out, sample) in out.iter_mut().zip(samples) {
            *out = f32::from(*sample) / 32768.0;
        }
    }
}

/// What of the last frame is needed to tell left from right.
#[derive(Clone, Debug, Default)]
struct Stereo {
    /// The weights of the last frame, in 1/8192.
    weights: [i32; 2],
    /// The last two samples of the middle and of the side.
    past: [[f32; 2]; 2],
}

/// The samples of the middle and the side, or of left and right, with two
/// samples of the last frame before them.
type Pair = [[f32; LONGEST + 2]; 2];

impl Stereo {
    /// Puts the last two samples of the last frame before a channel of a frame
    /// of `length` samples.
    fn join(&mut self, pair: &mut Pair, channel: usize, length: usize) {
        let samples = &mut pair[channel];
        samples[..2].copy_from_slice(&self.past[channel]);
        self.past[channel].copy_from_slice(&samples[length..length + 2]);
    }

    /// Turns middle and side into left and right. The result is one sample late.
    fn unmix(&mut self, pair: &mut Pair, weights: [i32; 2], rate: usize, length: usize) {
        self.join(pair, 0, length);
        self.join(pair, 1, length);
        let ramp = 8 * rate;
        let part = 65536 / ramp as i32;
        let steps: [i32; 2] =
            std::array::from_fn(|n| ((weights[n] - self.weights[n]) * part + 32768) >> 16);
        let weight = |n: usize, at: usize| {
            let weight = if at < ramp {
                self.weights[n] + steps[n] * (at as i32 + 1)
            } else {
                weights[n]
            };
            weight as f32 / 8192.0
        };
        let [middle, side] = pair;
        for n in 0..length {
            let smooth = (middle[n] + 2.0 * middle[n + 1] + middle[n + 2]) * 0.25;
            let center = middle[n + 1];
            let apart = side[n + 1] + smooth * weight(0, n) + center * weight(1, n);
            side[n + 1] = apart.clamp(-1.0, 1.0);
        }
        for (middle, side) in middle[1..=length].iter_mut().zip(&mut side[1..=length]) {
            let (left, right) = (*middle + *side, *middle - *side);
            *middle = left.clamp(-1.0, 1.0);
            *side = right.clamp(-1.0, 1.0);
        }
        self.weights = weights;
    }
}

/// Which frames of one channel have voice and which have copies.
#[derive(Clone, Copy, Debug, Default)]
struct Flags {
    /// Whether each frame has voice.
    active: [bool; FRAMES],
    /// Whether there is a copy of each frame before.
    copies: [bool; FRAMES],
}

impl Flags {
    /// Returns what the copy of a frame relies on.
    fn coding(&self, frame: usize) -> Coding {
        if frame > 0 && self.copies[frame - 1] {
            Coding::Relative
        } else {
            Coding::Alone
        }
    }
}

/// The decoder of the speech layer.
#[derive(Clone, Debug)]
pub struct Speech {
    /// The middle and the side channel.
    channels: [Channel; 2],
    /// What brings each output to 48 kHz.
    upsamplers: [Upsampler; 2],
    /// What tells left from right.
    stereo: Stereo,
    /// How many channels the last frame had, 0 before the first one.
    coded: usize,
    /// Whether the last frame had no side channel.
    middle_only: bool,
}

impl Speech {
    /// Starts with silence.
    pub fn new() -> Self {
        Speech {
            channels: [Channel::new(0), Channel::new(0)],
            upsamplers: Default::default(),
            stereo: Stereo::default(),
            coded: 0,
            middle_only: false,
        }
    }

    /// Reads which frames have voice and copies.
    fn flags(range: &mut Range, channels: usize, frames: usize) -> [Flags; 2] {
        let mut flags = [Flags::default(); 2];
        let mut any = [false; 2];
        for (flags, any) in flags.iter_mut().zip(&mut any).take(channels) {
            for active in &mut flags.active[..frames] {
                *active = range.flag(1, false);
            }
            *any = range.flag(1, false);
        }
        for (flags, any) in flags.iter_mut().zip(any) {
            if any {
                let set = match frames {
                    1 => 1,
                    _ => range.symbol(REDUNDANT[frames - 2], 8, 0) + 1,
                };
                flags.copies = std::array::from_fn(|n| set >> n & 1 == 1);
            }
        }
        flags
    }

    /// Reads past the copies of the frames before.
    fn skip_copies(
        &mut self,
        range: &mut Range,
        layout: Layout,
        frames: usize,
        flags: &[Flags; 2],
    ) {
        for frame in 0..frames {
            for n in 0..layout.channels {
                if !flags[n].copies[frame] {
                    continue;
                }
                if n == 0 && layout.channels == 2 {
                    symbols::stereo_weights(range, Default::default());
                    if !flags[1].copies[frame] {
                        range.symbol(&tables::MID_ONLY, 8, 0);
                    }
                }
                let subframes = (layout.time / 5).min(SUBFRAMES);
                self.channels[n].parser.code(
                    range,
                    true,
                    flags[n].coding(frame),
                    layout.rate,
                    subframes,
                    &mut Codes::default(),
                );
            }
        }
    }

    /// Gets ready for a layout.
    fn arrange(&mut self, layout: Layout, outputs: usize) {
        if layout.channels > self.coded {
            self.channels[1] = Channel::new(0);
        }
        for n in 0..layout.channels {
            if self.channels[n].rate != layout.rate {
                self.channels[n] = Channel::new(layout.rate);
                self.upsamplers[n] = Upsampler::default();
            }
        }
        if outputs == 2 && layout.channels == 2 && self.coded != 2 {
            self.stereo.weights = [0; 2];
            self.stereo.past[1] = [0.0; 2];
            self.upsamplers[1] = self.upsamplers[0].clone();
        }
    }

    /// Decodes or replaces a frame and adds its samples at 48 kHz to the first
    /// `outputs` lists of `out`. A lost frame has the rate and the channels of
    /// the last one, whatever `layout` says.
    pub fn decode(
        &mut self,
        mut source: Source,
        layout: Layout,
        outputs: usize,
        out: &mut [Vec<f32>; 2],
    ) {
        let layout = match source {
            Source::Lost => Layout {
                rate: self.channels[0].rate.max(8),
                channels: self.coded.max(1),
                time: layout.time,
            },
            _ => layout,
        };
        let frames = layout.time.div_ceil(20);
        let length = layout.rate * layout.time / frames;
        let same_rate = self.channels[0].rate == layout.rate;
        let collapsed = outputs == 2 && layout.channels == 1 && self.coded == 2 && same_rate;
        self.arrange(layout, outputs);
        self.coded = layout.channels;
        let flags = match &mut source {
            Source::Frames(range) => {
                let flags = Self::flags(range, layout.channels, frames);
                self.skip_copies(range, layout, frames, &flags);
                flags
            }
            Source::Copies(range) => Self::flags(range, layout.channels, frames),
            Source::Lost => [Flags::default(); 2],
        };
        for frame in 0..frames {
            let mut pair = [[0.0; LONGEST + 2]; 2];
            let weights = self.frame(&mut source, layout, &flags, frame, length, &mut pair);
            if outputs == 2 && layout.channels == 2 {
                self.stereo.unmix(&mut pair, weights, layout.rate, length);
            } else {
                self.stereo.join(&mut pair, 0, length);
            }
            let used = outputs.min(layout.channels);
            let lists = pair.iter().zip(&mut self.upsamplers).zip(out.iter_mut());
            for ((samples, upsampler), out) in lists.take(used) {
                upsampler.run(&samples[1..=length], layout.rate, out);
            }
            if outputs > used {
                let [left, right] = out;
                if collapsed {
                    self.upsamplers[1].run(&pair[0][1..=length], layout.rate, right);
                } else {
                    right.extend_from_slice(&left[right.len()..]);
                }
            }
        }
    }

    /// Decodes or replaces the middle and side of one frame and returns the
    /// weights that go with them.
    fn frame(
        &mut self,
        source: &mut Source,
        layout: Layout,
        flags: &[Flags; 2],
        frame: usize,
        length: usize,
        pair: &mut Pair,
    ) -> [i32; 2] {
        let mut weights = self.stereo.weights;
        let mut middle_only = false;
        let stereo = layout.channels == 2;
        let side = match source {
            Source::Frames(range) if stereo => {
                weights = symbols::stereo_weights(&mut **range, Default::default());
                middle_only = !flags[1].active[frame] && range.symbol(&tables::MID_ONLY, 8, 0) == 1;
                !middle_only
            }
            Source::Copies(range) if stereo => {
                if flags[0].copies[frame] {
                    weights = symbols::stereo_weights(&mut **range, Default::default());
                    middle_only =
                        !flags[1].copies[frame] && range.symbol(&tables::MID_ONLY, 8, 0) == 1;
                }
                !self.middle_only || flags[1].copies[frame]
            }
            _ => !self.middle_only,
        };
        if stereo && !middle_only && self.middle_only {
            self.channels[1].clear();
        }
        for n in 0..layout.channels {
            if n == 1 && !side {
                continue;
            }
            let channel = &mut self.channels[n];
            let subframes = length / (5 * layout.rate);
            let parsed = match source {
                Source::Frames(range) => {
                    let coding = match frame {
                        0 => Coding::Alone,
                        _ if n == 1 && self.middle_only => Coding::AloneInPacket,
                        _ => Coding::Relative,
                    };
                    Some((range, flags[n].active[frame], coding))
                }
                Source::Copies(range) if flags[n].copies[frame] => {
                    Some((range, true, flags[n].coding(frame)))
                }
                _ => None,
            };
            if let Some((range, active, coding)) = parsed {
                let mut codes = Codes::default();
                let parser = &mut channel.parser;
                parser.code(
                    &mut **range,
                    active,
                    coding,
                    layout.rate,
                    subframes,
                    &mut codes,
                );
                let mut symbols = codes.symbols(layout.rate, subframes);
                channel.decode(&mut symbols, coding, length);
            } else {
                channel.conceal(length);
            }
            channel.finish(&mut pair[n][2..2 + length]);
        }
        if matches!(source, Source::Lost) {
            for channel in &mut self.channels {
                channel.gain = 10;
            }
        } else {
            self.middle_only = middle_only;
        }
        weights
    }
}
