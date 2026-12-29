//! Opens the decoders of tracks and decodes whole files of sound.

use std::sync::Arc;

use audio::Sound;
use audio::pcm::Format;

use crate::{Broken, Codec, Content, Movie, Next, Packet, Sample, Track};

/// Opens the decoder of a track of pictures. A packet with a setup of its own
/// needs a new one for the track with that setup.
///
/// # Errors
///
/// Fails when the track has no pictures or its setup is broken.
pub fn open_video(track: &Track) -> Result<Box<dyn video::Decode>, Broken> {
    let broken = |error: video::Broken| Broken(error.0);
    let setup = &track.setup[..];
    Ok(match track.codec {
        Codec::Av1 => Box::new(video::av1::Decoder::new(setup).map_err(broken)?),
        Codec::Vp8 => Box::new(video::vp8::Decoder::new(setup).map_err(broken)?),
        Codec::Vp9 => Box::new(video::vp9::Decoder::new(setup).map_err(broken)?),
        Codec::H264 => Box::new(video::h264::Decoder::new(setup).map_err(broken)?),
        _ => return Err(Broken("The track has no pictures")),
    })
}

/// Opens the decoder of a track of sound. A packet with a setup of its own needs
/// a new one for the track with that setup.
///
/// # Errors
///
/// Fails when the track has no sound or its setup is broken.
pub fn open_audio(track: &Track) -> Result<Box<dyn audio::Decode>, Broken> {
    let broken = |error: audio::Broken| Broken(error.0);
    let Content::Audio { rate, channels } = track.content else {
        return Err(Broken("The track has no sound"));
    };
    let setup = &track.setup[..];
    Ok(match track.codec {
        Codec::Aac => Box::new(audio::aac::Decoder::new(setup).map_err(broken)?),
        Codec::Opus => Box::new(audio::opus::Decoder::new(setup).map_err(broken)?),
        Codec::Vorbis => Box::new(audio::vorbis::Decoder::new(setup).map_err(broken)?),
        Codec::Flac => Box::new(audio::flac::Decoder::new(setup).map_err(broken)?),
        Codec::Mp3 => Box::new(audio::mp3::Decoder::new()),
        Codec::Pcm(sample) => {
            Box::new(audio::pcm::Decoder::new(format(sample), rate, channels).map_err(broken)?)
        }
        _ => return Err(Broken("The track has no sound")),
    })
}

/// Returns how the decoder calls a kind of samples.
fn format(sample: Sample) -> Format {
    match sample {
        Sample::U8 => Format::U8,
        Sample::I16 => Format::I16,
        Sample::I24 => Format::I24,
        Sample::I32 => Format::I32,
        Sample::F32 => Format::F32,
        Sample::F64 => Format::F64,
        Sample::ALaw => Format::ALaw,
        Sample::MuLaw => Format::MuLaw,
    }
}

/// The most samples a sound may have in all its channels.
pub const MOST_SAMPLES: usize = 1 << 28;

/// Decodes the first track of sound of a whole file at its own rate. What the
/// file says is not to be heard at the start and the end is left out, and so are
/// packets that are broken.
///
/// # Errors
///
/// Fails when the file holds no sound that can be played, none of it can be
/// decoded, or it has more than [`MOST_SAMPLES`].
pub fn sound(bytes: impl Into<Arc<[u8]>>) -> Result<Sound, Broken> {
    let movie = Movie::open(bytes)?;
    let is_sound = |track: &&Track| matches!(track.content, Content::Audio { .. });
    let track = movie.tracks().iter().find(is_sound);
    let mut track = track.ok_or(Broken("The file has no sound"))?.clone();
    let mut decoder = open_audio(&track)?;
    let mut place = movie.first();
    let mut out = Sound::default();
    let mut failure = None;
    while let Next::Packet(packet) = movie.next(track.id, &mut place) {
        if let Some(setup) = &packet.setup {
            track.setup = setup.to_vec();
            decoder = open_audio(&track)?;
        }
        if packet.bytes().is_empty() {
            continue;
        }
        let before = out.len();
        if let Err(error) = decoder.decode(packet.bytes(), &mut out) {
            failure = Some(Broken(error.0));
            continue;
        }
        if out.len() * out.channels.len() > MOST_SAMPLES {
            return Err(Broken("The sound is too long"));
        }
        trim(&packet, &track, before, &mut out);
    }
    match failure {
        Some(broken) if out.is_empty() => Err(broken),
        _ => Ok(out),
    }
}

/// Leaves out what a packet says of the sound it gave, which starts at the sample
/// `before`. Packets count in the rate of the track, which decoders may double.
pub fn trim(packet: &Packet, track: &Track, before: usize, out: &mut Sound) {
    let own = u64::from(out.rate);
    let theirs = match track.content {
        Content::Audio { rate, .. } => u64::from(rate.max(1)),
        Content::Video { .. } => return,
    };
    let scaled = |count: u32| (u64::from(count) * own / theirs) as usize;
    let made = out.len() - before;
    let start = match packet.is_hidden {
        true => made,
        false => scaled(packet.cut.0).min(made),
    };
    let end = scaled(packet.cut.1).min(made - start);
    for channel in &mut out.channels {
        channel.truncate(before + made - end);
        channel.drain(before..before + start);
    }
}
