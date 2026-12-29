//! Decodes and encodes Opus, from RFC 6716 with the changes of RFC 8251, at
//! 48 kHz.

mod celt;
pub mod encode;
pub(crate) mod imdct;
mod listen;
mod packet;
pub mod pieces;
mod range;
mod silk;
mod stream;

use crate::pcm::{arrange, prepare};
use crate::{Broken, Decode, Sound};
use packet::Packet;
use stream::{Samples, Stream};

/// The rate of all sound that comes out.
const RATE: u32 = 48000;

/// The place in a channel table for a channel without sound.
const SILENT: u8 = 255;

/// Returns how many samples at 48 kHz a packet of a single stream has.
///
/// # Errors
///
/// Fails when the packet is broken.
pub fn samples(data: &[u8]) -> Result<usize, Broken> {
    Ok(Packet::take(&mut &*data, false)?.samples())
}

/// Which channels of the streams an output channel plays.
enum Source {
    /// One of them.
    Channel(usize),
    /// None.
    Silence,
    /// All of them, multiplied with these factors, as section 3.2 of RFC 8486 has
    /// it for sound from all around.
    Mix(Vec<f32>),
}

/// Reads what each of `channels` output channels plays from the rest of a
/// description, for a number of channels in the streams.
///
/// # Errors
///
/// Fails when it is cut off or names a channel there is not.
fn sources(family: u8, rest: &[u8], channels: usize, coded: usize) -> Result<Vec<Source>, Broken> {
    const CUT_OFF: Broken = Broken("cut off Opus channel mapping");
    if family == 3 {
        let (factors, _) = rest.as_chunks::<2>();
        let factors = factors.get(..channels * coded).ok_or(CUT_OFF)?;
        let row = |channel| {
            let row = factors.iter().skip(channel).step_by(channels);
            row.map(|&factor| f32::from(i16::from_le_bytes(factor)) / 32768.0)
        };
        return Ok((0..channels)
            .map(|channel| Source::Mix(row(channel).collect()))
            .collect());
    }
    let mut table = rest.get(..channels).ok_or(CUT_OFF)?.to_vec();
    if family == 1 {
        arrange(&mut table);
    }
    let source = |place| match place {
        SILENT => Ok(Source::Silence),
        place if usize::from(place) < coded => Ok(Source::Channel(place.into())),
        _ => Err(Broken("Opus channel mapping without a source")),
    };
    table.into_iter().map(source).collect()
}

/// Decodes the packets of one track.
pub struct Decoder {
    /// The decoder of each stream.
    streams: Vec<Stream>,
    /// How many of the streams have two channels; these are the first ones.
    coupled: usize,
    /// What each output channel plays.
    sources: Vec<Source>,
    /// What all samples are multiplied with.
    gain: f32,
}

impl Decoder {
    /// Starts to decode a track that is described by an `OpusHead`, section 5.1
    /// of RFC 7845. The samples to skip at the start are left to the caller.
    /// Channels that have places around the listener come in the order of WAVE
    /// files, all others in their own.
    ///
    /// # Errors
    ///
    /// Fails when the description is broken or of an unknown kind.
    pub fn new(setup: &[u8]) -> Result<Self, Broken> {
        let head: &[u8; 19] = setup
            .first_chunk()
            .filter(|head| head.starts_with(b"OpusHead") && head[8] < 16)
            .ok_or(Broken("not an Opus header"))?;
        let channels = usize::from(head[9]);
        let gain = f32::from(i16::from_le_bytes([head[16], head[17]]));
        let family = head[18];
        let (streams, coupled, rest) = match (family, &setup[19..]) {
            (0, _) if (1..=2).contains(&channels) => (1, channels - 1, &[0, 1][..]),
            (1 | 2 | 3 | 255, [streams, coupled, rest @ ..]) => {
                (usize::from(*streams), usize::from(*coupled), rest)
            }
            _ => return Err(Broken("unknown Opus channel mapping")),
        };
        let coded = streams + coupled;
        if channels == 0 || coupled > streams || streams == 0 || coded > 255 {
            return Err(Broken("broken Opus channel mapping"));
        }
        Ok(Decoder {
            streams: (0..streams)
                .map(|n| Stream::new(if n < coupled { 2 } else { 1 }))
                .collect(),
            coupled,
            sources: sources(family, rest, channels, coded)?,
            gain: 10f32.powf(gain / (20.0 * 256.0)),
        })
    }

