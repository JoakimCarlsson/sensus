//! What the functions of the language compute, in terms of single words.

use super::graph::{Graph, NOTHING, Sight, SightLevel, TRUE, Value};
use super::library::{Duty, Fetch};
use super::run::Op;
use super::tree::{Base, Type};
use super::{Numbers, Shape, Stage};
use std::f32::consts::PI;

/// Computes a function for values of a type. `first` and `last` are the types
/// of the first and last of them.
pub(super) fn compute(
    graph: &mut Graph,
    duty: Duty,
    kind: &Type,
    [first, last]: [&Type; 2],
    values: &[Vec<Value>],
) -> Vec<Value> {
    let mut calculator = Calculator {
        graph,
        kind,
        first,
        last,
        values,
    };
    calculator.compute(duty)
}

/// A call of a function.
struct Calculator<'a> {
    /// Where values are added.
    graph: &'a mut Graph,
    /// The type of the result.
    kind: &'a Type,
    /// The type of the first argument.
    first: &'a Type,
    /// The type of the last argument.
    last: &'a Type,
    /// The arguments.
    values: &'a [Vec<Value>],
}

impl Calculator<'_> {
    /// Computes one of three operations by the type of the first argument.
    fn by_kind(&self, float: Op, int: Op, uint: Op) -> Op {
        match self.first.base {
            Base::Float => float,
            Base::Int => int,
            _ => uint,
        }
    }

    /// Returns a component of an argument; single values stand for all.
    fn argument(&self, number: usize, at: usize) -> Value {
        let values = &self.values[number];
        if values.len() == 1 {
            values[0]
        } else {
            values[at]
        }
    }

    /// Computes each component on its own.
    fn each(&mut self, f: impl Fn(&mut Self, usize) -> Value) -> Vec<Value> {
        let count = self.values.iter().map(Vec::len).max().unwrap_or(1);
        (0..count).map(|at| f(self, at)).collect()
    }

    /// Applies an operation to each component of the first argument.
    fn unary(&mut self, op: Op) -> Vec<Value> {
        self.each(|this, at| this.graph.unary(op, this.argument(0, at)))
    }

    /// Applies an operation to each pair of components of two arguments.
    fn binary(&mut self, op: Op) -> Vec<Value> {
        self.each(|this, at| {
            this.graph
                .binary(op, this.argument(0, at), this.argument(1, at))
        })
    }

    /// Multiplies each component by a number.
    fn times(&mut self, by: f32) -> Vec<Value> {
        let by = self.graph.float(by);
        self.each(|this, at| this.graph.binary(Op::Mul, this.argument(0, at), by))
    }

    /// Adds up the products of components.
    fn dot(&mut self, a: &[Value], b: &[Value]) -> Value {
        let mut sum = NOTHING;
        for (a, b) in a.iter().zip(b) {
            let part = self.graph.binary(Op::Mul, *a, *b);
            sum = if sum == NOTHING {
                part
            } else {
                self.graph.binary(Op::Add, sum, part)
            };
        }
        sum
    }

    /// Returns the length of a vector.
    fn length(&mut self, values: &[Value]) -> Value {
        if let [value] = values {
            return self.graph.unary(Op::Abs, *value);
        }
        let square = self.dot(values, values);
        self.graph.unary(Op::Sqrt, square)
    }

    /// Bounds a value by two others.
    fn clamp(&mut self, value: Value, low: Value, high: Value) -> Value {
        let min = self.by_kind(Op::Min, Op::MinInt, Op::MinUint);
        let max = self.by_kind(Op::Max, Op::MaxInt, Op::MaxUint);
        let value = self.graph.binary(max, value, low);
        self.graph.binary(min, value, high)
    }

    /// Returns `1 + x * x` or `x * x - 1`.
    fn square_and(&mut self, x: Value, op: Op) -> Value {
        let square = self.graph.binary(Op::Mul, x, x);
        let one = self.graph.float(1.0);
        self.graph.binary(op, square, one)
    }

    /// Computes the functions of hyperbolas.
    fn hyperbolic(&mut self, duty: Duty) -> Vec<Value> {
        self.each(|this, at| {
            let x = this.argument(0, at);
            let graph = &mut *this.graph;
            let half = graph.float(0.5);
            match duty {
                Duty::Sinh | Duty::Cosh | Duty::Tanh => {
                    let size = graph.unary(Op::Abs, x);
                    let up = graph.unary(Op::Exp, size);
                    let opposite = graph.unary(Op::Negate, size);
                    let down = graph.unary(Op::Exp, opposite);
                    let sum = graph.binary(Op::Add, up, down);
                    if duty == Duty::Cosh {
                        return graph.binary(Op::Mul, sum, half);
                    }
                    let difference = graph.binary(Op::Sub, up, down);
                    let sign = graph.unary(Op::Sign, x);
                    let value = if duty == Duty::Sinh {
                        graph.binary(Op::Mul, difference, half)
                    } else {
                        let twenty = graph.float(20.0);
                        let is_large = graph.binary(Op::Less, twenty, size);
                        let one = graph.float(1.0);
                        let quotient = graph.binary(Op::Div, difference, sum);
                        graph.select(is_large, one, quotient)
                    };
                    graph.binary(Op::Mul, value, sign)
                }
                Duty::Asinh => {
                    let size = graph.unary(Op::Abs, x);
                    let square = this.square_and(x, Op::Add);
                    let graph = &mut *this.graph;
                    let root = graph.unary(Op::Sqrt, square);
                    let sum = graph.binary(Op::Add, size, root);
                    let value = graph.unary(Op::Log, sum);
                    let sign = graph.unary(Op::Sign, x);
                    graph.binary(Op::Mul, value, sign)
                }
                Duty::Acosh => {
                    let square = this.square_and(x, Op::Sub);
                    let graph = &mut *this.graph;
                    let root = graph.unary(Op::Sqrt, square);
                    let sum = graph.binary(Op::Add, x, root);
                    graph.unary(Op::Log, sum)
                }
                _ => {
                    let one = graph.float(1.0);
                    let above = graph.binary(Op::Add, one, x);
                    let below = graph.binary(Op::Sub, one, x);
                    let quotient = graph.binary(Op::Div, above, below);
                    let value = graph.unary(Op::Log, quotient);
                    graph.binary(Op::Mul, value, half)
                }
            }
        })
    }

    /// Computes a function.
    fn compute(&mut self, duty: Duty) -> Vec<Value> {
        match duty {
            Duty::Radians => self.times(PI / 180.0),
            Duty::Degrees => self.times(180.0 / PI),
            Duty::Sin => self.unary(Op::Sin),
            Duty::Cos => self.unary(Op::Cos),
            Duty::Tan => self.unary(Op::Tan),
            Duty::Asin => self.unary(Op::Asin),
            Duty::Acos => self.unary(Op::Acos),
            Duty::Atan if self.values.len() > 1 => self.binary(Op::Atan2),
            Duty::Atan => self.unary(Op::Atan),
            Duty::Sinh | Duty::Cosh | Duty::Tanh | Duty::Asinh | Duty::Acosh | Duty::Atanh => {
                self.hyperbolic(duty)
            }
            Duty::Pow => self.binary(Op::Pow),
            Duty::Exp => self.unary(Op::Exp),
            Duty::Log => self.unary(Op::Log),
            Duty::Exp2 => self.unary(Op::Exp2),
            Duty::Log2 => self.unary(Op::Log2),
            Duty::Sqrt => self.unary(Op::Sqrt),
            Duty::InverseSqrt => self.unary(Op::InverseSqrt),
            Duty::Abs => self.unary(self.by_kind(Op::Abs, Op::AbsInt, Op::AbsInt)),
            Duty::Sign => self.unary(self.by_kind(Op::Sign, Op::SignInt, Op::SignInt)),
            Duty::Floor => self.unary(Op::Floor),
            Duty::Trunc => self.unary(Op::Trunc),
            Duty::Round | Duty::RoundEven => self.unary(Op::Round),
            Duty::Ceil => self.unary(Op::Ceil),
            Duty::Fract => self.unary(Op::Fract),
            Duty::Mod => self.binary(Op::Mod),
            Duty::Min => self.binary(self.by_kind(Op::Min, Op::MinInt, Op::MinUint)),
            Duty::Max => self.binary(self.by_kind(Op::Max, Op::MaxInt, Op::MaxUint)),
            Duty::Clamp => self.each(|this, at| {
                let (low, high) = (this.argument(1, at), this.argument(2, at));
                this.clamp(this.argument(0, at), low, high)
            }),
            Duty::Mix => self.mix(),
            Duty::Step => self.each(|this, at| {
                let one = this.graph.float(1.0);
                let is_less =
                    this.graph
                        .binary(Op::Less, this.argument(1, at), this.argument(0, at));
                this.graph.binary(Op::AndNot, one, is_less)
            }),
            Duty::Smoothstep => self.each(Self::smoothstep),
            Duty::IsNan => self.each(|this, at| {
                let value = this.argument(0, at);
                this.graph.binary(Op::Unequal, value, value)
            }),
            Duty::IsInf => {
                let endless = self.graph.float(f32::INFINITY);
                self.each(|this, at| {
                    let size = this.graph.unary(Op::Abs, this.argument(0, at));
                    this.graph.binary(Op::EqualInt, size, endless)
                })
            }
            Duty::SameBits => self.values[0].clone(),
            Duty::PackSnorm | Duty::PackUnorm | Duty::PackHalf => self.pack(duty),
            Duty::UnpackSnorm | Duty::UnpackUnorm | Duty::UnpackHalf => self.unpack(duty),
            Duty::Less | Duty::LessEqual | Duty::Greater | Duty::GreaterEqual => self.compare(duty),
            Duty::Equal => self.binary(self.by_kind(Op::Equal, Op::EqualInt, Op::EqualInt)),
            Duty::NotEqual if self.first.base == Base::Float => self.binary(Op::Unequal),
            Duty::NotEqual => self.each(|this, at| {
                let is_same =
                    this.graph
                        .binary(Op::EqualInt, this.argument(0, at), this.argument(1, at));
                this.graph.unary(Op::Not, is_same)
            }),
            Duty::Any | Duty::All => {
                let op = if duty == Duty::Any { Op::Or } else { Op::And };
                let start = self
                    .graph
                    .constant(if duty == Duty::Any { 0 } else { TRUE });
                let graph = &mut *self.graph;
                vec![
                    self.values[0]
                        .iter()
                        .fold(start, |sum, value| graph.binary(op, sum, *value)),
                ]
            }
            Duty::Not => self.unary(Op::Not),
            Duty::ChangeRight => self.unary(Op::ChangeRight),
            Duty::ChangeDown => self.unary(Op::ChangeDown),
            Duty::Change => self.each(|this, at| {
                let value = this.argument(0, at);
                let graph = &mut *this.graph;
                let (right, down) = (
                    graph.unary(Op::ChangeRight, value),
                    graph.unary(Op::ChangeDown, value),
                );
                let (right, down) = (graph.unary(Op::Abs, right), graph.unary(Op::Abs, down));
                graph.binary(Op::Add, right, down)
            }),
            _ => self.geometry(duty),
        }
    }

    /// Computes `mix`.
    fn mix(&mut self) -> Vec<Value> {
        let is_choice = self.last.base == Base::Bool;
        self.each(|this, at| {
            let (a, b, by) = (
                this.argument(0, at),
                this.argument(1, at),
                this.argument(2, at),
            );
            if is_choice {
                return this.graph.select(by, b, a);
            }
            this.graph.add(Op::Mix, [a, b, by], 0, 0)
        })
    }

    /// Computes a component of `smoothstep`.
    fn smoothstep(&mut self, at: usize) -> Value {
        let (from, to, x) = (
            self.argument(0, at),
            self.argument(1, at),
            self.argument(2, at),
        );
        let graph = &mut *self.graph;
        let above = graph.binary(Op::Sub, x, from);
        let below = graph.binary(Op::Sub, to, from);
        let share = graph.binary(Op::Div, above, below);
        let (zero, one) = (graph.float(0.0), graph.float(1.0));
        let share = graph.binary(Op::Max, share, zero);
        let share = graph.binary(Op::Min, share, one);
        let (two, three) = (graph.float(2.0), graph.float(3.0));
        let twice = graph.binary(Op::Mul, share, two);
        let rest = graph.binary(Op::Sub, three, twice);
        let square = graph.binary(Op::Mul, share, share);
        graph.binary(Op::Mul, square, rest)
    }

    /// Compares each pair of components.
    fn compare(&mut self, duty: Duty) -> Vec<Value> {
        let is_turned = matches!(duty, Duty::Greater | Duty::GreaterEqual);
        let or_equal = matches!(duty, Duty::LessEqual | Duty::GreaterEqual);
        let is_float = self.first.base == Base::Float;
        let less = self.by_kind(Op::Less, Op::LessInt, Op::LessUint);
        self.each(|this, at| {
            let (mut a, mut b) = (this.argument(0, at), this.argument(1, at));
            if is_turned {
                std::mem::swap(&mut a, &mut b);
            }
            if or_equal && is_float {
                this.graph.binary(Op::LessEqual, a, b)
            } else if or_equal {
                let is_greater = this.graph.binary(less, b, a);
                this.graph.unary(Op::Not, is_greater)
            } else {
                this.graph.binary(less, a, b)
            }
        })
    }

    /// Puts two fractions into one word.
    fn pack(&mut self, duty: Duty) -> Vec<Value> {
        let mut halves = [0; 2];
        for (half, value) in halves.iter_mut().zip(&self.values[0]) {
            let graph = &mut *self.graph;
            if duty == Duty::PackHalf {
                *half = graph.unary(Op::ToHalf, *value);
                continue;
            }
            let (low, scale) = if duty == Duty::PackSnorm {
                (-1.0, 32767.0)
            } else {
                (0.0, 65535.0)
            };
            let (low, high, scale) = (graph.float(low), graph.float(1.0), graph.float(scale));
            let value = graph.binary(Op::Max, *value, low);
            let value = graph.binary(Op::Min, value, high);
            let value = graph.binary(Op::Mul, value, scale);
            let value = graph.unary(Op::Round, value);
            let value = graph.unary(Op::ToInt, value);
            let kept = graph.constant(0xffff);
            *half = graph.binary(Op::And, value, kept);
        }
        let by = self.graph.constant(16);
        let upper = self.graph.binary(Op::ShiftLeft, halves[1], by);
        vec![self.graph.binary(Op::Or, halves[0], upper)]
    }

    /// Takes two fractions out of a word.
    fn unpack(&mut self, duty: Duty) -> Vec<Value> {
        let value = self.values[0][0];
        let graph = &mut *self.graph;
        let sixteen = graph.constant(16);
        let lower = graph.binary(Op::ShiftLeft, value, sixteen);
        let shift = if duty == Duty::UnpackSnorm {
            Op::ShiftRight
        } else {
            Op::ShiftDown
        };
        let halves = [
            graph.binary(shift, lower, sixteen),
            graph.binary(shift, value, sixteen),
        ];
        let halves = halves.map(|half| match duty {
            Duty::UnpackHalf => graph.unary(Op::FromHalf, half),
            Duty::UnpackUnorm => {
                let (value, scale) = (graph.unary(Op::FromInt, half), graph.float(65535.0));
                graph.binary(Op::Div, value, scale)
            }
            _ => {
                let (value, scale) = (graph.unary(Op::FromInt, half), graph.float(32767.0));
                let value = graph.binary(Op::Div, value, scale);
                let (low, high) = (graph.float(-1.0), graph.float(1.0));
                let value = graph.binary(Op::Max, value, low);
                graph.binary(Op::Min, value, high)
            }
        });
        halves.to_vec()
    }

    /// Computes functions of vectors and matrices.
    fn geometry(&mut self, duty: Duty) -> Vec<Value> {
        let a = self.values[0].clone();
        let b = self.values.get(1).cloned().unwrap_or_default();
        match duty {
            Duty::Length => vec![self.length(&a)],
            Duty::Distance => {
                let difference = self.binary(Op::Sub);
                vec![self.length(&difference)]
            }
            Duty::Dot => vec![self.dot(&a, &b)],
            Duty::Cross => (0..3)
                .map(|at| {
                    let (next, last) = ((at + 1) % 3, (at + 2) % 3);
                    self.crossed((a[next], b[last]), (a[last], b[next]))
                })
                .collect(),
            Duty::Normalize if a.len() == 1 => self.unary(Op::Sign),
            Duty::Normalize => {
                let square = self.dot(&a, &a);
                let by = self.graph.unary(Op::InverseSqrt, square);
                a.iter()
                    .map(|value| self.graph.binary(Op::Mul, *value, by))
                    .collect()
            }
            Duty::FaceForward => {
                let facing = self.dot(&self.values[2].clone(), &b);
                let zero = self.graph.float(0.0);
                let is_front = self.graph.binary(Op::Less, facing, zero);
                a.iter()
                    .map(|value| {
                        let turned = self.graph.unary(Op::Negate, *value);
                        self.graph.select(is_front, *value, turned)
                    })
                    .collect()
            }
            Duty::Reflect => {
                let facing = self.dot(&b, &a);
                let two = self.graph.float(2.0);
                let twice = self.graph.binary(Op::Mul, facing, two);
                a.iter()
                    .zip(&b)
                    .map(|(a, b)| {
                        let part = self.graph.binary(Op::Mul, twice, *b);
                        self.graph.binary(Op::Sub, *a, part)
                    })
                    .collect()
            }
            Duty::Refract => self.refract(&a, &b),
            Duty::MatrixCompMult => self.binary(Op::Mul),
            Duty::OuterProduct => {
                let mut out = Vec::with_capacity(a.len() * b.len());
                for column in &b {
                    for row in &a {
                        out.push(self.graph.binary(Op::Mul, *row, *column));
                    }
                }
                out
            }
            Duty::Transpose => {
                let (columns, rows) = (
                    usize::from(self.first.columns),
                    usize::from(self.first.rows),
                );
                (0..rows)
                    .flat_map(|row| (0..columns).map(move |column| column * rows + row))
                    .map(|at| a[at])
                    .collect()
            }
            Duty::Determinant => {
                let size = usize::from(self.first.rows);
                let all: Vec<usize> = (0..size).collect();
                vec![self.determinant(&a, size, &all, &all)]
            }
            Duty::Inverse => self.inverse(&a),
            _ => vec![0; self.kind.words() as usize],
        }
    }

    /// Returns the difference of two products.
    fn crossed(&mut self, a: (Value, Value), b: (Value, Value)) -> Value {
        let first = self.graph.binary(Op::Mul, a.0, a.1);
        let second = self.graph.binary(Op::Mul, b.0, b.1);
        self.graph.binary(Op::Sub, first, second)
    }

    /// Computes `refract`.
    fn refract(&mut self, a: &[Value], b: &[Value]) -> Vec<Value> {
        let eta = self.values[2][0];
        let facing = self.dot(b, a);
        let graph = &mut *self.graph;
        let (zero, one) = (graph.float(0.0), graph.float(1.0));
        let square = graph.binary(Op::Mul, facing, facing);
        let rest = graph.binary(Op::Sub, one, square);
        let eta_square = graph.binary(Op::Mul, eta, eta);
        let lost = graph.binary(Op::Mul, eta_square, rest);
        let k = graph.binary(Op::Sub, one, lost);
        let is_total = graph.binary(Op::Less, k, zero);
        let kept = graph.binary(Op::Max, k, zero);
        let root = graph.unary(Op::Sqrt, kept);
        let along = graph.binary(Op::Mul, eta, facing);
        let by = graph.binary(Op::Add, along, root);
        a.iter()
            .zip(b)
            .map(|(a, b)| {
                let graph = &mut *self.graph;
                let first = graph.binary(Op::Mul, eta, *a);
                let second = graph.binary(Op::Mul, by, *b);
                let value = graph.binary(Op::Sub, first, second);
                graph.select(is_total, zero, value)
            })
            .collect()
    }

    /// Returns the determinant of some columns and rows of a matrix.
    fn determinant(
        &mut self,
        m: &[Value],
        size: usize,
        columns: &[usize],
        rows: &[usize],
    ) -> Value {
        if let ([column], [row]) = (columns, rows) {
            return m[column * size + row];
        }
        if let ([left, right], [top, bottom]) = (columns, rows) {
            let first = (m[left * size + top], m[right * size + bottom]);
            return self.crossed(first, (m[right * size + top], m[left * size + bottom]));
        }
        let mut sum = NOTHING;
        for (at, column) in columns.iter().enumerate() {
            let others: Vec<usize> = columns
                .iter()
                .copied()
                .filter(|other| other != column)
                .collect();
            let minor = self.determinant(m, size, &others, &rows[1..]);
            let part = self
                .graph
                .binary(Op::Mul, m[column * size + rows[0]], minor);
            sum = match at {
                0 => part,
                _ if at % 2 == 1 => self.graph.binary(Op::Sub, sum, part),
                _ => self.graph.binary(Op::Add, sum, part),
            };
        }
        sum
    }

    /// Returns the inverse of a matrix.
    fn inverse(&mut self, m: &[Value]) -> Vec<Value> {
        let size = usize::from(self.first.rows);
        let all: Vec<usize> = (0..size).collect();
        let whole = self.determinant(m, size, &all, &all);
        let one = self.graph.float(1.0);
        let by = self.graph.binary(Op::Div, one, whole);
        let mut out = Vec::with_capacity(size * size);
        for column in 0..size {
            for row in 0..size {
                let without = |skipped: usize| -> Vec<usize> {
                    all.iter().copied().filter(|at| *at != skipped).collect()
                };
                let minor = self.determinant(m, size, &without(row), &without(column));
                let part = self.graph.binary(Op::Mul, minor, by);
                let is_turned = (column + row) % 2 == 1;
                out.push(if is_turned {
                    self.graph.unary(Op::Negate, part)
                } else {
                    part
                });
            }
        }
        out
    }
}

