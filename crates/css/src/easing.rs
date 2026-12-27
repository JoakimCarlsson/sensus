//! How animations speed up and slow down.

use crate::parse::{Context, parse};
use crate::property::Property;
use crate::value::{Function, Value};
use crate::word::Word;

/// Where the jumps of steps are.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Jump {
    /// At the start of each step.
    Start,
    /// At the end of each step.
    End,
    /// Neither at the start nor at the end.
    None,
    /// At the start and at the end.
    Both,
}

/// Turns the share of the time that passed into how far something is.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Easing {
    /// Always at the same speed.
    #[default]
    Linear,
    /// Along a curve with two points that pull at it.
    Curve([f64; 4]),
    /// In jumps.
    Steps(f64, Steps),
    /// Straight from point to point: the time and how far it is then.
    Points(Vec<(f64, f64)>),
}

/// Where steps jump.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Steps(Jump);

impl Easing {
    /// Reads one easing from the text of a program. Returns it with the way it
    /// is written.
    pub fn parse(text: &str) -> Option<(Easing, String)> {
        let property = Property::ANIMATION_TIMING_FUNCTION;
        let mut found = Vec::new();
        if !parse(property, text, Context::default(), &mut found) {
            return None;
        }
        let (_, value) = found.pop()?;
        let is_one = !matches!(value, Value::List(_) | Value::Raw(_));
        let is_global = value.word().is_some_and(Word::is_global);
        (is_one && !is_global).then(|| (Easing::of(&value), value.to_string()))
    }

    /// Returns the easing a value stands for.
    pub fn of(value: &Value) -> Easing {
        match value {
            Value::Word(Word::EASE) => Easing::Curve([0.25, 0.1, 0.25, 1.0]),
            Value::Word(Word::EASE_IN) => Easing::Curve([0.42, 0.0, 1.0, 1.0]),
            Value::Word(Word::EASE_OUT) => Easing::Curve([0.0, 0.0, 0.58, 1.0]),
            Value::Word(Word::EASE_IN_OUT) => Easing::Curve([0.42, 0.0, 0.58, 1.0]),
            Value::Word(Word::STEP_START) => Easing::Steps(1.0, Steps(Jump::Start)),
            Value::Word(Word::STEP_END) => Easing::Steps(1.0, Steps(Jump::End)),
            Value::Function(function) => Easing::of_function(function),
            _ => Easing::Linear,
        }
    }

    /// Returns the easing a function stands for.
    fn of_function(function: &Function) -> Easing {
        let numbers = function.items.iter().filter_map(Value::number);
        match function.name {
            Word::CUBIC_BEZIER => {
                let numbers: Vec<f64> = numbers.collect();
                <[f64; 4]>::try_from(numbers).map_or(Easing::Linear, Easing::Curve)
            }
            Word::STEPS => {
                let jump = match function.items.iter().find_map(Value::word) {
                    Some(Word::START | Word::JUMP_START) => Jump::Start,
                    Some(Word::JUMP_NONE) => Jump::None,
                    Some(Word::JUMP_BOTH) => Jump::Both,
                    _ => Jump::End,
                };
                let least = if jump == Jump::None { 2.0 } else { 1.0 };
                let count = { numbers }.next().unwrap_or(1.0).max(least);
                Easing::Steps(count, Steps(jump))
            }
            Word::LINEAR => Easing::Points(points(&function.items)),
            _ => Easing::Linear,
        }
    }

    /// Returns how far something is after a share of its time. `is_before`
    /// tells whether that is before a jump at the same time.
    pub fn at(&self, share: f64, is_before: bool) -> f64 {
        match self {
            Easing::Linear => share,
            Easing::Curve(points) => curve(*points, share),
            Easing::Steps(count, Steps(jump)) => {
                let mut step = (share * count).floor();
                if matches!(jump, Jump::Start | Jump::Both) {
                    step += 1.0;
                }
                if is_before && (share * count).fract() == 0.0 {
                    step -= 1.0;
                }
                if share >= 0.0 && step < 0.0 {
                    step = 0.0;
                }
                let jumps = match jump {
                    Jump::None => count - 1.0,
                    Jump::Both => count + 1.0,
                    _ => *count,
                };
                if share <= 1.0 && step > jumps {
                    step = jumps;
                }
                step / jumps
            }
            Easing::Points(points) => along(points, share),
        }
    }
}

/// Works out easings: numbers are brought into their range and points get the
/// times that were left out.
pub fn settle(value: &Value) -> Value {
    match value {
        Value::List(items) => Value::list(items.iter().map(settle).collect()),
        Value::Function(function) => match function.name {
            Word::CUBIC_BEZIER => {
                let mut items = function.items.clone();
                for item in items.iter_mut().step_by(4) {
                    if let Value::Number(number) = item {
                        *number = number.clamp(0.0, 1.0);
                    }
                }
                Value::function(function.name, items)
            }
            Word::STEPS => {
                let mut items = function.items.clone();
                let least = match items.iter().any(|item| item.is(Word::JUMP_NONE)) {
                    true => 2.0,
                    false => 1.0,
                };
                if let Value::Number(number) = &mut items[0] {
                    *number = (*number + 0.5).floor().max(least);
                }
                Value::function(function.name, items)
            }
            Word::LINEAR => {
                let mut items = Vec::new();
                for (time, output) in points(&function.items) {
                    if !items.is_empty() {
                        items.push(Value::Mark(','));
                    }
                    items.extend([Value::Number(output), Value::Percent(time * 100.0)]);
                }
                Value::function(function.name, items)
            }
            _ => value.clone(),
        },
        _ => value.clone(),
    }
}

