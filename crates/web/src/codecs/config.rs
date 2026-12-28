//! What programs tell decoders about the data they are going to give them.

use super::color::ColorSpace;
use super::frame::Turn;
use super::layout::check_size;
use super::{Memory, fail_type};
use crate::web::Web;
use js::object::Obj;
use js::value::{Result, Value};
use media::Codec;

/// Says that a codec is not known.
pub const UNKNOWN: &str = "Unknown or ambiguous codec name.";
/// Says that something else about the data is not supported.
pub const UNSUPPORTED: &str =
    "Unsupported configuration. Check isConfigSupported() prior to calling configure().";

/// How compressed pictures or sound are to be decoded.
#[derive(Clone, Debug)]
pub struct Config {
    /// The codec, if it is one that is decoded.
    pub codec: Option<Codec>,
    /// What the codec has to know before.
    pub setup: Vec<u8>,
    /// Why it is not supported, if it is not.
    pub refusal: Option<&'static str>,
    /// What is special to pictures or sound.
    pub side: Side,
}

/// What is special to pictures or sound.
#[derive(Clone, Debug)]
pub enum Side {
    /// Pictures.
    Video {
        /// The shape they are shown in, as a width and height.
        aspect: Option<(u32, u32)>,
        /// What their numbers mean, if all of that was told.
        color: Option<ColorSpace>,
        /// How they are turned.
        turn: Turn,
    },
    /// Sound.
    Audio {
        /// Samples in a second.
        rate: u32,
        /// How many channels there are.
        channels: u32,
    },
}

/// Reads two numbers that must be given together and are not zero.
///
/// # Errors
///
/// Fails if only one is given, or one is zero, for which `what` names them.
fn read_pair(web: &Web, config: Value, names: [&str; 2], what: &str) -> Result<Option<(u32, u32)>> {
    let [first, second] =
        names.map(|name| web.field(config, name).as_number().map(|own| own as u32));
    let message = match (first, second) {
        (None, None) => return Ok(None),
        (Some(first), Some(second)) if first > 0 && second > 0 => {
            return Ok(Some((first, second)));
        }
        (Some(first), Some(second)) => format!("Invalid {what} ({first}, {second})."),
        (given, _) => {
            let (own, other) = if given.is_some() { (0, 1) } else { (1, 0) };
            format!(
                "Invalid config, {} specified without {}.",
                names[own], names[other]
            )
        }
    };
    Err(fail_type(web, &message))
}

/// Reads the name of the codec.
///
/// # Errors
///
/// Fails if it is empty.
fn read_name(web: &Web, config: Value) -> Result<String> {
    let name = web.string_field(config, "codec").unwrap_or_default();
    match name.trim().is_empty() {
        true => Err(fail_type(web, "Invalid codec; codec is required.")),
        false => Ok(name),
    }
}

/// Reads what the codec has to know before, if it is given.
///
/// # Errors
///
/// Fails if its memory was given away.
fn read_setup(web: &Web, config: Value) -> Result<Option<Vec<u8>>> {
    let given = web.field(config, "description");
    if given.is_undefined() {
        return Ok(None);
    }
    let memory = Memory::of(web, given, "Invalid config, description")?;
    Ok(Some(memory.to_vec()))
}

/// Finds the codec a name stands for that says all that is needed.
fn find(name: &str) -> Option<Codec> {
    match name {
        "ulaw" => Some(Codec::Pcm(media::Sample::MuLaw)),
        "alaw" => Some(Codec::Pcm(media::Sample::ALaw)),
        "pcm-u8" => Some(Codec::Pcm(media::Sample::U8)),
        "pcm-s16" => Some(Codec::Pcm(media::Sample::I16)),
        "pcm-s24" => Some(Codec::Pcm(media::Sample::I24)),
        "pcm-s32" => Some(Codec::Pcm(media::Sample::I32)),
        "pcm-f32" => Some(Codec::Pcm(media::Sample::F32)),
        _ => media::codec_of(name),
    }
}

