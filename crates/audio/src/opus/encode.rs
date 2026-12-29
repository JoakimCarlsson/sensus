//! Encodes Opus: chooses layers and bandwidths and puts packets together.

use super::celt::encode::{self as transform, Goal};
use super::listen::Listener;
use super::packet::{Config, Mode, pack, pad};
use super::range::{Code, Writer};
use super::silk::analyse::{AHEAD, HISTORY, Input};
use super::silk::downsample::{Downsampler, REACH};
use super::silk::encode as speech;

/// How many samples the transform layer waits, so that both layers have the same
/// delay.
const WAIT: usize = 192;

/// How many samples neighboring frames of the transform layer share.
const SHARED: usize = 120;

/// The most samples of a frame.
const LONGEST: usize = 960;

/// How many samples before a frame are kept.
const PAST: usize = 2880;

/// The samples of an extra frame where layers change.
const EXTRA: usize = 240;

/// The first band above the speech layer.
const ABOVE_SPEECH: usize = 17;

/// What sound is encoded for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Purpose {
    /// To sound as it did.
    #[default]
    Sound,
    /// To understand speech.
    Speech,
    /// To be heard soon.
    Quick,
}

/// What sound is like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Signal {
    /// It is not known.
    #[default]
    Unknown,
    /// It is speech.
    Voice,
    /// It is music.
    Music,
}

/// How sound is encoded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Samples in a second before they were brought to 48 kHz.
    pub rate: u32,
    /// How many channels there are, one or two.
    pub channels: usize,
    /// The bits in a second, or nothing to choose them.
    pub bits: Option<u32>,
    /// Whether packets may differ in size.
    pub varies: bool,
    /// The samples of a packet at 48 kHz, a multiple of 120 up to 5760.
    pub samples: usize,
    /// How much work is done, from 0 to 10.
    pub complexity: u8,
    /// How many of 100 packets are likely to get lost.
    pub lost: u8,
    /// Whether packets have copies of the speech before them in case that gets
    /// lost.
    pub copies: bool,
    /// Whether no packets are made for silence.
    pub pauses: bool,
    /// What the sound is encoded for.
    pub purpose: Purpose,
    /// What the sound is like.
    pub signal: Signal,
}

impl Settings {
    /// Returns settings as programs get them if they do not ask for others.
    pub fn new(rate: u32, channels: usize) -> Self {
        Settings {
            rate,
            channels,
            bits: None,
            varies: true,
            samples: 960,
            complexity: 9,
            lost: 0,
            copies: false,
            pauses: false,
            purpose: Purpose::Sound,
            signal: Signal::Unknown,
        }
    }

    /// Returns the bits in a second.
    fn bits(&self) -> u32 {
        let frames = (48000 / self.samples.max(1)) as u32;
        let own = self
            .bits
            .unwrap_or(60 * frames + 48000 * self.channels as u32);
        own.clamp(500, 255_000 * self.channels as u32)
    }

    /// Returns how many samples at 48 kHz a decoder has to leave out at the
    /// start.
    pub fn skip(&self) -> usize {
        match self.purpose {
            Purpose::Quick => SHARED,
            _ => SHARED + WAIT,
        }
    }

    /// Returns the header that describes the sound in files.
    pub fn head(&self) -> Vec<u8> {
        let mut head = b"OpusHead\x01".to_vec();
        head.push(self.channels as u8);
        head.extend((self.skip() as u16).to_le_bytes());
        head.extend(self.rate.to_le_bytes());
        head.extend([0; 3]);
        head
    }
}

/// What a channel is made of: the last samples, then those of the frame at hand.
type Track = [f32; PAST + LONGEST];

/// Encodes the sound of one track.
pub struct Encoder {
    /// How sound is encoded.
    settings: Settings,
    /// What is left of slow changes in each channel.
    drift: [f32; 2],
    /// The channels.
    past: Box<[Track; 2]>,
    /// The transform layer.
    transform: transform::Encoder,
    /// The speech layer and what brings samples to its rate, if the last frame had
    /// one.
    speech: Option<Box<(speech::Encoder, Downsampler)>>,
    /// Tells speech from music.
    listener: Listener,
    /// What the last packet was like.
    last: Option<Config>,
    /// Whether the last packet ended with an extra frame.
    prepared: bool,
    /// Whether that frame was written, so that the transform layer goes on.
    goes_on: bool,
    /// How many packets in a row were left out.
    pause: usize,
    /// The state of the entropy coder after the last frame.
    state: u32,
}

