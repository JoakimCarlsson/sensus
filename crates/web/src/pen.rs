//! Paths that programs build: `Path2D` and the path of a canvas.

use crate::bind::{Class, NEW, call};
use crate::drawing::Context;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use paint::{Matrix, Outline, Point, Rect, Segment};
use std::cell::RefCell;
use std::f64::consts::{PI, TAU};

/// A path that is being built.
#[derive(Clone, Default)]
pub struct Pen {
    /// What was added so far.
    pub outline: Outline,
    /// Where the open shape started, if there is one.
    start: Option<Point>,
    /// Where it is.
    at: Point,
}

/// Returns a point after a map.
fn mapped(matrix: &Matrix, x: f64, y: f64) -> Point {
    let most = 1e9;
    let point = Point::new(x.clamp(-most, most) as f32, y.clamp(-most, most) as f32);
    matrix.apply(point)
}

impl Pen {
    /// Starts a shape.
    fn go(&mut self, to: Point) {
        if let Some(Segment::Move(last)) = self.outline.segments.last_mut() {
            *last = to;
        } else {
            self.outline.segments.push(Segment::Move(to));
        }
        self.start = Some(to);
        self.at = to;
    }

    /// Starts a shape at a point if there is none.
    fn ensure(&mut self, point: Point) {
        if self.start.is_none() {
            self.go(point);
        }
    }

    /// Adds a line.
    fn line(&mut self, to: Point) {
        if self.start.is_none() {
            return self.go(to);
        }
        self.outline.segments.push(Segment::Line(to));
        self.at = to;
    }

    /// Ends the shape where it started.
    fn close(&mut self) {
        let Some(start) = self.start else { return };
        if matches!(self.outline.segments.last(), Some(Segment::Move(_))) {
            return;
        }
        self.outline.segments.push(Segment::Close);
        self.outline.segments.push(Segment::Move(start));
        self.at = start;
    }

    /// Adds a rectangle and starts a shape at its corner.
    fn rect(&mut self, matrix: &Matrix, [x, y, width, height]: [f64; 4]) {
        self.go(mapped(matrix, x, y));
        for (x, y) in [(x + width, y), (x + width, y + height), (x, y + height)] {
            self.line(mapped(matrix, x, y));
        }
        self.close();
    }

    /// Adds an outline, connected to the open shape if there is one.
    fn connect(&mut self, outline: &Outline, matrix: &Matrix) {
        let mut own = outline.clone();
        own.transform(matrix);
        for segment in own.segments {
            match segment {
                Segment::Move(to) => self.line(to),
                Segment::Line(to) | Segment::Quad(_, to) | Segment::Cubic(_, _, to) => {
                    self.outline.segments.push(segment);
                    self.at = to;
                }
                Segment::Close => self.close(),
            }
        }
    }

    /// Adds all shapes of an outline.
    fn append(&mut self, outline: &Outline, matrix: &Matrix) {
        let mut own = outline.clone();
        own.transform(matrix);
        for segment in own.segments {
            match segment {
                Segment::Move(to) => self.go(to),
                Segment::Line(to) => self.line(to),
                Segment::Quad(_, to) | Segment::Cubic(_, _, to) => {
                    self.outline.segments.push(segment);
                    self.at = to;
                }
                Segment::Close => self.close(),
            }
        }
    }

