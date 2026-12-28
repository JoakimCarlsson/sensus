//! The kinds of nodes.

use super::buffer::{BufferParts, floats, new_floats, parts, put_floats};
use super::context::{self, context};
use super::node::{Limits, NodeParts, node, set_options};
use super::param::{assign_all, param_of};
use super::{name_of, named, number, numbers, stream};
use crate::bind::{Class, NEW, both, call};
use crate::event::interface_behind;
use crate::idl::Interface;
use crate::object::{data, head};
use crate::web::Web;
use audio::graph::analyser::Analyser;
use audio::graph::biquad::{Biquad, Kind};
use audio::graph::buffer::Player;
use audio::graph::compressor::Compressor;
use audio::graph::convolver::Convolver;
use audio::graph::delay::Delay;
use audio::graph::iir::{Iir, MOST_FACTORS};
use audio::graph::oscillator::{Form, Oscillator, Wave};
use audio::graph::panner::{Distance, Panner};
use audio::graph::plain::{Constant, Gain, Merger, Splitter, StereoPanner};
use audio::graph::remote::Script;
use audio::graph::schedule::Schedule;
use audio::graph::shaper::Shaper;
use audio::graph::{MOST_CHANNELS, Meaning, Mode, Node, Param, Rate, Unit};
use gc::{Marker, Trace};
use js::buffer::ViewData;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::sync::Arc;

/// The kinds of filters.
const FILTERS: [(&str, Kind); 8] = [
    ("lowpass", Kind::Lowpass),
    ("highpass", Kind::Highpass),
    ("bandpass", Kind::Bandpass),
    ("lowshelf", Kind::Lowshelf),
    ("highshelf", Kind::Highshelf),
    ("peaking", Kind::Peaking),
    ("notch", Kind::Notch),
    ("allpass", Kind::Allpass),
];
/// The waves that have names.
const FORMS: [(&str, Form); 4] = [
    ("sine", Form::Sine),
    ("square", Form::Square),
    ("sawtooth", Form::Sawtooth),
    ("triangle", Form::Triangle),
];
/// How sound gets quieter with the distance.
const DISTANCES: [(&str, Distance); 3] = [
    ("linear", Distance::Linear),
    ("inverse", Distance::Inverse),
    ("exponential", Distance::Exponential),
];
/// How often a shaper doubles the number of samples.
const DOUBLINGS: [(&str, usize); 3] = [("none", 0), ("2x", 1), ("4x", 2)];
/// The largest detuning.
const DETUNE: f32 = 153_600.0;
/// The longest delay in seconds, which itself is too long.
const LONGEST: f64 = 180.0;

/// The data of a `PeriodicWave`.
struct WaveParts(Arc<Wave>);

unsafe impl Trace for WaveParts {
    fn trace(&self, _: &mut Marker) {}
}

/// Makes a parameter with the value options give it.
fn param(web: &Web, options: Value, name: &str, usual: f32, min: f32, max: f32) -> Param {
    let value = number(web, options, name, usual.into()) as f32;
    let mut made = Param::new(value.clamp(min, max), min, max);
    made.default = usual;
    made
}

/// Makes a parameter that may have any value.
fn free(web: &Web, options: Value, name: &str, usual: f32) -> Param {
    param(web, options, name, usual, -f32::MAX, f32::MAX)
}

/// Makes a parameter that is read once in a while.
fn slow(mut param: Param) -> Param {
    param.rate = Rate::Control;
    param
}

/// Adds a node to the graph of a context and makes its object.
pub fn add(
    web: &Web,
    proto: Option<Obj>,
    interface: Interface,
    of: Obj,
    limits: Limits,
    made: Node,
) -> Obj {
    let engine = Arc::clone(&context(&of).engine);
    let (inputs, outputs) = made.ports();
    let mut graph = engine.graph();
    let number = graph.add(made);
    drop(graph);
    let own = NodeParts {
        context: of,
        engine,
        number,
        inputs,
        outputs,
        limits,
    };
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    web.new_platform_with(proto, interface, own)
}

/// Does something with what a node does.
fn with<T: Unit, R>(this: Obj, work: impl FnOnce(&mut T) -> R) -> R {
    let own = node(&this);
    work(own.engine.graph().unit::<T>(own.number))
}

/// Keeps a value with an object.
pub fn keep(this: Obj, name: &'static str, value: Value) {
    if let Some(head) = head(&this) {
        head.keep(name, value);
    }
}

/// Returns a value kept with an object, or `null`.
fn kept(this: Obj, name: &str) -> Value {
    head(&this)
        .and_then(|head| head.kept(name))
        .unwrap_or(Value::NULL)
}

/// Fails because of a number of something.
fn fail_count(web: &Web, name: &str, what: &str, count: f64, range: &str) -> js::value::Thrown {
    let message = format!("The number of {what} provided ({count}) is outside the range {range}.");
    web.fail_dom(name, &message)
}

