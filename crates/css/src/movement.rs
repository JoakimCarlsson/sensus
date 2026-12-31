//! Mixing the ways boxes are moved, turned and scaled.

use crate::animate::Way;
use crate::calc::Calc;
use crate::parse::from_calc;
use crate::transform::Matrix;
use crate::value::{Function, Unit, Value};
use crate::word::Word;
use std::rc::Rc;

/// A function of `transform` in the most general way to write its kind.
#[derive(Clone, Debug)]
enum Step {
    /// Moves, with whether it can move in depth.
    Move([Value; 3], bool),
    /// Scales, with whether it can scale depth.
    Scale([f64; 3], bool),
    /// Turns around a direction by degrees, with whether that can be any.
    Turn([f64; 3], f64, bool),
    /// Slants, with its name.
    Slant(Word, f64, f64),
    /// Makes far things smaller. Holds one divided by the distance.
    Far(f64),
    /// Any other map.
    Map(Matrix),
}

/// Returns degrees.
fn degrees(value: &Value) -> f64 {
    value.canonical().unwrap_or(0.0)
}

impl Step {
    /// Reads a function.
    fn read(function: &Function) -> Option<Step> {
        let items: Vec<&Value> = function
            .items
            .iter()
            .filter(|item| !matches!(item, Value::Mark(_)))
            .collect();
        let size = |at: usize| items.get(at).map_or(Value::ZERO, |item| (*item).clone());
        let share = |at: usize| items.get(at).and_then(|item| item.share());
        let angle = |at: usize| items.get(at).map_or(0.0, |item| degrees(item));
        let none = || Value::ZERO;
        Some(match function.name {
            Word::TRANSLATE => Step::Move([size(0), size(1), none()], false),
            Word::TRANSLATEX => Step::Move([size(0), none(), none()], false),
            Word::TRANSLATEY => Step::Move([none(), size(0), none()], false),
            Word::TRANSLATEZ => Step::Move([none(), none(), size(0)], true),
            Word::TRANSLATE3D => Step::Move([size(0), size(1), size(2)], true),
            Word::SCALE => {
                let x = share(0)?;
                Step::Scale([x, share(1).unwrap_or(x), 1.0], false)
            }
            Word::SCALEX => Step::Scale([share(0)?, 1.0, 1.0], false),
            Word::SCALEY => Step::Scale([1.0, share(0)?, 1.0], false),
            Word::SCALEZ => Step::Scale([1.0, 1.0, share(0)?], true),
            Word::SCALE3D => Step::Scale([share(0)?, share(1)?, share(2)?], true),
            Word::ROTATE | Word::ROTATEZ => {
                Step::Turn([0.0, 0.0, 1.0], angle(0), function.name != Word::ROTATE)
            }
            Word::ROTATEX => Step::Turn([1.0, 0.0, 0.0], angle(0), true),
            Word::ROTATEY => Step::Turn([0.0, 1.0, 0.0], angle(0), true),
            Word::ROTATE3D => Step::Turn([share(0)?, share(1)?, share(2)?], angle(3), true),
            Word::SKEW | Word::SKEWX => Step::Slant(function.name, angle(0), angle(1)),
            Word::SKEWY => Step::Slant(function.name, 0.0, angle(0)),
            Word::PERSPECTIVE => match items.first() {
                Some(own) if own.word().is_none() => Step::Far(1.0 / own.resolve(0.0)?.max(1.0)),
                _ => Step::Far(0.0),
            },
            _ => Step::Map(Matrix::of(function, (0.0, 0.0))?),
        })
    }

    /// Returns what changes nothing, of the same kind.
    fn nothing(&self) -> Step {
        match self {
            Step::Move(_, is_deep) => Step::Move([Value::ZERO, Value::ZERO, Value::ZERO], *is_deep),
            Step::Scale(_, is_deep) => Step::Scale([1.0; 3], *is_deep),
            Step::Turn(axis, _, is_any) => Step::Turn(*axis, 0.0, *is_any),
            Step::Slant(name, ..) => Step::Slant(*name, 0.0, 0.0),
            Step::Far(_) => Step::Far(0.0),
            Step::Map(_) => Step::Map(Matrix::IDENTITY),
        }
    }

