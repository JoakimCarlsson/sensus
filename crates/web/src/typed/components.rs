//! `CSSTransformValue` and the parts it is made of.

use super::numeric::{BASES, Tree};
use super::{
    KeywordData, keyword_object, make, make_list, numeric_object, put_item, rectify, text_of,
    tree_of, type_error,
};
use crate::bind::{Class, NEW, both, call};
use crate::exotic::Rules;
use crate::object::data;
use crate::web::Web;
use css::transform::Matrix;
use css::value::write_number;
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};

/// The data of a `CSSTransformValue`.
struct TransformData(RefCell<Vec<Obj>>);

unsafe impl Trace for TransformData {
    fn trace(&self, marker: &mut Marker) {
        self.0.borrow().iter().for_each(|part| part.trace(marker));
    }
}

/// The data of a part of a transform.
struct ComponentData {
    /// Whether it stays in the plane.
    is_flat: Cell<bool>,
    /// Its arguments, as numeric or keyword values, or the matrix.
    parts: RefCell<Vec<Value>>,
}

unsafe impl Trace for ComponentData {
    fn trace(&self, marker: &mut Marker) {
        self.parts
            .borrow()
            .iter()
            .for_each(|part| part.trace(marker));
    }
}

/// What an argument of a part may be.
#[derive(Clone, Copy)]
enum Wanted {
    /// A length or percentage.
    Offset,
    /// A length.
    Length,
    /// An angle.
    Angle,
    /// A number.
    Number,
    /// A length or `none`.
    Distance,
}

/// Returns an argument of a part as it is kept.
///
/// # Errors
///
/// Fails when it is of the wrong type.
fn checked(web: &Web, wanted: Wanted, value: Value) -> Result {
    if matches!(wanted, Wanted::Distance) {
        let keyword = value
            .as_object()
            .filter(|object| data::<KeywordData>(object).is_some());
        let text = match keyword {
            Some(object) => Some(text_of(web, object)),
            None => value.as_string().map(|text| text.to_string()),
        };
        if let Some(text) = text {
            if !text.eq_ignore_ascii_case("none") {
                return Err(type_error(web, "Expected a length or 'none'"));
            }
            let object = keyword.unwrap_or_else(|| keyword_object(web, None, &text));
            return Ok(object.into());
        }
    }
    let object = rectify(web, value)?;
    let kind = tree_of(object).and_then(|tree| tree.kind());
    let length = BASES.iter().position(|base| *base == "length").unwrap_or(0);
    let angle = BASES.iter().position(|base| *base == "angle").unwrap_or(1);
    let fits = kind.is_some_and(|kind| match wanted {
        Wanted::Offset => kind.is(length, true),
        Wanted::Length | Wanted::Distance => kind.is(length, false),
        Wanted::Angle => kind.is(angle, false),
        Wanted::Number => kind.is_number(),
    });
    if !fits {
        return Err(type_error(web, "Incompatible type"));
    }
    Ok(object.into())
}

/// Makes a part of a transform of arguments the caller keeps alive.
pub(super) fn component(
    web: &Web,
    proto: Option<Obj>,
    name: &str,
    is_flat: bool,
    parts: &[Value],
) -> Obj {
    let made = ComponentData {
        is_flat: Cell::new(is_flat),
        parts: RefCell::new(parts.to_vec()),
    };
    make(web, proto, name, made)
}

/// Makes a `CSSMatrixComponent` with a copy of a matrix.
pub(super) fn matrix_component(
    web: &Web,
    proto: Option<Obj>,
    matrix: Matrix,
    is_flat: bool,
) -> Obj {
    let mut parts: List<'_, Value> = List::new(&web.heap);
    let copy = web.new_matrix(matrix, is_flat);
    parts.push(copy.into());
    component(web, proto, "CSSMatrixComponent", is_flat, &parts)
}

/// Makes a `CSSTransformValue` of components the caller keeps alive.
pub(super) fn transform_object(web: &Web, proto: Option<Obj>, parts: &[Obj]) -> Obj {
    let made = TransformData(RefCell::new(parts.to_vec()));
    make_list(web, proto, "CSSTransformValue", &TRANSFORM, made)
}

/// Returns the components of a transform.
fn components_of(object: Obj) -> Vec<Obj> {
    data::<TransformData>(&object).map_or_else(Vec::new, |own| own.0.borrow().clone())
}

/// Returns an argument of a part.
fn part(object: Obj, at: usize) -> Value {
    let found = data::<ComponentData>(&object).and_then(|own| own.parts.borrow().get(at).copied());
    found.unwrap_or(Value::UNDEFINED)
}

