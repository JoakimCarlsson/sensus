//! `AudioNode`: what all nodes have, and the connections between them.

use super::context::context;
use super::param::{ParamParts, param};
use super::{name_of, named};
use crate::bind::{Class, both, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use audio::graph::engine::Engine;
use audio::graph::{DESTINATION, LISTENER, MOST_CHANNELS, Meaning, Mode, Port};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::sync::Arc;

/// The names of how the number of channels is found.
const MODES: [(&str, Mode); 3] = [
    ("max", Mode::Max),
    ("clamped-max", Mode::ClampedMax),
    ("explicit", Mode::Explicit),
];
/// The names of what channels stand for.
const MEANINGS: [(&str, Meaning); 2] = [
    ("speakers", Meaning::Speakers),
    ("discrete", Meaning::Discrete),
];

/// What a program may change about the channels of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limits {
    /// Everything.
    None,
    /// There are never more than two.
    Stereo,
    /// There is always one at each input.
    Merger,
    /// There are always as many as outputs.
    Splitter,
    /// There are always as many as at the start.
    Script,
    /// There are never more than can be played.
    Destination(usize),
    /// Nothing, as all is played into a buffer.
    Offline,
}

/// The data of a node, or of a listener.
pub struct NodeParts {
    /// The context.
    pub context: Obj,
    /// The engine it computes in.
    pub engine: Arc<Engine>,
    /// Its number there.
    pub number: u32,
    /// The number of inputs.
    pub inputs: u32,
    /// The number of outputs.
    pub outputs: u32,
    /// What may be changed.
    pub limits: Limits,
}

unsafe impl Trace for NodeParts {
    fn trace(&self, marker: &mut Marker) {
        self.context.trace(marker);
    }
}

impl Drop for NodeParts {
    fn drop(&mut self) {
        if ![DESTINATION, LISTENER].contains(&self.number) {
            self.engine.drop_node(self.number);
        }
    }
}

/// Returns the data of a node.
///
/// # Panics
///
/// Panics if the object is something else.
pub fn node(object: &Obj) -> &NodeParts {
    data::<NodeParts>(object).expect("the interface was checked")
}

/// Returns the object for the destination or listener of a context.
pub fn fixed(web: &Web, of: Obj, name: &str, number: u32, limits: Limits) -> Obj {
    let made = NodeParts {
        context: of,
        engine: Arc::clone(&context(&of).engine),
        number,
        inputs: u32::from(number == DESTINATION),
        outputs: 0,
        limits,
    };
    web.new_platform(Interface::named(name), made)
}

/// Fails because an index is too large.
fn fail_index(web: &Web, what: &str, index: u32, count: u32) -> js::value::Thrown {
    let message = format!("{what} index ({index}) exceeds number of {what}s ({count}).");
    web.fail_dom("IndexSizeError", &message)
}

/// Returns an index a program gave.
fn index(value: Value) -> u32 {
    value.as_number().unwrap_or(0.0) as u32
}

/// Connects a node to another or to a parameter.
fn connect(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = node(&this);
    let target = args[0].as_object().expect("it was converted");
    let output = index(args[1]);
    let (other, port) = match data::<ParamParts>(&target) {
        Some(param) => (param.owner, Port::Param(param.index)),
        None => (target, Port::Input(index(args[2]))),
    };
    let other = node(&other);
    if other.context != own.context {
        let message = "cannot connect to an AudioNode belonging to a different audio context.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    if output >= own.outputs {
        return Err(fail_index(web, "output", output, own.outputs));
    }
    if let Port::Input(input) = port
        && input >= other.inputs
    {
        return Err(fail_index(web, "input", input, other.inputs));
    }
    let mut graph = own.engine.graph();
    graph.connect(own.number, output, other.number, port);
    drop(graph);
    Ok(match port {
        Port::Input(_) => target.into(),
        Port::Param(_) => Value::UNDEFINED,
    })
}

