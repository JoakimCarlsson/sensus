//! Numbers of nodes that change over time.

use super::bus::Block;
use std::collections::VecDeque;
use std::sync::Arc;

/// A way to a later value.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ramp {
    /// Whether the value grows by the same factor at all times instead of by the
    /// same amount.
    is_exponential: bool,
    /// The value at the end.
    goal: f32,
    /// The time of the end.
    end: f64,
}

/// What happens from a time on.
#[derive(Clone, Debug)]
enum Shape {
    /// The value is another one.
    Set(f32),
    /// The value got somewhere along a ramp, which ends here.
    Arrive(Ramp),
    /// The value comes closer to another one.
    Approach(f32, f64),
    /// The value follows a list for some time.
    Curve(Arc<[f32]>, f64),
    /// The value stays as it is, perhaps on its way along a ramp.
    Hold(Option<Ramp>),
}

impl Shape {
    /// Returns the ramp that leads here.
    fn ramp(&self) -> Option<Ramp> {
        match self {
            Shape::Arrive(ramp) | Shape::Hold(Some(ramp)) => Some(*ramp),
            _ => None,
        }
    }
}

/// Something that happens to a parameter.
#[derive(Clone, Debug)]
struct Event {
    /// When it happens, in seconds.
    time: f64,
    /// What happens.
    shape: Shape,
}

impl Event {
    /// Returns the time from which others may follow.
    fn end(&self) -> f64 {
        match self.shape {
            Shape::Curve(_, duration) => self.time + duration,
            _ => self.time,
        }
    }

    /// Reports whether this is a curve that covers a time.
    fn covers(&self, time: f64) -> bool {
        matches!(self.shape, Shape::Curve(..)) && time >= self.time && time < self.end()
    }
}

/// What a parameter does now.
#[derive(Clone, Debug)]
struct Current {
    /// The event that happened last.
    event: Event,
    /// The value it began with.
    from: f64,
}

impl Current {
    /// Returns the value at a time that is not before the event.
    fn at(&self, time: f64) -> f64 {
        match &self.event.shape {
            Shape::Approach(goal, constant) => {
                let goal = f64::from(*goal);
                let passed = time - self.event.time;
                if *constant > 0.0 {
                    goal + (self.from - goal) * (-passed / constant).exp()
                } else {
                    goal
                }
            }
            Shape::Curve(values, duration) => {
                let last = values.len() - 1;
                let place = (time - self.event.time) * last as f64 / duration;
                if place >= last as f64 || !place.is_finite() {
                    return f64::from(values[last]);
                }
                let place = place.max(0.0);
                let before = place as usize;
                let (from, to) = (f64::from(values[before]), f64::from(values[before + 1]));
                from + (to - from) * (place - before as f64)
            }
            _ => self.from,
        }
    }
}

/// Returns the value of a ramp that began at a time with a value.
fn along(ramp: Ramp, start: f64, from: f64, time: f64) -> f64 {
    let goal = f64::from(ramp.goal);
    if time >= ramp.end {
        return goal;
    }
    let part = (time - start) / (ramp.end - start);
    if !ramp.is_exponential {
        return slope(from as f32, ramp.goal, part).into();
    }
    if from == 0.0 || (from < 0.0) != (goal < 0.0) {
        return from;
    }
    from * (goal / from).powf(part)
}

/// Returns the value after a part of the way from one value to another. Going a
/// way that starts elsewhere but is as long adds exactly as much.
fn slope(from: f32, goal: f32, part: f64) -> f32 {
    from + part as f32 * (goal - from)
}

/// Writes values that grow by the same amount, from a part of the way on.
fn slide(out: &mut [f32], (from, goal): (f32, f32), first: f64, step: f64) {
    for (at, out) in out.iter_mut().enumerate() {
        *out = slope(from, goal, first + step * at as f64);
    }
}

/// Writes values whose distance from another one changes by the same factor.
fn scale(out: &mut [f32], from: f64, mut distance: f64, factor: f64) {
    for out in out {
        *out = (from + distance) as f32;
        distance *= factor;
    }
}