/// Makes a node of an interface with options.
///
/// # Errors
///
/// Fails if the options do not fit.
fn create(web: &Web, proto: Option<Obj>, kind: Interface, of: Obj, options: Value) -> Result {
    let rate = context(&of).engine.rate();
    let highest = (rate / 2.0) as f32;
    let stereo = |node: Node| node.with(2, Mode::ClampedMax, Meaning::Speakers);
    let source = |unit: Player, params| Node::new(unit, 0, 1, params);
    let any = |name: &str, usual: f32| free(web, options, name, usual);
    let within = |name: &str, usual, min, max| param(web, options, name, usual, min, max);
    let (limits, made) = match kind.name() {
        "AnalyserNode" => (Limits::None, Node::new(Analyser::default(), 1, 1, vec![])),
        "AudioBufferSourceNode" => {
            let speed = [slow(any("playbackRate", 1.0)), slow(any("detune", 0.0))];
            (Limits::None, source(Player::default(), speed.into()))
        }
        "BiquadFilterNode" => {
            let loudest = 40.0 * f32::MAX.log10();
            let params = vec![
                within("frequency", 350.0, 0.0, highest),
                within("detune", 0.0, -DETUNE, DETUNE),
                any("Q", 1.0),
                within("gain", 0.0, -f32::MAX, loudest),
            ];
            (Limits::None, Node::new(Biquad::default(), 1, 1, params))
        }
        "ChannelMergerNode" => {
            let count = number(web, options, "numberOfInputs", 6.0);
            if !(1.0..=MOST_CHANNELS as f64).contains(&count) {
                return Err(fail_count(
                    web,
                    "IndexSizeError",
                    "inputs",
                    count,
                    "[1, 32]",
                ));
            }
            let made = Node::new(Merger, count as usize, 1, vec![]);
            let made = made.with(1, Mode::Explicit, Meaning::Speakers);
            (Limits::Merger, made)
        }
        "ChannelSplitterNode" => {
            let count = number(web, options, "numberOfOutputs", 6.0);
            if !(1.0..=MOST_CHANNELS as f64).contains(&count) {
                return Err(fail_count(
                    web,
                    "IndexSizeError",
                    "outputs",
                    count,
                    "[1, 32]",
                ));
            }
            let made = Node::new(Splitter, 1, count as usize, vec![]);
            let made = made.with(count as usize, Mode::Explicit, Meaning::Discrete);
            (Limits::Splitter, made)
        }
        "ConstantSourceNode" => {
            let params = vec![any("offset", 1.0)];
            (Limits::None, Node::new(Constant::default(), 0, 1, params))
        }
        "ConvolverNode" => (
            Limits::Stereo,
            stereo(Node::new(Convolver::default(), 1, 1, vec![])),
        ),
        "DelayNode" => {
            let longest = number(web, options, "maxDelayTime", 1.0);
            if longest <= 0.0 || longest >= LONGEST {
                let message = format!(
                    "The max delay time provided ({longest}) is outside the range (0, 180)."
                );
                return Err(web.fail_dom("NotSupportedError", &message));
            }
            let params = vec![within("delayTime", 0.0, 0.0, longest as f32)];
            let unit = Delay::new(longest, rate, context(&of).engine.size());
            (Limits::None, Node::new(unit, 1, 1, params))
        }
        "DynamicsCompressorNode" => {
            let params = vec![
                slow(within("threshold", -24.0, -100.0, 0.0)),
                slow(within("knee", 30.0, 0.0, 40.0)),
                slow(within("ratio", 12.0, 1.0, 20.0)),
                slow(within("attack", 0.003, 0.0, 1.0)),
                slow(within("release", 0.25, 0.0, 1.0)),
            ];
            let made = Node::new(Compressor::default(), 1, 1, params);
            (Limits::Stereo, stereo(made))
        }
        "GainNode" => (Limits::None, Node::new(Gain, 1, 1, vec![any("gain", 1.0)])),
        "IIRFilterNode" => (Limits::None, iir(web, options, rate)?),
        "OscillatorNode" => {
            let params = vec![
                within("frequency", 440.0, -highest, highest),
                within("detune", 0.0, -DETUNE, DETUNE),
            ];
            let unit = Oscillator::new(context(&of).wave(Form::Sine));
            (Limits::None, Node::new(unit, 0, 1, params))
        }
        "PannerNode" => {
            let params = vec![
                any("positionX", 0.0),
                any("positionY", 0.0),
                any("positionZ", 0.0),
                any("orientationX", 1.0),
                any("orientationY", 0.0),
                any("orientationZ", 0.0),
            ];
            let made = Node::new(Panner::default(), 1, 1, params);
            (Limits::Stereo, stereo(made))
        }
        "StereoPannerNode" => {
            let made = Node::new(StereoPanner, 1, 1, vec![within("pan", 0.0, -1.0, 1.0)]);
            (Limits::Stereo, stereo(made))
        }
        "WaveShaperNode" => (Limits::None, Node::new(Shaper::default(), 1, 1, vec![])),
        "MediaElementAudioSourceNode"
        | "MediaStreamAudioSourceNode"
        | "MediaStreamAudioDestinationNode" => {
            return stream::create(web, proto, kind, of, options);
        }
        _ => return Err(web.fail(ErrorKind::Type, "Illegal constructor")),
    };
    let object = add(web, proto, kind, of, limits, made);
    set_up(web, object, kind, options)?;
    set_options(web, object, options)?;
    Ok(object.into())
}