    /// Mixes two functions of the same kind.
    fn mix(&self, other: &Step, way: Way) -> Option<Value> {
        let number = Value::Number;
        let marks = |items: Vec<Value>| {
            let count = items.len();
            let mut made = Vec::with_capacity(count * 2);
            for (at, item) in items.into_iter().enumerate() {
                if at > 0 {
                    made.push(Value::Mark(','));
                }
                made.push(item);
            }
            made
        };
        Some(match (self, other) {
            (Step::Move(own, deep), Step::Move(to, other_deep)) => {
                let mut items: Vec<Value> = own
                    .iter()
                    .zip(to)
                    .map(|(own, to)| length(own, to, way))
                    .collect();
                if *deep || *other_deep {
                    Value::function(Word::TRANSLATE3D, marks(items))
                } else {
                    items.pop();
                    Value::function(Word::TRANSLATE, marks(items))
                }
            }
            (Step::Scale(own, deep), Step::Scale(to, other_deep)) => {
                let parts = own.iter().zip(to);
                let mut items: Vec<Value> = parts
                    .map(|(own, to)| number(way.mix_factor(*own, *to)))
                    .collect();
                if *deep || *other_deep {
                    Value::function(Word::SCALE3D, marks(items))
                } else {
                    items.pop();
                    Value::function(Word::SCALE, marks(items))
                }
            }
            (Step::Turn(axis, own, is_any), Step::Turn(other_axis, to, is_other_any)) => {
                let (axis, angle) = turn((*axis, *own), (*other_axis, *to), way);
                let angle = Value::Size(angle, Unit::Deg);
                if *is_any || *is_other_any {
                    let mut items: Vec<Value> = axis.into_iter().map(number).collect();
                    items.push(angle);
                    Value::function(Word::ROTATE3D, marks(items))
                } else {
                    Value::function(Word::ROTATE, vec![angle])
                }
            }
            (Step::Slant(name, x, y), Step::Slant(other, to_x, to_y)) if name == other => {
                let (x, y) = (way.mix(*x, *to_x), way.mix(*y, *to_y));
                let angle = |own: f64| Value::Size(own, Unit::Deg);
                match *name {
                    Word::SKEWX => Value::function(*name, vec![angle(x)]),
                    Word::SKEWY => Value::function(*name, vec![angle(y)]),
                    _ => Value::function(*name, marks(vec![angle(x), angle(y)])),
                }
            }
            (Step::Far(own), Step::Far(to)) => {
                let made = way.mix(*own, *to);
                let distance = if made <= 0.0 {
                    Word::NONE.into()
                } else {
                    Value::px(1.0 / made)
                };
                Value::function(Word::PERSPECTIVE, vec![distance])
            }
            (Step::Map(own), Step::Map(to)) => map_value(&mix_maps(own, to, way)?),
            _ => return None,
        })
    }

