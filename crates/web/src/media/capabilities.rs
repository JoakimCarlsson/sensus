//! `navigator.mediaCapabilities`: what can be played and how well.

use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::mime::Mime;
use crate::web::Web;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use media::{Answer, Kind};

/// The number ISO/IEC 23091-2 gives the transfer of PQ.
const PQ: u32 = 16;

/// Reads the type of a configuration of sound or pictures. Returns nothing if
/// it is not valid.
fn read_type(web: &Web, config: Value, side: &str, is_call: bool) -> Option<Mime> {
    let text = web.string_field(config, "contentType")?;
    let mime = Mime::parse(&text).filter(|_| !text.trim_end().ends_with(';'))?;
    let is_of_side = |start: &str| start == side || (start == "application" && !is_call);
    let (start, _) = mime.essence.split_once('/')?;
    let is_plain = match &mime.parameters[..] {
        [] => true,
        [(name, _)] => name == "codecs",
        _ => false,
    };
    (is_of_side(start) && (is_plain || is_call)).then_some(mime)
}

/// Reports whether calls can send pictures or sound of a type, of which some
/// layers were asked for.
fn is_for_calls(mime: &Mime, layers: Option<&str>) -> bool {
    let is_flat = layers.is_none_or(|layers| matches!(layers, "L1T1" | "L1T2" | "L1T3"));
    match mime.essence.as_str() {
        "video/vp8" | "video/h264" => is_flat,
        "video/vp9" | "video/av1" => true,
        "audio/opus" | "audio/pcmu" | "audio/pcma" | "audio/g722" => true,
        _ => false,
    }
}

/// Returns the transfer a type names, which is that of usual pictures if it can
/// name one and does not.
fn transfer_of(codec: &str) -> Option<u32> {
    let mut parts = codec.split('.');
    let place = match parts.next()? {
        "vp09" => 5,
        "av01" => 6,
        _ => return None,
    };
    let own = parts.nth(place - 1).and_then(|own| own.parse().ok());
    Some(own.unwrap_or(1))
}

/// Reports whether files or sources of a type can be played.
fn is_played(web: &Web, mime: &Mime, config: Value, is_source: bool) -> bool {
    let codec = mime.parameter("codecs").unwrap_or_default();
    let kind = Kind::new(&format!("{}; codecs=\"{codec}\"", mime.essence));
    let is_known = match is_source {
        true => kind.is_source(),
        false => kind.answer() == Answer::Probably,
    };
    if !is_known || codec.contains(',') || matches!(codec, "vp9" | "vp9.0") {
        return false;
    }
    match web.string_field(config, "hdrMetadataType").as_deref() {
        None => true,
        Some("smpteSt2086") => transfer_of(codec).map_or_else(
            || web.string_field(config, "transferFunction").as_deref() == Some("pq"),
            |own| own == PQ,
        ),
        Some(_) => false,
    }
}

/// Answers a question about a configuration.
fn answer(web: &Web, config: Value, is_encoding: bool) -> Result {
    let fail = |message: &str| Err(web.fail(ErrorKind::Type, message));
    let (video, audio) = (web.field(config, "video"), web.field(config, "audio"));
    if video.is_undefined() && audio.is_undefined() {
        return fail(
            "The configuration dictionary has neither |video| nor |audio| specified and needs at \
             least one of them.",
        );
    }
    let purpose = web.string_field(config, "type").unwrap_or_default();
    let is_call = purpose == "webrtc";
    if is_encoding && !is_call {
        return fail(&format!(
            "The provided value '{purpose}' is not a valid enum value of type MediaEncodingType."
        ));
    }
    let keys = web.field(config, "keySystemConfiguration");
    let has_keys = !keys.is_undefined();
    if has_keys && is_call {
        return fail(
            "The keySystemConfiguration object cannot be set for webrtc MediaDecodingType.",
        );
    }
    if has_keys && !web.scope().is_secure.get() {
        let message = "Cannot get keySystemAccess in a non-secure context.";
        return Err(web.fail_dom("SecurityError", message));
    }
    for (own, side) in [(video, "video"), (audio, "audio")] {
        if own.is_undefined() && has_keys && !web.field(keys, side).is_undefined() {
            return fail(&format!(
                "The keySystemConfiguration object contains {side} but the configuration does not."
            ));
        }
    }
    let mut is_supported = !has_keys;
    for (own, side) in [(video, "video"), (audio, "audio")] {
        if own.is_undefined() {
            continue;
        }
        let rate = web.field(own, "framerate").as_number().unwrap_or(1.0);
        let mime = read_type(web, own, side, is_call).filter(|_| rate > 0.0 && rate.is_finite());
        let Some(mime) = mime else {
            return fail(&format!(
                "The {side} configuration dictionary is not valid."
            ));
        };
        let layers = web.string_field(own, "scalabilityMode");
        is_supported &= match is_call {
            true => is_for_calls(&mime, layers.as_deref()),
            false => is_played(web, &mime, own, purpose == "media-source"),
        };
    }
    let is_cheap = is_supported && video.is_undefined();
    let fields = [
        ("powerEfficient", is_cheap.into()),
        ("smooth", is_supported.into()),
        ("supported", is_supported.into()),
        ("keySystemAccess", Value::NULL),
    ];
    let count = if is_encoding { 3 } else { 4 };
    Ok(web.object_with(&fields[..count]).into())
}

/// Returns the `MediaCapabilities` of a navigator.
fn capabilities(web: &Web, this: Obj, _: &[Value]) -> Result {
    web.kept(this, "mediaCapabilities", || {
        Ok(web.new_platform(Interface::named("MediaCapabilities"), ()))
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator WorkerNavigator",
        &[call("mediaCapabilities", capabilities)],
    ),
    (
        "MediaCapabilities",
        &[
            call("decodingInfo", |web, _, args| answer(web, args[0], false)),
            call("encodingInfo", |web, _, args| answer(web, args[0], true)),
        ],
    ),
];