/// Changes attributes of a new node as options say.
fn set_up(web: &Web, this: Obj, kind: Interface, options: Value) -> Result<()> {
    type Change = fn(&Web, Obj, &[Value]) -> Result;
    let changes: &[(&str, Change)] = match kind.name() {
        "AnalyserNode" => {
            keep(this, "minDecibels", Value::number(-100.0));
            keep(this, "maxDecibels", Value::number(-30.0));
            let least = number(web, options, "minDecibels", -100.0);
            let most = number(web, options, "maxDecibels", -30.0);
            set_range(web, this, least, most)?;
            &[
                ("fftSize", set_size),
                ("smoothingTimeConstant", set_smoothing),
            ]
        }
        "AudioBufferSourceNode" => &[
            ("buffer", set_clip),
            ("loop", set_looping),
            ("loopStart", set_loop_start),
            ("loopEnd", set_loop_end),
        ],
        "BiquadFilterNode" => &[("type", set_filter)],
        "ConvolverNode" => {
            let is_raw = web.flag(options, "disableNormalization");
            keep(this, "normalize", (!is_raw).into());
            &[("buffer", set_room)]
        }
        "OscillatorNode" => {
            keep(this, "type", web.text("sine"));
            let wave = web.field(options, "periodicWave");
            if let Some(wave) = wave.as_object() {
                set_wave(web, this, wave)?;
            } else if web.string_field(options, "type").as_deref() == Some("custom") {
                let message = "A PeriodicWave must be specified if the type is set to 'custom'";
                return Err(web.fail_dom("InvalidStateError", message));
            } else {
                let kind = web.field(options, "type");
                if !kind.is_undefined() {
                    set_form(web, this, &[kind])?;
                }
            }
            &[]
        }
        "PannerNode" => &[
            ("panningModel", set_model),
            ("distanceModel", set_distance),
            ("refDistance", set_shape::<0>),
            ("maxDistance", set_shape::<1>),
            ("rolloffFactor", set_shape::<2>),
            ("coneInnerAngle", set_shape::<3>),
            ("coneOuterAngle", set_shape::<4>),
            ("coneOuterGain", set_shape::<5>),
        ],
        "WaveShaperNode" => {
            let curve = web.field(options, "curve");
            if curve.is_object() {
                let own: Vec<f32> = numbers(curve).iter().map(|own| *own as f32).collect();
                put_curve(web, this, Some(own))?;
            }
            &[("oversample", set_oversample)]
        }
        _ => &[],
    };
    for (name, change) in changes {
        let value = web.field(options, name);
        if !value.is_undefined() {
            change(web, this, &[value])?;
        }
    }
    Ok(())
}

/// Makes a node of a context with options that were not converted.
fn plain(web: &Web, of: Obj, name: &'static str, options: &[(&str, Value)]) -> Result {
    let options = if options.is_empty() {
        Value::UNDEFINED
    } else {
        web.object_with(options).into()
    };
    create(web, None, Interface::named(name), of, options)
}

/// Makes a filter of factors.
fn iir(web: &Web, options: Value, rate: f64) -> Result<Node> {
    let forward = numbers(web.field(options, "feedforward"));
    let back = numbers(web.field(options, "feedback"));
    for (name, list) in [("feedforward", &forward), ("feedback", &back)] {
        if !(1..=MOST_FACTORS).contains(&list.len()) {
            let what = format!("{name} coefficients");
            let count = list.len() as f64;
            let name = "NotSupportedError";
            return Err(fail_count(web, name, &what, count, "[1, 20]"));
        }
    }
    let message = if forward.iter().all(|own| *own == 0.0) {
        "At least one feedforward coefficient must be non-zero."
    } else if back[0] == 0.0 {
        "First feedback coefficient cannot be zero."
    } else {
        return Ok(Node::new(Iir::new(&forward, &back, rate), 1, 1, vec![]));
    };
    Err(web.fail_dom("InvalidStateError", message))
}