/// Where a frame has an extra one of the transform layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Extra {
    /// Nowhere.
    None,
    /// At its start.
    Start,
    /// At its end.
    End,
}

/// Returns how many samples the speech layer lags behind the last ones: with what
/// it takes to decode them that makes the delay of the transform layer.
fn lead(rate: usize) -> usize {
    match rate {
        8 => 276,
        12 => 272,
        _ => 273,
    }
}

/// Returns how many of `rate` bits in a second the speech layer gets if the other
/// one has the bands above it.
fn speech_share(rate: f32) -> f32 {
    const SHARES: [(f32, f32); 7] = [
        (0.0, 0.0),
        (12000.0, 10000.0),
        (16000.0, 13500.0),
        (20000.0, 16000.0),
        (24000.0, 18000.0),
        (32000.0, 22000.0),
        (64000.0, 38000.0),
    ];
    for pair in SHARES.windows(2) {
        if rate <= pair[1].0 {
            let part = (rate - pair[0].0) / (pair[1].0 - pair[0].0);
            return pair[0].1 + part * (pair[1].1 - pair[0].1);
        }
    }
    0.6 * rate
}

impl Encoder {
    /// Starts with silence.
    pub fn new(settings: Settings) -> Self {
        Encoder {
            settings,
            drift: [0.0; 2],
            past: Box::new([[0.0; PAST + LONGEST]; 2]),
            transform: transform::Encoder::new(),
            speech: None,
            listener: Listener::new(),
            last: None,
            prepared: false,
            goes_on: false,
            pause: 0,
            state: 0,
        }
    }

    /// Returns the state of the entropy coder after the last frame, which a
    /// decoder has to have as well.
    pub fn state(&self) -> u32 {
        self.state
    }

    /// Reports whether the speech layer is the better one.
    fn is_speech(&self) -> bool {
        let limit = if self.last.is_some_and(|last| last.mode != Mode::Transform) {
            0.4
        } else {
            0.6
        };
        match (self.settings.purpose, self.settings.signal) {
            (Purpose::Quick, _) | (_, Signal::Music) => false,
            (_, Signal::Voice) | (Purpose::Speech, _) => true,
            _ => self.listener.speech() > limit,
        }
    }

    /// Chooses the layers, bands and channels of a packet.
    fn choose(&self) -> Config {
        let settings = &self.settings;
        let sizes = [960, 480, 240, 120];
        let samples = sizes
            .into_iter()
            .find(|size| settings.samples.is_multiple_of(*size));
        let samples = samples.unwrap_or(120);
        let rate = settings.bits();
        let last = self.last;
        let stay = |is_so: bool, more: u32| if is_so { 0 } else { more };
        let was_stereo = last.is_none_or(|last| last.channels == 2);
        let channels = match settings.channels {
            2 if rate >= 17000 + stay(was_stereo, 1000) => 2,
            _ => 1,
        };
        let was_speech = last.is_some_and(|last| last.mode != Mode::Transform);
        let enough = rate as usize * samples / 48000 >= 116;
        let less = stay(was_speech, 2000);
        let can_speak = channels == 1 && samples >= 480 && enough && rate + less < 40000;
        let widest = match settings.rate {
            0..=8000 => 13,
            8001..=16000 => 17,
            16001..=24000 => 19,
            _ => 21,
        };
        if can_speak && self.is_speech() {
            let was_wide = last.is_some_and(|last| last.bands > 17);
            let hybrid = widest > 17 && rate >= 14000 + stay(was_wide, 1000);
            let was_narrow = last.is_some_and(|last| last.bands == 13);
            let speech_rate = match settings.rate {
                0..=8000 => 8,
                8001..=12000 => 12,
                _ if rate < 8500 + stay(!was_narrow, 1000) => 8,
                _ => 16,
            };
            return Config {
                mode: if hybrid { Mode::Hybrid } else { Mode::Speech },
                speech_rate,
                bands: match speech_rate {
                    _ if hybrid => widest,
                    8 => 13,
                    _ => 17,
                },
                samples,
                channels,
            };
        }
        let each = rate / channels as u32;
        let bands = match each {
            0..7000 => 13,
            7000..9500 => 17,
            9500..11500 => 19,
            _ => 21,
        };
        Config {
            mode: Mode::Transform,
            speech_rate: 16,
            bands: widest.min(bands),
            samples,
            channels,
        }
    }

