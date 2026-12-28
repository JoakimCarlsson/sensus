//! Turns plain samples into floats.

use crate::{Broken, Decode, Sound};

/// How samples are stored. Those of several bytes start with the lowest one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Whole numbers of 8 bits, 128 is silence.
    U8,
    /// Whole numbers of 16 bits.
    I16,
    /// Whole numbers of 24 bits.
    I24,
    /// Whole numbers of 32 bits.
    I32,
    /// Floats of 32 bits.
    F32,
    /// Floats of 64 bits.
    F64,
    /// Logarithms of 8 bits as European telephones use them.
    ALaw,
    /// Logarithms of 8 bits as American telephones use them.
    MuLaw,
}

impl Format {
    /// Returns how many bytes a sample has.
    pub fn size(self) -> usize {
        match self {
            Format::U8 | Format::ALaw | Format::MuLaw => 1,
            Format::I16 => 2,
            Format::I24 => 3,
            Format::I32 | Format::F32 => 4,
            Format::F64 => 8,
        }
    }
}

/// Gets `out` ready for more sound with this rate and number of channels.
///
/// # Errors
///
/// Fails when it already holds sound of another kind.
pub(crate) fn prepare(out: &mut Sound, rate: u32, channels: usize) -> Result<(), Broken> {
    if out.is_empty() {
        out.rate = rate;
        out.channels.resize_with(channels, Vec::new);
    } else if out.rate != rate || out.channels.len() != channels {
        return Err(Broken("sound of another rate or number of channels"));
    }
    Ok(())
}

/// Brings up to eight channels from the order of Vorbis, which Opus shares, to
/// the one of WAVE files.
pub(crate) fn arrange<T: Copy>(channels: &mut [T]) {
    let order: &[usize] = match channels.len() {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 5, 3, 4],
        7 => &[0, 2, 1, 6, 5, 3, 4],
        8 => &[0, 2, 1, 7, 5, 6, 3, 4],
        _ => return,
    };
    let old: Vec<T> = channels.to_vec();
    for (channel, &from) in channels.iter_mut().zip(order) {
        *channel = old[from];
    }
}

/// Decodes a sample of the A-law, G.711.
fn a_law(byte: u8) -> f32 {
    let bits = byte ^ 0x55;
    let steps = i32::from(bits & 15) * 2 + 1;
    let size = match i32::from(bits >> 4 & 7) {
        0 => steps << 3,
        shift => (steps + 32) << (shift + 2),
    };
    let size = size as f32 / 32768.0;
    if bits & 0x80 != 0 { size } else { -size }
}

/// Decodes a sample of the mu-law, G.711.
fn mu_law(byte: u8) -> f32 {
    let bits = !byte;
    let size = (((i32::from(bits & 15) << 3) + 132) << (bits >> 4 & 7)) - 132;
    let size = size as f32 / 32768.0;
    if bits & 0x80 != 0 { -size } else { size }
}

/// Decodes the packets of one track, which hold the samples of all channels in
/// turns.
#[derive(Clone, Debug)]
pub struct Decoder {
    /// How samples are stored.
    format: Format,
    /// The samples in a second.
    rate: u32,
    /// How many channels there are.
    channels: usize,
}

impl Decoder {
    /// Starts to decode a track.
    ///
    /// # Errors
    ///
    /// Fails when there are no channels or the rate is zero.
    pub fn new(format: Format, rate: u32, channels: u16) -> Result<Self, Broken> {
        if channels == 0 || rate == 0 {
            return Err(Broken("samples without channels or rate"));
        }
        Ok(Decoder {
            format,
            rate,
            channels: channels.into(),
        })
    }

    /// Adds samples of `N` bytes each to `out`.
    fn add<const N: usize>(&self, data: &[u8], out: &mut Sound, read: impl Fn([u8; N]) -> f32) {
        let (samples, _) = data.as_chunks::<N>();
        let samples = &samples[..samples.len() / self.channels * self.channels];
        for (n, channel) in out.channels.iter_mut().enumerate() {
            let samples = samples.iter().skip(n).step_by(self.channels);
            channel.extend(samples.map(|&bytes| read(bytes)));
        }
    }
}

/// Leaves out what is not a number.
fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], out: &mut Sound) -> Result<(), Broken> {
        prepare(out, self.rate, self.channels)?;
        match self.format {
            Format::U8 => self.add(data, out, |[byte]| (f32::from(byte) - 128.0) / 128.0),
            Format::I16 => self.add(data, out, |bytes| {
                f32::from(i16::from_le_bytes(bytes)) / 32768.0
            }),
            Format::I24 => self.add(data, out, |[a, b, c]| {
                (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0
            }),
            Format::I32 => self.add(data, out, |bytes| {
                i32::from_le_bytes(bytes) as f32 / 2_147_483_648.0
            }),
            Format::F32 => self.add(data, out, |bytes| finite(f32::from_le_bytes(bytes))),
            Format::F64 => self.add(data, out, |bytes| finite(f64::from_le_bytes(bytes) as f32)),
            Format::ALaw => self.add(data, out, |[byte]| a_law(byte)),
            Format::MuLaw => self.add(data, out, |[byte]| mu_law(byte)),
        }
        Ok(())
    }

    fn reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes one packet of two channels.
    fn decode(format: Format, data: &[u8]) -> Vec<Vec<f32>> {
        let mut out = Sound::default();
        let mut decoder = Decoder::new(format, 8000, 2).unwrap();
        decoder.decode(data, &mut out).unwrap();
        assert_eq!(out.rate, 8000);
        out.channels
    }

    /// Every format gives the values it stands for, and drops cut off samples.
    #[test]
    fn formats() {
        let two = |a: f32, b: f32| vec![vec![a], vec![b]];
        assert_eq!(decode(Format::U8, &[0, 192, 7]), two(-1.0, 0.5));
        assert_eq!(decode(Format::I16, &[0, 0x80, 0, 0x40]), two(-1.0, 0.5));
        assert_eq!(
            decode(Format::I24, &[0, 0, 0x80, 0, 0, 0x40]),
            two(-1.0, 0.5)
        );
        assert_eq!(
            decode(Format::I32, &[0, 0, 0, 0x80, 0, 0, 0, 0x40, 1]),
            two(-1.0, 0.5)
        );
        let floats: Vec<u8> = [0.25f32, f32::NAN]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        assert_eq!(decode(Format::F32, &floats), two(0.25, 0.0));
        let doubles: Vec<u8> = [0.25f64, -2.0]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        assert_eq!(decode(Format::F64, &doubles), two(0.25, -2.0));
        let step = 1.0 / 32768.0;
        assert_eq!(
            decode(Format::ALaw, &[0xd5, 0x2a]),
            two(8.0 * step, -32256.0 * step)
        );
        assert_eq!(
            decode(Format::MuLaw, &[0xff, 0x00]),
            two(0.0, -32124.0 * step)
        );
    }

    /// Sound of another kind is not mixed in.
    #[test]
    fn keeps_kinds_apart() {
        let mut out = Sound::default();
        let mut decoder = Decoder::new(Format::U8, 8000, 1).unwrap();
        decoder.decode(&[1, 2], &mut out).unwrap();
        let mut other = Decoder::new(Format::U8, 9000, 1).unwrap();
        assert!(other.decode(&[1, 2], &mut out).is_err());
        assert_eq!(out.len(), 2);
    }
}