/// Changes an argument of a part.
fn set_part(web: &Web, this: Obj, at: usize, wanted: Wanted, value: Value) -> Result {
    let value = checked(web, wanted, value)?;
    if let Some(own) = data::<ComponentData>(&this)
        && let Some(place) = own.parts.borrow_mut().get_mut(at)
    {
        *place = value;
    }
    Ok(Value::UNDEFINED)
}

/// Returns an argument of a part as text.
fn part_text(web: &Web, object: Obj, at: usize) -> String {
    let found = part(object, at).as_object();
    found.map_or_else(String::new, |found| text_of(web, found))
}

/// Reports whether an object is a part of a transform.
fn is_component(value: Value) -> Option<Obj> {
    value
        .as_object()
        .filter(|object| data::<ComponentData>(object).is_some())
}

/// Writes the functions of a transform, or one of its parts.
pub(super) fn transform_text(web: &Web, object: Obj) -> String {
    if data::<TransformData>(&object).is_some() {
        let parts = components_of(object);
        let texts: Vec<String> = parts
            .iter()
            .map(|part| transform_text(web, *part))
            .collect();
        return texts.join(" ");
    }
    let Some(own) = data::<ComponentData>(&object) else {
        return String::new();
    };
    let is_flat = own.is_flat.get();
    let args = |count: usize| {
        let texts: Vec<String> = (0..count).map(|at| part_text(web, object, at)).collect();
        texts.join(", ")
    };
    match super::interface_name(object) {
        "CSSTranslate" if is_flat => format!("translate({})", args(2)),
        "CSSTranslate" => format!("translate3d({})", args(3)),
        "CSSScale" if is_flat => format!("scale({})", args(2)),
        "CSSScale" => format!("scale3d({})", args(3)),
        "CSSRotate" if is_flat => format!("rotate({})", part_text(web, object, 3)),
        "CSSRotate" => format!("rotate3d({})", args(4)),
        "CSSSkew" => {
            let second = part(object, 1).as_object().and_then(tree_of);
            let is_zero = matches!(second, Some(Tree::Unit(value, _)) if value == 0.0);
            format!("skew({})", args(if is_zero { 1 } else { 2 }))
        }
        "CSSSkewX" => format!("skewX({})", args(1)),
        "CSSSkewY" => format!("skewY({})", args(1)),
        "CSSPerspective" => {
            let tree = part(object, 0).as_object().and_then(tree_of);
            match tree {
                Some(Tree::Unit(value, unit)) if value < 0.0 => {
                    format!("perspective(calc({}))", Tree::Unit(value, unit).text())
                }
                _ => format!("perspective({})", args(1)),
            }
        }
        "CSSMatrixComponent" => {
            let found = part(object, 0).as_object();
            let Some((matrix, _)) = found.and_then(|found| crate::geometry::matrix_of(&found))
            else {
                return String::new();
            };
            let (name, numbers) = if is_flat {
                ("matrix", matrix.plane().to_vec())
            } else {
                ("matrix3d", matrix.0.to_vec())
            };
            let texts: Vec<String> = numbers
                .into_iter()
                .map(|number| {
                    let mut out = String::new();
                    write_number(&mut out, number);
                    out
                })
                .collect();
            format!("{name}({})", texts.join(", "))
        }
        _ => String::new(),
    }
}

/// Returns the map a part stands for.
///
/// # Errors
///
/// Fails when a number depends on something.
fn matrix_for(web: &Web, object: Obj) -> Result<Matrix> {
    let fail = || type_error(web, "Relative units cannot be resolved");
    let number = |at: usize, unit: &'static str| -> Result<f64> {
        let tree = part(object, at).as_object().and_then(tree_of);
        match tree.and_then(|tree| tree.to(unit)) {
            Some(Tree::Unit(value, _)) => Ok(value),
            _ => Err(fail()),
        }
    };
    let is_flat = data::<ComponentData>(&object).is_some_and(|own| own.is_flat.get());
    Ok(match super::interface_name(object) {
        "CSSTranslate" => {
            let z = number(2, "px")?;
            let z = if is_flat { 0.0 } else { z };
            Matrix::translation(number(0, "px")?, number(1, "px")?, z)
        }
        "CSSScale" => {
            let z = number(2, "number")?;
            let z = if is_flat { 1.0 } else { z };
            Matrix::scaling(number(0, "number")?, number(1, "number")?, z)
        }
        "CSSRotate" => {
            let angle = number(3, "deg")?;
            if is_flat {
                Matrix::rotation(0.0, 0.0, 1.0, angle)
            } else {
                let [x, y, z] = [
                    number(0, "number")?,
                    number(1, "number")?,
                    number(2, "number")?,
                ];
                Matrix::rotation(x, y, z, angle)
            }
        }
        "CSSSkew" => Matrix::skewing(number(0, "deg")?, number(1, "deg")?),
        "CSSSkewX" => Matrix::skewing(number(0, "deg")?, 0.0),
        "CSSSkewY" => Matrix::skewing(0.0, number(0, "deg")?),
        "CSSPerspective" => {
            let found = part(object, 0).as_object();
            if found.is_some_and(|found| data::<KeywordData>(&found).is_some()) {
                Matrix::IDENTITY
            } else {
                Matrix::perspective(number(0, "px")?)
            }
        }
        _ => {
            let found = part(object, 0).as_object();
            let found = found.and_then(|found| crate::geometry::matrix_of(&found));
            found.map_or(Matrix::IDENTITY, |(matrix, _)| matrix)
        }
    })
}