/// How often a parameter is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    /// For every sample.
    Audio,
    /// Once in a while.
    Control,
}

/// Says that something cannot happen while the value follows a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlap;

/// A number of a node.
#[derive(Debug)]
pub struct Param {
    /// The value it has at first.
    pub default: f32,
    /// The smallest value.
    pub min: f32,
    /// The largest value.
    pub max: f32,
    /// How often it is read.
    pub rate: Rate,
    /// The value it had last, without what is connected.
    value: f32,
    /// What it does now, if anything ever happened.
    current: Option<Current>,
    /// What will happen, by time.
    events: VecDeque<Event>,
    /// The outputs that are added: the nodes and which of their outputs.
    pub(super) sources: Vec<(u32, u32)>,
    /// The values of the last quantum, if they differ from each other.
    values: Vec<f32>,
    /// Whether they do.
    varies: bool,
    /// The value for the whole quantum if not.
    steady: f32,
}

impl Param {
    /// Makes a parameter that is read for every sample.
    pub fn new(value: f32, min: f32, max: f32) -> Param {
        Param {
            default: value,
            min,
            max,
            rate: Rate::Audio,
            value,
            current: None,
            events: VecDeque::new(),
            sources: Vec::new(),
            values: Vec::new(),
            varies: false,
            steady: value,
        }
    }

    /// Makes a parameter that is read once in a while.
    pub fn slow(value: f32, min: f32, max: f32) -> Param {
        Param {
            rate: Rate::Control,
            ..Param::new(value, min, max)
        }
    }

    /// Returns the value it had last, without what is connected.
    pub fn value(&self) -> f32 {
        self.value
    }

    /// Gives it a value from a time on, which is now.
    ///
    /// # Errors
    ///
    /// Fails while it follows a list.
    pub fn assign(&mut self, value: f32, now: f64) -> Result<(), Overlap> {
        self.set(value, now, now)?;
        self.value = value.clamp(self.min, self.max);
        Ok(())
    }

    /// Gives it a value from a time on.
    ///
    /// # Errors
    ///
    /// Fails if it follows a list then.
    pub fn set(&mut self, value: f32, time: f64, now: f64) -> Result<(), Overlap> {
        self.insert(Event {
            time: time.max(now),
            shape: Shape::Set(value),
        })
    }

    /// Lets it change steadily until it has a value at a time.
    ///
    /// # Errors
    ///
    /// Fails if it follows a list then.
    pub fn ramp(
        &mut self,
        goal: f32,
        time: f64,
        is_exponential: bool,
        now: f64,
    ) -> Result<(), Overlap> {
        if self.current.is_none() && self.events.is_empty() {
            self.set(self.value, now, now)?;
        }
        let end = time.max(now);
        self.insert(Event {
            time: end,
            shape: Shape::Arrive(Ramp {
                is_exponential,
                goal,
                end,
            }),
        })
    }

    /// Lets it come closer to a value from a time on.
    ///
    /// # Errors
    ///
    /// Fails if it follows a list then.
    pub fn approach(
        &mut self,
        goal: f32,
        time: f64,
        constant: f64,
        now: f64,
    ) -> Result<(), Overlap> {
        self.insert(Event {
            time: time.max(now),
            shape: Shape::Approach(goal, constant),
        })
    }

    /// Lets it follow a list of at least two values from a time on.
    ///
    /// # Errors
    ///
    /// Fails if something else happens meanwhile.
    pub fn follow(
        &mut self,
        values: Arc<[f32]>,
        time: f64,
        duration: f64,
        now: f64,
    ) -> Result<(), Overlap> {
        self.insert(Event {
            time: time.max(now),
            shape: Shape::Curve(values, duration),
        })
    }

