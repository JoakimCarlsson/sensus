//! `navigator.mediaDevices`: there is no camera and no microphone, and all sound
//! goes to the one output the system calls its default.

use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;

/// The constraints programs may name, as Chrome lists them.
const SUPPORTED: [&str; 36] = [
    "aspectRatio",
    "autoGainControl",
    "brightness",
    "channelCount",
    "colorTemperature",
    "contrast",
    "deviceId",
    "displaySurface",
    "echoCancellation",
    "exposureCompensation",
    "exposureMode",
    "exposureTime",
    "facingMode",
    "focusDistance",
    "focusMode",
    "frameRate",
    "groupId",
    "height",
    "iso",
    "latency",
    "noiseSuppression",
    "pan",
    "pointsOfInterest",
    "resizeMode",
    "restrictOwnAudio",
    "sampleRate",
    "sampleSize",
    "saturation",
    "sharpness",
    "suppressLocalAudioPlayback",
    "tilt",
    "torch",
    "voiceIsolation",
    "whiteBalanceMode",
    "width",
    "zoom",
];

/// The data of a `MediaDevices`: the window it belongs to.
struct Devices(Obj);

unsafe impl Trace for Devices {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Reports whether the window of a `MediaDevices` is gone.
fn is_detached(web: &Web, this: &Obj) -> bool {
    let own = data::<Devices>(this).expect("the interface was checked");
    web.is_gone(own.0)
}

/// Lists the devices: the output, whose name programs may not know.
fn enumerate(web: &Web, this: Obj, _: &[Value]) -> Result {
    if is_detached(web, &this) {
        return Err(web.fail_dom("NotSupportedError", "Current frame is detached."));
    }
    let output = web.new_platform(Interface::named("MediaDeviceInfo"), ());
    Ok(web.new_array(&[output.into()]).into())
}

/// Reports whether constraints ask for sound or pictures.
fn asks_for(web: &Web, wanted: Value, side: &str) -> bool {
    let own = web.field(wanted, side);
    own == Value::TRUE || own.is_object()
}

/// Does what `getUserMedia` of `navigator.mediaDevices` does.
fn get_user_media(web: &Web, this: Obj, args: &[Value]) -> Result {
    if is_detached(web, &this) {
        let message = "No media device client available; is this a detached window?";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if !asks_for(web, args[0], "audio") && !asks_for(web, args[0], "video") {
        let message = "At least one of audio and video must be requested";
        return Err(web.fail(ErrorKind::Type, message));
    }
    Err(web.fail_dom("NotFoundError", "Requested device not found"))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator",
        &[call("mediaDevices", |web, this, _| {
            web.kept(this, "mediaDevices", || {
                let made = Devices(web.realm().global);
                Ok(web.new_platform(Interface::named("MediaDevices"), made))
            })
        })],
    ),
    (
        "MediaDevices",
        &[
            call("enumerateDevices", enumerate),
            call("getSupportedConstraints", |web, _, _| {
                let all = SUPPORTED.map(|name| (name, Value::TRUE));
                Ok(web.object_with(&all).into())
            }),
            call("getUserMedia", get_user_media),
        ],
    ),
    (
        "MediaDeviceInfo",
        &[
            call("deviceId", |web, _, _| Ok(web.text(""))),
            call("kind", |web, _, _| Ok(web.text("audiooutput"))),
            call("label", |web, _, _| Ok(web.text(""))),
            call("groupId", |web, _, _| Ok(web.text(""))),
            call("toJSON", |web, _, _| {
                let made = web.object_with(&[
                    ("deviceId", web.text("")),
                    ("kind", web.text("audiooutput")),
                    ("label", web.text("")),
                    ("groupId", web.text("")),
                ]);
                Ok(made.into())
            }),
        ],
    ),
    (
        "InputDeviceInfo",
        &[call("getCapabilities", |web, _, _| {
            Ok(web.new_object().into())
        })],
    ),
];