    /// Encodes the samples of a packet at 48 kHz, as many of each channel as the
    /// settings say. Returns nothing for silence that needs no packet.
    pub fn encode(&mut self, input: &[impl AsRef<[f32]>]) -> Option<Vec<u8>> {
        let wanted = self.choose();
        let is_transform = |config: Config| config.mode == Mode::Transform;
        let mut config = wanted;
        let (mut first, mut end) = (Extra::None, Extra::None);
        if let Some(last) = self.last {
            if !is_transform(last) && is_transform(wanted) && !self.prepared {
                config = last;
                end = Extra::End;
            } else if self.prepared {
                config = Config {
                    mode: Mode::Transform,
                    ..wanted
                };
            } else if is_transform(last) && !is_transform(wanted) {
                first = Extra::Start;
            }
        }
        self.prepared = false;
        let count = self.settings.samples / config.samples;
        let mut frames = Vec::with_capacity(count);
        let is_quiet = self.listener.is_pause(&input[..self.settings.channels]);
        self.pause = if self.settings.pauses && is_quiet {
            self.pause + 1
        } else {
            0
        };
        let is_left_out = self.pause * self.settings.samples % 19200 >= self.settings.samples;
        for n in 0..count {
            for channel in 0..self.settings.channels {
                let input = &input[channel].as_ref()[n * config.samples..][..config.samples];
                let drift = &mut self.drift[channel];
                for (out, x) in self.past[channel][PAST..].iter_mut().zip(input) {
                    let x = if x.is_finite() {
                        x.clamp(-2.0, 2.0)
                    } else {
                        0.0
                    };
                    *out = x - *drift;
                    *drift += 0.0004 * *out;
                }
            }
            if config.channels == 1 && self.settings.channels == 2 {
                self.mix(config.samples);
            }
            self.listener
                .hear(&self.past[0][PAST..PAST + config.samples]);
            if is_left_out {
                self.wait(config);
                if let Some(speech) = &mut self.speech {
                    speech.1.clear();
                }
            } else {
                let extra = match n {
                    0 if first != Extra::None => first,
                    n if n + 1 == count => end,
                    _ => Extra::None,
                };
                frames.push(self.frame(config, extra));
                self.last = Some(config);
            }
            for past in self.past.iter_mut() {
                past.copy_within(config.samples..config.samples + PAST, 0);
            }
        }
        if is_left_out {
            return None;
        }
        self.prepared = end == Extra::End;
        let mut packet = pack(config, &frames);
        if !self.settings.varies {
            let bytes = count as f32 * self.frame_bits(config) / 8.0;
            pad(&mut packet, bytes.round() as usize);
        }
        Some(packet)
    }

    /// Mixes both channels to the first one, as well as those before if they are
    /// not the same yet.
    fn mix(&mut self, samples: usize) {
        let [left, right] = &mut *self.past;
        let from = match self.last {
            Some(last) if last.channels == 1 => PAST,
            _ => 0,
        };
        let end = PAST + samples;
        for (left, right) in left[from..end].iter_mut().zip(&mut right[from..end]) {
            *left = 0.5 * (*left + *right);
        }
    }

    /// Lets the time of a frame go by without encoding it.
    fn wait(&mut self, config: Config) {
        let input = Self::delayed(&self.past, self.settings.purpose, config);
        self.transform.skip(&input);
    }

    /// Returns the samples that the transform layer gets.
    fn delayed(past: &[Track; 2], purpose: Purpose, config: Config) -> Vec<&[f32]> {
        let from = match purpose {
            Purpose::Quick => PAST,
            _ => PAST - WAIT,
        };
        let tracks = past[..config.channels].iter();
        tracks
            .map(|own| &own[from..from + config.samples])
            .collect()
    }

