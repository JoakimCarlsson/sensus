//! The CSS Typed OM: values as objects, and maps of the declarations and
//! computed values of elements and rules.

pub(crate) mod color;
pub(crate) mod components;
pub(crate) mod map;
pub mod numeric;
mod reify;

use crate::bind::{Class, NEW, both, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::{data, head};
use crate::web::Web;
use css::block::Target;
use css::value::write_name;
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Kind, Result, Value};
use js::vm::ErrorKind;
use numeric::{Op, Tree, unit_name};
use std::cell::{Cell, RefCell};

/// The data of a numeric value: a number with a unit or an operation.
struct NumericData {
    /// The number, if it is no operation.
    value: Cell<f64>,
    /// The unit, if it is no operation.
    unit: &'static str,
    /// The operation.
    op: Option<Op>,
    /// The arguments of the operation.
    args: Vec<Obj>,
}

unsafe impl Trace for NumericData {
    fn trace(&self, marker: &mut Marker) {
        self.args.trace(marker);
    }
}

/// The data of a `CSSNumericArray`.
struct ArrayData(Vec<Obj>);

unsafe impl Trace for ArrayData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of a `CSSKeywordValue`.
struct KeywordData(RefCell<String>);

unsafe impl Trace for KeywordData {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `CSSUnparsedValue`: texts and references to variables.
struct UnparsedData(RefCell<Vec<Value>>);

unsafe impl Trace for UnparsedData {
    fn trace(&self, marker: &mut Marker) {
        self.0.borrow().iter().for_each(|part| part.trace(marker));
    }
}

/// The data of a `CSSVariableReferenceValue`.
struct VariableData {
    /// The name of the property.
    name: RefCell<String>,
    /// The `CSSUnparsedValue` used without it, or `null`.
    fallback: Cell<Value>,
}

unsafe impl Trace for VariableData {
    fn trace(&self, marker: &mut Marker) {
        self.fallback.get().trace(marker);
    }
}

/// The data of a value that only has text, such as an image.
struct OpaqueData {
    /// The property it came from, which alone takes it back.
    property: Option<Target>,
    /// The value as text.
    text: String,
}

unsafe impl Trace for OpaqueData {
    fn trace(&self, _: &mut Marker) {}
}

/// Fails with a `TypeError`.
fn type_error(web: &Web, message: &str) -> js::value::Thrown {
    web.fail(ErrorKind::Type, message)
}

/// Makes an object of this module with a prototype, or that of its interface.
fn make<T: Trace>(web: &Web, proto: Option<Obj>, name: &str, data: T) -> Obj {
    let interface = Interface::find(name.as_bytes()).expect("the interface exists");
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    web.new_platform_with(proto, interface, data)
}

/// Makes an object of this module whose items are found by index.
fn make_list<T: Trace>(
    web: &Web,
    proto: Option<Obj>,
    name: &'static str,
    rules: &'static Rules,
    data: T,
) -> Obj {
    let interface = Interface::find(name.as_bytes()).expect("the interface exists");
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    let object = web.new_platform_of(Kind::Host, proto, interface, data);
    if let Some(head) = head(&object) {
        head.rules.set(Some(rules));
    }
    object
}

/// Returns the name of the interface of an object of the platform.
fn interface_name(object: Obj) -> &'static str {
    head(&object).map_or("", |head| head.interface.get().name())
}

/// Makes a number with a unit.
fn unit_object(web: &Web, proto: Option<Obj>, value: f64, unit: &'static str) -> Obj {
    let made = NumericData {
        value: Cell::new(value),
        unit,
        op: None,
        args: Vec::new(),
    };
    make(web, proto, "CSSUnitValue", made)
}

/// Makes a math value of objects, which the caller keeps alive.
fn math_object(web: &Web, proto: Option<Obj>, op: Op, args: &[Obj]) -> Obj {
    let made = NumericData {
        value: Cell::new(0.0),
        unit: "",
        op: Some(op),
        args: args.to_vec(),
    };
    make(web, proto, op.interface(), made)
}