/// Reads a `VideoDecoderConfig`.
///
/// # Errors
///
/// Fails if it is not valid.
pub fn read_video(web: &Web, config: Value) -> Result<Config> {
    let name = read_name(web, config)?;
    let setup = read_setup(web, config)?.unwrap_or_default();
    let size = ["codedWidth", "codedHeight"];
    let size = read_pair(web, config, size, "coded size")?;
    let aspect = ["displayAspectWidth", "displayAspectHeight"];
    let aspect = read_pair(web, config, aspect, "display aspect")?;
    let codec =
        find(&name).filter(|own| matches!(own, Codec::Av1 | Codec::Vp8 | Codec::Vp9 | Codec::H264));
    let wants_card =
        web.string_field(config, "hardwareAcceleration").as_deref() == Some("prefer-hardware");
    let is_broken = codec == Some(Codec::H264) && video::h264::Decoder::new(&setup).is_err();
    let is_large = size.is_some_and(|(width, height)| check_size(width, height).is_err());
    let color = web.field(config, "colorSpace");
    Ok(Config {
        codec,
        setup,
        refusal: match codec {
            None => Some(UNKNOWN),
            _ if wants_card || is_broken || is_large => Some(UNSUPPORTED),
            _ => None,
        },
        side: Side::Video {
            aspect,
            color: match color.is_undefined() {
                true => ColorSpace::named(&name),
                false => ColorSpace::read(web, color).whole(),
            },
            turn: Turn::read(web, config),
        },
    })
}

/// Reads an `AudioDecoderConfig`.
///
/// # Errors
///
/// Fails if it is not valid.
pub fn read_audio(web: &Web, config: Value) -> Result<Config> {
    let number = |name: &str| web.field(config, name).as_number().unwrap_or(0.0) as u32;
    let name = read_name(web, config)?;
    let (rate, channels) = (number("sampleRate"), number("numberOfChannels"));
    if rate == 0 {
        let message = "Invalid sample rate; sample rate must be non-zero, received 0.";
        return Err(fail_type(web, message));
    }
    if channels == 0 {
        let message = "Invalid channel count; channel count must be non-zero, received 0.";
        return Err(fail_type(web, message));
    }
    let setup = read_setup(web, config)?;
    let is_picture =
        |own: &Codec| matches!(own, Codec::Av1 | Codec::Vp8 | Codec::Vp9 | Codec::H264);
    let codec = find(&name).filter(|own| !is_picture(own));
    if setup.is_none() {
        if matches!(codec, Some(Codec::Flac | Codec::Vorbis)) {
            let message = "Invalid config; description is required.";
            return Err(fail_type(web, message));
        }
        if codec == Some(Codec::Opus) && channels > 2 {
            let message = "Invalid config; description is required for multi-channel Opus.";
            return Err(fail_type(web, message));
        }
    }
    Ok(Config {
        codec,
        setup: setup.unwrap_or_default(),
        refusal: match codec {
            None => Some(UNKNOWN),
            _ if channels > 32 => Some(UNSUPPORTED),
            _ => None,
        },
        side: Side::Audio { rate, channels },
    })
}

/// The members of configurations that are told back if they are given.
const KNOWN: [&str; 13] = [
    "codec",
    "codedHeight",
    "codedWidth",
    "colorSpace",
    "description",
    "displayAspectHeight",
    "displayAspectWidth",
    "flip",
    "hardwareAcceleration",
    "numberOfChannels",
    "optimizeForLatency",
    "rotation",
    "sampleRate",
];

/// Makes the answer to whether a configuration is supported, with a copy of it.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn answer(web: &Web, given: Value, config: &Config) -> Result<Obj> {
    let mut fields = Vec::new();
    for name in KNOWN {
        let own = web.field(given, name);
        let is_sound = matches!(config.side, Side::Audio { .. });
        let is_unsaid = match name {
            "optimizeForLatency" => own == Value::FALSE,
            "description" => is_sound && config.setup.is_empty(),
            _ => false,
        };
        if own.is_undefined() || is_unsaid {
            continue;
        }
        let own = match name {
            "colorSpace" => ColorSpace::read(web, own).to_plain(web).into(),
            "description" => web.new_bytes(&config.setup)?,
            _ => own,
        };
        fields.push((name, own));
    }
    let copy = web.object_with(&fields);
    Ok(web.object_with(&[
        ("config", copy.into()),
        ("supported", config.refusal.is_none().into()),
    ]))
}