    /// Returns how many bits a frame has.
    fn frame_bits(&self, config: Config) -> f32 {
        self.settings.bits() as f32 * config.samples as f32 / 48000.0
    }

    /// Writes an extra frame of the transform layer, from which decoders fade over
    /// to the other layer or back. `later` samples of the frame come before it.
    fn extra(&mut self, config: Config, extra: Extra, bytes: usize) -> (Vec<u8>, u32) {
        let input = Self::delayed(&self.past, self.settings.purpose, config);
        let from = if extra == Extra::End {
            config.samples - EXTRA
        } else {
            0
        };
        let mut transform = self.transform.clone();
        if from > 0 {
            let before: Vec<&[f32]> = input.iter().map(|own| &own[..from]).collect();
            transform.skip(&before);
        }
        if extra == Extra::End {
            transform.reset();
        }
        let own: Vec<&[f32]> = input.iter().map(|own| &own[from..from + EXTRA]).collect();
        let mut writer = Writer::new(bytes);
        let goal = Goal {
            bands: 0..config.bands,
            bytes,
            bits: None,
            rate: self.settings.bits() as f32,
            complexity: self.settings.complexity,
            alone: false,
        };
        transform.encode(&mut writer, &own, &goal);
        let state = writer.state();
        if extra == Extra::End {
            self.transform = transform;
        }
        (writer.finish(), state)
    }

    /// Encodes a frame.
    fn frame(&mut self, config: Config, extra: Extra) -> Vec<u8> {
        if config.mode != Mode::Transform {
            return self.speech_frame(config, extra);
        }
        self.speech = None;
        let was_speech = self.last.is_some_and(|last| last.mode != Mode::Transform);
        if was_speech && !self.goes_on {
            self.transform.reset();
        }
        self.goes_on = false;
        let settings = &self.settings;
        let bits = self.frame_bits(config);
        let most = match settings.varies {
            true => 1275,
            false => ((bits / 8.0) as usize).clamp(3, 1276) - 1,
        };
        let mut writer = Writer::new(most);
        let goal = Goal {
            bands: 0..config.bands,
            bytes: most,
            bits: settings.varies.then_some(bits - 8.0),
            rate: settings.bits() as f32,
            complexity: settings.complexity,
            alone: false,
        };
        let input = Self::delayed(&self.past, settings.purpose, config);
        self.transform.encode(&mut writer, &input, &goal);
        self.state = writer.state();
        writer.finish()
    }

    /// Encodes a frame that has a speech layer.
    fn speech_frame(&mut self, config: Config, extra: Extra) -> Vec<u8> {
        let settings = self.settings;
        let hybrid = config.mode == Mode::Hybrid;
        let was_hybrid = self.last.is_some_and(|last| last.mode == Mode::Hybrid);
        let bits = self.frame_bits(config);
        let extra_bytes = match extra {
            Extra::None => 0,
            _ => (settings.bits() as usize * 8 / 8000 / 4 + 8).clamp(8, 160),
        };
        let whole = match settings.varies {
            true => 1275 - extra_bytes,
            false => ((bits / 8.0) as usize).clamp(14, 1276) - 1,
        };
        let least = 9 + usize::from(hybrid) * 6;
        let extra_bytes = match settings.varies {
            true => extra_bytes,
            false => extra_bytes.min(whole.saturating_sub(least)),
        };
        let bytes = if settings.varies {
            whole
        } else {
            whole - extra_bytes
        };
        let extra = if extra_bytes < 2 { Extra::None } else { extra };
        let own = match settings.varies {
            true => bits - 8.0,
            false => (8 * bytes) as f32,
        };
        let share = match hybrid {
            true => {
                speech_share(own * 48000.0 / config.samples as f32) * config.samples as f32
                    / 48000.0
            }
            false => own - 4.0,
        };
        self.goes_on = extra == Extra::End;
        let mut extra_frame = (Vec::new(), 0);
        let mut after = None;
        if extra == Extra::Start {
            extra_frame = self.extra(config, extra, extra_bytes);
        } else if extra == Extra::End {
            let now = self.transform.clone();
            extra_frame = self.extra(config, extra, extra_bytes);
            after = Some(std::mem::replace(&mut self.transform, now));
        }
        let mut writer = Writer::new(bytes);
        self.speak(&mut writer, config, share, bytes);
        let marks = [extra != Extra::None, extra == Extra::Start];
        if hybrid {
            let total = 8 * (bytes + extra_frame.0.len()) as i32;
            writer.resize(total as usize / 8);
            if writer.used() + 37 <= total {
                writer.flag(12, marks[0]);
                if marks[0] {
                    writer.flag(1, marks[1]);
                    writer.uniform(256, extra_frame.0.len() as u32 - 2);
                }
            }
            if !was_hybrid {
                self.transform.reset();
            }
            let goal = Goal {
                bands: ABOVE_SPEECH..config.bands,
                bytes,
                bits: settings.varies.then_some(own - share),
                rate: settings.bits() as f32,
                complexity: settings.complexity,
                alone: false,
            };
            let input = Self::delayed(&self.past, settings.purpose, config);
            self.transform.encode(&mut writer, &input, &goal);
        } else {
            if marks[0] {
                writer.flag(1, marks[1]);
            }
            writer.resize(writer.used().max(0) as usize / 8 + 1);
            if writer.used() % 8 == 0 {
                writer.resize(writer.used() as usize / 8);
            }
            self.wait(config);
        }
        if let Some(after) = after {
            self.transform = after;
        }
        self.state = writer.state() ^ extra_frame.1;
        let mut frame = writer.finish();
        frame.extend(extra_frame.0);
        frame
    }