/// Makes the objects of a numeric value.
fn numeric_object(web: &Web, tree: &Tree) -> Obj {
    match tree {
        Tree::Unit(value, unit) => unit_object(web, None, *value, *unit),
        Tree::Math(op, list) => {
            let mut args: List<'_, Obj> = List::new(&web.heap);
            for part in list {
                let made = numeric_object(web, part);
                args.push(made);
            }
            math_object(web, None, *op, &args)
        }
    }
}

/// Returns a numeric object without its objects.
fn tree_of(object: Obj) -> Option<Tree> {
    let own = data::<NumericData>(&object)?;
    Some(match own.op {
        None => Tree::Unit(own.value.get(), own.unit),
        Some(op) => Tree::Math(
            op,
            own.args.iter().filter_map(|arg| tree_of(*arg)).collect(),
        ),
    })
}

/// Returns a `CSSNumberish` as an object.
fn rectify(web: &Web, value: Value) -> Result<Obj> {
    if let Some(object) = value.as_object()
        && data::<NumericData>(&object).is_some()
    {
        return Ok(object);
    }
    let number = web.to_number(value)?;
    if !number.is_finite() {
        return Err(type_error(web, "The value is not finite"));
    }
    Ok(unit_object(web, None, number, "number"))
}

/// Returns several `CSSNumberish` values without their objects.
fn trees_of(web: &Web, values: &[Value]) -> Result<Vec<Tree>> {
    let mut all = Vec::with_capacity(values.len());
    for value in values {
        let object = rectify(web, *value)?;
        all.extend(tree_of(object));
    }
    Ok(all)
}

/// Makes a math value of a constructor from its arguments.
///
/// # Errors
///
/// Fails when there are none or their types do not fit.
fn new_math(web: &Web, proto: Obj, op: Op, values: &[Value]) -> Result {
    if values.is_empty() {
        return Err(web.fail_dom("SyntaxError", "Arguments can't be empty"));
    }
    let mut args: List<'_, Obj> = List::new(&web.heap);
    for value in values {
        let object = rectify(web, *value)?;
        args.push(object);
    }
    let trees = args.iter().filter_map(|arg| tree_of(*arg)).collect();
    if Tree::Math(op, trees).kind().is_none() {
        return Err(type_error(web, "Incompatible types"));
    }
    Ok(math_object(web, Some(proto), op, &args).into())
}

/// Returns the arguments of an operation on a value: those of the value itself
/// and of each new one where they are of the same operation.
fn spliced(op: Op, list: Vec<Tree>) -> Vec<Tree> {
    let mut all = Vec::new();
    for part in list {
        match part {
            Tree::Math(own, inner) if own == op => all.extend(inner),
            other => all.push(other),
        }
    }
    all
}

/// Returns a value subtracted from zero.
fn negated(tree: Tree) -> Tree {
    match tree {
        Tree::Math(Op::Negate, mut inner) if inner.len() == 1 => inner.remove(0),
        Tree::Unit(value, unit) => Tree::Unit(-value, unit),
        other => Tree::Math(Op::Negate, vec![other]),
    }
}

/// Returns one divided by a value, or nothing for zero.
fn inverted(tree: Tree) -> Option<Tree> {
    Some(match tree {
        Tree::Math(Op::Invert, mut inner) if inner.len() == 1 => inner.remove(0),
        Tree::Unit(value, "number") if value == 0.0 => return None,
        Tree::Unit(value, "number") => Tree::Unit(1.0 / value, "number"),
        other => Tree::Math(Op::Invert, vec![other]),
    })
}