    /// Adds a part of an ellipse.
    fn ellipse(
        &mut self,
        matrix: &Matrix,
        center: (f64, f64),
        radii: (f64, f64),
        turns: [f64; 3],
        back: bool,
    ) {
        let [turn, start, end] = turns;
        let mut sweep = end - start;
        if back {
            sweep = if sweep <= -TAU {
                -TAU
            } else {
                -(-sweep).rem_euclid(TAU)
            };
        } else {
            sweep = if sweep >= TAU {
                TAU
            } else {
                sweep.rem_euclid(TAU)
            };
        }
        if sweep == 0.0 && start != end && (end - start).abs() >= TAU {
            sweep = if back { -TAU } else { TAU };
        }
        let mut outline = Outline::default();
        let middle = Point::new(center.0 as f32, center.1 as f32);
        if radii.0 == 0.0 && radii.1 == 0.0 || sweep == 0.0 {
            let (sin, cos) = start.sin_cos();
            let (x, y) = (radii.0 * cos, radii.1 * sin);
            let (sin, cos) = turn.sin_cos();
            let point = (center.0 + x * cos - y * sin, center.1 + x * sin + y * cos);
            self.line(mapped(matrix, point.0, point.1));
            return;
        }
        let radii = (radii.0 as f32, radii.1 as f32);
        paint::add_ellipse(
            &mut outline,
            middle,
            radii,
            turn,
            start.rem_euclid(TAU),
            sweep,
        );
        self.connect(&outline, matrix);
    }

    /// Adds an arc between two lines.
    fn corner(&mut self, matrix: &Matrix, one: (f64, f64), two: (f64, f64), radius: f64) {
        self.ensure(mapped(matrix, one.0, one.1));
        let Some(back) = paint::invert(matrix) else {
            return;
        };
        let from = back.apply(self.at);
        let from = (f64::from(from.x), f64::from(from.y));
        let to_start = (from.0 - one.0, from.1 - one.1);
        let to_end = (two.0 - one.0, two.1 - one.1);
        let lengths = (to_start.0.hypot(to_start.1), to_end.0.hypot(to_end.1));
        let cross = to_start.0 * to_end.1 - to_start.1 * to_end.0;
        let is_straight = cross.abs() <= 1e-6 * lengths.0 * lengths.1;
        if lengths.0 < 1e-6 || lengths.1 == 0.0 || radius == 0.0 || is_straight {
            return self.line(mapped(matrix, one.0, one.1));
        }
        let dot = to_start.0 * to_end.0 + to_start.1 * to_end.1;
        let angle = (dot / (lengths.0 * lengths.1)).clamp(-1.0, 1.0).acos();
        let far = radius / (angle / 2.0).tan();
        let touch = |way: (f64, f64), length: f64| {
            let share = far / length;
            (one.0 + way.0 * share, one.1 + way.1 * share)
        };
        let (first, last) = (touch(to_start, lengths.0), touch(to_end, lengths.1));
        let side = if cross > 0.0 { 1.0 } else { -1.0 };
        let normal = (
            -to_start.1 / lengths.0 * side,
            to_start.0 / lengths.0 * side,
        );
        let center = (first.0 + normal.0 * radius, first.1 + normal.1 * radius);
        let start = (first.1 - center.1).atan2(first.0 - center.0);
        let end = (last.1 - center.1).atan2(last.0 - center.0);
        self.line(mapped(matrix, first.0, first.1));
        self.ellipse(
            matrix,
            center,
            (radius, radius),
            [0.0, start, end],
            cross > 0.0,
        );
    }
}

/// The data of a `Path2D`.
pub struct PathData(pub RefCell<Pen>);

unsafe impl Trace for PathData {
    fn trace(&self, _: &mut Marker) {}
}

/// Calls a function with the path of an object and the map for its points.
fn with_pen<R>(this: Obj, change: impl FnOnce(&mut Pen, &Matrix) -> R) -> R {
    if let Some(path) = data::<PathData>(&this) {
        return change(&mut path.0.borrow_mut(), &Matrix::IDENTITY);
    }
    let context = data::<Context>(&this).expect("the interface was checked");
    let matrix = context.matrix();
    change(&mut context.pen.borrow_mut(), &matrix)
}

/// Returns numbers, or nothing if one is none.
pub fn finite<const COUNT: usize>(args: &[Value]) -> Option<[f64; COUNT]> {
    let mut out = [0.0; COUNT];
    for (slot, value) in out.iter_mut().zip(args) {
        *slot = value.as_number().filter(|number| number.is_finite())?;
    }
    Some(out)
}

/// Fails because a radius is negative.
fn check_radius(web: &Web, radius: f64) -> Result<()> {
    if radius >= 0.0 {
        return Ok(());
    }
    let message = format!("The radius provided ({radius}) is negative.");
    Err(web.fail_dom("IndexSizeError", &message))
}