    /// Adds an event behind those that are not later.
    fn insert(&mut self, event: Event) -> Result<(), Overlap> {
        let is_curve = matches!(event.shape, Shape::Curve(..));
        let current = self.current.iter().map(|current| &current.event);
        for other in current.chain(&self.events) {
            let is_inside = is_curve && other.time > event.time && other.time < event.end();
            if other.covers(event.time) || is_inside {
                return Err(Overlap);
            }
        }
        if let Some(current) = &self.current
            && current.event.time > event.time
        {
            self.events.clear();
            self.current = None;
        }
        let place = self.events.partition_point(|own| own.time <= event.time);
        let is_set = |event: &Event| matches!(event.shape, Shape::Set(_));
        let before = place.checked_sub(1).and_then(|at| self.events.get_mut(at));
        match before {
            Some(before) if before.time == event.time && is_set(before) && is_set(&event) => {
                *before = event;
            }
            _ => self.events.insert(place, event),
        }
        Ok(())
    }

    /// Forgets all that happens from a time on.
    pub fn cancel(&mut self, time: f64, now: f64) {
        let time = time.max(now);
        let is_gone = |event: &Event| event.time >= time || event.covers(time);
        self.events.retain(|event| !is_gone(event));
        if let Some(current) = &self.current
            && is_gone(&current.event)
        {
            self.current = Some(Current {
                event: Event {
                    time: now,
                    shape: Shape::Set(self.value),
                },
                from: f64::from(self.value),
            });
        }
    }

    /// Forgets all that happens from a time on and keeps the value of then.
    pub fn hold(&mut self, time: f64, now: f64) {
        let time = time.max(now);
        let mut place = self.events.partition_point(|event| event.time <= time);
        let ramp = self.events.get(place).and_then(|event| event.shape.ramp());
        let starts = |event: &Event| event.time == time && event.covers(time);
        if self.events.range(..place).next_back().is_some_and(starts) {
            place -= 1;
        }
        self.events.truncate(place);
        let before = self.events.back();
        let before = before.or(self.current.as_ref().map(|current| &current.event));
        let moves = before.is_some_and(|event| match event.shape {
            Shape::Approach(..) => true,
            Shape::Curve(..) => event.end() > time,
            _ => false,
        });
        if ramp.is_some() || moves {
            self.events.push_back(Event {
                time,
                shape: Shape::Hold(ramp),
            });
        }
    }

    /// Lets all happen that is due at a time.
    fn advance(&mut self, time: f64) {
        while let Some(event) = self.events.pop_front_if(|event| event.time <= time) {
            let before = |time: f64| match &self.current {
                Some(current) => current.at(time),
                None => f64::from(self.value),
            };
            let from = match &event.shape {
                Shape::Set(value) => f64::from(*value),
                Shape::Arrive(ramp) => f64::from(ramp.goal),
                Shape::Curve(values, _) => f64::from(values[0]),
                Shape::Approach(..) => before(event.time),
                Shape::Hold(None) => f64::from(before(event.time) as f32),
                Shape::Hold(Some(ramp)) => {
                    let start = self.current.as_ref().map_or(0.0, |own| own.event.end());
                    f64::from(along(*ramp, start, before(start), event.time) as f32)
                }
            };
            self.current = Some(Current { event, from });
        }
    }