/// Returns the sum, smallest or largest of values, as one number where all have
/// the same unit.
fn combine(web: &Web, op: Op, list: Vec<Tree>) -> Result {
    let list = spliced(op, list);
    let first_unit = match list.first() {
        Some(Tree::Unit(_, unit)) => Some(*unit),
        _ => None,
    };
    let numbers: Option<Vec<f64>> = list
        .iter()
        .map(|part| match part {
            Tree::Unit(value, unit) if Some(*unit) == first_unit => Some(*value),
            _ => None,
        })
        .collect();
    if let (Some(numbers), Some(unit)) = (numbers, first_unit) {
        let numbers = numbers.into_iter();
        let found = match op {
            Op::Sum => numbers.sum(),
            Op::Min => numbers.fold(f64::INFINITY, f64::min),
            _ => numbers.fold(f64::NEG_INFINITY, f64::max),
        };
        return Ok(unit_object(web, None, found, unit).into());
    }
    let made = Tree::Math(op, list);
    if made.kind().is_none() {
        return Err(type_error(web, "Incompatible types"));
    }
    Ok(numeric_object(web, &made).into())
}

/// Returns the product of values, as one number with a unit where only one has
/// a unit.
fn multiply(web: &Web, list: Vec<Tree>) -> Result {
    let list = spliced(Op::Product, list);
    let mut factor = 1.0;
    let mut unit = "number";
    let mut is_simple = true;
    for part in &list {
        match part {
            Tree::Unit(value, "number") => factor *= value,
            Tree::Unit(value, own) if unit == "number" => {
                factor *= value;
                unit = *own;
            }
            _ => is_simple = false,
        }
    }
    if is_simple {
        return Ok(unit_object(web, None, factor, unit).into());
    }
    let made = Tree::Math(Op::Product, list);
    if made.kind().is_none() {
        return Err(type_error(web, "Incompatible types"));
    }
    Ok(numeric_object(web, &made).into())
}

/// Returns the values a method of `CSSNumericValue` works on: the value itself
/// and the arguments.
fn operands(web: &Web, this: Obj, args: &[Value]) -> Result<Vec<Tree>> {
    let mut all: Vec<Tree> = tree_of(this).into_iter().collect();
    all.extend(trees_of(web, args)?);
    Ok(all)
}

/// Returns a unit a method was asked for.
fn wanted_unit(web: &Web, value: Value) -> Result<&'static str> {
    unit_name(&web.string(value)).ok_or_else(|| web.fail_dom("SyntaxError", "Invalid unit"))
}

/// Returns the type of a numeric value as a dictionary.
fn type_object(web: &Web, this: Obj) -> Result {
    let kind = tree_of(this)
        .and_then(|tree| tree.kind())
        .unwrap_or_default();
    let object = js::object::Object::plain(
        web,
        web.root_shape(Some(web.proto(js::vm::Proto::Object))),
        0,
    );
    for (base, power) in numeric::BASES.iter().zip(kind.powers) {
        if power != 0 {
            web.put(
                object,
                web.key(base),
                Value::number(power.into()),
                js::shape::Attributes::ALL,
            );
        }
    }
    if let Some(hint) = kind.hint {
        let hint = web.text(numeric::BASES[hint]);
        web.put(
            object,
            web.key("percentHint"),
            hint,
            js::shape::Attributes::ALL,
        );
    }
    Ok(object.into())
}

/// Returns the arguments of a math value as a `CSSNumericArray`.
fn array_of(web: &Web, this: Obj) -> Result {
    web.kept(this, "values", || {
        let args = data::<NumericData>(&this).map_or_else(Vec::new, |own| own.args.clone());
        Ok(make_list(
            web,
            None,
            "CSSNumericArray",
            &ARRAY,
            ArrayData(args),
        ))
    })
}

/// Returns one argument of a math value.
fn argument(this: Obj, at: usize) -> Result {
    let own = data::<NumericData>(&this);
    let found = own.and_then(|own| own.args.get(at).copied());
    Ok(found.map_or(Value::UNDEFINED, Value::from))
}

/// The items of a `CSSNumericArray`.
static ARRAY: Rules = Rules {
    item: Some(|_, object, index| {
        let own = data::<ArrayData>(&object)?;
        own.0.get(index as usize).map(|item| (*item).into())
    }),
    count: Some(|_, object| data::<ArrayData>(&object).map_or(0, |own| own.0.len() as u32)),
    ..Rules::NONE
};

