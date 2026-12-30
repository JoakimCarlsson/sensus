//! One stream of Opus: joins the two layers and smooths over changes between
//! them, section 4.5 of RFC 6716.

use super::celt::{self, Transform};
use super::packet::{Config, Mode, Packet};
use super::range::{Code, Range};
use super::silk::{Layout, Source, Speech};

/// The samples of the shortest frame, over which changes are smoothed.
const SHORT: usize = 120;

/// The samples of a frame that is added where layers change.
const EXTRA: usize = 2 * SHORT;

/// The first band above the speech layer.
const ABOVE_SPEECH: usize = 17;

/// The samples of each output channel.
pub type Samples = [Vec<f32>; 2];

/// The decoder of one stream.
pub struct Stream {
    /// How many channels come out.
    outputs: usize,
    /// The speech layer.
    speech: Speech,
    /// The transform layer.
    transform: Transform,
    /// The layers of the last frame.
    mode: Option<Mode>,
    /// The end of the bands of the last frame.
    bands: usize,
    /// Whether the last frame had an extra one at its end, which already set up
    /// the transform layer.
    prepared: bool,
    /// The state of the entropy decoder after the last frame.
    state: u32,
}

/// Fades from `before` to the samples, both from their starts.
fn fade(before: &[f32], samples: &mut [f32]) {
    let window = celt::window();
    for ((sample, before), window) in samples.iter_mut().zip(before).zip(window) {
        let part = window * window;
        *sample = part * *sample + (1.0 - part) * before;
    }
}

impl Stream {
    /// Starts with silence for one or two output channels.
    pub fn new(outputs: usize) -> Self {
        Stream {
            outputs,
            speech: Speech::new(),
            transform: Transform::new(outputs),
            mode: None,
            bands: 21,
            prepared: false,
            state: 0,
        }
    }

    /// Returns the state of the entropy decoder after the last frame.
    pub fn state(&self) -> u32 {
        self.state
    }

    /// Decodes a packet and adds its samples to `out`.
    pub fn decode(&mut self, packet: &Packet, out: &mut Samples) {
        for data in packet.frames() {
            self.frame(data, packet.config, false, out);
        }
    }

    /// Replaces `samples` samples that were lost before a packet, with the
    /// copies it has of them if there are any.
    pub fn recover(&mut self, packet: &Packet, samples: usize, out: &mut Samples) {
        let config = packet.config;
        let known = config.mode != Mode::Transform && self.mode != Some(Mode::Transform);
        match packet.frames() {
            [first, ..] if known && samples >= config.samples => {
                self.conceal(samples - config.samples, out);
                self.frame(first, config, true, out);
            }
            _ => self.conceal(samples, out),
        }
    }

    /// Makes `samples` samples in place of ones that were lost.
    pub fn conceal(&mut self, samples: usize, out: &mut Samples) {
        if self.prepared {
            self.mode = Some(Mode::Transform);
        }
        let mut left = samples;
        while left > 0 {
            let start = out[0].len();
            let sizes: &[usize] = match self.mode {
                None => &[left],
                Some(Mode::Speech) => &[2880, 1920, 960, 480],
                Some(_) => &[960, 480, 240, SHORT],
            };
            let size = sizes.iter().copied().find(|&size| size <= left);
            let size = size.unwrap_or(sizes[sizes.len() - 1]);
            match self.mode {
                None => {}
                Some(Mode::Transform) => self.transform.conceal(0..self.bands, size, out),
                Some(mode) => {
                    let layout = Layout {
                        rate: 0,
                        channels: 0,
                        time: (size / 48).max(10),
                    };
                    self.speech.decode(Source::Lost, layout, self.outputs, out);
                    if mode == Mode::Hybrid {
                        let mut above = Samples::default();
                        let bands = ABOVE_SPEECH..self.bands.max(ABOVE_SPEECH + 1);
                        self.transform.conceal(bands, size, &mut above);
                        mix(&above, start, out);
                    }
                }
            }
            let size = size.min(left);
            for out in &mut out[..self.outputs] {
                out.resize(start + size, 0.0);
            }
            left -= size;
        }
        self.prepared = false;
        self.state = 0;
    }