    /// Writes the speech layer of a frame.
    fn speak(&mut self, writer: &mut Writer, config: Config, bits: f32, bytes: usize) {
        let rate = config.speech_rate;
        let settings = &self.settings;
        let is_same = self.speech.as_ref().is_some_and(|own| own.0.rate() == rate);
        if !is_same {
            self.speech = Some(Box::new((
                speech::Encoder::new(rate),
                Downsampler::new(rate),
            )));
        }
        let Some((encoder, downsampler)) = self.speech.as_deref_mut() else {
            return;
        };
        let count = config.samples * rate / 48;
        let ahead = ((lead(rate) - REACH) / downsampler.step()).min(AHEAD);
        let mut samples = [0.0; HISTORY + 320 + AHEAD];
        let samples = &mut samples[..HISTORY + count + ahead];
        downsampler.run(&self.past[0], PAST - lead(rate), count, samples);
        let input = Input {
            samples,
            rate,
            subframes: config.samples / 240,
        };
        let goal = speech::Goal {
            bits,
            most: match config.mode {
                Mode::Hybrid => 8 * bytes as i32 - 45,
                _ => 8 * bytes as i32 - 8,
            },
            varies: settings.varies,
            complexity: settings.complexity,
            active: self.listener.is_active(),
            copies: settings.copies && settings.lost > 0 && bits > 200.0,
            lost: settings.lost,
        };
        encoder.encode(writer, input, &goal);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Decoder;
    use super::*;
    use crate::Decode;

    /// A decoder ends each packet in the state of the encoder, also where speech
    /// and music take turns, which needs extra frames.
    #[test]
    fn decoders_follow_from_layer_to_layer() {
        for bits in [6000, 8000, 9000, 12_000, 16_000, 24_000, 36_000] {
            for (rate, varies) in [
                (48_000, true),
                (48_000, false),
                (8000, true),
                (12_000, false),
            ] {
                let settings = Settings {
                    bits: Some(bits),
                    varies,
                    ..Settings::new(rate, 1)
                };
                let mut encoder = Encoder::new(settings);
                let mut decoder = Decoder::new(&settings.head()).expect("a header");
                for packet in 0..40 {
                    encoder.settings.signal = match packet / 5 % 2 {
                        0 => Signal::Voice,
                        _ => Signal::Music,
                    };
                    let tone = |n: usize| ((packet * 960 + n) as f32 * 0.03).sin().powi(5) * 0.4;
                    let input: Vec<f32> = (0..960).map(tone).collect();
                    let made = encoder.encode(&[input]).expect("a packet");
                    let mut out = crate::Sound::default();
                    decoder.decode(&made, &mut out).expect("a good packet");
                    assert_eq!(
                        decoder.state(),
                        encoder.state(),
                        "{bits} {rate} {varies} {packet}"
                    );
                }
            }
        }
    }
}