/// The items of a `CSSUnparsedValue`.
static UNPARSED: Rules = Rules {
    item: Some(|_, object, index| {
        let own = data::<UnparsedData>(&object)?;
        own.0.borrow().get(index as usize).copied()
    }),
    count: Some(|_, object| {
        data::<UnparsedData>(&object).map_or(0, |own| own.0.borrow().len() as u32)
    }),
    set_item: Some(|web, object, index, value| {
        let is_reference = value
            .as_object()
            .is_some_and(|value| data::<VariableData>(&value).is_some());
        let value = if is_reference {
            value
        } else {
            web.to_scalars(value)?.into()
        };
        put_item(
            web,
            data::<UnparsedData>(&object).map(|own| &own.0),
            index,
            value,
        )
    }),
    ..Rules::NONE
};

/// Replaces an item of a list, or adds one at its end.
///
/// # Errors
///
/// Fails when the index is further out.
fn put_item<T>(web: &Web, list: Option<&RefCell<Vec<T>>>, index: u32, value: T) -> Result<()> {
    let Some(list) = list else {
        return Err(type_error(web, "Illegal invocation"));
    };
    let mut list = list.borrow_mut();
    let index = index as usize;
    if index < list.len() {
        list[index] = value;
    } else if index == list.len() {
        list.push(value);
    } else {
        drop(list);
        return Err(web.fail(ErrorKind::Range, "The index is out of range"));
    }
    Ok(())
}

/// Makes a `CSSKeywordValue`.
fn keyword_object(web: &Web, proto: Option<Obj>, text: &str) -> Obj {
    let made = KeywordData(RefCell::new(text.to_owned()));
    make(web, proto, "CSSKeywordValue", made)
}

/// Makes a `CSSUnparsedValue` of parts the caller keeps alive.
fn unparsed_object(web: &Web, proto: Option<Obj>, parts: &[Value]) -> Obj {
    let made = UnparsedData(RefCell::new(parts.to_vec()));
    make_list(web, proto, "CSSUnparsedValue", &UNPARSED, made)
}

/// Makes a `CSSVariableReferenceValue`.
fn variable_object(web: &Web, proto: Option<Obj>, name: String, fallback: Value) -> Obj {
    let made = VariableData {
        name: RefCell::new(name),
        fallback: Cell::new(fallback),
    };
    make(web, proto, "CSSVariableReferenceValue", made)
}

/// Makes a value that only has text, an image if `is_image` is set.
fn opaque_object(web: &Web, property: Option<Target>, text: &str, is_image: bool) -> Obj {
    let made = OpaqueData {
        property,
        text: text.to_owned(),
    };
    let name = if is_image {
        "CSSImageValue"
    } else {
        "CSSStyleValue"
    };
    make(web, None, name, made)
}

/// Returns a name of a property of the page, or fails.
fn variable_name(web: &Web, value: Value) -> Result<String> {
    let name = web.string(value);
    if name.len() <= 2 || !name.starts_with("--") {
        return Err(type_error(web, "Invalid custom property name"));
    }
    Ok(name)
}

/// Reports whether a character can be part of a name or number.
fn is_name_like(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '%' | '.' | '\\')
}

/// Writes the parts of an unparsed value. Texts that would run into each other
/// are kept apart by an empty comment.
fn write_unparsed(out: &mut String, object: Obj, depth: usize) {
    let Some(own) = data::<UnparsedData>(&object) else {
        return;
    };
    if depth > 32 {
        return;
    }
    let mut was_text = false;
    for part in own.0.borrow().iter() {
        if let Some(text) = part.as_string() {
            let text = text.to_string();
            let meets = out.chars().next_back().is_some_and(is_name_like)
                && text.chars().next().is_some_and(is_name_like);
            if was_text && meets {
                out.push_str("/**/");
            }
            out.push_str(&text);
            was_text = true;
            continue;
        }
        was_text = false;
        let Some(reference) = part.as_object() else {
            continue;
        };
        let Some(variable) = data::<VariableData>(&reference) else {
            continue;
        };
        out.push_str("var(");
        write_name(out, &variable.name.borrow());
        if let Some(fallback) = variable.fallback.get().as_object() {
            out.push(',');
            write_unparsed(out, fallback, depth + 1);
        }
        out.push(')');
    }
}