/// Reads the points of `linear()` and fills in the times that were left out.
fn points(items: &[Value]) -> Vec<(f64, f64)> {
    let mut found: Vec<(Option<f64>, f64)> = Vec::new();
    for stop in items.split(|item| *item == Value::Mark(',')) {
        let output = stop.iter().find_map(Value::number).unwrap_or(0.0);
        let mut times = stop
            .iter()
            .filter(|item| item.number().is_none())
            .filter_map(Value::share);
        found.push((times.next(), output));
        if let Some(time) = times.next() {
            found.push((Some(time), output));
        }
    }
    if let Some(first) = found.first_mut() {
        first.0.get_or_insert(0.0);
    }
    let mut most = f64::NEG_INFINITY;
    let count = found.len();
    if count > 1 {
        found[count - 1].0.get_or_insert(1.0);
    }
    for time in found.iter_mut().filter_map(|point| point.0.as_mut()) {
        *time = time.max(most);
        most = *time;
    }
    let mut made: Vec<(f64, f64)> = Vec::with_capacity(count);
    for at in 0..count {
        let (time, output) = found[at];
        let time = time.unwrap_or_else(|| {
            let known = found[at..].iter().position(|point| point.0.is_some());
            let left = known.unwrap_or(1) as f64;
            let end = known.and_then(|known| found[at + known].0).unwrap_or(1.0);
            let start = made[at - 1].0;
            start + (end - start) / (left + 1.0)
        });
        made.push((time, output));
    }
    made
}

/// Returns the height of straight lines between points.
fn along(points: &[(f64, f64)], share: f64) -> f64 {
    let [first, .., last] = points else {
        return points.first().map_or(share, |point| point.1);
    };
    let place = points.iter().rposition(|point| point.0 <= share);
    let at = match place {
        None => {
            if points[1].0 == first.0 {
                return first.1;
            }
            0
        }
        Some(at) if at + 1 == points.len() => {
            if points[at - 1].0 == last.0 {
                return last.1;
            }
            at - 1
        }
        Some(at) => at,
    };
    let (one, other) = (points[at], points[at + 1]);
    if other.0 == one.0 {
        return other.1;
    }
    one.1 + (other.1 - one.1) * (share - one.0) / (other.0 - one.0)
}

/// Returns the height of a curve from 0, 0 to 1, 1 at a place.
fn curve([x1, y1, x2, y2]: [f64; 4], x: f64) -> f64 {
    if x <= 0.0 {
        let slope = if x1 > 0.0 {
            y1 / x1
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2
        } else if y1 == 0.0 && y2 == 0.0 {
            1.0
        } else {
            0.0
        };
        return slope * x;
    }
    if x >= 1.0 {
        let slope = if x2 < 1.0 {
            (y2 - 1.0) / (x2 - 1.0)
        } else if y2 == 1.0 && x1 < 1.0 {
            (y1 - 1.0) / (x1 - 1.0)
        } else if y2 == 1.0 && y1 == 1.0 {
            1.0
        } else {
            0.0
        };
        return 1.0 + slope * (x - 1.0);
    }
    let along = |one: f64, two: f64, t: f64| {
        let rest = 1.0 - t;
        3.0 * rest * rest * t * one + 3.0 * rest * t * t * two + t * t * t
    };
    let (mut low, mut high) = (0.0, 1.0);
    let mut t = x;
    for _ in 0..60 {
        let own = along(x1, x2, t);
        if (own - x).abs() < 1e-12 {
            break;
        }
        if own < x {
            low = t;
        } else {
            high = t;
        }
        let slope = 3.0 * (1.0 - t).powi(2) * x1
            + 6.0 * (1.0 - t) * t * (x2 - x1)
            + 3.0 * t * t * (1.0 - x2);
        let next = t - (own - x) / slope;
        t = if slope > 1e-9 && next > low && next < high {
            next
        } else {
            (low + high) / 2.0
        };
    }
    along(y1, y2, t)
}

#[cfg(test)]
mod tests {
    use super::Easing;

    /// Returns how far an easing is at a time.
    fn at(text: &str, share: f64) -> f64 {
        let (easing, _) = Easing::parse(text).expect("it is valid");
        easing.at(share, false)
    }

    #[test]
    fn eases() {
        assert!((at("ease", 0.5) - 0.802_403).abs() < 1e-5);
        assert_eq!(at("steps(4)", 0.3), 0.25);
        assert_eq!(at("steps(4, start)", 0.3), 0.5);
        assert_eq!(at("steps(3, jump-none)", 0.5), 0.5);
        assert!((at("linear(0, 1 20%, 0.5, 0)", 0.6) - 0.5).abs() < 1e-9);
        assert_eq!(at("linear(0, 1)", 1.5), 1.5);
        assert!(Easing::parse("ease, ease").is_none());
        assert!(Easing::parse("inherit").is_none());
    }
}