    /// Splits a packet into those of the streams.
    ///
    /// # Errors
    ///
    /// Fails when one is broken or they do not have the same length.
    fn split<'a>(&self, mut data: &'a [u8]) -> Result<Vec<Packet<'a>>, Broken> {
        let last = self.streams.len() - 1;
        let packets = (0..=last)
            .map(|n| Packet::take(&mut data, n < last))
            .collect::<Result<Vec<_>, _>>()?;
        if packets
            .iter()
            .any(|packet| packet.samples() != packets[0].samples())
        {
            return Err(Broken("Opus streams of different length"));
        }
        Ok(packets)
    }

    /// Runs every stream and puts what they add where it belongs in `out`.
    ///
    /// # Errors
    ///
    /// Fails when `out` holds sound of another kind.
    fn run(
        &mut self,
        out: &mut Sound,
        mut decode: impl FnMut(usize, &mut Stream, &mut Samples),
    ) -> Result<(), Broken> {
        prepare(out, RATE, self.sources.len())?;
        let samples: Vec<Samples> = self
            .streams
            .iter_mut()
            .enumerate()
            .map(|(n, stream)| {
                let mut samples = Samples::default();
                decode(n, stream, &mut samples);
                samples
            })
            .collect();
        let length = samples[0][0].len();
        let coded = |place: usize| {
            if place < 2 * self.coupled {
                &samples[place / 2][place % 2]
            } else {
                &samples[place - self.coupled][0]
            }
        };
        for (channel, source) in out.channels.iter_mut().zip(&self.sources) {
            let start = channel.len();
            match source {
                Source::Channel(place) => channel.extend_from_slice(coded(*place)),
                Source::Silence => channel.resize(start + length, 0.0),
                Source::Mix(factors) => {
                    channel.resize(start + length, 0.0);
                    for (place, factor) in factors.iter().enumerate() {
                        for (sum, sample) in channel[start..].iter_mut().zip(coded(place)) {
                            *sum += sample * factor;
                        }
                    }
                }
            }
            if self.gain != 1.0 {
                for sample in &mut channel[start..] {
                    *sample *= self.gain;
                }
            }
        }
        Ok(())
    }

    /// Makes `samples` samples at 48 kHz in place of a packet that was lost.
    ///
    /// # Errors
    ///
    /// Fails when `out` holds sound of another kind.
    pub fn conceal(&mut self, samples: usize, out: &mut Sound) -> Result<(), Broken> {
        self.run(out, |_, stream, out| stream.conceal(samples, out))
    }

    /// Makes `samples` samples in place of a packet that was lost, with the help
    /// of copies in the packet after it, which is still to be decoded as usual.
    ///
    /// # Errors
    ///
    /// Fails when the packet is broken or `out` holds sound of another kind.
    pub fn recover(&mut self, next: &[u8], samples: usize, out: &mut Sound) -> Result<(), Broken> {
        let packets = self.split(next)?;
        self.run(out, |n, stream, out| {
            stream.recover(&packets[n], samples, out);
        })
    }

    /// Returns the state of the entropy decoder after the last packet, by which
    /// test streams tell whether all was read as it was written.
    pub fn state(&self) -> u32 {
        self.streams
            .iter()
            .fold(0, |state, stream| state ^ stream.state())
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], out: &mut Sound) -> Result<(), Broken> {
        let packets = self.split(data)?;
        self.run(out, |n, stream, out| stream.decode(&packets[n], out))
    }

    fn reset(&mut self) {
        for (n, stream) in self.streams.iter_mut().enumerate() {
            *stream = Stream::new(if n < self.coupled { 2 } else { 1 });
        }
    }
}
