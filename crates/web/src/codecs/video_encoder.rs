//! `VideoEncoder`.

use super::encoder_config::{self, Setup};
pub use super::encoder_engine::Output;
use super::encoder_engine::{Described, Encoding, Work};
use super::fail_type;
use super::frame::FrameData;
use super::line::{self, Line, Member, News, State, of};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::Cell;
use video::encode::{Kind, Order, encoder};

/// The data of a `VideoEncoder`.
pub struct VideoEncoder {
    /// What it shares with other codecs.
    line: Line<Work>,
    /// The format it was configured for.
    kind: Cell<Option<Kind>>,
    /// How the pictures since it was configured are turned.
    turn: Cell<Option<(u32, bool)>>,
}

unsafe impl Trace for VideoEncoder {
    fn trace(&self, marker: &mut Marker) {
        self.line.trace(marker);
    }
}

impl Member for VideoEncoder {
    type Job = Encoding;

    fn line(&self) -> &Line<Work> {
        &self.line
    }

    fn job() -> Encoding {
        Encoding::default()
    }

    fn take(&self, web: &Web, news: News) {
        let News::Chunk(made) = news else {
            return;
        };
        let mut fields = Vec::new();
        if let Some(described) = &made.described {
            match config_of(web, described) {
                Ok(config) => fields.push(("decoderConfig", config.into())),
                Err(_) => {
                    web.take_exception();
                }
            }
        }
        if let Some(layer) = made.layer {
            let svc = web.object_with(&[("temporalLayerId", u32::from(layer).into())]);
            fields.push(("svc", svc.into()));
        }
        let chunk = made.chunk.to_object(web);
        let metadata = web.object_with(&fields);
        let list = [chunk.into(), metadata.into()];
        web.invoke(self.line.output, Value::UNDEFINED, &list);
    }
}

/// Makes the configuration a decoder of the pictures is given.
///
/// # Errors
///
/// Fails when there is not enough memory.
fn config_of(web: &Web, described: &Described) -> Result<Obj> {
    let mut fields = vec![
        ("codec", web.text(&described.codec)),
        ("codedHeight", described.size.1.into()),
        ("codedWidth", described.size.0.into()),
        ("colorSpace", described.color.to_plain(web).into()),
    ];
    if let Some(setup) = &described.setup {
        fields.push(("description", web.new_bytes(setup)?));
    }
    if let Some((width, height)) = described.display {
        fields.push(("displayAspectHeight", height.into()));
        fields.push(("displayAspectWidth", width.into()));
    }
    fields.push(("flip", described.is_flipped.into()));
    fields.push(("hardwareAcceleration", web.text("no-preference")));
    fields.push(("rotation", described.rotation.into()));
    Ok(web.object_with(&fields))
}

/// Makes a `VideoEncoder` for a program.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let made = VideoEncoder {
        line: Line::new(web, args[0]),
        kind: Cell::new(None),
        turn: Cell::new(None),
    };
    let interface = Interface::named("VideoEncoder");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Tells an encoder what is wanted of it.
fn configure(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = of::<VideoEncoder>(&this);
    let setup = encoder_config::read(web, args[0])?;
    own.line.check(web, "configure", false)?;
    own.line.state.set(State::Configured);
    own.kind
        .set(setup.as_ref().ok().map(|own: &Setup| own.kind));
    own.turn.set(None);
    line::send::<VideoEncoder>(web, this, Work::Setup(Box::new(setup)));
    Ok(Value::UNDEFINED)
}

/// Gives an encoder a picture.
fn encode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = of::<VideoEncoder>(&this);
    own.line.check(web, "encode", true)?;
    let object = args[0].as_object().expect("it was converted");
    let frame = data::<FrameData>(&object).expect("it was converted");
    let Some(shot) = frame.shot() else {
        return Err(fail_type(web, "Cannot encode closed input."));
    };
    let turn = shot.turn();
    if own.turn.get().is_some_and(|own| own != turn) {
        let message = "Encoding frames with different orientations is not allowed. You must \
                       either reorient the frames or reconfigure the encoder.";
        return Err(web.fail_dom("DataError", message));
    }
    own.turn.set(Some(turn));
    let options = args.get(1).copied().unwrap_or(Value::UNDEFINED);
    let member = own.kind.get().and_then(|kind| match kind {
        Kind::Vp9 => Some(("vp9", 63)),
        Kind::Av1 => Some(("av1", 63)),
        Kind::H264 => Some(("avc", 51)),
        Kind::Vp8 => None,
    });
    let quantizer = member.and_then(|(name, most)| {
        let given = web.field(web.field(options, name), "quantizer");
        let given = given.as_number()?.clamp(0.0, f64::from(most)) as u8;
        Some(match own.kind.get() {
            Some(Kind::Vp9 | Kind::Av1) => index_of(given),
            _ => given,
        })
    });
    let order = Order {
        is_key: web.flag(options, "keyFrame"),
        quantizer,
    };
    own.line.waiting.set(own.line.waiting.get() + 1);
    let work = Work::Picture(Box::new(shot), order);
    line::send::<VideoEncoder>(web, this, work);
    Ok(Value::UNDEFINED)
}

/// Changes a quantizer from 0 to 63, as programs give it, to the index from 0 to
/// 255 that VP9 and AV1 have, as Chrome does.
fn index_of(quantizer: u8) -> u8 {
    match quantizer {
        0..=61 => quantizer * 4,
        62 => 249,
        _ => 255,
    }
}

/// Lets an encoder hand over all it was given, and returns a promise for that.
fn flush(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = of::<VideoEncoder>(&this);
    own.line.check(web, "flush", true)?;
    Ok(line::flush::<VideoEncoder>(web, this, Work::Flush))
}

/// Answers whether a configuration is supported.
fn is_supported(web: &Web, _: Obj, args: &[Value]) -> Result {
    let setup = encoder_config::read(web, args[0])?;
    let is_supported = setup.is_ok_and(|own| encoder(own.kind, &own.settings).is_some());
    Ok(encoder_config::answer(web, args[0], is_supported).into())
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "VideoEncoder",
    &[
        call(NEW, construct),
        call("isConfigSupported", is_supported),
        call("state", line::state::<VideoEncoder>),
        call("encodeQueueSize", line::queue_size::<VideoEncoder>),
        call("configure", configure),
        call("encode", encode),
        call("flush", flush),
        call("reset", line::reset::<VideoEncoder>),
        call("close", line::close::<VideoEncoder>),
    ],
)];