    /// Computes the values of some samples. Returns whether they differ.
    fn fill(&mut self, start: u64, rate: f64, out: &mut [f32]) -> bool {
        if self.current.is_none() && self.events.is_empty() {
            out[0] = self.value;
            return false;
        }
        let mut varies = false;
        let mut at = 0;
        while at < out.len() {
            let time = (start + at as u64) as f64 / rate;
            self.advance(time);
            let next = self.events.front();
            let mut until = out.len();
            if let Some(next) = next {
                let mut frame = (next.time * rate).ceil();
                if (frame - 1.0) / rate >= next.time {
                    frame -= 1.0;
                }
                let far = (frame - start as f64).min(until as f64);
                until = (far as usize).max(at + 1);
            }
            varies |= until < out.len();
            let ramp = next.and_then(|next| next.shape.ramp());
            let part = &mut out[at..until];
            let times = |at: usize| (start + at as u64) as f64 / rate;
            if let Some(ramp) = ramp {
                let current = match self.current.take() {
                    Some(current) if !matches!(current.event.shape, Shape::Approach(..)) => current,
                    other => {
                        let from = other.map_or(f64::from(self.value), |other| other.at(time));
                        let shape = Shape::Set(from as f32);
                        Current {
                            event: Event { time, shape },
                            from,
                        }
                    }
                };
                let begin = current.event.end();
                let from = current.at(begin);
                if time >= begin && ramp.end > begin {
                    let first = (time - begin) / (ramp.end - begin);
                    let steps = (ramp.end - begin) * rate;
                    let goal = f64::from(ramp.goal);
                    if !ramp.is_exponential {
                        slide(part, (from as f32, ramp.goal), first, 1.0 / steps);
                    } else if from == 0.0 || (from < 0.0) != (goal < 0.0) {
                        part.fill(from as f32);
                    } else {
                        let first = along(ramp, begin, from, time);
                        scale(part, 0.0, first, (goal / from).powf(1.0 / steps));
                    }
                } else {
                    for (offset, out) in part.iter_mut().enumerate() {
                        let time = times(at + offset);
                        *out = if time < begin {
                            current.at(time) as f32
                        } else {
                            along(ramp, begin, from, time) as f32
                        };
                    }
                }
                self.current = Some(current);
                varies = true;
            } else if let Some(current) = &self.current {
                let is_still = match current.event.shape {
                    Shape::Approach(..) => false,
                    Shape::Curve(..) => time >= current.event.end(),
                    _ => true,
                };
                if is_still {
                    part.fill(current.at(time) as f32);
                } else if let Shape::Approach(goal, constant) = current.event.shape
                    && constant > 0.0
                {
                    let goal = f64::from(goal);
                    let step = (-1.0 / (constant * rate)).exp();
                    scale(part, goal, current.at(time) - goal, step);
                    varies = true;
                } else {
                    for (offset, out) in part.iter_mut().enumerate() {
                        *out = current.at(times(at + offset)) as f32;
                    }
                    varies = true;
                }
            } else {
                part.fill(self.value);
            }
            self.value = out[until - 1].clamp(self.min, self.max);
            at = until;
        }
        varies
    }

    /// Computes the values of a quantum of a size. `input` is the sum of what is
    /// connected.
    pub(super) fn compute(&mut self, start: u64, rate: f64, size: usize, input: Option<&Block>) {
        let (min, max, default) = (self.min, self.max, self.default);
        let tidy = |value: f32| {
            if value.is_nan() {
                default
            } else {
                value.clamp(min, max)
            }
        };
        let mut values = std::mem::take(&mut self.values);
        values.resize(size, 0.0);
        let count = match self.rate {
            Rate::Audio => size,
            Rate::Control => 1,
        };
        self.varies = self.fill(start, rate, &mut values[..count]) && count > 1;
        match input {
            Some(input) if count > 1 => {
                if !self.varies {
                    let steady = values[0];
                    values.fill(steady);
                }
                self.varies = true;
                for (value, input) in values.iter_mut().zip(input) {
                    *value = tidy(*value + input);
                }
            }
            Some(input) => self.steady = tidy(values[0] + input[0]),
            None if self.varies => {
                for value in &mut values {
                    *value = tidy(*value);
                }
            }
            None => self.steady = tidy(values[0]),
        }
        if self.varies {
            self.steady = values[0];
        }
        self.values = values;
    }

    /// Returns the values of the quantum if they differ.
    pub fn varying(&self) -> Option<&[f32]> {
        self.varies.then_some(&self.values[..])
    }

    /// Returns the value at the start of the quantum.
    pub fn first(&self) -> f32 {
        self.steady
    }

    /// Returns the value for a sample of the quantum.
    pub fn at(&self, sample: usize) -> f32 {
        if self.varies {
            self.values[sample]
        } else {
            self.steady
        }
    }
}