    /// Decodes a frame, or the copies in it of the one before, and adds its
    /// samples to `out`.
    fn frame(&mut self, data: &[u8], config: Config, copies: bool, out: &mut Samples) {
        if data.len() <= 1 {
            self.conceal(config.samples, out);
            return;
        }
        let Config {
            mode,
            channels,
            samples,
            bands,
            ..
        } = config;
        let start = out[0].len();
        let before = self.mode;
        let was_transform = before == Some(Mode::Transform);
        let is_transform = mode == Mode::Transform;
        let mut jumps =
            before.is_some() && was_transform != is_transform && (was_transform || !self.prepared);
        let mut bridge = Samples::default();
        if jumps && is_transform {
            self.conceal(samples.min(EXTRA), &mut bridge);
        }
        let mut range = Range::new(data);
        if !is_transform {
            if was_transform {
                self.speech = Speech::new();
            }
            let layout = Layout {
                rate: config.speech_rate,
                channels,
                time: samples / 48,
            };
            let source = if copies {
                Source::Copies(&mut range)
            } else {
                Source::Frames(&mut range)
            };
            self.speech.decode(source, layout, self.outputs, out);
        }
        let (extra, damaged) = if copies || is_transform {
            (None, false)
        } else {
            extra(&mut range, mode)
        };
        if extra.is_some() {
            jumps = false;
        }
        if jumps && !is_transform {
            self.conceal(samples.min(EXTRA), &mut bridge);
        }
        self.bands = bands;
        let mut state = 0;
        if let Some((data, true)) = extra {
            state = self.extra(data, bands, channels, &mut bridge);
        }
        if mode == Mode::Speech {
            let joined = matches!(extra, Some((_, true))) && self.prepared;
            if before == Some(Mode::Hybrid) && !joined {
                let mut rest = Samples::default();
                let silence = &mut Range::new(&[255; 2]);
                self.transform
                    .decode(silence, 0..bands, channels, SHORT, &mut rest);
                mix(&rest, start, out);
            }
        } else {
            if before.is_some_and(|before| before != mode) && !self.prepared {
                self.transform.reset();
            }
            let bands = if is_transform { 0 } else { ABOVE_SPEECH }..bands;
            let mut above = Samples::default();
            let target = if is_transform { &mut *out } else { &mut above };
            if copies || damaged || range.total() <= 8 {
                self.transform.conceal(bands, samples, target);
            } else {
                self.transform
                    .decode(&mut range, bands, channels, samples, target);
            }
            mix(&above, start, out);
        }
        if let Some((data, false)) = extra {
            self.transform.reset();
            state = self.extra(data, bands, channels, &mut bridge);
            for (out, extra) in out.iter_mut().zip(&bridge).take(self.outputs) {
                let mut end = extra[SHORT..].to_vec();
                let from = out.len() - SHORT;
                fade(&out[from..], &mut end);
                out[from..].copy_from_slice(&end);
            }
        } else if jumps || extra.is_some() && (before != Some(Mode::Speech) || self.prepared) {
            for (out, bridge) in out.iter_mut().zip(&bridge).take(self.outputs) {
                let samples = &mut out[start..];
                if bridge.len() >= EXTRA {
                    samples[..SHORT].copy_from_slice(&bridge[..SHORT]);
                    fade(&bridge[SHORT..], &mut samples[SHORT..]);
                } else {
                    fade(bridge, samples);
                }
            }
        }
        self.mode = Some(mode);
        self.prepared = matches!(extra, Some((_, false)));
        self.state = range.state() ^ state;
    }

    /// Decodes an extra frame to `out` and returns the state of its entropy
    /// decoder.
    fn extra(&mut self, data: &[u8], bands: usize, channels: usize, out: &mut Samples) -> u32 {
        let mut range = Range::new(data);
        self.transform
            .decode(&mut range, 0..bands, channels, EXTRA, out);
        range.state()
    }
}

/// Adds samples to those of `out` from `start`.
fn mix(samples: &Samples, start: usize, out: &mut Samples) {
    for (samples, out) in samples.iter().zip(out) {
        if !samples.is_empty() {
            for (out, sample) in out[start..].iter_mut().zip(samples) {
                *out += sample;
            }
        }
    }
}

/// Finds the extra frame after the speech layer, section 4.5.1 of RFC 6716:
/// its bytes and whether it belongs to the start of the frame. The second value
/// tells whether its length is impossible.
fn extra<'a>(range: &mut Range<'a>, mode: Mode) -> (Option<(&'a [u8], bool)>, bool) {
    let hybrid = mode == Mode::Hybrid;
    let least = if hybrid { 37 } else { 17 };
    if range.used() + least > range.total() || hybrid && !range.flag(12, false) {
        return (None, false);
    }
    let at_start = range.flag(1, false);
    let bytes = if hybrid {
        range.uniform(256, 0) as i32 + 2
    } else {
        (range.total() - range.used()) / 8
    };
    if range.total() - 8 * bytes < range.used() {
        return (None, true);
    }
    (Some((range.split_end(bytes as usize), at_start)), false)
}
