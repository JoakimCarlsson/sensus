//! `AudioParam`, `AudioParamMap` and `AudioListener`.

use super::node::{NodeParts, node};
use super::{numbers, worklet};
use crate::bind::{Class, both, call};
use crate::idl::Interface;
use crate::iterate::STORE;
use crate::object::data;
use crate::web::Web;
use audio::graph::param::Overlap;
use audio::graph::{Param, Rate};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::sync::Arc;

/// The data of an `AudioParam`.
pub struct ParamParts {
    /// The node or listener it belongs to.
    pub owner: Obj,
    /// Which of its parameters it is.
    pub index: u32,
    /// Whether a program cannot change how often it is read.
    is_fixed: bool,
}

unsafe impl Trace for ParamParts {
    fn trace(&self, marker: &mut Marker) {
        self.owner.trace(marker);
    }
}

impl ParamParts {
    /// Makes the data for a parameter of a node.
    pub fn new(owner: Obj, index: u32) -> ParamParts {
        let kind = crate::object::head(&owner).map(|head| head.interface.get());
        let fixed = ["AudioBufferSourceNode", "DynamicsCompressorNode"];
        ParamParts {
            owner,
            index,
            is_fixed: fixed
                .iter()
                .any(|name| kind == Some(Interface::named(name))),
        }
    }
}

/// Returns the data of a parameter.
///
/// # Panics
///
/// Panics if the object is something else.
pub fn param(object: &Obj) -> &ParamParts {
    data::<ParamParts>(object).expect("the interface was checked")
}

/// Returns a parameter of a node or listener, which is always the same object.
///
/// # Errors
///
/// Never fails, but has the form of getters.
pub fn param_of(web: &Web, owner: Obj, name: &'static str, index: usize) -> Result {
    web.kept(owner, name, || {
        let made = ParamParts::new(owner, index as u32);
        Ok(web.new_platform(Interface::named("AudioParam"), made))
    })
}

/// Does something with a parameter of the graph, which is told the current time.
fn with<T>(this: Obj, work: impl FnOnce(&mut Param, f64) -> T) -> T {
    let own = param(&this);
    let NodeParts { engine, number, .. } = node(&own.owner);
    let mut graph = engine.graph();
    let now = graph.time();
    work(&mut graph.node(*number).params[own.index as usize], now)
}

/// Returns a number that was converted before.
fn read(value: Value) -> f64 {
    value.as_number().unwrap_or(0.0)
}

/// Fails if a time is negative.
fn check_time(web: &Web, time: f64, name: &str) -> Result<()> {
    if time >= 0.0 {
        return Ok(());
    }
    let message = format!("{name} must be a finite non-negative number: {time}");
    Err(web.fail(ErrorKind::Range, &message))
}

/// Returns the parameter, or fails because of a list it follows then.
fn settle(web: &Web, this: Obj, result: std::result::Result<(), Overlap>) -> Result {
    match result {
        Ok(()) => Ok(this.into()),
        Err(Overlap) => {
            let message = "The event overlaps setValueCurveAtTime()";
            Err(web.fail_dom("NotSupportedError", message))
        }
    }
}

/// Lets a parameter change until a time.
fn ramp(web: &Web, this: Obj, args: &[Value], is_exponential: bool) -> Result {
    let (goal, time) = (read(args[0]) as f32, read(args[1]));
    if is_exponential && goal == 0.0 {
        let message = format!(
            "The float target value provided ({goal}) should not be in the range (-1.40130e-45, 1.40130e-45)."
        );
        return Err(web.fail(ErrorKind::Range, &message));
    }
    check_time(web, time, "Time")?;
    let result = with(this, |own, now| own.ramp(goal, time, is_exponential, now));
    settle(web, this, result)
}

/// Lets a parameter follow a list.
fn follow(web: &Web, this: Obj, args: &[Value]) -> Result {
    let values: Arc<[f32]> = numbers(args[0]).iter().map(|own| *own as f32).collect();
    let (time, duration) = (read(args[1]), read(args[2]));
    if values.len() < 2 {
        let message = format!(
            "The curve length provided ({}) is less than the minimum bound (2).",
            values.len()
        );
        return Err(web.fail_dom("InvalidStateError", &message));
    }
    check_time(web, time, "Time")?;
    if duration <= 0.0 {
        let message = format!("Duration must be a finite positive number: {duration}");
        return Err(web.fail(ErrorKind::Range, &message));
    }
    let result = with(this, |own, now| own.follow(values, time, duration, now));
    settle(web, this, result)
}