/// Reads a radius of `roundRect`: how far it goes across and down. Returns
/// nothing if that is not finite.
fn radius(web: &Web, value: Value) -> Result<Option<(f64, f64)>> {
    let pair = match value.as_number() {
        Some(number) => (number, number),
        None => {
            let point = crate::geometry::point_in(web, value);
            (point[0], point[1])
        }
    };
    if !pair.0.is_finite() || !pair.1.is_finite() {
        return Ok(None);
    }
    if pair.0 < 0.0 || pair.1 < 0.0 {
        let message = "Radius value is negative.";
        return Err(web.fail(ErrorKind::Range, message));
    }
    Ok(Some(pair))
}

/// Adds a rectangle with round corners.
fn round_rect(web: &Web, this: Obj, args: &[Value]) -> Result {
    let Some([x, y, width, height]) = finite::<4>(args) else {
        return Ok(Value::UNDEFINED);
    };
    let given = args[4];
    let list = given
        .as_object()
        .filter(|object| object.kind() == js::value::Kind::Array);
    let values = list.map_or_else(|| vec![given], |list| list.dense().to_vec());
    if values.is_empty() || values.len() > 4 {
        let message = format!(
            "{} radii provided. Between one and four radii are necessary.",
            values.len()
        );
        return Err(web.fail(ErrorKind::Range, &message));
    }
    let mut radii = Vec::with_capacity(4);
    for value in values {
        let Some(own) = radius(web, value)? else {
            return Ok(Value::UNDEFINED);
        };
        radii.push(own);
    }
    let pick = |at: usize| match (radii.len(), at) {
        (1, _) => radii[0],
        (2, 2) => radii[0],
        (2, 3) | (3, 3) => radii[1],
        _ => radii[at],
    };
    let mut corners = [pick(0), pick(1), pick(2), pick(3)];
    if width < 0.0 {
        corners = [corners[1], corners[0], corners[3], corners[2]];
    }
    if height < 0.0 {
        corners = [corners[3], corners[2], corners[1], corners[0]];
    }
    let rect = Rect::new(
        x.min(x + width) as f32,
        y.min(y + height) as f32,
        width.abs() as f32,
        height.abs() as f32,
    );
    let is_mirrored = (width < 0.0) != (height < 0.0);
    let mut corners = corners.map(|(across, down)| (across as f32, down as f32));
    if is_mirrored {
        corners = [corners[1], corners[0], corners[3], corners[2]];
    }
    let corners = paint::round_corners(&rect, corners);
    let mut outline = Outline::default();
    paint::add_round_rect(&mut outline, &rect, corners);
    if is_mirrored {
        outline.transform(&Matrix {
            xx: -1.0,
            dx: rect.x + rect.right(),
            ..Matrix::IDENTITY
        });
    }
    with_pen(this, |pen, matrix| {
        if width == 0.0 || height == 0.0 {
            pen.rect(matrix, [x, y, width, height]);
        } else {
            pen.append(&outline, matrix);
            pen.close();
            pen.go(mapped(matrix, x, y));
        }
    });
    Ok(Value::UNDEFINED)
}