/// Makes a `PeriodicWave`.
fn new_wave(web: &Web, proto: Option<Obj>, of: Obj, options: Value) -> Result {
    let read = |name: &str| {
        let list = web.field(options, name);
        let values: Vec<f32> = numbers(list).iter().map(|own| *own as f32).collect();
        list.is_object().then_some(values)
    };
    let (real, imag) = (read("real"), read("imag"));
    let lengths = [&real, &imag].map(|list| list.as_ref().map(Vec::len));
    let message = match lengths {
        [Some(real), Some(imag)] if real != imag => Some(format!(
            "length of real array ({real}) and length of imaginary array ({imag}) must match."
        )),
        [Some(count), _] | [_, Some(count)] if count < 2 => Some(format!(
            "The length of the real array provided ({count}) is less than the minimum bound (2)."
        )),
        _ => None,
    };
    if let Some(message) = message {
        return Err(web.fail_dom("IndexSizeError", &message));
    }
    let count = lengths.into_iter().flatten().max().unwrap_or(2);
    let is_plain = lengths == [None, None];
    let real = real.unwrap_or_else(|| vec![0.0; count]);
    let imag = imag.unwrap_or_else(|| {
        let mut own = vec![0.0; count];
        own[1] = f32::from(u8::from(is_plain));
        own
    });
    let is_raw = web.flag(options, "disableNormalization");
    let rate = context(&of).engine.rate() as f32;
    let interface = Interface::named("PeriodicWave");
    let made = WaveParts(Arc::new(Wave::new(rate, &real, &imag, is_raw)));
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Lets an oscillator play a wave.
fn set_wave(web: &Web, this: Obj, wave: Obj) -> Result<()> {
    let wave = data::<WaveParts>(&wave).expect("it was converted");
    with(this, |own: &mut Oscillator| own.wave = Arc::clone(&wave.0));
    keep(this, "type", web.text("custom"));
    Ok(())
}

/// Lets an oscillator play a wave with a name.
fn set_form(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = web.string(args[0]);
    let Some(form) = named(&FORMS, &name) else {
        let message = "'type' cannot be set directly to 'custom'.  Use setPeriodicWave() to create a custom Oscillator type.";
        return Err(web.fail_dom("InvalidStateError", message));
    };
    let wave = context(&node(&this).context).wave(form);
    with(this, |own: &mut Oscillator| own.wave = wave);
    keep(this, "type", args[0]);
    Ok(Value::UNDEFINED)
}

/// Changes what a filter does.
fn set_filter(web: &Web, this: Obj, args: &[Value]) -> Result {
    let kind = named(&FILTERS, &web.string(args[0])).unwrap_or_default();
    with(this, |own: &mut Biquad| own.kind = kind);
    Ok(Value::UNDEFINED)
}

/// Changes how many samples an analyser looks at.
fn set_size(web: &Web, this: Obj, args: &[Value]) -> Result {
    let size = args[0].as_number().unwrap_or(0.0) as usize;
    if !(32..=32_768).contains(&size) || !size.is_power_of_two() {
        let message = if (32..=32_768).contains(&size) {
            format!("The value provided ({size}) is not a power of two.")
        } else {
            format!("The FFT size provided ({size}) is outside the range [32, 32768].")
        };
        return Err(web.fail_dom("IndexSizeError", &message));
    }
    keep(this, "fftSize", args[0]);
    with(this, |own: &mut Analyser| own.set_size(size));
    Ok(Value::UNDEFINED)
}

/// Returns how many samples an analyser looks at.
fn size_of_look(this: Obj) -> usize {
    kept(this, "fftSize").as_number().unwrap_or(2048.0) as usize
}

/// Changes how much of the last look an analyser keeps.
fn set_smoothing(web: &Web, this: Obj, args: &[Value]) -> Result {
    let smoothing = args[0].as_number().unwrap_or(0.0);
    if !(0.0..=1.0).contains(&smoothing) {
        let message =
            format!("The smoothing value provided ({smoothing}) is outside the range [0, 1].");
        return Err(web.fail_dom("IndexSizeError", &message));
    }
    with(this, |own: &mut Analyser| own.smoothing = smoothing);
    Ok(Value::UNDEFINED)
}

/// Changes what bytes for levels stand for.
fn set_range(web: &Web, this: Obj, least: f64, most: f64) -> Result {
    if least >= most {
        let message =
            format!("The minDecibels ({least}) must be less than the maxDecibels ({most}).");
        return Err(web.fail_dom("IndexSizeError", &message));
    }
    keep(this, "minDecibels", Value::number(least));
    keep(this, "maxDecibels", Value::number(most));
    Ok(Value::UNDEFINED)
}

/// Returns the levels bytes stand for.
fn range(this: Obj) -> (f64, f64) {
    let read = |name| kept(this, name).as_number().unwrap_or(0.0);
    (read("minDecibels"), read("maxDecibels"))
}

/// Stores numbers in a `Uint8Array`, as many as fit.
fn put_bytes(value: Value, bytes: impl Iterator<Item = f64>) {
    let object = value.as_object();
    let Some(view) = object.as_ref().and_then(|own| own.data::<ViewData>()) else {
        return;
    };
    for (at, byte) in bytes.enumerate().take(view.count().unwrap_or(0)) {
        if let Some(place) = view.place(at) {
            unsafe { place.write(byte.clamp(0.0, 255.0) as u8) };
        }
    }
}

/// Returns the levels of frequencies in decibels.
fn levels(this: Obj) -> Vec<f32> {
    let own = node(&this);
    let mut graph = own.engine.graph();
    let frame = graph.frame();
    let levels = graph.unit::<Analyser>(own.number).levels(frame);
    levels.iter().map(|own| 20.0 * own.log10()).collect()
}

/// Returns the last samples.
fn look(this: Obj) -> Vec<f32> {
    let mut samples = vec![0.0; size_of_look(this)];
    with(this, |own: &mut Analyser| own.read(&mut samples));
    samples
}

/// Fails if a buffer has another rate than its context or more channels than a
/// node can use.
fn check_room(web: &Web, this: Obj, own: &BufferParts) -> Result<()> {
    let rate = node(&this).engine.rate();
    let count = own.clip().channels.len();
    let message = if f64::from(own.rate) != rate {
        format!(
            "The buffer sample rate of {} does not match the context rate of {rate} Hz.",
            own.rate
        )
    } else if ![1, 2, 4].contains(&count) {
        format!("The buffer must have 1, 2, or 4 channels, not {count}")
    } else {
        return Ok(());
    };
    Err(web.fail_dom("NotSupportedError", &message))
}

/// Changes the room of a convolver.
fn set_room(web: &Web, this: Obj, args: &[Value]) -> Result {
    let buffer = args[0].as_object();
    if let Some(buffer) = &buffer {
        check_room(web, this, parts(buffer))?;
    }
    let is_normal = kept(this, "normalize") == Value::TRUE;
    let clip = buffer.as_ref().map(|buffer| parts(buffer).clip());
    let mut made = Convolver::default();
    made.set(clip.as_ref(), is_normal, node(&this).engine.size());
    with(this, |own: &mut Convolver| *own = made);
    keep(this, "buffer", args[0]);
    Ok(Value::UNDEFINED)
}

/// Changes what a source plays.
fn set_clip(web: &Web, this: Obj, args: &[Value]) -> Result {
    let buffer = args[0].as_object();
    if buffer.is_some() && kept(this, "wasSet") == Value::TRUE {
        let message =
            "Cannot set buffer to non-null after it has been already been set to a non-null buffer";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let clip = buffer.as_ref().map(|buffer| parts(buffer).clip());
    if clip.is_some() {
        keep(this, "wasSet", Value::TRUE);
    }
    with(this, |own: &mut Player| own.clip = clip);
    keep(this, "buffer", args[0]);
    Ok(Value::UNDEFINED)
}

/// Changes whether a source plays again and again.
fn set_looping(_: &Web, this: Obj, args: &[Value]) -> Result {
    with(this, |own: &mut Player| {
        own.is_looping = args[0] == Value::TRUE;
    });
    Ok(Value::UNDEFINED)
}

/// Changes where the part that is played again starts.
fn set_loop_start(_: &Web, this: Obj, args: &[Value]) -> Result {
    let time = args[0].as_number().unwrap_or(0.0);
    with(this, |own: &mut Player| own.loop_start = time);
    Ok(Value::UNDEFINED)
}

/// Changes where the part that is played again ends.
fn set_loop_end(_: &Web, this: Obj, args: &[Value]) -> Result {
    let time = args[0].as_number().unwrap_or(0.0);
    with(this, |own: &mut Player| own.loop_end = time);
    Ok(Value::UNDEFINED)
}

/// Changes the curve of a shaper.
fn put_curve(web: &Web, this: Obj, curve: Option<Vec<f32>>) -> Result<()> {
    if let Some(curve) = &curve
        && curve.len() < 2
    {
        let count = curve.len();
        let message =
            format!("The curve length provided ({count}) is less than the minimum bound (2).");
        return Err(web.fail_dom("InvalidStateError", &message));
    }
    let copy = match &curve {
        Some(curve) => new_floats(web, curve)?.into(),
        None => Value::NULL,
    };
    with(this, |own: &mut Shaper| own.set_curve(curve.map(Arc::from)));
    keep(this, "curve", copy);
    Ok(())
}

/// Changes how often a shaper doubles the number of samples.
fn set_oversample(web: &Web, this: Obj, args: &[Value]) -> Result {
    let doublings = named(&DOUBLINGS, &web.string(args[0])).unwrap_or(0);
    with(this, |own: &mut Shaper| own.set_doublings(doublings));
    keep(this, "oversample", args[0]);
    Ok(Value::UNDEFINED)
}

/// Reports whether a node is a panner that uses a head.
fn has_head(this: Obj) -> bool {
    let kind = head(&this).map(|head| head.interface.get());
    kind == Some(Interface::named("PannerNode")) && with(this, |own: &mut Panner| own.has_head)
}

/// Changes whether a panner uses a head.
fn set_model(web: &Web, this: Obj, args: &[Value]) -> Result {
    let has_head = web.string(args[0]) == "HRTF";
    with(this, |own: &mut Panner| own.has_head = has_head);
    Ok(Value::UNDEFINED)
}

/// Changes how sound gets quieter with the distance.
fn set_distance(web: &Web, this: Obj, args: &[Value]) -> Result {
    let distance = named(&DISTANCES, &web.string(args[0])).unwrap_or_default();
    with(this, |own: &mut Panner| own.distance = distance);
    Ok(Value::UNDEFINED)
}

/// Returns a number that says how a panner works.
fn shape(own: &mut Panner, at: usize) -> &mut f64 {
    match at {
        0 => &mut own.nearest,
        1 => &mut own.farthest,
        2 => &mut own.rolloff,
        3 => &mut own.inner_angle,
        4 => &mut own.outer_angle,
        _ => &mut own.outer_gain,
    }
}

/// Changes such a number.
fn set_shape<const AT: usize>(web: &Web, this: Obj, args: &[Value]) -> Result {
    let value = args[0].as_number().unwrap_or(0.0);
    let error = match AT {
        0 | 2 if value < 0.0 => Some((ErrorKind::Range, "is less than the minimum bound (0)")),
        1 if value <= 0.0 => Some((ErrorKind::Range, "is not greater than 0")),
        5 if !(0.0..=1.0).contains(&value) => None,
        _ => {
            with(this, |own: &mut Panner| *shape(own, AT) = value);
            return Ok(Value::UNDEFINED);
        }
    };
    match error {
        Some((kind, why)) => Err(web.fail(kind, &format!("The value provided ({value}) {why}."))),
        None => {
            let message = format!("The value provided ({value}) is outside the range [0, 1].");
            Err(web.fail_dom("InvalidStateError", &message))
        }
    }
}

/// Returns such a number.
fn get_shape<const AT: usize>(_: &Web, this: Obj, _: &[Value]) -> Result {
    let value = with(this, |own: &mut Panner| *shape(own, AT));
    Ok(Value::number(value))
}

/// Does something with when a source plays.
fn schedule<R>(this: Obj, work: impl FnOnce(&mut Schedule) -> R) -> R {
    let own = node(&this);
    let mut graph = own.engine.graph();
    let kind = head(&this).map_or("", |head| head.interface.get().name());
    work(match kind {
        "AudioBufferSourceNode" => &mut graph.unit::<Player>(own.number).schedule,
        "OscillatorNode" => &mut graph.unit::<Oscillator>(own.number).schedule,
        _ => &mut graph.unit::<Constant>(own.number).schedule,
    })
}

/// Returns a time a program gave.
fn time(web: &Web, args: &[Value], at: usize) -> Result<f64> {
    let time = args.get(at).and_then(|own| own.as_number()).unwrap_or(0.0);
    if time < 0.0 {
        let message = format!("The time provided ({time}) is less than the minimum bound (0).");
        return Err(web.fail(ErrorKind::Range, &message));
    }
    Ok(time)
}

/// Lets a source play from a time on.
fn start(web: &Web, this: Obj, args: &[Value]) -> Result {
    let is_new = schedule(this, |own| own.start.is_none());
    if !is_new {
        let message = "cannot call start more than once.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let start = time(web, args, 0)?;
    let player = Interface::named("AudioBufferSourceNode");
    let is_player = head(&this).is_some_and(|head| head.interface.get() == player);
    let start = start.max(node(&this).engine.time());
    if is_player {
        let offset = time(web, args, 1)?;
        let length = args.get(2).filter(|own| !own.is_undefined());
        let length = length.map(|_| time(web, args, 2)).transpose()?;
        with(this, |own: &mut Player| own.start(start, offset, length));
    } else {
        schedule(this, |own| own.start = Some(start));
    }
    let own = node(&this);
    own.engine.graph().touch();
    let ends = is_player && !with(this, |own: &mut Player| own.is_looping);
    context::play(web, own.context, own.number, this, ends);
    Ok(Value::UNDEFINED)
}

/// Lets a source end at a time.
fn stop(web: &Web, this: Obj, args: &[Value]) -> Result {
    if schedule(this, |own| own.start.is_none()) {
        let message = "cannot call stop without calling start first.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let time = time(web, args, 0)?.max(node(&this).engine.time());
    schedule(this, |own| own.stop = Some(time));
    let own = node(&this);
    context::will_end(own.context, own.number);
    Ok(Value::UNDEFINED)
}

/// Computes how a filter changes frequencies.
fn respond(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = node(&this);
    let wanted = floats(args[0]);
    let count = |value: Value| {
        let object = value.as_object();
        let view = object.as_ref().and_then(|own| own.data::<ViewData>());
        view.and_then(ViewData::count).unwrap_or(0)
    };
    if args.iter().any(|list| count(*list) != wanted.len()) {
        let message = "The arrays must have the same length.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    let nyquist = own.engine.rate() / 2.0;
    let places = wanted.iter().map(|own| f64::from(*own) / nyquist);
    let mut graph = own.engine.graph();
    let kind = head(&this).map_or("", |head| head.interface.get().name());
    let answers: Vec<(f32, f32)> = if kind == "BiquadFilterNode" {
        let params = &graph.node(own.number).params;
        let values = [0, 1, 2, 3].map(|at| params[at].value());
        let kind = graph.unit::<Biquad>(own.number).kind;
        let factors = Biquad::factors(kind, values, own.engine.rate());
        places.map(|place| factors.response(place)).collect()
    } else {
        let filter = graph.unit::<Iir>(own.number);
        places.map(|place| filter.response(place)).collect()
    };
    drop(graph);
    let (loud, turned): (Vec<f32>, Vec<f32>) = answers.into_iter().unzip();
    put_floats(args[1], &loud);
    put_floats(args[2], &turned);
    Ok(Value::UNDEFINED)
}

/// Makes a `ScriptProcessorNode`.
fn new_script(web: &Web, this: Obj, args: &[Value]) -> Result {
    let read = |at: usize| args[at].as_number().unwrap_or(0.0) as usize;
    let (size, inputs, outputs) = (read(0), read(1), read(2));
    let message = if size != 0 && (!(256..=16_384).contains(&size) || !size.is_power_of_two()) {
        format!("buffer size ({size}) must be 0 or a power of two between 256 and 16384.")
    } else if inputs == 0 && outputs == 0 {
        "number of input channels and output channels cannot both be zero.".to_owned()
    } else if inputs > MOST_CHANNELS {
        format!("number of input channels ({inputs}) exceeds maximum (32).")
    } else if outputs > MOST_CHANNELS {
        format!("number of output channels ({outputs}) exceeds maximum (32).")
    } else {
        let quantum = context(&this).engine.size();
        let size = if size == 0 {
            quantum.next_power_of_two().clamp(2048, 16_384)
        } else {
            size
        };
        if !size.is_multiple_of(quantum) {
            let message = format!(
                "buffer size ({size}) must be a multiple of the render quantum size ({quantum})."
            );
            return Err(web.fail_dom("NotSupportedError", &message));
        }
        let unit = Script::new(size, inputs, outputs);
        let made = Node::new(unit, 1, 1, vec![]);
        let made = made.with(inputs.max(1), Mode::Explicit, Meaning::Speakers);
        let interface = Interface::named("ScriptProcessorNode");
        let object = add(web, None, interface, this, Limits::Script, made);
        keep(object, "bufferSize", size.into());
        keep(object, "outputs", outputs.into());
        context::play(web, this, node(&object).number, object, true);
        return Ok(object.into());
    };
    Err(web.fail_dom("IndexSizeError", &message))
}

/// Returns the sizes of a script processor: how many samples it computes at
/// once and for how many channels.
pub fn script_sizes(this: Obj) -> (usize, usize) {
    let read = |name| kept(this, name).as_number().unwrap_or(0.0) as usize;
    (read("bufferSize"), read("outputs"))
}

/// Returns a value that is kept with the node under the name of the attribute.
macro_rules! kept_value {
    ($name:literal) => {
        |_, this, _| Ok(kept(this, $name))
    };
}

/// Returns a parameter of a node by its place.
macro_rules! own_param {
    ($name:literal, $at:literal) => {
        call($name, |web, this, _| param_of(web, this, $name, $at))
    };
}

/// Makes a node with a method of the context that takes nothing.
macro_rules! maker {
    ($name:literal, $kind:literal) => {
        call($name, |web, this, _| plain(web, this, $kind, &[]))
    };
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "BaseAudioContext",
        &[
            maker!("createAnalyser", "AnalyserNode"),
            maker!("createBiquadFilter", "BiquadFilterNode"),
            maker!("createBufferSource", "AudioBufferSourceNode"),
            maker!("createConstantSource", "ConstantSourceNode"),
            maker!("createConvolver", "ConvolverNode"),
            maker!("createDynamicsCompressor", "DynamicsCompressorNode"),
            maker!("createGain", "GainNode"),
            maker!("createOscillator", "OscillatorNode"),
            maker!("createPanner", "PannerNode"),
            maker!("createStereoPanner", "StereoPannerNode"),
            maker!("createWaveShaper", "WaveShaperNode"),
            call("createChannelMerger", |web, this, args| {
                let options = [("numberOfInputs", args[0])];
                plain(web, this, "ChannelMergerNode", &options)
            }),
            call("createChannelSplitter", |web, this, args| {
                let options = [("numberOfOutputs", args[0])];
                plain(web, this, "ChannelSplitterNode", &options)
            }),
            call("createDelay", |web, this, args| {
                plain(web, this, "DelayNode", &[("maxDelayTime", args[0])])
            }),
            call("createIIRFilter", |web, this, args| {
                let options = [("feedforward", args[0]), ("feedback", args[1])];
                plain(web, this, "IIRFilterNode", &options)
            }),
            call("createPeriodicWave", |web, this, args| {
                let is_raw = web.field(args[2], "disableNormalization");
                let options = [
                    ("real", args[0]),
                    ("imag", args[1]),
                    ("disableNormalization", is_raw),
                ];
                new_wave(web, None, this, web.object_with(&options).into())
            }),
            call("createScriptProcessor", new_script),
        ],
    ),
    (
        "AudioContext",
        &[
            call("createMediaElementSource", |web, this, args| {
                let options = [("mediaElement", args[0])];
                plain(web, this, "MediaElementAudioSourceNode", &options)
            }),
            call("createMediaStreamSource", |web, this, args| {
                let options = [("mediaStream", args[0])];
                plain(web, this, "MediaStreamAudioSourceNode", &options)
            }),
            maker!(
                "createMediaStreamDestination",
                "MediaStreamAudioDestinationNode"
            ),
        ],
    ),
    (
        "AnalyserNode AudioBufferSourceNode BiquadFilterNode ChannelMergerNode ChannelSplitterNode \
         ConstantSourceNode ConvolverNode DelayNode DynamicsCompressorNode GainNode IIRFilterNode \
         OscillatorNode PannerNode StereoPannerNode WaveShaperNode MediaElementAudioSourceNode \
         MediaStreamAudioSourceNode MediaStreamAudioDestinationNode",
        &[call(NEW, |web, proto, args| {
            let of = args[0].as_object().expect("it was converted");
            let options = args.get(1).copied().unwrap_or(Value::UNDEFINED);
            let kind = interface_behind(web, proto);
            create(web, Some(proto), kind, of, options)
        })],
    ),
    (
        "PeriodicWave",
        &[call(NEW, |web, proto, args| {
            let of = args[0].as_object().expect("it was converted");
            new_wave(web, Some(proto), of, args[1])
        })],
    ),
    (
        "AudioScheduledSourceNode AudioBufferSourceNode",
        &[call("start", start), call("stop", stop)],
    ),
    (
        "AnalyserNode",
        &[
            both(
                "fftSize",
                |_, this, _| Ok(size_of_look(this).into()),
                set_size,
            ),
            call("frequencyBinCount", |_, this, _| {
                Ok((size_of_look(this) / 2).into())
            }),
            both(
                "minDecibels",
                kept_value!("minDecibels"),
                |web, this, args| {
                    let least = args[0].as_number().unwrap_or(0.0);
                    set_range(web, this, least, range(this).1)
                },
            ),
            both(
                "maxDecibels",
                kept_value!("maxDecibels"),
                |web, this, args| {
                    let most = args[0].as_number().unwrap_or(0.0);
                    set_range(web, this, range(this).0, most)
                },
            ),
            both(
                "smoothingTimeConstant",
                |_, this, _| {
                    let own = with(this, |own: &mut Analyser| own.smoothing);
                    Ok(Value::number(own))
                },
                set_smoothing,
            ),
            call("getFloatFrequencyData", |_, this, args| {
                put_floats(args[0], &levels(this));
                Ok(Value::UNDEFINED)
            }),
            call("getByteFrequencyData", |_, this, args| {
                let (least, most) = range(this);
                let scale = 255.0 / (most - least);
                let levels = levels(this).into_iter();
                put_bytes(args[0], levels.map(|own| (f64::from(own) - least) * scale));
                Ok(Value::UNDEFINED)
            }),
            call("getFloatTimeDomainData", |_, this, args| {
                put_floats(args[0], &look(this));
                Ok(Value::UNDEFINED)
            }),
            call("getByteTimeDomainData", |_, this, args| {
                let samples = look(this).into_iter();
                put_bytes(args[0], samples.map(|own| 128.0 * (f64::from(own) + 1.0)));
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "AudioBufferSourceNode",
        &[
            both("buffer", kept_value!("buffer"), set_clip),
            own_param!("playbackRate", 0),
            own_param!("detune", 1),
            both(
                "loop",
                |_, this, _| Ok(with(this, |own: &mut Player| own.is_looping).into()),
                set_looping,
            ),
            both(
                "loopStart",
                |_, this, _| {
                    let own = with(this, |own: &mut Player| own.loop_start);
                    Ok(Value::number(own))
                },
                set_loop_start,
            ),
            both(
                "loopEnd",
                |_, this, _| {
                    let own = with(this, |own: &mut Player| own.loop_end);
                    Ok(Value::number(own))
                },
                set_loop_end,
            ),
        ],
    ),
    (
        "BiquadFilterNode",
        &[
            both(
                "type",
                |web, this, _| {
                    let kind = with(this, |own: &mut Biquad| own.kind);
                    Ok(web.text(name_of(&FILTERS, &kind)))
                },
                set_filter,
            ),
            own_param!("frequency", 0),
            own_param!("detune", 1),
            own_param!("Q", 2),
            own_param!("gain", 3),
            call("getFrequencyResponse", respond),
        ],
    ),
    ("IIRFilterNode", &[call("getFrequencyResponse", respond)]),
    ("ConstantSourceNode", &[own_param!("offset", 0)]),
    (
        "ConvolverNode",
        &[
            both("buffer", kept_value!("buffer"), set_room),
            both("normalize", kept_value!("normalize"), |_, this, args| {
                keep(this, "normalize", args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    ("DelayNode", &[own_param!("delayTime", 0)]),
    (
        "DynamicsCompressorNode",
        &[
            own_param!("threshold", 0),
            own_param!("knee", 1),
            own_param!("ratio", 2),
            own_param!("attack", 3),
            own_param!("release", 4),
            call("reduction", |_, this, _| {
                let own = with(this, |own: &mut Compressor| own.reduction);
                Ok(Value::number(own.into()))
            }),
        ],
    ),
    ("GainNode", &[own_param!("gain", 0)]),
    (
        "OscillatorNode",
        &[
            both("type", kept_value!("type"), |web, this, args| {
                let is_custom = kept(this, "type") == args[0]
                    || web.string(args[0]) == "custom"
                        && web.string(kept(this, "type")) == "custom";
                match is_custom {
                    true => Ok(Value::UNDEFINED),
                    false => set_form(web, this, args),
                }
            }),
            own_param!("frequency", 0),
            own_param!("detune", 1),
            call("setPeriodicWave", |web, this, args| {
                set_wave(web, this, args[0].as_object().expect("it was converted"))?;
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "PannerNode",
        &[
            own_param!("positionX", 0),
            own_param!("positionY", 1),
            own_param!("positionZ", 2),
            own_param!("orientationX", 3),
            own_param!("orientationY", 4),
            own_param!("orientationZ", 5),
            both(
                "panningModel",
                |web, this, _| {
                    let name = if has_head(this) { "HRTF" } else { "equalpower" };
                    Ok(web.text(name))
                },
                set_model,
            ),
            both(
                "distanceModel",
                |web, this, _| {
                    let distance = with(this, |own: &mut Panner| own.distance);
                    Ok(web.text(name_of(&DISTANCES, &distance)))
                },
                set_distance,
            ),
            both("refDistance", get_shape::<0>, set_shape::<0>),
            both("maxDistance", get_shape::<1>, set_shape::<1>),
            both("rolloffFactor", get_shape::<2>, set_shape::<2>),
            both("coneInnerAngle", get_shape::<3>, set_shape::<3>),
            both("coneOuterAngle", get_shape::<4>, set_shape::<4>),
            both("coneOuterGain", get_shape::<5>, set_shape::<5>),
            call("setPosition", |web, this, args| {
                assign_all(web, this, 0, args)
            }),
            call("setOrientation", |web, this, args| {
                assign_all(web, this, 3, args)
            }),
        ],
    ),
    (
        "ScriptProcessorNode",
        &[call("bufferSize", kept_value!("bufferSize"))],
    ),
    ("StereoPannerNode", &[own_param!("pan", 0)]),
    (
        "WaveShaperNode",
        &[
            both("curve", kept_value!("curve"), |web, this, args| {
                let curve = args[0].is_object().then(|| floats(args[0]));
                put_curve(web, this, curve)?;
                Ok(Value::UNDEFINED)
            }),
            both(
                "oversample",
                |web, this, _| {
                    let own = kept(this, "oversample");
                    Ok(if own.is_null() { web.text("none") } else { own })
                },
                set_oversample,
            ),
        ],
    ),
];