/// The items of a `CSSTransformValue`.
static TRANSFORM: Rules = Rules {
    item: Some(|_, object, index| {
        let own = data::<TransformData>(&object)?;
        own.0
            .borrow()
            .get(index as usize)
            .map(|part| (*part).into())
    }),
    count: Some(|_, object| {
        data::<TransformData>(&object).map_or(0, |own| own.0.borrow().len() as u32)
    }),
    set_item: Some(|web, object, index, value| {
        let Some(part) = is_component(value) else {
            return Err(type_error(web, "Expected a CSSTransformComponent"));
        };
        let list = data::<TransformData>(&object).map(|own| &own.0);
        put_item(web, list, index, part)
    }),
    ..Rules::NONE
};

/// Makes a part whose arguments must be given and checked.
fn construct(
    web: &Web,
    proto: Obj,
    name: &str,
    is_flat: bool,
    arguments: &[(Wanted, Value)],
) -> Result {
    let mut parts: List<'_, Value> = List::new(&web.heap);
    for (wanted, value) in arguments {
        let value = checked(web, *wanted, *value)?;
        parts.push(value);
    }
    Ok(component(web, Some(proto), name, is_flat, &parts).into())
}

/// Returns an argument that was given, or a number with a unit without it.
fn given(web: &Web, args: &[Value], at: usize, value: f64, unit: &'static str) -> Value {
    match args.get(at) {
        Some(found) if !found.is_undefined() => *found,
        _ => numeric_object(web, &Tree::Unit(value, unit)).into(),
    }
}