/// Makes a `Path2D`.
fn new_path(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let object = args[0].as_object();
    let pen = match object.as_ref().and_then(data::<PathData>) {
        Some(other) => other.0.borrow().clone(),
        None if args[0].is_undefined() => Pen::default(),
        None => {
            let mut pen = Pen::default();
            let (outline, _) = paint::read_commands(&web.string(args[0]));
            pen.append(&outline, &Matrix::IDENTITY);
            pen
        }
    };
    let made = PathData(RefCell::new(pen));
    let interface = Interface::named("Path2D");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Adds another path to a `Path2D`.
fn add_path(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (matrix, _) = web.matrix_in(args[1])?;
    let [a, b, c, d, e, f] = matrix.plane();
    if [a, b, c, d, e, f].iter().any(|number| !number.is_finite()) {
        return Ok(Value::UNDEFINED);
    }
    let matrix = flat([a, b, c, d, e, f]);
    let object = args[0].as_object().expect("it was converted");
    let other = data::<PathData>(&object).expect("it was converted");
    let outline = other.0.borrow().outline.clone();
    with_pen(this, |pen, _| pen.append(&outline, &matrix));
    Ok(Value::UNDEFINED)
}

/// Returns a map for drawing.
pub fn flat(numbers: [f64; 6]) -> Matrix {
    let [a, b, c, d, e, f] = numbers.map(|number| number.clamp(-1e18, 1e18));
    Matrix {
        xx: a as f32,
        yx: b as f32,
        xy: c as f32,
        yy: d as f32,
        dx: e as f32,
        dy: f as f32,
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    ("Path2D", &[call(NEW, new_path), call("addPath", add_path)]),
    (
        "Path2D CanvasRenderingContext2D OffscreenCanvasRenderingContext2D",
        &[
            call("closePath", |_, this, _| {
                with_pen(this, |pen, _| pen.close());
                Ok(Value::UNDEFINED)
            }),
            call("moveTo", |_, this, args| {
                if let Some([x, y]) = finite::<2>(args) {
                    with_pen(this, |pen, matrix| pen.go(mapped(matrix, x, y)));
                }
                Ok(Value::UNDEFINED)
            }),
            call("lineTo", |_, this, args| {
                if let Some([x, y]) = finite::<2>(args) {
                    with_pen(this, |pen, matrix| pen.line(mapped(matrix, x, y)));
                }
                Ok(Value::UNDEFINED)
            }),
            call("quadraticCurveTo", |_, this, args| {
                if let Some([a, b, x, y]) = finite::<4>(args) {
                    with_pen(this, |pen, matrix| {
                        let (one, to) = (mapped(matrix, a, b), mapped(matrix, x, y));
                        pen.ensure(one);
                        pen.outline.segments.push(Segment::Quad(one, to));
                        pen.at = to;
                    });
                }
                Ok(Value::UNDEFINED)
            }),
            call("bezierCurveTo", |_, this, args| {
                if let Some([a, b, c, d, x, y]) = finite::<6>(args) {
                    with_pen(this, |pen, matrix| {
                        let one = mapped(matrix, a, b);
                        let (two, to) = (mapped(matrix, c, d), mapped(matrix, x, y));
                        pen.ensure(one);
                        pen.outline.segments.push(Segment::Cubic(one, two, to));
                        pen.at = to;
                    });
                }
                Ok(Value::UNDEFINED)
            }),
            call("arcTo", |web, this, args| {
                if let Some([a, b, c, d, radius]) = finite::<5>(args) {
                    check_radius(web, radius)?;
                    with_pen(this, |pen, matrix| {
                        pen.corner(matrix, (a, b), (c, d), radius);
                    });
                }
                Ok(Value::UNDEFINED)
            }),
            call("rect", |_, this, args| {
                if let Some(rect) = finite::<4>(args) {
                    with_pen(this, |pen, matrix| pen.rect(matrix, rect));
                }
                Ok(Value::UNDEFINED)
            }),
            call("roundRect", round_rect),
            call("arc", |web, this, args| {
                if let Some([x, y, radius, start, end]) = finite::<5>(args) {
                    check_radius(web, radius)?;
                    let back = args[5] == Value::TRUE;
                    with_pen(this, |pen, matrix| {
                        let radii = (radius, radius);
                        pen.ellipse(matrix, (x, y), radii, [0.0, start, end], back);
                    });
                }
                Ok(Value::UNDEFINED)
            }),
            call("ellipse", |web, this, args| {
                let numbers = finite::<7>(args);
                if let Some([x, y, across, down, turn, start, end]) = numbers {
                    check_radius(web, across)?;
                    check_radius(web, down)?;
                    let back = args[7] == Value::TRUE;
                    let turn = turn % (2.0 * PI);
                    with_pen(this, |pen, matrix| {
                        pen.ellipse(matrix, (x, y), (across, down), [turn, start, end], back);
                    });
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