/// Changes how often a parameter is read.
fn set_rate(web: &Web, this: Obj, args: &[Value]) -> Result {
    let is_slow = web.string(args[0]) == "k-rate";
    let rate = if is_slow { Rate::Control } else { Rate::Audio };
    let own = param(&this);
    if own.is_fixed && with(this, |own, _| own.rate) != rate {
        let message = "automationRate cannot be changed for this parameter";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    with(this, |own, _| own.rate = rate);
    Ok(Value::UNDEFINED)
}

/// Gives parameters that follow each other values from now on.
///
/// # Errors
///
/// Fails if one follows a list.
pub fn assign_all(web: &Web, owner: Obj, first: usize, args: &[Value]) -> Result {
    let NodeParts { engine, number, .. } = node(&owner);
    let mut graph = engine.graph();
    let now = graph.time();
    let params = &mut graph.node(*number).params[first..];
    let mut result = Ok(());
    for (own, value) in params.iter_mut().zip(args) {
        result = result.and(own.assign(read(*value) as f32, now));
    }
    drop(graph);
    settle(web, owner, result)?;
    Ok(Value::UNDEFINED)
}

/// Returns a parameter of a listener.
fn ear<const AT: usize>(web: &Web, this: Obj, _: &[Value]) -> Result {
    const NAMES: [&str; 9] = [
        "positionX",
        "positionY",
        "positionZ",
        "forwardX",
        "forwardY",
        "forwardZ",
        "upX",
        "upY",
        "upZ",
    ];
    param_of(web, this, NAMES[AT], AT)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "AudioParam",
        &[
            both(
                "value",
                |_, this, _| Ok(Value::number(with(this, |own, _| own.value()).into())),
                |web, this, args| {
                    let value = read(args[0]) as f32;
                    let result = with(this, |own, now| own.assign(value, now));
                    settle(web, this, result)
                },
            ),
            both(
                "automationRate",
                |web, this, _| {
                    let name = match with(this, |own, _| own.rate) {
                        Rate::Audio => "a-rate",
                        Rate::Control => "k-rate",
                    };
                    Ok(web.text(name))
                },
                set_rate,
            ),
            call("defaultValue", |_, this, _| {
                Ok(Value::number(with(this, |own, _| own.default).into()))
            }),
            call("minValue", |_, this, _| {
                Ok(Value::number(with(this, |own, _| own.min).into()))
            }),
            call("maxValue", |_, this, _| {
                Ok(Value::number(with(this, |own, _| own.max).into()))
            }),
            call("setValueAtTime", |web, this, args| {
                let (value, time) = (read(args[0]) as f32, read(args[1]));
                check_time(web, time, "Time")?;
                let result = with(this, |own, now| own.set(value, time, now));
                settle(web, this, result)
            }),
            call("linearRampToValueAtTime", |web, this, args| {
                ramp(web, this, args, false)
            }),
            call("exponentialRampToValueAtTime", |web, this, args| {
                ramp(web, this, args, true)
            }),
            call("setTargetAtTime", |web, this, args| {
                let (goal, time) = (read(args[0]) as f32, read(args[1]));
                let constant = read(args[2]);
                check_time(web, time, "Time")?;
                check_time(web, constant, "Time constant")?;
                let result = with(this, |own, now| own.approach(goal, time, constant, now));
                settle(web, this, result)
            }),
            call("setValueCurveAtTime", follow),
            call("cancelScheduledValues", |web, this, args| {
                let time = read(args[0]);
                check_time(web, time, "Time")?;
                with(this, |own, now| own.cancel(time, now));
                Ok(this.into())
            }),
            call("cancelAndHoldAtTime", |web, this, args| {
                let time = read(args[0]);
                check_time(web, time, "Time")?;
                with(this, |own, now| own.hold(time, now));
                Ok(this.into())
            }),
        ],
    ),
    (
        "AudioParamMap",
        &[call(STORE, |_, this, _| Ok(worklet::params(&this).into()))],
    ),
    (
        "AudioListener",
        &[
            call("positionX", ear::<0>),
            call("positionY", ear::<1>),
            call("positionZ", ear::<2>),
            call("forwardX", ear::<3>),
            call("forwardY", ear::<4>),
            call("forwardZ", ear::<5>),
            call("upX", ear::<6>),
            call("upY", ear::<7>),
            call("upZ", ear::<8>),
            call("setPosition", |web, this, args| {
                assign_all(web, this, 0, args)
            }),
            call("setOrientation", |web, this, args| {
                assign_all(web, this, 3, args)
            }),
        ],
    ),
];