/// Describes an attribute that is an argument of a part.
macro_rules! attribute {
    ($name:literal, $at:literal, $wanted:ident) => {
        both(
            $name,
            |_, this, _| Ok(part(this, $at)),
            |web, this, args| set_part(web, this, $at, Wanted::$wanted, args[0]),
        )
    };
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "CSSTransformValue",
        &[
            call(NEW, |web, proto, args| {
                let list = args[0].as_object();
                let list = list.as_ref().map_or(&[][..], |list| list.dense());
                let parts: Vec<Obj> = list.iter().filter_map(|part| is_component(*part)).collect();
                if parts.is_empty() {
                    return Err(type_error(web, "A transform cannot be empty"));
                }
                Ok(transform_object(web, Some(proto), &parts).into())
            }),
            call("length", |_, this, _| {
                Ok((components_of(this).len() as u32).into())
            }),
            call("is2D", |_, this, _| {
                let is_flat = components_of(this)
                    .iter()
                    .all(|part| data::<ComponentData>(part).is_some_and(|own| own.is_flat.get()));
                Ok(is_flat.into())
            }),
            call("toMatrix", |web, this, _| {
                let mut matrix = Matrix::IDENTITY;
                let mut is_flat = true;
                for part in components_of(this) {
                    matrix = matrix.after(&matrix_for(web, part)?);
                    is_flat &= data::<ComponentData>(&part).is_some_and(|own| own.is_flat.get());
                }
                Ok(web.new_matrix(matrix, is_flat).into())
            }),
        ],
    ),
    (
        "CSSTransformComponent",
        &[
            call("toString", |web, this, _| {
                let text = transform_text(web, this);
                Ok(web.text(&text))
            }),
            both(
                "is2D",
                |_, this, _| {
                    let own = data::<ComponentData>(&this);
                    Ok(own.is_some_and(|own| own.is_flat.get()).into())
                },
                |_, this, args| {
                    let is_skew = super::interface_name(this).starts_with("CSSSkew");
                    if let Some(own) = data::<ComponentData>(&this)
                        && !is_skew
                    {
                        own.is_flat.set(args[0] == Value::TRUE);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("toMatrix", |web, this, _| {
                let matrix = matrix_for(web, this)?;
                let is_flat = data::<ComponentData>(&this).is_some_and(|own| own.is_flat.get());
                Ok(web.new_matrix(matrix, is_flat).into())
            }),
        ],
    ),
    (
        "CSSTranslate",
        &[
            call(NEW, |web, proto, args| {
                let is_flat = args.get(2).is_none_or(|z| z.is_undefined());
                let z = given(web, args, 2, 0.0, "px");
                let parts = [
                    (Wanted::Offset, args[0]),
                    (Wanted::Offset, args[1]),
                    (Wanted::Length, z),
                ];
                construct(web, proto, "CSSTranslate", is_flat, &parts)
            }),
            attribute!("x", 0, Offset),
            attribute!("y", 1, Offset),
            attribute!("z", 2, Length),
        ],
    ),
    (
        "CSSRotate",
        &[
            call(NEW, |web, proto, args| {
                if args.len() < 4 || args[1].is_undefined() {
                    let x = given(web, &[], 0, 0.0, "number");
                    let y = given(web, &[], 0, 0.0, "number");
                    let z = given(web, &[], 0, 1.0, "number");
                    let parts = [
                        (Wanted::Number, x),
                        (Wanted::Number, y),
                        (Wanted::Number, z),
                        (Wanted::Angle, args[0]),
                    ];
                    return construct(web, proto, "CSSRotate", true, &parts);
                }
                let parts = [
                    (Wanted::Number, args[0]),
                    (Wanted::Number, args[1]),
                    (Wanted::Number, args[2]),
                    (Wanted::Angle, args[3]),
                ];
                construct(web, proto, "CSSRotate", false, &parts)
            }),
            attribute!("x", 0, Number),
            attribute!("y", 1, Number),
            attribute!("z", 2, Number),
            attribute!("angle", 3, Angle),
        ],
    ),
    (
        "CSSScale",
        &[
            call(NEW, |web, proto, args| {
                let is_flat = args.get(2).is_none_or(|z| z.is_undefined());
                let z = given(web, args, 2, 1.0, "number");
                let parts = [
                    (Wanted::Number, args[0]),
                    (Wanted::Number, args[1]),
                    (Wanted::Number, z),
                ];
                construct(web, proto, "CSSScale", is_flat, &parts)
            }),
            attribute!("x", 0, Number),
            attribute!("y", 1, Number),
            attribute!("z", 2, Number),
        ],
    ),
    (
        "CSSSkew",
        &[
            call(NEW, |web, proto, args| {
                let parts = [(Wanted::Angle, args[0]), (Wanted::Angle, args[1])];
                construct(web, proto, "CSSSkew", true, &parts)
            }),
            attribute!("ax", 0, Angle),
            attribute!("ay", 1, Angle),
        ],
    ),
    (
        "CSSSkewX",
        &[
            call(NEW, |web, proto, args| {
                construct(web, proto, "CSSSkewX", true, &[(Wanted::Angle, args[0])])
            }),
            attribute!("ax", 0, Angle),
        ],
    ),
    (
        "CSSSkewY",
        &[
            call(NEW, |web, proto, args| {
                construct(web, proto, "CSSSkewY", true, &[(Wanted::Angle, args[0])])
            }),
            attribute!("ay", 0, Angle),
        ],
    ),
    (
        "CSSPerspective",
        &[
            call(NEW, |web, proto, args| {
                construct(
                    web,
                    proto,
                    "CSSPerspective",
                    false,
                    &[(Wanted::Distance, args[0])],
                )
            }),
            attribute!("length", 0, Distance),
        ],
    ),
    (
        "CSSMatrixComponent",
        &[
            call(NEW, |web, proto, args| {
                let source = args[0].as_object();
                let found = source.and_then(|source| crate::geometry::matrix_of(&source));
                let Some((matrix, is_flat)) = found else {
                    return Err(type_error(web, "Expected a DOMMatrixReadOnly"));
                };
                let options = args.get(1).copied().unwrap_or(Value::UNDEFINED);
                let is_flat = web.field(options, "is2D").as_bool().unwrap_or(is_flat);
                Ok(matrix_component(web, Some(proto), matrix, is_flat).into())
            }),
            both(
                "matrix",
                |_, this, _| Ok(part(this, 0)),
                |web, this, args| {
                    let is_matrix = args[0]
                        .as_object()
                        .is_some_and(|value| crate::geometry::matrix_of(&value).is_some());
                    if !is_matrix {
                        return Err(type_error(web, "Expected a DOMMatrix"));
                    }
                    if let Some(own) = data::<ComponentData>(&this)
                        && let Some(place) = own.parts.borrow_mut().get_mut(0)
                    {
                        *place = args[0];
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
];
