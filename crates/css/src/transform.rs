//! Maps of space, as `transform` describes them.

use crate::value::{Function, Value, function_name};
use crate::{Property, Word};

/// A map of space onto itself: four columns of four numbers.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Matrix(pub [f64; 16]);

impl Matrix {
    /// Changes nothing.
    pub const IDENTITY: Matrix = Matrix([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);

    /// Returns a map of the plane, with the numbers in the order of
    /// `matrix()`.
    pub fn flat([a, b, c, d, e, f]: [f64; 6]) -> Matrix {
        Matrix([
            a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0,
        ])
    }

    /// Returns the numbers of a map of the plane in the order of `matrix()`.
    pub fn plane(&self) -> [f64; 6] {
        [0, 1, 4, 5, 12, 13].map(|at| self.0[at])
    }

    /// Returns a map that moves everything.
    pub fn translation(x: f64, y: f64, z: f64) -> Matrix {
        let mut own = Matrix::IDENTITY;
        (own.0[12], own.0[13], own.0[14]) = (x, y, z);
        own
    }

    /// Returns a map that makes everything larger or smaller.
    pub fn scaling(x: f64, y: f64, z: f64) -> Matrix {
        let mut own = Matrix::IDENTITY;
        (own.0[0], own.0[5], own.0[10]) = (x, y, z);
        own
    }

    /// Returns a map that turns everything around a direction by degrees.
    pub fn rotation(x: f64, y: f64, z: f64, degrees: f64) -> Matrix {
        let length = x.hypot(y).hypot(z);
        if length == 0.0 {
            return Matrix::IDENTITY;
        }
        let (x, y, z) = (x / length, y / length, z / length);
        let (sin, cos) = sine(degrees);
        let rest = 1.0 - cos;
        Matrix([
            x * x * rest + cos,
            x * y * rest + z * sin,
            x * z * rest - y * sin,
            0.0,
            x * y * rest - z * sin,
            y * y * rest + cos,
            y * z * rest + x * sin,
            0.0,
            x * z * rest + y * sin,
            y * z * rest - x * sin,
            z * z * rest + cos,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ])
    }

    /// Returns a map that slants everything by degrees.
    pub fn skewing(x: f64, y: f64) -> Matrix {
        let tangent = |degrees: f64| degrees.to_radians().tan();
        Matrix::flat([1.0, tangent(y), tangent(x), 1.0, 0.0, 0.0])
    }

    /// Returns a map that makes things smaller with their distance.
    pub fn perspective(distance: f64) -> Matrix {
        let mut own = Matrix::IDENTITY;
        own.0[11] = -1.0 / distance.max(1.0);
        own
    }

    /// Returns the map that does `inner` first and then this one.
    #[must_use]
    pub fn after(&self, inner: &Matrix) -> Matrix {
        Matrix(std::array::from_fn(|at| {
            let (column, row) = (at / 4 * 4, at % 4);
            (0..4)
                .map(|step| self.0[step * 4 + row] * inner.0[column + step])
                .sum()
        }))
    }

    /// Returns where a point goes.
    pub fn apply(&self, point: [f64; 4]) -> [f64; 4] {
        std::array::from_fn(|row| {
            (0..4)
                .map(|column| self.0[column * 4 + row] * point[column])
                .sum()
        })
    }

    /// Returns the map that shows on a plane what this one does to a plane, for
    /// things that lie in it without depth of their own.
    #[must_use]
    pub fn flattened(&self) -> Matrix {
        let mut own = *self;
        for at in [2, 6, 8, 9, 11, 14] {
            own.0[at] = 0.0;
        }
        own.0[10] = 1.0;
        own
    }

    /// Reports whether it maps the plane onto itself.
    pub fn is_flat(&self) -> bool {
        let own = &self.0;
        [2, 3, 6, 7, 8, 9, 11, 14].iter().all(|at| own[*at] == 0.0)
            && own[10] == 1.0
            && own[15] == 1.0
    }

    /// Returns the map that undoes this one, or nothing if there is none.
    pub fn inverse(&self) -> Option<Matrix> {
        let own = &self.0;
        if self.is_flat() {
            let [a, b, c, d, e, f] = self.plane();
            let size = a * d - b * c;
            if size == 0.0 || !size.is_finite() {
                return None;
            }
            return Some(Matrix::flat([
                d / size,
                -b / size,
                -c / size,
                a / size,
                (c * f - d * e) / size,
                (b * e - a * f) / size,
            ]));
        }
        let minor = |column: usize, row: usize| {
            let mut left = [0.0; 9];
            let others = (0..16).filter(|at| at / 4 != column && at % 4 != row);
            left.iter_mut()
                .zip(others)
                .for_each(|(place, at)| *place = own[at]);
            let [a, b, c, d, e, f, g, h, i] = left;
            a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
        };
        let signed = |column: usize, row: usize| {
            let value = minor(column, row);
            if (column + row).is_multiple_of(2) {
                value
            } else {
                -value
            }
        };
        let size: f64 = (0..4).map(|row| own[row] * signed(0, row)).sum();
        if size == 0.0 || !size.is_finite() {
            return None;
        }
        Some(Matrix(std::array::from_fn(|at| {
            signed(at % 4, at / 4) / size
        })))
    }

    /// Reads the value of `transform`. `size` is what percentages are of. Has
    /// no result if a length depends on something else.
    pub fn read(value: &Value, size: (f64, f64)) -> Option<Matrix> {
        if value.is(Word::NONE) {
            return Some(Matrix::IDENTITY);
        }
        let mut own = Matrix::IDENTITY;
        for item in value.items() {
            own = own.after(&Matrix::of(item.as_function()?, size)?);
        }
        Some(own)
    }

    /// Reads one function of `transform`.
    pub fn of(function: &Function, size: (f64, f64)) -> Option<Matrix> {
        let items = function
            .items
            .iter()
            .filter(|item| !matches!(item, Value::Mark(',')));
        let items: Vec<&Value> = items.collect();
        let number = |at: usize| items.get(at)?.share();
        let angle = |at: usize| items.get(at)?.canonical();
        let length = |at: usize, whole: f64| -> Option<f64> {
            match items.get(at)? {
                Value::Size(number, unit) if unit.factor() == 0.0 => {
                    (*number == 0.0).then_some(0.0)
                }
                Value::Size(number, unit) => Some(number * unit.factor()),
                Value::Number(0.0) => Some(0.0),
                other => other.resolve(whole),
            }
        };
        let has = |at: usize| items.len() > at;
        Some(match function_name(function.name) {
            "translate" => {
                let y = if has(1) { length(1, size.1)? } else { 0.0 };
                Matrix::translation(length(0, size.0)?, y, 0.0)
            }
            "translateX" => Matrix::translation(length(0, size.0)?, 0.0, 0.0),
            "translateY" => Matrix::translation(0.0, length(0, size.1)?, 0.0),
            "translateZ" => Matrix::translation(0.0, 0.0, length(0, 0.0)?),
            "translate3d" => {
                Matrix::translation(length(0, size.0)?, length(1, size.1)?, length(2, 0.0)?)
            }
            "scale" => {
                let x = number(0)?;
                Matrix::scaling(x, if has(1) { number(1)? } else { x }, 1.0)
            }
            "scaleX" => Matrix::scaling(number(0)?, 1.0, 1.0),
            "scaleY" => Matrix::scaling(1.0, number(0)?, 1.0),
            "scaleZ" => Matrix::scaling(1.0, 1.0, number(0)?),
            "scale3d" => Matrix::scaling(number(0)?, number(1)?, number(2)?),
            "rotate" | "rotateZ" => Matrix::rotation(0.0, 0.0, 1.0, angle(0)?),
            "rotateX" => Matrix::rotation(1.0, 0.0, 0.0, angle(0)?),
            "rotateY" => Matrix::rotation(0.0, 1.0, 0.0, angle(0)?),
            "rotate3d" => Matrix::rotation(number(0)?, number(1)?, number(2)?, angle(3)?),
            "skew" => Matrix::skewing(angle(0)?, if has(1) { angle(1)? } else { 0.0 }),
            "skewX" => Matrix::skewing(angle(0)?, 0.0),
            "skewY" => Matrix::skewing(0.0, angle(0)?),
            "perspective" => {
                if items.first()?.is(Word::NONE) {
                    Matrix::IDENTITY
                } else {
                    Matrix::perspective(length(0, 0.0)?)
                }
            }
            "matrix" => {
                let mut own = [0.0; 6];
                for (at, place) in own.iter_mut().enumerate() {
                    *place = number(at)?;
                }
                Matrix::flat(own)
            }
            "matrix3d" => {
                let mut own = [0.0; 16];
                for (at, place) in own.iter_mut().enumerate() {
                    *place = number(at)?;
                }
                Matrix(own)
            }
            _ => return None,
        })
    }
}

/// Returns the sine and cosine of degrees, exact for quarters of a turn.
fn sine(degrees: f64) -> (f64, f64) {
    match degrees.rem_euclid(360.0) {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        _ => degrees.to_radians().sin_cos(),
    }
}

/// Reads text as the value of `transform` that depends on nothing. Returns the
/// map and whether it is only one of the plane.
pub fn read_text(text: &str) -> Option<(Matrix, bool)> {
    const DEEP: [&str; 9] = [
        "translateZ",
        "translate3d",
        "scaleZ",
        "scale3d",
        "rotateX",
        "rotateY",
        "rotate3d",
        "perspective",
        "matrix3d",
    ];
    if text.is_empty() {
        return Some((Matrix::IDENTITY, true));
    }
    let value = crate::parse::parse_longhand(Property::TRANSFORM, text)?;
    if value.has_percent() {
        return None;
    }
    let is_flat = value.items().iter().all(|item| {
        let function = item.as_function();
        function.is_none_or(|function| !DEEP.contains(&function_name(function.name)))
    });
    let keyword = value.word().is_none_or(|word| word == Word::NONE);
    let own = keyword.then(|| Matrix::read(&value, (0.0, 0.0)))??;
    Some((own, is_flat))
}