/// Ends connections of a node.
fn disconnect(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = node(&this);
    let Some(target) = args.first().and_then(|target| target.as_object()) else {
        let wanted = args.first().map(|output| index(*output));
        if let Some(output) = wanted.filter(|output| *output >= own.outputs) {
            return Err(fail_index(web, "output", output, own.outputs));
        }
        let fits = |output, _, _| wanted.is_none_or(|wanted| wanted == output);
        own.engine.graph().disconnect(own.number, fits);
        return Ok(Value::UNDEFINED);
    };
    let output = args.get(1).map(|output| index(*output));
    if let Some(output) = output.filter(|output| *output >= own.outputs) {
        return Err(fail_index(web, "output", output, own.outputs));
    }
    let (owner, port) = match data::<ParamParts>(&target) {
        Some(_) => (
            param(&target).owner,
            Some(Port::Param(param(&target).index)),
        ),
        None => (target, args.get(2).map(|input| Port::Input(index(*input)))),
    };
    let other = node(&owner);
    if let Some(Port::Input(input)) = port
        && input >= other.inputs
    {
        return Err(fail_index(web, "input", input, other.inputs));
    }
    let is_node = data::<ParamParts>(&target).is_none();
    let fits = |from, to, end| {
        to == other.number
            && output.is_none_or(|output| output == from)
            && port.map_or(is_node && matches!(end, Port::Input(_)), |port| port == end)
    };
    let is_near = other.context == own.context;
    if !is_near || !own.engine.graph().disconnect(own.number, fits) {
        let message = "the given destination is not connected.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    Ok(Value::UNDEFINED)
}

/// Changes the number of channels.
///
/// # Errors
///
/// Fails if the node cannot have so many.
pub fn set_count(web: &Web, this: Obj, value: Value) -> Result {
    let own = node(&this);
    let count = value.as_number().unwrap_or(0.0) as usize;
    let before = own.engine.graph().node(own.number).count;
    let most = match own.limits {
        Limits::Stereo => 2,
        Limits::Destination(most) => most,
        _ => MOST_CHANNELS,
    };
    let is_fixed = count != before;
    let name = match own.limits {
        Limits::Merger | Limits::Splitter | Limits::Offline if is_fixed => "InvalidStateError",
        Limits::Script if is_fixed => "NotSupportedError",
        Limits::Destination(_) if count > most => "IndexSizeError",
        _ if count == 0 || count > most => "NotSupportedError",
        _ => {
            own.engine.graph().node(own.number).count = count;
            return Ok(Value::UNDEFINED);
        }
    };
    let message = format!("The channel count provided ({count}) is outside the range [1, {most}].");
    Err(web.fail_dom(name, &message))
}

/// Changes how the number of channels is found.
///
/// # Errors
///
/// Fails if the node does not allow it.
pub fn set_mode(web: &Web, this: Obj, value: Value) -> Result {
    let own = node(&this);
    let mode = named(&MODES, &web.string(value)).unwrap_or_default();
    let name = match own.limits {
        Limits::Stereo if mode == Mode::Max => "NotSupportedError",
        Limits::Script if mode != Mode::Explicit => "NotSupportedError",
        Limits::Merger | Limits::Splitter | Limits::Offline if mode != Mode::Explicit => {
            "InvalidStateError"
        }
        _ => {
            own.engine.graph().node(own.number).mode = mode;
            return Ok(Value::UNDEFINED);
        }
    };
    let message = format!(
        "channelCountMode cannot be changed to '{}'",
        web.string(value)
    );
    Err(web.fail_dom(name, &message))
}

/// Changes what channels stand for.
///
/// # Errors
///
/// Fails if the node does not allow it.
pub fn set_meaning(web: &Web, this: Obj, value: Value) -> Result {
    let own = node(&this);
    let meaning = named(&MEANINGS, &web.string(value)).unwrap_or_default();
    if own.limits == Limits::Splitter && meaning != Meaning::Discrete {
        let message = "channelInterpretation cannot be changed from 'discrete' to 'speakers'";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    own.engine.graph().node(own.number).meaning = meaning;
    Ok(Value::UNDEFINED)
}

/// Changes what options about channels say.
///
/// # Errors
///
/// Fails if the node does not allow it.
pub fn set_options(web: &Web, this: Obj, options: Value) -> Result<()> {
    type Change = fn(&Web, Obj, Value) -> Result;
    let all: [(&str, Change); 3] = [
        ("channelCount", set_count),
        ("channelCountMode", set_mode),
        ("channelInterpretation", set_meaning),
    ];
    for (name, change) in all {
        let value = web.field(options, name);
        if !value.is_undefined() {
            change(web, this, value)?;
        }
    }
    Ok(())
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "AudioNode",
    &[
        call("connect", connect),
        call("disconnect", disconnect),
        call("context", |_, this, _| Ok(node(&this).context.into())),
        call("numberOfInputs", |_, this, _| Ok(node(&this).inputs.into())),
        call("numberOfOutputs", |_, this, _| {
            Ok(node(&this).outputs.into())
        }),
        both(
            "channelCount",
            |_, this, _| {
                let own = node(&this);
                Ok(own.engine.graph().node(own.number).count.into())
            },
            |web, this, args| set_count(web, this, args[0]),
        ),
        both(
            "channelCountMode",
            |web, this, _| {
                let own = node(&this);
                let mode = own.engine.graph().node(own.number).mode;
                Ok(web.text(name_of(&MODES, &mode)))
            },
            |web, this, args| set_mode(web, this, args[0]),
        ),
        both(
            "channelInterpretation",
            |web, this, _| {
                let own = node(&this);
                let meaning = own.engine.graph().node(own.number).meaning;
                Ok(web.text(name_of(&MEANINGS, &meaning)))
            },
            |web, this, args| set_meaning(web, this, args[0]),
        ),
    ],
)];