/// Makes a look at a texture from the arguments of the function: the texture,
/// the place and what follows it apart from the offset.
pub(super) fn sight(
    graph: &mut Graph,
    kind: (Shape, Numbers),
    how: Fetch,
    unit: Value,
    place: &mut [Value],
    rest: &[Vec<Value>],
    (offset, stage): ([i32; 3], Stage),
) -> Sight {
    let count = if kind.0 == Shape::Plane { 2 } else { 3 };
    let is_shadow = kind.1 == Numbers::Shadow;
    if how.is_projected
        && let Some((by, others)) = place.split_last_mut()
    {
        let used = count + usize::from(is_shadow);
        for value in others.iter_mut().take(used) {
            *value = graph.binary(Op::Div, *value, *by);
        }
    }
    let vector = |values: &[Value]| {
        let mut out = [NOTHING; 3];
        for (out, value) in out.iter_mut().zip(values) {
            *out = *value;
        }
        out
    };
    let first = |values: Option<&Vec<Value>>| values.map_or(NOTHING, |values| values[0]);
    let level = if how.has_changes {
        SightLevel::Changes(vector(&rest[0]), vector(&rest[1]))
    } else if how.is_exact {
        SightLevel::Exact(first(rest.first()))
    } else if how.has_level {
        SightLevel::Given(first(rest.first()))
    } else if stage == Stage::Vertex {
        SightLevel::Given(graph.constant(0))
    } else {
        SightLevel::Bias(first(rest.first()))
    };
    Sight {
        kind,
        unit,
        place: vector(&place[..count]),
        depth: if is_shadow { place[count] } else { NOTHING },
        level,
        offset,
        out: [0, 1, 2, 3].map(|part| graph.fresh(Op::Part, part)),
    }
}
