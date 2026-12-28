//! Writes frames of the speech layer, section 5.2 of RFC 6716, for one channel.

use super::analyse::{self, HISTORY, Input, Voice};
use super::fixed;
use super::lsf;
use super::quantize::{Noise, Plan, Quantizer, WAYS};
use super::symbols::{Codes, Coding, Kind};
use super::tables::FILTERS;
use super::{Channel, LONGEST, PAST, SUBFRAMES, gain};
use crate::opus::range::{Code, Writer};

/// What a frame is to become.
#[derive(Clone, Copy, Debug)]
pub struct Goal {
    /// The bits that frames have on average.
    pub bits: f32,
    /// The most bits this frame may have.
    pub most: i32,
    /// Whether frames may differ in size.
    pub varies: bool,
    /// How much work is done, from 0 to 10.
    pub complexity: u8,
    /// Whether there is voice.
    pub active: bool,
    /// Whether to keep a rough copy of the frame for the next one.
    pub copies: bool,
    /// How many of 100 frames are likely to get lost.
    pub lost: u8,
}

/// The encoder of the speech layer.
pub struct Encoder {
    /// What a decoder knows.
    channel: Channel,
    /// The noise so far.
    noise: Noise,
    /// What follows ways to code a frame.
    quantizer: Quantizer,
    /// The logarithm of how large steps are beside the level of the sound.
    step: f32,
    /// The rough copy of the last frame.
    copy: Option<Box<Codes>>,
}

/// A frame before its pulses are chosen.
struct Draft {
    /// The codes that are known.
    codes: Codes,
    /// The shape of the noise.
    shaping: [analyse::Shaping; SUBFRAMES],
    /// The pitch.
    voice: Voice,
}

/// Returns the code of the gain that is closest to a level, before it is limited.
fn gain_code(level: f32) -> i32 {
    (((level * 65536.0).log2() * 128.0 - 2090.0) * 65536.0 / 1_907_825.0).round() as i32
}

impl Encoder {
    /// Starts with silence at `rate` thousand samples a second.
    pub fn new(rate: usize) -> Self {
        Encoder {
            channel: Channel::new(rate),
            noise: Noise::default(),
            quantizer: Quantizer::new(),
            step: -1.0,
            copy: None,
        }
    }

    /// Returns the thousands of samples in a second.
    pub fn rate(&self) -> usize {
        self.channel.rate
    }

    /// Writes the flags and the copy that come before a frame, then the frame.
    pub fn encode(&mut self, range: &mut Writer, input: Input, goal: &Goal) {
        let length = input.subframes * 5 * input.rate;
        let start = range.used();
        let copy = self.copy.take().filter(|_| goal.copies);
        let mut parser = self.channel.parser;
        let mut head = |range: &mut Writer, copy: Option<Box<Codes>>| {
            range.flag(1, goal.active);
            range.flag(1, copy.is_some());
            if let Some(mut copy) = copy {
                let subframes = input.subframes;
                parser.code(range, true, Coding::Alone, input.rate, subframes, &mut copy);
            }
        };
        let mut with_copy = range.clone();
        head(&mut with_copy, copy);
        if ((with_copy.used() - start) as f32) < 0.5 * goal.bits {
            *range = with_copy;
        } else {
            head(range, None);
        }
        let extra = range.used() - start - 2;
        let draft = self.draft(input, goal);
        let mut codes = self.fit(range, input, goal, &draft, extra);
        if goal.copies && goal.active {
            let rougher = if goal.lost > 15 { 0.7 } else { 1.1 };
            let (copy, _) = self.quantize(input, goal, &draft, self.step + rougher);
            self.copy = Some(Box::new(copy));
        }
        parser.code(
            range,
            goal.active,
            Coding::Alone,
            input.rate,
            input.subframes,
            &mut codes,
        );
        self.channel.parser = parser;
        let mut symbols = codes.symbols(input.rate, input.subframes);
        self.channel.decode(&mut symbols, Coding::Alone, length);
        self.channel.finish(&mut [0.0; LONGEST][..length]);
    }

    /// Finds everything but gains and pulses.
    fn draft(&self, input: Input, goal: &Goal) -> Draft {
        let mut codes = Codes::default();
        let shaping = analyse::shaping(input);
        let mut voice = Voice::default();
        let mut kind = if goal.active {
            Kind::Unvoiced
        } else {
            Kind::Inactive
        };
        let mut saved = 0.0;
        if goal.active && !self.channel.fresh {
            let whitened = analyse::whiten(input);
            let last = (self.channel.kind == Kind::Voiced).then_some(self.channel.lag);
            voice = analyse::pitch(input, &whitened, last);
            let least = if last.is_some() { 0.35 } else { 0.45 };
            if voice.strength > least {
                kind = Kind::Voiced;
                saved = analyse::periods(input, &whitened, &voice, &mut codes);
            }
        }
        let voiced = kind == Kind::Voiced;
        let last = (!self.channel.fresh).then_some(&self.channel.frequencies);
        let candidates = [2, 3, 5, 8][usize::from(goal.complexity.min(10)) / 3];
        let known = voiced.then_some(&voice);
        analyse::filters(input, &shaping, known, last, candidates, &mut codes);
        let samples = (input.subframes * 5 * input.rate) as f32;
        let is_low = voiced && saved > 0.35 * samples;
        codes.number = 2 * kind as usize + usize::from(!is_low);
        codes.scale = match goal.lost {
            0..=4 => 0,
            5..=19 => 1,
            _ => 2,
        };
        Draft {
            codes,
            shaping,
            voice,
        }
    }

