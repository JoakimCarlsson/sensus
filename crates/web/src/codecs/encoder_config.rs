//! What programs tell a `VideoEncoder` about what they want to get.

use super::fail_type;
use crate::web::Web;
use js::object::Obj;
use js::value::{Result, Value};
use video::Layout;
use video::encode::{Kind, Rate, Settings};

/// The most bits a second an encoder is asked for.
const MOST_RATE: u64 = 10_000_000_000;
/// The most pixels of a picture an encoder is made for, since it cannot say that
/// there is no memory.
const MOST_PIXELS: u64 = 1 << 26;

/// The name and message of an error.
pub type Refusal = (&'static str, String);

/// How pictures are to be encoded.
#[derive(Clone, Debug)]
pub struct Setup {
    /// The format.
    pub kind: Kind,
    /// What the encoder is told.
    pub settings: Settings,
    /// How many colour samples pictures have.
    pub layout: Layout,
    /// The name of the codec as the program gave it.
    pub codec: String,
    /// The size pictures are to be shown at, if the program says one.
    pub display: Option<(u32, u32)>,
    /// Whether H.264 is to have start codes and no description.
    pub is_annexb: bool,
    /// Whether the layer of time of each picture is to be told.
    pub has_layers: bool,
}

/// What a codec name stands for.
enum Named {
    /// A format that is encoded, with profile, level, depth and layout.
    Known(Kind, u8, u8, u8, Layout),
    /// A format with something that cannot be encoded, which is said.
    Refused(Kind, &'static str),
    /// A real format nothing encodes.
    Other,
    /// Not a codec.
    Unknown,
}

/// Reads a number that has a length, in a base.
fn digits(text: &str, length: usize, base: u32) -> Option<u32> {
    let is_right = text.len() == length && text.chars().all(|own| own.is_digit(base));
    is_right
        .then(|| u32::from_str_radix(text, base).ok())
        .flatten()
}

/// Reads what follows `vp09.`.
fn read_vp9(rest: &str) -> Option<Named> {
    let parts: Vec<&str> = rest.split('.').collect();
    if !(3..=8).contains(&parts.len()) {
        return None;
    }
    let numbers: Option<Vec<u32>> = parts.iter().map(|own| digits(own, 2, 10)).collect();
    let numbers = numbers?;
    let (profile, level, depth) = (numbers[0], numbers[1], numbers[2]);
    let levels = [10, 11, 20, 21, 30, 31, 40, 41, 50, 51, 52, 60, 61, 62];
    let is_right = profile <= 3
        && levels.contains(&level)
        && [8, 10, 12].contains(&depth)
        && numbers.get(3).is_none_or(|own| *own <= 3)
        && numbers.get(7).is_none_or(|own| *own <= 1);
    if !is_right {
        return None;
    }
    let is_full = profile % 2 == 1;
    let message = if profile < 2 && depth != 8 {
        "Unsupported configuration parameters. (Only 8-bit depth is supported with VP9 profiles 0 \
         and 1.)"
    } else if profile >= 2 && depth != 10 {
        "Unsupported configuration parameters. (Only 10-bit depth is supported with VP9 profiles 2 \
         and 3.)"
    } else if is_full && numbers.get(3) != Some(&3) {
        "Unsupported configuration parameters. (Only 4:4:4 subsampling is supported with VP9 \
         profiles 1 and 3.)"
    } else {
        let layout = if is_full { Layout::Full } else { Layout::Half };
        let (profile, level, depth) = (profile as u8, level as u8, depth as u8);
        return Some(Named::Known(Kind::Vp9, profile, level, depth, layout));
    };
    Some(Named::Refused(Kind::Vp9, message))
}

/// Reads what follows `av01.`.
fn read_av1(rest: &str) -> Option<Named> {
    let parts: Vec<&str> = rest.split('.').collect();
    if !(3..=9).contains(&parts.len()) {
        return None;
    }
    let profile = digits(parts[0], 1, 10).filter(|own| *own <= 2)?;
    let level = parts[1].strip_suffix(['M', 'H'])?;
    let level = digits(level, 2, 10).filter(|own| *own <= 31)?;
    let depth = digits(parts[2], 2, 10).filter(|own| [8, 10, 12].contains(own))?;
    let lengths = [1, 3, 2, 2, 2, 1];
    let mut rest = parts[3..].iter().zip(lengths);
    if !rest.all(|(own, length)| digits(own, length, 10).is_some()) {
        return None;
    }
    Some(if profile == 2 {
        let message = "Unsupported codec profile. (Professional profile is unsupported.)";
        Named::Refused(Kind::Av1, message)
    } else if depth > 8 {
        let message = "Unsupported configuration parameters. (Only 8-bit depth is supported for \
                       AV1 encoding.)";
        Named::Refused(Kind::Av1, message)
    } else {
        let layout = if profile == 1 {
            Layout::Full
        } else {
            Layout::Half
        };
        Named::Known(Kind::Av1, profile as u8, level as u8, depth as u8, layout)
    })
}

/// Reads what follows `avc1.` or `avc3.`.
fn read_avc(rest: &str) -> Option<Named> {
    let number = digits(rest, 6, 16)?;
    let (profile, level) = ((number >> 16) as u8, number as u8);
    let levels = [
        10, 11, 12, 13, 20, 21, 22, 30, 31, 32, 40, 41, 42, 50, 51, 52, 60, 61, 62,
    ];
    if !levels.contains(&level) {
        return None;
    }
    let refused = |message| Some(Named::Refused(Kind::H264, message));
    let profile = match profile {
        66 | 77 | 100 => profile,
        88 => 66,
        110 => return refused("Unsupported codec profile. (Unsupported profile: h264 high 10)"),
        122 => return refused("Unsupported codec profile. (Unsupported profile: h264 high 4:2:2)"),
        244 => {
            return refused(
                "Unsupported codec profile. (Unsupported profile: h264 high 4:4:4 predictive)",
            );
        }
        _ => return None,
    };
    Some(Named::Known(Kind::H264, profile, level, 8, Layout::Half))
}

/// Finds what a codec name stands for.
fn named(name: &str) -> Named {
    let found = match name.split_once('.') {
        None if name == "vp8" => Some(Named::Known(Kind::Vp8, 0, 0, 8, Layout::Half)),
        Some(("vp09", rest)) => read_vp9(rest),
        Some(("av01", rest)) => read_av1(rest),
        Some(("avc1" | "avc3", rest)) => read_avc(rest),
        Some(("hvc1" | "hev1", rest)) => {
            let parts: Vec<&str> = rest.split('.').collect();
            let is_right = parts.len() >= 3
                && parts[0]
                    .trim_start_matches(['A', 'B', 'C'])
                    .parse::<u8>()
                    .is_ok_and(|own| own < 32)
                && u32::from_str_radix(parts[1], 16).is_ok()
                && parts[2].starts_with(['L', 'H']);
            is_right.then_some(Named::Other)
        }
        _ => None,
    };
    found.unwrap_or(Named::Unknown)
}

/// Returns the most blocks of 16 by 16 pixels a level of H.264 allows.
fn most_blocks(level: u8) -> u64 {
    match level {
        10 => 99,
        11..=20 => 396,
        21 => 792,
        22 | 30 => 1620,
        31 => 3600,
        32 => 5120,
        40 | 41 => 8192,
        42 => 8704,
        50 => 22080,
        51 | 52 => 36864,
        _ => 139_264,
    }
}

/// Returns why pictures of a size cannot be H.264 of a level.
fn check_avc(width: u32, height: u32, level: u8) -> Option<String> {
    if width % 2 == 1 || height % 2 == 1 {
        return Some("H264 only supports even sized frames.".to_owned());
    }
    let side = |own: u32| u64::from(own.div_ceil(16) * 16);
    let (wide, high) = (side(width), side(height));
    let most = most_blocks(level) * 256;
    (wide * high > most).then(|| {
        format!(
            "The provided resolution ({width}x{height}) has a coded area ({wide}*{high}={}) which \
             exceeds the maximum coded area ({most}) supported by the AVC level ({}.{}) indicated \
             by the codec string (0x{level:02X}). You must either specify a lower resolution or \
             higher AVC level.",
            wide * high,
            level / 10,
            level % 10,
        )
    })
}

/// Returns the bits a second Chrome takes if a program says nothing: two million
/// for 1280 by 720 pixels at 30 pictures a second, and in proportion.
fn usual_rate(width: u32, height: u32, frames: f64) -> u64 {
    let frames = (frames as u64).clamp(1, 300);
    let area = (u64::from(width) * u64::from(height)).clamp(1, 64_000_000);
    (2_000_000 * frames * area / (1280 * 720 * 30)).max(10_000)
}

/// Reads a `VideoEncoderConfig`. Returns how pictures are to be encoded, or why
/// that is not supported.
///
/// # Errors
///
/// Fails if it is not valid.
pub fn read(web: &Web, config: Value) -> Result<std::result::Result<Setup, Refusal>> {
    let number = |name: &str| web.field(config, name).as_number();
    let text = |name: &str| web.string_field(config, name);
    let codec = text("codec").unwrap_or_default();
    if codec.is_empty() {
        return Err(fail_type(web, "Invalid codec; codec is required."));
    }
    let side = |name: &str| number(name).map(|own| own as u32);
    let (width, height) = (side("width").unwrap_or(0), side("height").unwrap_or(0));
    if width == 0 || height == 0 {
        let message = "Invalid size; height and width must be greater than zero.";
        return Err(fail_type(web, message));
    }
    let display = match (side("displayWidth"), side("displayHeight")) {
        (None, None) => None,
        (Some(0), Some(_)) | (Some(_), Some(0)) => {
            let message = "Invalid display size; height and width must be greater than zero.";
            return Err(fail_type(web, message));
        }
        (Some(width), Some(height)) => Some((width, height)),
        _ => {
            let message = "Invalid display size; both height and width must be set together.";
            return Err(fail_type(web, message));
        }
    };
    let bitrate = number("bitrate").map(|own| own as u64);
    if bitrate == Some(0) {
        return Err(fail_type(web, "Bitrate must be greater than zero."));
    }
    let refused = |name: &'static str, message: String| Ok(Err((name, message)));
    let unsupported = |message: String| refused("NotSupportedError", message);
    if text("alpha").as_deref() == Some("keep") {
        return unsupported("Alpha encoding is not currently supported.".to_owned());
    }
    let frames = number("framerate");
    if let Some(frames) = frames.filter(|own| !(0.0001..=1e9).contains(own)) {
        return unsupported(format!(
            "Unsupported framerate; expected range from 0.000100 to 1000000000.000000, received \
             {frames:.6}."
        ));
    }
    for (name, own) in [("width", width), ("height", height)] {
        if own > 32767 {
            return unsupported(format!(
                "Invalid {name}; expected range from 1 to 32767, received {own}."
            ));
        }
    }
    let area = u64::from(width) * u64::from(height);
    if area > 536_870_911 {
        return unsupported(format!(
            "Invalid resolution; expected range from 1 to 536870911, received {area} ({width} * \
             {height})."
        ));
    }
    let mode = text("scalabilityMode");
    let layers = match mode.as_deref() {
        None | Some("L1T1") => 1,
        Some("L1T2") => 2,
        Some("L1T3") => 3,
        Some(other) => return unsupported(format!("Unsupported scalabilityMode: {other}")),
    };
    let found = named(&codec);
    let kind = match found {
        Named::Known(kind, ..) | Named::Refused(kind, _) => Some(kind),
        _ => None,
    };
    if kind == Some(Kind::H264) {
        let level = u8::from_str_radix(codec.get(9..).unwrap_or_default(), 16).unwrap_or(0);
        if let Some(message) = check_avc(width, height, level) {
            return unsupported(message);
        }
    }
    if matches!(found, Named::Unknown) {
        return unsupported("Unsupported codec type.".to_owned());
    }
    let failed = |message: &str| refused("OperationError", message.to_owned());
    if text("hardwareAcceleration").as_deref() == Some("prefer-hardware") {
        return failed("Encoder creation error.");
    }
    let (kind, profile, level, depth, layout) = match found {
        Named::Known(kind, profile, level, depth, layout) => (kind, profile, level, depth, layout),
        Named::Refused(_, message) => return failed(message),
        _ => return failed("Encoder creation error."),
    };
    let rate = bitrate
        .unwrap_or_else(|| usual_rate(width, height, frames.unwrap_or(30.0)))
        .min(MOST_RATE);
    let rate = match text("bitrateMode").as_deref() {
        Some("quantizer") if kind == Kind::Vp8 => {
            return failed(
                "Unsupported configuration parameters. (VP8 doesn't support per-frame quantizer)",
            );
        }
        Some("quantizer") if kind == Kind::H264 => {
            return failed("Unsupported configuration parameters. (Unsupported bitrate mode)");
        }
        Some("quantizer") => Rate::Quantizer,
        Some("constant") => Rate::Even(rate),
        _ => Rate::Varied(rate),
    };
    if area > MOST_PIXELS {
        return failed("Encoder initialization error.");
    }
    let avc = web.field(config, "avc");
    Ok(Ok(Setup {
        kind,
        settings: Settings {
            width,
            height,
            frames: frames.unwrap_or(0.0),
            rate,
            profile,
            level,
            depth,
            layers,
            is_live: text("latencyMode").as_deref() == Some("realtime"),
        },
        layout,
        codec,
        display,
        is_annexb: web.string_field(avc, "format").as_deref() == Some("annexb"),
        has_layers: mode.is_some(),
    }))
}

/// The members of configurations that are told back, with what they are if
/// nothing is given.
const KNOWN: [(&str, Option<&str>); 14] = [
    ("alpha", Some("discard")),
    ("avc", None),
    ("bitrate", None),
    ("bitrateMode", Some("variable")),
    ("codec", None),
    ("contentHint", Some("")),
    ("displayHeight", None),
    ("displayWidth", None),
    ("framerate", None),
    ("hardwareAcceleration", Some("no-preference")),
    ("height", None),
    ("latencyMode", Some("quality")),
    ("scalabilityMode", None),
    ("width", None),
];

/// Makes the answer to whether a configuration is supported, with a copy of it.
pub fn answer(web: &Web, given: Value, is_supported: bool) -> Obj {
    let mut fields = Vec::new();
    for (name, usual) in KNOWN {
        let own = web.field(given, name);
        let own = match (name, own.is_undefined()) {
            (_, true) => match usual {
                Some(usual) => web.text(usual),
                None => continue,
            },
            ("avc", false) => {
                let format = web.string_field(own, "format");
                let format = web.text(format.as_deref().unwrap_or("avc"));
                web.object_with(&[("format", format)]).into()
            }
            _ => own,
        };
        fields.push((name, own));
    }
    let copy = web.object_with(&fields);
    web.object_with(&[("config", copy.into()), ("supported", is_supported.into())])
}