    /// Reports whether two functions are of the same kind.
    fn is_like(&self, other: &Step) -> bool {
        match (self, other) {
            (Step::Slant(own, ..), Step::Slant(to, ..)) => own == to,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

/// Mixes two lengths.
fn length(one: &Value, other: &Value, way: Way) -> Value {
    match (one, other) {
        (Value::Size(own, Unit::Px), Value::Size(to, Unit::Px)) => Value::px(way.mix(*own, *to)),
        (Value::Percent(own), Value::Percent(to)) => Value::Percent(way.mix(*own, *to)),
        _ => {
            let (first, second) = way.weights();
            let part = |value: &Value, share: f64| {
                let own = match value {
                    Value::Calc(calc) => (**calc).clone(),
                    other => Calc::Leaf(other.clone()),
                };
                Calc::Product(vec![own, Calc::Leaf(Value::Number(share))])
            };
            from_calc(Calc::Sum(vec![part(one, first), part(other, second)]).simplify())
        }
    }
}

/// Returns a map as a function.
fn map_value(map: &Matrix) -> Value {
    let (name, numbers) = if map.is_flat() {
        (Word::MATRIX, map.plane().to_vec())
    } else {
        (Word::MATRIX3D, map.0.to_vec())
    };
    let mut items = Vec::with_capacity(numbers.len() * 2);
    for number in numbers {
        if !items.is_empty() {
            items.push(Value::Mark(','));
        }
        items.push(Value::Number(number));
    }
    Value::function(name, items)
}

/// Returns a direction with the length 1.
fn unit(axis: [f64; 3]) -> Option<[f64; 3]> {
    let length = axis.iter().map(|part| part * part).sum::<f64>().sqrt();
    (length > 0.0).then(|| axis.map(|part| part / length))
}

/// Mixes two turns.
fn turn(one: ([f64; 3], f64), other: ([f64; 3], f64), way: Way) -> ([f64; 3], f64) {
    let (own, to) = (unit(one.0), unit(other.0));
    let is_near =
        |own: &[f64; 3], to: &[f64; 3]| own.iter().zip(to).all(|(own, to)| (own - to).abs() < 1e-6);
    match (&own, &to) {
        _ if one.1 == 0.0 || own.is_none() => (other.0, way.mix(0.0, other.1)),
        _ if other.1 == 0.0 || to.is_none() => (one.0, way.mix(one.1, 0.0)),
        (Some(own), Some(to)) if is_near(own, to) => (one.0, way.mix(one.1, other.1)),
        (Some(own), Some(to)) => {
            let (own, to) = (spin(*own, one.1), spin(*to, other.1));
            let made = match way {
                Way::Between(share) => slerp(own, to, share),
                _ => multiply(own, to),
            };
            let angle = made[3].clamp(-1.0, 1.0).acos();
            let axis = unit([made[0], made[1], made[2]]).unwrap_or([0.0, 0.0, 1.0]);
            (axis, (angle * 2.0).to_degrees())
        }
        _ => (other.0, other.1),
    }
}

/// Returns a turn as a quaternion.
fn spin(axis: [f64; 3], angle: f64) -> [f64; 4] {
    let half = angle.to_radians() / 2.0;
    let sine = half.sin();
    [axis[0] * sine, axis[1] * sine, axis[2] * sine, half.cos()]
}

/// Returns the turn that does two others.
fn multiply(one: [f64; 4], other: [f64; 4]) -> [f64; 4] {
    let ([a, b, c, w], [x, y, z, v]) = (one, other);
    [
        w * x + a * v + b * z - c * y,
        w * y - a * z + b * v + c * x,
        w * z + a * y - b * x + c * v,
        w * v - a * x - b * y - c * z,
    ]
}

/// Returns a turn between two others.
fn slerp(one: [f64; 4], other: [f64; 4], share: f64) -> [f64; 4] {
    let mut product: f64 = one.iter().zip(&other).map(|(own, to)| own * to).sum();
    let mut to = other;
    if product < 0.0 {
        product = -product;
        to = to.map(|part| -part);
    }
    if product.abs() >= 1.0 - 1e-9 {
        return one;
    }
    let angle = product.acos();
    let sine = angle.sin();
    let first = ((1.0 - share) * angle).sin() / sine;
    let second = (share * angle).sin() / sine;
    std::array::from_fn(|at| one[at] * first + to[at] * second)
}

/// A map of the plane taken apart.
struct Flat {
    /// How far it moves.
    shift: [f64; 2],
    /// How it scales.
    scale: [f64; 2],
    /// How far it turns, in degrees.
    angle: f64,
    /// What is left.
    rest: [f64; 4],
}

impl Flat {
    /// Takes a map of the plane apart.
    fn new([a, b, c, d, e, f]: [f64; 6]) -> Flat {
        let mut scale = [a.hypot(b), c.hypot(d)];
        if a * d - b * c < 0.0 {
            if a < d {
                scale[0] = -scale[0];
            } else {
                scale[1] = -scale[1];
            }
        }
        let over = |own: f64, by: f64| if by == 0.0 { own } else { own / by };
        let (a, b) = (over(a, scale[0]), over(b, scale[0]));
        let (c, d) = (over(c, scale[1]), over(d, scale[1]));
        let angle = b.atan2(a);
        let mut rest = [a, b, c, d];
        if angle != 0.0 {
            let (sine, cosine) = (-b, a);
            rest = [
                cosine * a + sine * c,
                cosine * b + sine * d,
                -sine * a + cosine * c,
                -sine * b + cosine * d,
            ];
        }
        Flat {
            shift: [e, f],
            scale,
            angle: angle.to_degrees(),
            rest,
        }
    }

    /// Puts it together again.
    fn join(&self) -> Matrix {
        let (sine, cosine) = self.angle.to_radians().sin_cos();
        let [a, b, c, d] = self.rest;
        let [x, y] = self.scale;
        Matrix::flat([
            (cosine * a + sine * c) * x,
            (cosine * b + sine * d) * x,
            (-sine * a + cosine * c) * y,
            (-sine * b + cosine * d) * y,
            self.shift[0],
            self.shift[1],
        ])
    }
}

/// Mixes two maps of the plane.
fn mix_flat(one: &Matrix, other: &Matrix, way: Way) -> Matrix {
    let (mut own, mut to) = (Flat::new(one.plane()), Flat::new(other.plane()));
    let is_mirrored =
        own.scale[0] < 0.0 && to.scale[1] < 0.0 || own.scale[1] < 0.0 && to.scale[0] < 0.0;
    if is_mirrored {
        own.scale = own.scale.map(|part| -part);
        own.angle += if own.angle < 0.0 { 180.0 } else { -180.0 };
    }
    if matches!(way, Way::Between(_)) && (own.angle - to.angle).abs() > 180.0 {
        if own.angle > to.angle {
            own.angle -= 360.0;
        } else {
            to.angle -= 360.0;
        }
    }
    let usual = [1.0, 0.0, 0.0, 1.0];
    Flat {
        shift: std::array::from_fn(|at| way.mix(own.shift[at], to.shift[at])),
        scale: std::array::from_fn(|at| way.mix_factor(own.scale[at], to.scale[at])),
        angle: way.mix(own.angle, to.angle),
        rest: std::array::from_fn(|at| match way {
            Way::Between(_) => way.mix(own.rest[at], to.rest[at]),
            _ => own.rest[at] + to.rest[at] - usual[at],
        }),
    }
    .join()
}

/// A map of space taken apart.
struct Deep {
    /// How far it moves.
    shift: [f64; 3],
    /// How it scales.
    scale: [f64; 3],
    /// How it slants: by the second and third direction.
    slant: [f64; 3],
    /// What makes far things smaller.
    far: [f64; 4],
    /// How it turns.
    spin: [f64; 4],
}

/// Returns the product of two directions.
fn dot(one: [f64; 3], other: [f64; 3]) -> f64 {
    one.iter().zip(&other).map(|(own, to)| own * to).sum()
}

/// Returns a direction with a share of another one.
fn combine(one: [f64; 3], other: [f64; 3], first: f64, second: f64) -> [f64; 3] {
    std::array::from_fn(|at| one[at] * first + other[at] * second)
}

impl Deep {
    /// Takes a map apart, if that is possible.
    fn new(map: &Matrix) -> Option<Deep> {
        let whole = map.0[15];
        if whole == 0.0 {
            return None;
        }
        let own = map.0.map(|part| part / whole);
        let mut plain = own;
        (plain[3], plain[7], plain[11], plain[15]) = (0.0, 0.0, 0.0, 1.0);
        let inverse = Matrix(plain).inverse()?;
        let has_far = own[3] != 0.0 || own[7] != 0.0 || own[11] != 0.0;
        let far = if has_far {
            let right = [own[3], own[7], own[11], own[15]];
            std::array::from_fn(|column| {
                (0..4)
                    .map(|row| right[row] * inverse.0[column * 4 + row])
                    .sum::<f64>()
            })
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };
        let shift = [own[12], own[13], own[14]];
        let mut rows: [[f64; 3]; 3] =
            std::array::from_fn(|row| std::array::from_fn(|at| own[row * 4 + at]));
        let length = |row: [f64; 3]| dot(row, row).sqrt();
        let normal =
            |row: [f64; 3], by: f64| row.map(|part| if by == 0.0 { part } else { part / by });
        let mut scale = [0.0; 3];
        let mut slant = [0.0; 3];
        scale[0] = length(rows[0]);
        rows[0] = normal(rows[0], scale[0]);
        slant[0] = dot(rows[0], rows[1]);
        rows[1] = combine(rows[1], rows[0], 1.0, -slant[0]);
        scale[1] = length(rows[1]);
        rows[1] = normal(rows[1], scale[1]);
        slant[0] /= if scale[1] == 0.0 { 1.0 } else { scale[1] };
        slant[1] = dot(rows[0], rows[2]);
        rows[2] = combine(rows[2], rows[0], 1.0, -slant[1]);
        slant[2] = dot(rows[1], rows[2]);
        rows[2] = combine(rows[2], rows[1], 1.0, -slant[2]);
        scale[2] = length(rows[2]);
        rows[2] = normal(rows[2], scale[2]);
        let by = if scale[2] == 0.0 { 1.0 } else { scale[2] };
        slant[1] /= by;
        slant[2] /= by;
        let cross = [
            rows[1][1] * rows[2][2] - rows[1][2] * rows[2][1],
            rows[1][2] * rows[2][0] - rows[1][0] * rows[2][2],
            rows[1][0] * rows[2][1] - rows[1][1] * rows[2][0],
        ];
        if dot(rows[0], cross) < 0.0 {
            scale = scale.map(|part| -part);
            rows = rows.map(|row| row.map(|part| -part));
        }
        let root = |number: f64| 0.5 * number.max(0.0).sqrt();
        let (a, b, c) = (rows[0][0], rows[1][1], rows[2][2]);
        let mut spin = [
            root(1.0 + a - b - c),
            root(1.0 - a + b - c),
            root(1.0 - a - b + c),
            root(1.0 + a + b + c),
        ];
        if rows[2][1] > rows[1][2] {
            spin[0] = -spin[0];
        }
        if rows[0][2] > rows[2][0] {
            spin[1] = -spin[1];
        }
        if rows[1][0] > rows[0][1] {
            spin[2] = -spin[2];
        }
        Some(Deep {
            shift,
            scale,
            slant,
            far,
            spin,
        })
    }

    /// Puts it together again.
    fn join(&self) -> Matrix {
        let mut made = Matrix::IDENTITY;
        for at in 0..4 {
            made.0[at * 4 + 3] = self.far[at];
        }
        let [x, y, z] = self.shift;
        made = made.after(&Matrix::translation(x, y, z));
        let [x, y, z, w] = self.spin;
        let mut turned = Matrix::IDENTITY;
        turned.0[0] = 1.0 - 2.0 * (y * y + z * z);
        turned.0[1] = 2.0 * (x * y + z * w);
        turned.0[2] = 2.0 * (x * z - y * w);
        turned.0[4] = 2.0 * (x * y - z * w);
        turned.0[5] = 1.0 - 2.0 * (x * x + z * z);
        turned.0[6] = 2.0 * (y * z + x * w);
        turned.0[8] = 2.0 * (x * z + y * w);
        turned.0[9] = 2.0 * (y * z - x * w);
        turned.0[10] = 1.0 - 2.0 * (x * x + y * y);
        made = made.after(&turned);
        for (place, slant) in [(9, self.slant[2]), (8, self.slant[1]), (4, self.slant[0])] {
            if slant != 0.0 {
                let mut own = Matrix::IDENTITY;
                own.0[place] = slant;
                made = made.after(&own);
            }
        }
        let [x, y, z] = self.scale;
        made.after(&Matrix::scaling(x, y, z))
    }
}

/// Mixes two maps, if that is possible. What is between equal ones is exact.
pub fn mix_maps(one: &Matrix, other: &Matrix, way: Way) -> Option<Matrix> {
    if one.is_flat() && other.is_flat() {
        let is_singular = |map: &Matrix| {
            let [a, b, c, d, ..] = map.plane();
            (a * d - b * c).abs() < 1e-12
        };
        if is_singular(one) || is_singular(other) {
            return None;
        }
        if one == other && matches!(way, Way::Between(_)) {
            return Some(*one);
        }
        return Some(mix_flat(one, other, way));
    }
    if one == other && matches!(way, Way::Between(_)) {
        return Some(*one);
    }
    let (own, to) = (Deep::new(one)?, Deep::new(other)?);
    let spin = match way {
        Way::Between(share) => slerp(own.spin, to.spin, share),
        _ => multiply(own.spin, to.spin),
    };
    let mixed = |own: &[f64; 3], to: &[f64; 3]| std::array::from_fn(|at| way.mix(own[at], to[at]));
    let made = Deep {
        shift: mixed(&own.shift, &to.shift),
        scale: std::array::from_fn(|at| way.mix_factor(own.scale[at], to.scale[at])),
        slant: mixed(&own.slant, &to.slant),
        far: std::array::from_fn(|at| match (way, at) {
            (Way::Between(_), _) => way.mix(own.far[at], to.far[at]),
            (_, 3) => own.far[3] + to.far[3] - 1.0,
            _ => own.far[at] + to.far[at],
        }),
        spin,
    };
    Some(made.join())
}

/// Returns the functions of a value.
fn functions(value: &Value) -> Option<Vec<&Function>> {
    if value.is(Word::NONE) {
        return Some(Vec::new());
    }
    value.items().iter().map(Value::as_function).collect()
}

/// Mixes two values of `transform`.
pub fn transforms(one: &Value, other: &Value, way: Way) -> Option<Value> {
    let (own, to) = (functions(one)?, functions(other)?);
    if own.is_empty() && to.is_empty() {
        return Some(Word::NONE.into());
    }
    if way == Way::Add {
        let all = own.iter().chain(&to);
        let items = all.map(|function| Value::Function(Rc::new((*function).clone())));
        return Some(Value::list(items.collect()));
    }
    let read = |list: &[&Function]| -> Option<Vec<Step>> {
        list.iter().map(|function| Step::read(function)).collect()
    };
    let (mut own_steps, mut to_steps) = (read(&own)?, read(&to)?);
    for at in own_steps.len()..to_steps.len() {
        own_steps.push(to_steps[at].nothing());
    }
    for at in to_steps.len()..own_steps.len() {
        to_steps.push(own_steps[at].nothing());
    }
    let mut made = Vec::with_capacity(own_steps.len());
    for (at, (own_step, to_step)) in own_steps.iter().zip(&to_steps).enumerate() {
        if own_step.is_like(to_step) {
            made.push(own_step.mix(to_step, way)?);
            continue;
        }
        let whole = |list: &[&Function]| {
            let rest = list.iter().skip(at);
            rest.map(|function| Matrix::of(function, (0.0, 0.0)))
                .try_fold(Matrix::IDENTITY, |made, own| Some(made.after(&own?)))
        };
        made.push(map_value(&mix_maps(&whole(&own)?, &whole(&to)?, way)?));
        break;
    }
    Some(Value::list(made))
}

/// Mixes two values of `scale`.
pub fn scale(one: &Value, other: &Value, way: Way) -> Option<Value> {
    let is_none = |value: &Value| value.is(Word::NONE);
    if is_none(one) && is_none(other) {
        return Some(Word::NONE.into());
    }
    let read = |value: &Value| -> [f64; 3] {
        if is_none(value) {
            return [1.0; 3];
        }
        let numbers: Vec<f64> = value.items().iter().filter_map(Value::share).collect();
        let x = numbers.first().copied().unwrap_or(1.0);
        [
            x,
            numbers.get(1).copied().unwrap_or(x),
            numbers.get(2).copied().unwrap_or(1.0),
        ]
    };
    let (own, to) = (read(one), read(other));
    let mixed = |at: usize| match way {
        Way::Add => own[at] * to[at],
        _ => way.mix_factor(own[at], to[at]),
    };
    let mut items: Vec<Value> = (0..3).map(|at| Value::Number(mixed(at))).collect();
    if items[2] == Value::Number(1.0) {
        items.pop();
        if items[0] == items[1] {
            items.pop();
        }
    }
    Some(Value::list(items))
}

/// Mixes two values of `rotate`.
pub fn rotate(one: &Value, other: &Value, way: Way) -> Option<Value> {
    let is_none = |value: &Value| value.is(Word::NONE);
    if is_none(one) && is_none(other) {
        return Some(Word::NONE.into());
    }
    let read = |value: &Value| {
        if is_none(value) {
            return ([0.0, 0.0, 1.0], 0.0);
        }
        let items = value.items();
        let angle = items
            .iter()
            .find(|item| matches!(item, Value::Size(..) | Value::Calc(_)))
            .map_or(0.0, degrees);
        let axis = match items.iter().find_map(Value::word) {
            Some(Word::X) => [1.0, 0.0, 0.0],
            Some(Word::Y) => [0.0, 1.0, 0.0],
            _ => {
                let mut numbers = items.iter().filter_map(|item| match item {
                    Value::Number(number) => Some(*number),
                    _ => None,
                });
                match (numbers.next(), numbers.next(), numbers.next()) {
                    (Some(x), Some(y), Some(z)) => [x, y, z],
                    _ => [0.0, 0.0, 1.0],
                }
            }
        };
        (axis, angle)
    };
    let (axis, angle) = turn(read(one), read(other), way);
    let angle = Value::Size(angle, Unit::Deg);
    Some(match axis {
        [0.0, 0.0, z] if z > 0.0 => angle,
        [x, 0.0, 0.0] if x > 0.0 => Value::list(vec![Word::X.into(), angle]),
        [0.0, y, 0.0] if y > 0.0 => Value::list(vec![Word::Y.into(), angle]),
        axis => {
            let mut items: Vec<Value> = axis.into_iter().map(Value::Number).collect();
            items.push(angle);
            Value::list(items)
        }
    })
}