    /// Chooses gains and pulses for a size of steps. Returns the noise as well.
    fn quantize(&mut self, input: Input, goal: &Goal, draft: &Draft, step: f32) -> (Codes, Noise) {
        let mut codes = draft.codes.clone();
        let count = input.subframes;
        let width = 5 * input.rate;
        let mut last = self.channel.gain;
        let mut gains = [1.0; SUBFRAMES];
        for (n, own) in gains.iter_mut().enumerate().take(count) {
            let wanted = gain_code(draft.shaping[n].level * step.exp2()).clamp(0, 63);
            if n == 0 {
                last = wanted.max(last - 16);
                codes.gains[0] = last;
            } else {
                let next = |code: i32| (2 * code - 16).max(last + code - 4).clamp(0, 63);
                let away = |code: &i32| (next(*code) - wanted).abs();
                codes.gains[n] = (0..=40).min_by_key(away).unwrap_or(4);
                last = next(codes.gains[n]);
            }
            *own = gain(last) as f32 / 65536.0;
        }
        let order = self.channel.order;
        let now = lsf::decode(codes.first, &codes.second[..order]);
        let mut middle = self.channel.frequencies;
        let is_steady = codes.between == 4;
        for (middle, now) in middle.iter_mut().zip(&now) {
            *middle += (codes.between * (now - *middle)) >> 2;
        }
        let filters = [if is_steady { now } else { middle }, now].map(|own| {
            let turned = fixed::turn(&lsf::filter(&own[..order]));
            turned.map(|tap| tap as f32 / 4096.0)
        });
        let taps = std::array::from_fn(|n| {
            FILTERS[codes.book][codes.filters[n]].map(|tap| f32::from(tap) / 128.0)
        });
        let level = self.channel.level as f32 / (65536.0 * 16384.0);
        let tail = self.channel.tail.map(|x| x as f32 * level);
        let plan = Plan {
            samples: &input.samples[HISTORY..HISTORY + count * width],
            width,
            number: codes.number,
            gains,
            filters,
            is_steady,
            lags: draft.voice.lags,
            taps,
            scale: [15565.0, 12288.0, 8192.0][codes.scale] / 16384.0,
            shaping: &draft.shaping,
            repeats: 0.15 * draft.voice.strength.max(0.0),
            price: (1.3 - 0.7 * goal.bits / (count * width) as f32).clamp(0.08, 0.9),
            ways: (1 + usize::from(goal.complexity) / 3).min(WAYS),
        };
        let signal = &self.channel.signal[..PAST];
        let result = self.quantizer.run(&plan, &tail, signal, &self.noise);
        codes.seed = result.seed;
        codes.pulses = result.pulses;
        (codes, result.noise)
    }

    /// Finds steps that make the frame as large as it is to be. `extra` bits of
    /// it are for others.
    fn fit(
        &mut self,
        range: &Writer,
        input: Input,
        goal: &Goal,
        draft: &Draft,
        extra: i32,
    ) -> Codes {
        let samples = (input.subframes * 5 * input.rate) as f32;
        let size = |codes: &Codes| {
            let mut range = range.clone();
            let mut parser = super::symbols::Memory::default();
            let (rate, subframes) = (input.rate, input.subframes);
            let codes = &mut codes.clone();
            parser.code(
                &mut range,
                goal.active,
                Coding::Alone,
                rate,
                subframes,
                codes,
            );
            range.used()
        };
        let start = range.used();
        let average = (goal.bits - extra as f32).max(40.0);
        let (least, most) = if goal.varies {
            (0.0, (1.8 * average).max(80.0))
        } else {
            (0.93 * average, average)
        };
        let most = (start as f32 + most).min(goal.most as f32);
        let quieter = if goal.active { 0.0 } else { 0.6 };
        let mut step = self.step + quieter;
        let (mut low, mut high) = (f32::MIN, f32::MAX);
        let mut best = None;
        let mut first = None;
        let turns = if goal.varies { 4 } else { 6 };
        for turn in 0..turns + 6 {
            let (codes, noise) = self.quantize(input, goal, draft, step);
            let bits = size(&codes) as f32;
            first.get_or_insert(bits - start as f32);
            let fits = bits <= most;
            if fits {
                high = high.min(step);
                best = Some((codes, noise, step));
                if bits - start as f32 >= least || turn >= turns || step <= -6.0 {
                    break;
                }
            } else {
                low = low.max(step);
                if turn >= turns && best.is_some() {
                    break;
                }
            }
            let target = if fits {
                0.97 * average
            } else {
                0.9 * (most - start as f32)
            };
            let change = (bits - start as f32 - target) / (0.7 * samples);
            step += if fits {
                change.min(-0.03)
            } else {
                change.max(0.06)
            };
            if low > f32::MIN && high < f32::MAX && (step <= low || step >= high) {
                step = 0.5 * (low + high);
            }
            step = step.max(-7.0);
        }
        let Some((codes, noise, step)) = best else {
            self.noise = Noise::default();
            let mut codes = draft.codes.clone();
            codes.number = usize::from(goal.active) * 2;
            codes.between = 4;
            codes.gains = [0, 4, 4, 4];
            codes.gains[0] = (self.channel.gain - 16).max(0);
            return codes;
        };
        self.noise = noise;
        if goal.varies {
            if goal.active {
                let missed = first.unwrap_or(average).min(2.5 * average) - average;
                self.step += 0.06 * missed / (0.7 * samples);
            }
        } else {
            self.step = 0.5 * (self.step + step - quieter);
        }
        self.step = self.step.clamp(-7.0, 6.0);
        codes
    }
}