/// Returns a `CSSStyleValue` as text.
fn text_of(web: &Web, object: Obj) -> String {
    if let Some(tree) = tree_of(object) {
        return tree.text();
    }
    if let Some(own) = data::<KeywordData>(&object) {
        let mut out = String::new();
        write_name(&mut out, &own.0.borrow());
        return out;
    }
    if data::<UnparsedData>(&object).is_some() {
        let mut out = String::new();
        write_unparsed(&mut out, object, 0);
        return out;
    }
    if let Some(own) = data::<OpaqueData>(&object) {
        return own.text.clone();
    }
    if let Some(text) = color::colour_text(web, object) {
        return text;
    }
    components::transform_text(web, object)
}

/// Makes a function of `CSS` that returns a number with a unit.
macro_rules! factory {
    ($name:literal, $unit:literal) => {
        call($name, |web, _, args| {
            let value = web.to_number(args[0])?;
            Ok(unit_object(web, None, value, $unit).into())
        })
    };
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "CSSStyleValue",
        &[
            call("toString", |web, this, _| {
                let text = text_of(web, this);
                Ok(web.text(&text))
            }),
            call("parse", |web, _, args| reify::parse(web, args, false)),
            call("parseAll", |web, _, args| reify::parse(web, args, true)),
        ],
    ),
    ("CSSImageValue", &[]),
    (
        "CSSKeywordValue",
        &[
            call(NEW, |web, proto, args| {
                let text = web.string(args[0]);
                if text.is_empty() {
                    return Err(type_error(
                        web,
                        "CSSKeywordValue does not support empty strings",
                    ));
                }
                Ok(keyword_object(web, Some(proto), &text).into())
            }),
            both(
                "value",
                |web, this, _| {
                    let text = data::<KeywordData>(&this).map(|own| own.0.borrow().clone());
                    Ok(web.text(&text.unwrap_or_default()))
                },
                |web, this, args| {
                    let text = web.string(args[0]);
                    if text.is_empty() {
                        return Err(type_error(
                            web,
                            "CSSKeywordValue does not support empty strings",
                        ));
                    }
                    if let Some(own) = data::<KeywordData>(&this) {
                        *own.0.borrow_mut() = text;
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "CSSNumericValue",
        &[
            call("add", |web, this, args| {
                combine(web, Op::Sum, operands(web, this, args)?)
            }),
            call("sub", |web, this, args| {
                let mut list: Vec<Tree> = tree_of(this).into_iter().collect();
                list.extend(trees_of(web, args)?.into_iter().map(negated));
                combine(web, Op::Sum, list)
            }),
            call("mul", |web, this, args| {
                multiply(web, operands(web, this, args)?)
            }),
            call("div", |web, this, args| {
                let mut list: Vec<Tree> = tree_of(this).into_iter().collect();
                for tree in trees_of(web, args)? {
                    let Some(tree) = inverted(tree) else {
                        return Err(web.fail(ErrorKind::Range, "Can't divide by zero"));
                    };
                    list.push(tree);
                }
                multiply(web, list)
            }),
            call("min", |web, this, args| {
                combine(web, Op::Min, operands(web, this, args)?)
            }),
            call("max", |web, this, args| {
                combine(web, Op::Max, operands(web, this, args)?)
            }),
            call("equals", |web, this, args| {
                let own = tree_of(this);
                let others = trees_of(web, args)?;
                Ok(others
                    .iter()
                    .all(|other| Some(other) == own.as_ref())
                    .into())
            }),
            call("to", |web, this, args| {
                let unit = wanted_unit(web, args[0])?;
                let found = tree_of(this).and_then(|tree| tree.to(unit));
                let found = found.ok_or_else(|| type_error(web, "Cannot convert to that unit"))?;
                Ok(numeric_object(web, &found).into())
            }),
            call("toSum", |web, this, args| {
                let mut units = Vec::with_capacity(args.len());
                for unit in args {
                    units.push(wanted_unit(web, *unit)?);
                }
                let found = tree_of(this).and_then(|tree| tree.to_sum(&units));
                let found = found.ok_or_else(|| type_error(web, "Cannot convert to a sum"))?;
                Ok(numeric_object(web, &found).into())
            }),
            call("type", |web, this, _| type_object(web, this)),
            call("parse", |web, _, args| {
                let text = web.string(args[0]);
                let found = numeric::parse(&text)
                    .ok_or_else(|| web.fail_dom("SyntaxError", "Invalid math expression"))?;
                Ok(numeric_object(web, &found).into())
            }),
        ],
    ),
    (
        "CSSUnitValue",
        &[
            call(NEW, |web, proto, args| {
                let value = web.to_number(args[0])?;
                let text = web.string(args[1]);
                let unit = unit_name(&text).ok_or_else(|| type_error(web, "Invalid unit"))?;
                Ok(unit_object(web, Some(proto), value, unit).into())
            }),
            both(
                "value",
                |_, this, _| {
                    let value = data::<NumericData>(&this).map_or(0.0, |own| own.value.get());
                    Ok(Value::number(value))
                },
                |web, this, args| {
                    let value = web.to_number(args[0])?;
                    if let Some(own) = data::<NumericData>(&this) {
                        own.value.set(value);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("unit", |web, this, _| {
                let unit = data::<NumericData>(&this).map_or("", |own| own.unit);
                Ok(web.text(unit))
            }),
        ],
    ),
    (
        "CSSMathValue",
        &[call("operator", |web, this, _| {
            let op = data::<NumericData>(&this).and_then(|own| own.op);
            Ok(web.text(op.map_or("", Op::name)))
        })],
    ),
    (
        "CSSMathSum",
        &[
            call(NEW, |web, proto, args| new_math(web, proto, Op::Sum, args)),
            call("values", |web, this, _| array_of(web, this)),
        ],
    ),
    (
        "CSSMathProduct",
        &[
            call(NEW, |web, proto, args| {
                new_math(web, proto, Op::Product, args)
            }),
            call("values", |web, this, _| array_of(web, this)),
        ],
    ),
    (
        "CSSMathMin",
        &[
            call(NEW, |web, proto, args| new_math(web, proto, Op::Min, args)),
            call("values", |web, this, _| array_of(web, this)),
        ],
    ),
    (
        "CSSMathMax",
        &[
            call(NEW, |web, proto, args| new_math(web, proto, Op::Max, args)),
            call("values", |web, this, _| array_of(web, this)),
        ],
    ),
    (
        "CSSMathNegate",
        &[
            call(NEW, |web, proto, args| {
                new_math(web, proto, Op::Negate, args)
            }),
            call("value", |_, this, _| argument(this, 0)),
        ],
    ),
    (
        "CSSMathInvert",
        &[
            call(NEW, |web, proto, args| {
                new_math(web, proto, Op::Invert, args)
            }),
            call("value", |_, this, _| argument(this, 0)),
        ],
    ),
    (
        "CSSMathClamp",
        &[
            call(NEW, |web, proto, args| {
                new_math(web, proto, Op::Clamp, args)
            }),
            call("lower", |_, this, _| argument(this, 0)),
            call("value", |_, this, _| argument(this, 1)),
            call("upper", |_, this, _| argument(this, 2)),
        ],
    ),
    (
        "CSSNumericArray",
        &[call("length", |_, this, _| {
            let length = data::<ArrayData>(&this).map_or(0, |own| own.0.len() as u32);
            Ok(length.into())
        })],
    ),
    (
        "CSSUnparsedValue",
        &[
            call(NEW, |web, proto, args| {
                let parts = args[0].as_object();
                let parts = parts.as_ref().map_or(&[][..], |list| list.dense());
                Ok(unparsed_object(web, Some(proto), parts).into())
            }),
            call("length", |_, this, _| {
                let length =
                    data::<UnparsedData>(&this).map_or(0, |own| own.0.borrow().len() as u32);
                Ok(length.into())
            }),
        ],
    ),
    (
        "CSSVariableReferenceValue",
        &[
            call(NEW, |web, proto, args| {
                let name = variable_name(web, args[0])?;
                let fallback = args.get(1).copied().filter(|value| value.is_object());
                let fallback = fallback.unwrap_or(Value::NULL);
                Ok(variable_object(web, Some(proto), name, fallback).into())
            }),
            both(
                "variable",
                |web, this, _| {
                    let name = data::<VariableData>(&this).map(|own| own.name.borrow().clone());
                    Ok(web.text(&name.unwrap_or_default()))
                },
                |web, this, args| {
                    let name = variable_name(web, args[0])?;
                    if let Some(own) = data::<VariableData>(&this) {
                        *own.name.borrow_mut() = name;
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("fallback", |_, this, _| {
                let found = data::<VariableData>(&this).map(|own| own.fallback.get());
                Ok(found.unwrap_or(Value::NULL))
            }),
        ],
    ),
    (
        "CSS",
        &[
            factory!("number", "number"),
            factory!("percent", "percent"),
            factory!("cap", "cap"),
            factory!("ch", "ch"),
            factory!("em", "em"),
            factory!("ex", "ex"),
            factory!("ic", "ic"),
            factory!("lh", "lh"),
            factory!("rcap", "rcap"),
            factory!("rch", "rch"),
            factory!("rem", "rem"),
            factory!("rex", "rex"),
            factory!("ric", "ric"),
            factory!("rlh", "rlh"),
            factory!("vw", "vw"),
            factory!("vh", "vh"),
            factory!("vi", "vi"),
            factory!("vb", "vb"),
            factory!("vmin", "vmin"),
            factory!("vmax", "vmax"),
            factory!("svw", "svw"),
            factory!("svh", "svh"),
            factory!("svi", "svi"),
            factory!("svb", "svb"),
            factory!("svmin", "svmin"),
            factory!("svmax", "svmax"),
            factory!("lvw", "lvw"),
            factory!("lvh", "lvh"),
            factory!("lvi", "lvi"),
            factory!("lvb", "lvb"),
            factory!("lvmin", "lvmin"),
            factory!("lvmax", "lvmax"),
            factory!("dvw", "dvw"),
            factory!("dvh", "dvh"),
            factory!("dvi", "dvi"),
            factory!("dvb", "dvb"),
            factory!("dvmin", "dvmin"),
            factory!("dvmax", "dvmax"),
            factory!("cqw", "cqw"),
            factory!("cqh", "cqh"),
            factory!("cqi", "cqi"),
            factory!("cqb", "cqb"),
            factory!("cqmin", "cqmin"),
            factory!("cqmax", "cqmax"),
            factory!("cm", "cm"),
            factory!("mm", "mm"),
            factory!("Q", "q"),
            factory!("in", "in"),
            factory!("pt", "pt"),
            factory!("pc", "pc"),
            factory!("px", "px"),
            factory!("deg", "deg"),
            factory!("grad", "grad"),
            factory!("rad", "rad"),
            factory!("turn", "turn"),
            factory!("s", "s"),
            factory!("ms", "ms"),
            factory!("Hz", "hz"),
            factory!("kHz", "khz"),
            factory!("dpi", "dpi"),
            factory!("dpcm", "dpcm"),
            factory!("dppx", "dppx"),
            factory!("x", "x"),
            factory!("fr", "fr"),
        ],
    ),
];
