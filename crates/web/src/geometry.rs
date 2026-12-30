//! Points, rectangles, quadrilaterals and matrices.

use crate::bind::{Class, Func, NEW, both, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use css::transform::Matrix;
use gc::{Marker, Trace};
use ipc::{Input, Pack};
use js::buffer::Element;
use js::object::Obj;
use js::shape::Attributes;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::Cell;

/// The data of a point or rectangle: its four numbers.
pub struct Four([Cell<f64>; 4]);

unsafe impl Trace for Four {
    fn trace(&self, _: &mut Marker) {}
}

impl Four {
    /// Returns the numbers.
    pub fn get(&self) -> [f64; 4] {
        std::array::from_fn(|at| self.0[at].get())
    }
}

/// The data of a `DOMQuad`: its points.
pub struct Quad(pub [Obj; 4]);

unsafe impl Trace for Quad {
    fn trace(&self, marker: &mut Marker) {
        self.0.iter().for_each(|point| point.trace(marker));
    }
}

/// The data of a matrix.
pub struct MatrixData {
    /// The numbers.
    matrix: Cell<Matrix>,
    /// Whether it is one of the plane.
    is_flat: Cell<bool>,
}

unsafe impl Trace for MatrixData {
    fn trace(&self, _: &mut Marker) {}
}

/// The numbers of an object of this module that is copied.
#[derive(Clone, Debug)]
pub struct Packed {
    /// The name of the interface.
    name: &'static str,
    /// The numbers.
    numbers: Vec<f64>,
    /// Whether a matrix is one of the plane.
    is_flat: bool,
}

/// The names of what can be packed.
const NAMES: [&str; 7] = [
    "DOMPoint",
    "DOMPointReadOnly",
    "DOMRect",
    "DOMRectReadOnly",
    "DOMQuad",
    "DOMMatrix",
    "DOMMatrixReadOnly",
];

impl Pack for Packed {
    fn pack(&self, out: &mut Vec<u8>) {
        self.name.to_owned().pack(out);
        self.numbers.pack(out);
        self.is_flat.pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let name = String::unpack(input)?;
        let place = NAMES.iter().position(|known| *known == name)?;
        let numbers: Vec<f64> = Pack::unpack(input)?;
        let is_flat = bool::unpack(input)?;
        let count = if place < 4 { 4 } else { 16 };
        (numbers.len() == count).then_some(Packed {
            name: NAMES[place],
            numbers,
            is_flat,
        })
    }
}

/// Returns the numbers of a point or rectangle.
fn four(object: &Obj) -> &Four {
    data::<Four>(object).expect("the interface was checked")
}

/// Returns the data of a matrix.
fn matrix(object: &Obj) -> &MatrixData {
    data::<MatrixData>(object).expect("the interface was checked")
}

/// Returns numbers without the names of a dictionary.
fn fields<const COUNT: usize>(
    web: &Web,
    dictionary: Value,
    names: [&str; COUNT],
    missing: [f64; COUNT],
) -> [f64; COUNT] {
    std::array::from_fn(|at| {
        let field = web.field(dictionary, names[at]);
        field.as_number().unwrap_or(missing[at])
    })
}

/// Returns the point a dictionary describes.
pub fn point_in(web: &Web, dictionary: Value) -> [f64; 4] {
    fields(web, dictionary, ["x", "y", "z", "w"], [0.0, 0.0, 0.0, 1.0])
}

/// Returns the rectangle a dictionary describes.
fn rect_in(web: &Web, dictionary: Value) -> [f64; 4] {
    fields(web, dictionary, ["x", "y", "width", "height"], [0.0; 4])
}

/// Returns the least and largest of two numbers, or no number if one is none.
fn ends(one: f64, other: f64) -> (f64, f64) {
    if one.is_nan() || other.is_nan() {
        return (f64::NAN, f64::NAN);
    }
    (one.min(other), one.max(other))
}

impl Web {
    /// Makes a point or rectangle.
    fn new_four(&self, name: &'static str, numbers: [f64; 4]) -> Obj {
        self.new_platform(Interface::find(name.as_bytes()).expect("it exists"), {
            Four(numbers.map(Cell::new))
        })
    }

    /// Makes a `DOMRect`.
    pub fn new_rect(&self, x: f64, y: f64, width: f64, height: f64) -> Obj {
        self.new_four("DOMRect", [x, y, width, height])
    }

    /// Makes a `DOMRectReadOnly`.
    pub fn new_fixed_rect(&self, x: f64, y: f64, width: f64, height: f64) -> Obj {
        self.new_four("DOMRectReadOnly", [x, y, width, height])
    }

    /// Makes a `DOMPoint`.
    pub fn new_point(&self, numbers: [f64; 4]) -> Obj {
        self.new_four("DOMPoint", numbers)
    }

    /// Makes a `DOMQuad`.
    pub fn new_quad(&self, points: [[f64; 4]; 4]) -> Obj {
        let points = points.map(|point| self.new_point(point));
        self.new_platform(Interface::named("DOMQuad"), Quad(points))
    }

    /// Makes a `DOMRectList`.
    pub fn new_rect_list(&self, rects: Vec<Obj>) -> Obj {
        self.new_exotic(Interface::named("DOMRectList"), &LIST, RectList(rects))
    }

    /// Makes a `DOMMatrix`.
    pub fn new_matrix(&self, own: Matrix, is_flat: bool) -> Obj {
        self.new_matrix_of(Interface::named("DOMMatrix"), own, is_flat)
    }

    /// Makes a matrix with an interface.
    fn new_matrix_of(&self, interface: Interface, own: Matrix, is_flat: bool) -> Obj {
        let made = MatrixData {
            matrix: Cell::new(own),
            is_flat: Cell::new(is_flat),
        };
        self.new_platform(interface, made)
    }

    /// Reads a dictionary that describes a matrix. Returns it with whether it
    /// is one of the plane.
    ///
    /// # Errors
    ///
    /// Fails when members contradict each other.
    pub fn matrix_in(&self, dictionary: Value) -> Result<(Matrix, bool)> {
        const PAIRS: [(&str, &str, f64, usize); 6] = [
            ("a", "m11", 1.0, 0),
            ("b", "m12", 0.0, 1),
            ("c", "m21", 0.0, 4),
            ("d", "m22", 1.0, 5),
            ("e", "m41", 0.0, 12),
            ("f", "m42", 0.0, 13),
        ];
        const DEEP: [(&str, usize); 10] = [
            ("m13", 2),
            ("m14", 3),
            ("m23", 6),
            ("m24", 7),
            ("m31", 8),
            ("m32", 9),
            ("m33", 10),
            ("m34", 11),
            ("m43", 14),
            ("m44", 15),
        ];
        let read = |name: &str| self.field(dictionary, name).as_number();
        let mut own = Matrix::IDENTITY;
        for (short, long, missing, place) in PAIRS {
            let (one, other) = (read(short), read(long));
            if let (Some(one), Some(other)) = (one, other)
                && one != other
                && !(one.is_nan() && other.is_nan())
            {
                let message = format!("The '{short}' and '{long}' properties should be equal.");
                return Err(self.fail(ErrorKind::Type, &message));
            }
            own.0[place] = other.or(one).unwrap_or(missing);
        }
        for (name, place) in DEEP {
            if let Some(value) = read(name) {
                own.0[place] = value;
            }
        }
        let is_flat = own.is_flat();
        match self.field(dictionary, "is2D").as_bool() {
            Some(true) if !is_flat => {
                let message = "The is2D member is set to true but the input matrix is a 3d matrix.";
                Err(self.fail(ErrorKind::Type, message))
            }
            Some(wanted) => Ok((own, wanted)),
            None => Ok((own, is_flat)),
        }
    }
}

/// The data of a `DOMRectList`.
struct RectList(Vec<Obj>);

unsafe impl Trace for RectList {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the rectangles of a list.
fn rects(object: &Obj) -> &[Obj] {
    data::<RectList>(object).map_or(&[], |list| &list.0)
}

/// The properties of a `DOMRectList`.
static LIST: Rules = Rules {
    item: Some(|_, object, index| Some((*rects(&object).get(index as usize)?).into())),
    count: Some(|_, object| rects(&object).len() as u32),
    ..Rules::NONE
};

/// Returns the numbers of a matrix and whether it is one of the plane, if an
/// object is a matrix.
pub(crate) fn matrix_of(object: &Obj) -> Option<(Matrix, bool)> {
    let own = data::<MatrixData>(object)?;
    Some((own.matrix.get(), own.is_flat.get()))
}

/// Packs an object of this module, if it is one.
pub fn pack(object: Obj) -> Option<Packed> {
    let name = crate::object::head(&object)?.interface.get().name();
    let (numbers, is_flat) = if let Some(four) = data::<Four>(&object) {
        (four.get().to_vec(), true)
    } else if let Some(quad) = data::<Quad>(&object) {
        let points = quad.0.iter().flat_map(|point| four(point).get());
        (points.collect(), true)
    } else {
        let own = data::<MatrixData>(&object)?;
        (own.matrix.get().0.to_vec(), own.is_flat.get())
    };
    Some(Packed {
        name,
        numbers,
        is_flat,
    })
}

/// Makes the copy of a packed object.
pub fn unpack(web: &Web, packed: &Packed) -> Obj {
    let numbers = &packed.numbers;
    let four = |from: usize| std::array::from_fn(|at| numbers[from + at]);
    if numbers.len() == 4 {
        return web.new_four(packed.name, four(0));
    }
    if packed.name == "DOMQuad" {
        return web.new_quad([four(0), four(4), four(8), four(12)]);
    }
    let mut own = Matrix(std::array::from_fn(|at| numbers[at]));
    if packed.is_flat {
        own = Matrix::flat(own.plane());
    }
    let interface = Interface::find(packed.name.as_bytes()).expect("it exists");
    web.new_matrix_of(interface, own, packed.is_flat)
}

/// Makes a plain object of named values.
fn plain(web: &Web, names: &[&str], value: impl Fn(&str) -> Result) -> Result {
    let object = web.new_object();
    for name in names {
        web.put(object, web.key(name), value(name)?, Attributes::ALL);
    }
    Ok(object.into())
}

/// Returns an attribute of an object as programs see it.
fn read(web: &Web, this: Obj, name: &str) -> Result {
    let interface = crate::object::head(&this).map(|head| head.interface.get());
    let mut next = interface;
    while let Some(interface) = next {
        let found = crate::bind::find_part(interface, name).and_then(|part| part.main);
        if let Some(main) = found {
            return main(web, this, &[]);
        }
        next = interface.parent();
    }
    Ok(Value::UNDEFINED)
}

/// Returns the bounds of a quadrilateral.
fn bounds(web: &Web, quad: &Quad) -> Obj {
    let points = quad.0.each_ref().map(|point| four(point).get());
    let reach = |axis: usize| {
        let start = (points[0][axis], points[0][axis]);
        points.iter().fold(start, |(low, high), point| {
            (ends(low, point[axis]).0, ends(high, point[axis]).1)
        })
    };
    let ((left, right), (top, bottom)) = (reach(0), reach(1));
    web.new_rect(left, top, right - left, bottom - top)
}

/// Makes a matrix from text or a list of numbers.
fn new_matrix(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let interface = crate::event::interface_behind(web, proto);
    let (own, is_flat) = if args[0].is_undefined() {
        (Matrix::IDENTITY, true)
    } else if args[0].is_string() {
        if web.scope().window.is_none() {
            let message = "DOMMatrix can't be constructed with strings on workers.";
            return Err(web.fail(ErrorKind::Type, message));
        }
        parse(web, &web.string(args[0]))?
    } else {
        let list = args[0].as_object();
        let numbers = list.iter().flat_map(|list| list.dense());
        let numbers: Vec<f64> = numbers.filter_map(|value| value.as_number()).collect();
        from_numbers(web, &numbers)?
    };
    let made = MatrixData {
        matrix: Cell::new(own),
        is_flat: Cell::new(is_flat),
    };
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Reads a matrix from 6 or 16 numbers.
fn from_numbers(web: &Web, numbers: &[f64]) -> Result<(Matrix, bool)> {
    if let Ok(six) = <[f64; 6]>::try_from(numbers) {
        return Ok((Matrix::flat(six), true));
    }
    match <[f64; 16]>::try_from(numbers) {
        Ok(own) => Ok((Matrix(own), false)),
        Err(_) => {
            let message = "The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.";
            Err(web.fail(ErrorKind::Type, message))
        }
    }
}

/// Reads a matrix as `transform` describes it.
fn parse(web: &Web, text: &str) -> Result<(Matrix, bool)> {
    css::transform::read_text(text).ok_or_else(|| {
        let message = format!("Failed to parse '{text}'.");
        web.fail_dom("SyntaxError", &message)
    })
}

/// Returns the numbers of a typed array.
fn typed_numbers(web: &Web, value: Value) -> Vec<f64> {
    let view = value.as_object();
    let Some(view) = view
        .as_ref()
        .and_then(|it| it.data::<js::buffer::ViewData>())
    else {
        return Vec::new();
    };
    let count = view.count().unwrap_or(0);
    let values = (0..count).filter_map(|at| view.get(&web.heap, at)?.as_number());
    values.collect()
}

/// Changes the matrix of an object and returns the object.
fn change(this: Obj, own: Matrix, is_flat: bool) -> Result {
    let data = matrix(&this);
    data.matrix.set(own);
    data.is_flat.set(is_flat);
    Ok(this.into())
}

/// What a method does to a matrix. It is given the matrix and the arguments.
type Step = fn(&Web, (Matrix, bool), &[Value]) -> Result<(Matrix, bool)>;

/// Returns a new matrix that is what a step makes of another one.
fn stepped(web: &Web, this: Obj, args: &[Value], step: Step) -> Result {
    let own = matrix(&this);
    let (made, is_flat) = step(web, (own.matrix.get(), own.is_flat.get()), args)?;
    Ok(web.new_matrix(made, is_flat).into())
}

/// Does a step to a matrix itself.
fn step_self(web: &Web, this: Obj, args: &[Value], step: Step) -> Result {
    let own = matrix(&this);
    let (made, is_flat) = step(web, (own.matrix.get(), own.is_flat.get()), args)?;
    change(this, made, is_flat)
}

/// Returns an argument that is a number.
fn number(args: &[Value], at: usize, missing: f64) -> f64 {
    args.get(at)
        .and_then(|value| value.as_number())
        .unwrap_or(missing)
}

/// Moves a matrix.
const TRANSLATE: Step = |_, (own, is_flat), args| {
    let z = number(args, 2, 0.0);
    let by = Matrix::translation(number(args, 0, 0.0), number(args, 1, 0.0), z);
    Ok((own.after(&by), is_flat && z == 0.0))
};

/// Makes a matrix larger around a point.
fn scaled(own: Matrix, is_flat: bool, by: [f64; 3], origin: [f64; 3]) -> (Matrix, bool) {
    let [x, y, z] = origin;
    let made = own
        .after(&Matrix::translation(x, y, z))
        .after(&Matrix::scaling(by[0], by[1], by[2]))
        .after(&Matrix::translation(-x, -y, -z));
    (made, is_flat && by[2] == 1.0 && z == 0.0)
}

/// Makes a matrix larger.
const SCALE: Step = |_, (own, is_flat), args| {
    let x = number(args, 0, 1.0);
    let by = [x, number(args, 1, x), number(args, 2, 1.0)];
    let origin = [3, 4, 5].map(|at| number(args, at, 0.0));
    Ok(scaled(own, is_flat, by, origin))
};

/// Makes a matrix larger by the same in all directions.
const SCALE_3D: Step = |_, (own, is_flat), args| {
    let origin = [1, 2, 3].map(|at| number(args, at, 0.0));
    Ok(scaled(own, is_flat, [number(args, 0, 1.0); 3], origin))
};

/// Turns a matrix.
const ROTATE: Step = |_, (own, is_flat), args| {
    let (mut x, mut y) = (number(args, 0, 0.0), number(args, 1, 0.0));
    let mut z = number(args, 2, 0.0);
    if args[1].is_undefined() && args[2].is_undefined() {
        (x, y, z) = (0.0, 0.0, x);
    }
    let made = own
        .after(&Matrix::rotation(0.0, 0.0, 1.0, z))
        .after(&Matrix::rotation(0.0, 1.0, 0.0, y))
        .after(&Matrix::rotation(1.0, 0.0, 0.0, x));
    Ok((made, is_flat && x == 0.0 && y == 0.0))
};

/// Turns a matrix toward a direction.
const TOWARD: Step = |_, (own, is_flat), args| {
    let (x, y) = (number(args, 0, 0.0), number(args, 1, 0.0));
    let degrees = y.atan2(x).to_degrees();
    Ok((
        own.after(&Matrix::rotation(0.0, 0.0, 1.0, degrees)),
        is_flat,
    ))
};

/// Turns a matrix around a direction.
const AROUND: Step = |_, (own, is_flat), args| {
    let [x, y, z, degrees] = [0, 1, 2, 3].map(|at| number(args, at, 0.0));
    let made = own.after(&Matrix::rotation(x, y, z, degrees));
    Ok((made, is_flat && x == 0.0 && y == 0.0))
};

/// Slants a matrix.
const SKEW_X: Step = |_, (own, is_flat), args| {
    let by = Matrix::skewing(number(args, 0, 0.0), 0.0);
    Ok((own.after(&by), is_flat))
};

/// Slants a matrix the other way.
const SKEW_Y: Step = |_, (own, is_flat), args| {
    let by = Matrix::skewing(0.0, number(args, 0, 0.0));
    Ok((own.after(&by), is_flat))
};

/// Does another matrix first.
const MULTIPLY: Step = |web, (own, is_flat), args| {
    let (other, other_is_flat) = web.matrix_in(args[0])?;
    Ok((own.after(&other), is_flat && other_is_flat))
};

/// Does another matrix afterwards.
const PRE_MULTIPLY: Step = |web, (own, is_flat), args| {
    let (other, other_is_flat) = web.matrix_in(args[0])?;
    Ok((other.after(&own), is_flat && other_is_flat))
};

/// Undoes a matrix.
const INVERT: Step = |_, (own, is_flat), _| {
    Ok(match own.inverse() {
        Some(made) => (made, is_flat),
        None => (Matrix([f64::NAN; 16]), false),
    })
};

/// Mirrors a matrix.
const FLIP_X: Step =
    |_, (own, is_flat), _| Ok((own.after(&Matrix::scaling(-1.0, 1.0, 1.0)), is_flat));

/// Mirrors a matrix the other way.
const FLIP_Y: Step =
    |_, (own, is_flat), _| Ok((own.after(&Matrix::scaling(1.0, -1.0, 1.0)), is_flat));

/// Writes a matrix as `transform` describes it.
fn show(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = matrix(&this);
    let numbers = own.matrix.get();
    if web.scope().window.is_none() {
        let name = crate::object::head(&this).map_or("", |head| head.interface.get().name());
        return Ok(web.text(&format!("[object {name}]")));
    }
    if numbers.0.iter().any(|number| !number.is_finite()) {
        let message = "The matrix has a component that is not finite.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let list = |numbers: &[f64]| -> Result<String> {
        let mut out = Vec::with_capacity(numbers.len());
        for number in numbers {
            out.push(web.to_str(Value::number(*number))?.to_string());
        }
        Ok(out.join(", "))
    };
    let text = if own.is_flat.get() {
        format!("matrix({})", list(&numbers.plane())?)
    } else {
        format!("matrix3d({})", list(&numbers.0)?)
    };
    Ok(web.text(&text))
}

/// Returns the numbers of a matrix as a typed array.
fn typed(web: &Web, this: Obj, element: Element) -> Result {
    let array = web.new_typed_of(element, 16, None)?;
    if let Some(view) = array.data::<js::buffer::ViewData>() {
        for (at, number) in matrix(&this).matrix.get().0.iter().enumerate() {
            view.put(at, element.encode(*number));
        }
    }
    Ok(array.into())
}

/// The names of the numbers of a matrix, with their places.
macro_rules! elements {
    ($($name:literal $place:literal $is_deep:literal;)*) => {
        &[$(both(
            $name,
            |_, this, _| Ok(Value::number(matrix(&this).matrix.get().0[$place])),
            |_, this, args| {
                let data = matrix(&this);
                let mut own = data.matrix.get();
                let value = number(args, 0, 0.0);
                own.0[$place] = value;
                let usual = Matrix::IDENTITY.0[$place];
                data.matrix.set(own);
                data.is_flat.set(data.is_flat.get() && (!$is_deep || value == usual));
                Ok(Value::UNDEFINED)
            },
        )),*]
    };
}

/// Describes one of the four numbers of a point or rectangle.
macro_rules! part {
    ($name:literal $place:literal) => {
        both(
            $name,
            |_, this, _| Ok(Value::number(four(&this).0[$place].get())),
            |_, this, args| {
                four(&this).0[$place].set(number(args, 0, 0.0));
                Ok(Value::UNDEFINED)
            },
        )
    };
}

/// Describes a side of a rectangle: the least or largest of two sums.
macro_rules! side {
    ($name:literal $start:literal $length:literal $which:tt) => {
        call($name, |_, this, _| {
            let own = four(&this).get();
            let sides = ends(own[$start], own[$start] + own[$length]);
            Ok(Value::number(sides.$which))
        })
    };
}

/// Describes a corner of a quadrilateral.
macro_rules! corner {
    ($name:literal $place:literal) => {
        call($name, |_, this, _| {
            let quad = data::<Quad>(&this).expect("the interface was checked");
            Ok(quad.0[$place].into())
        })
    };
}

/// Describes a method that returns another matrix.
macro_rules! step {
    ($name:literal $step:expr) => {
        call($name, |web, this, args| stepped(web, this, args, $step))
    };
}

/// Describes a method that changes a matrix.
macro_rules! step_self {
    ($name:literal $step:expr) => {
        call($name, |web, this, args| step_self(web, this, args, $step))
    };
}

/// Makes a point or rectangle.
const NEW_FOUR: Func = |web, proto, args| {
    let interface = crate::event::interface_behind(web, proto);
    let made = Four(std::array::from_fn(|at| Cell::new(number(args, at, 0.0))));
    Ok(web.new_platform_with(proto, interface, made).into())
};

/// Returns the name of the interface a static method is called on, given the
/// two it can be.
fn class_name(web: &Web, class: Obj, fixed: &'static str, other: &'static str) -> &'static str {
    let interface = Interface::find(other.as_bytes()).expect("it exists");
    if web.class_of_interface(interface) == class {
        other
    } else {
        fixed
    }
}

/// Makes a matrix by a static method.
fn matrix_from(web: &Web, class: Obj, own: (Matrix, bool)) -> Result {
    let name = class_name(web, class, "DOMMatrixReadOnly", "DOMMatrix");
    let interface = Interface::find(name.as_bytes()).expect("it exists");
    Ok(web.new_matrix_of(interface, own.0, own.1).into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "DOMPointReadOnly DOMPoint",
        &[
            call(NEW, NEW_FOUR),
            call("fromPoint", |web, this, args| {
                let name = class_name(web, this, "DOMPointReadOnly", "DOMPoint");
                Ok(web.new_four(name, point_in(web, args[0])).into())
            }),
            part!("x" 0),
            part!("y" 1),
            part!("z" 2),
            part!("w" 3),
            call("matrixTransform", |web, this, args| {
                let (own, _) = web.matrix_in(args[0])?;
                Ok(web.new_point(own.apply(four(&this).get())).into())
            }),
            call("toJSON", |web, this, _| {
                plain(web, &["x", "y", "z", "w"], |name| read(web, this, name))
            }),
        ],
    ),
    (
        "DOMRectReadOnly DOMRect",
        &[
            call(NEW, NEW_FOUR),
            call("fromRect", |web, this, args| {
                let name = class_name(web, this, "DOMRectReadOnly", "DOMRect");
                Ok(web.new_four(name, rect_in(web, args[0])).into())
            }),
            part!("x" 0),
            part!("y" 1),
            part!("width" 2),
            part!("height" 3),
            side!("top" 1 3 0),
            side!("right" 0 2 1),
            side!("bottom" 1 3 1),
            side!("left" 0 2 0),
            call("toJSON", |web, this, _| {
                let names = [
                    "x", "y", "width", "height", "top", "right", "bottom", "left",
                ];
                plain(web, &names, |name| read(web, this, name))
            }),
        ],
    ),
    (
        "DOMRectList",
        &[
            call(
                "length",
                |_, this, _| Ok((rects(&this).len() as u32).into()),
            ),
            call("item", |_, this, args| {
                let at = args[0].as_number().unwrap_or(0.0) as usize;
                Ok(rects(&this)
                    .get(at)
                    .map_or(Value::NULL, |rect| (*rect).into()))
            }),
        ],
    ),
    (
        "DOMQuad",
        &[
            call(NEW, |web, proto, args| {
                let points = std::array::from_fn(|at| web.new_point(point_in(web, args[at])));
                let interface = Interface::named("DOMQuad");
                Ok(web.new_platform_with(proto, interface, Quad(points)).into())
            }),
            call("fromRect", |web, _, args| {
                let [x, y, width, height] = rect_in(web, args[0]);
                Ok(web
                    .new_quad([
                        [x, y, 0.0, 1.0],
                        [x + width, y, 0.0, 1.0],
                        [x + width, y + height, 0.0, 1.0],
                        [x, y + height, 0.0, 1.0],
                    ])
                    .into())
            }),
            call("fromQuad", |web, _, args| {
                let points = ["p1", "p2", "p3", "p4"];
                let points = points.map(|name| point_in(web, web.field(args[0], name)));
                Ok(web.new_quad(points).into())
            }),
            corner!("p1" 0),
            corner!("p2" 1),
            corner!("p3" 2),
            corner!("p4" 3),
            call("getBounds", |web, this, _| {
                let quad = data::<Quad>(&this).expect("the interface was checked");
                Ok(bounds(web, quad).into())
            }),
            call("toJSON", |web, this, _| {
                plain(web, &["p1", "p2", "p3", "p4"], |name| read(web, this, name))
            }),
        ],
    ),
    (
        "DOMMatrixReadOnly DOMMatrix",
        elements! {
            "a" 0 false; "b" 1 false; "c" 4 false; "d" 5 false; "e" 12 false; "f" 13 false;
            "m11" 0 false; "m12" 1 false; "m13" 2 true; "m14" 3 true;
            "m21" 4 false; "m22" 5 false; "m23" 6 true; "m24" 7 true;
            "m31" 8 true; "m32" 9 true; "m33" 10 true; "m34" 11 true;
            "m41" 12 false; "m42" 13 false; "m43" 14 true; "m44" 15 true;
        },
    ),
    (
        "DOMMatrixReadOnly DOMMatrix",
        &[
            call(NEW, new_matrix),
            call("fromMatrix", |web, this, args| {
                matrix_from(web, this, web.matrix_in(args[0])?)
            }),
            call("fromFloat32Array", |web, this, args| {
                let own = from_numbers(web, &typed_numbers(web, args[0]))?;
                matrix_from(web, this, own)
            }),
            call("fromFloat64Array", |web, this, args| {
                let own = from_numbers(web, &typed_numbers(web, args[0]))?;
                matrix_from(web, this, own)
            }),
            call("is2D", |_, this, _| Ok(matrix(&this).is_flat.get().into())),
            call("isIdentity", |_, this, _| {
                Ok((matrix(&this).matrix.get() == Matrix::IDENTITY).into())
            }),
            step!("translate" TRANSLATE),
            step!("scale" SCALE),
            step!(
                "scaleNonUniform" | _,
                (own, is_flat),
                args | {
                    let by = [number(args, 0, 1.0), number(args, 1, 1.0), 1.0];
                    Ok(scaled(own, is_flat, by, [0.0; 3]))
                }
            ),
            step!("scale3d" SCALE_3D),
            step!("rotate" ROTATE),
            step!("rotateFromVector" TOWARD),
            step!("rotateAxisAngle" AROUND),
            step!("skewX" SKEW_X),
            step!("skewY" SKEW_Y),
            step!("multiply" MULTIPLY),
            step!("flipX" FLIP_X),
            step!("flipY" FLIP_Y),
            step!("inverse" INVERT),
            call("transformPoint", |web, this, args| {
                let own = matrix(&this).matrix.get();
                Ok(web.new_point(own.apply(point_in(web, args[0]))).into())
            }),
            call("toFloat32Array", |web, this, _| {
                typed(web, this, Element::Float32)
            }),
            call("toFloat64Array", |web, this, _| {
                typed(web, this, Element::Float64)
            }),
            call("toString", show),
            call("toJSON", |web, this, _| {
                let names = [
                    "a",
                    "b",
                    "c",
                    "d",
                    "e",
                    "f",
                    "m11",
                    "m12",
                    "m13",
                    "m14",
                    "m21",
                    "m22",
                    "m23",
                    "m24",
                    "m31",
                    "m32",
                    "m33",
                    "m34",
                    "m41",
                    "m42",
                    "m43",
                    "m44",
                    "is2D",
                    "isIdentity",
                ];
                plain(web, &names, |name| read(web, this, name))
            }),
        ],
    ),
    (
        "DOMMatrix",
        &[
            step_self!("multiplySelf" MULTIPLY),
            step_self!("preMultiplySelf" PRE_MULTIPLY),
            step_self!("translateSelf" TRANSLATE),
            step_self!("scaleSelf" SCALE),
            step_self!("scale3dSelf" SCALE_3D),
            step_self!("rotateSelf" ROTATE),
            step_self!("rotateFromVectorSelf" TOWARD),
            step_self!("rotateAxisAngleSelf" AROUND),
            step_self!("skewXSelf" SKEW_X),
            step_self!("skewYSelf" SKEW_Y),
            step_self!("invertSelf" INVERT),
            call("setMatrixValue", |web, this, args| {
                let (own, is_flat) = parse(web, &web.string(args[0]))?;
                change(this, own, is_flat)
            }),
        ],
    ),
];
