//! `CSSColorValue` and the colours of the Typed OM.

use super::numeric::{BASES, Tree, parse as parse_number};
use super::reify::{is_global, is_valid};
use super::{
    KeywordData, interface_name, keyword_object, make, numeric_object, opaque_object, rectify,
    text_of, tree_of, type_error,
};
use crate::bind::{Class, NEW, both, call};
use crate::object::data;
use crate::web::Web;
use css::block::{Block, Target};
use css::parse::Context;
use css::value::Value as Css;
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::RefCell;

/// The data of a colour: its channels as numeric or keyword values.
struct ColorData(RefCell<Vec<Value>>);

unsafe impl Trace for ColorData {
    fn trace(&self, marker: &mut Marker) {
        self.0.borrow().iter().for_each(|part| part.trace(marker));
    }
}

/// What a channel of a colour takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// A number or a percentage; plain numbers become percentages.
    Rgb,
    /// A percentage; plain numbers become percentages.
    Percent,
    /// A number or a percentage; plain numbers stay numbers.
    Number,
    /// An angle; plain numbers become degrees.
    Angle,
    /// An angle that must be given as a numeric value.
    Hue,
}

/// The channels of `CSSRGB`.
const RGB: [Channel; 4] = [Channel::Rgb, Channel::Rgb, Channel::Rgb, Channel::Percent];
/// The channels of `CSSHSL`.
const HSL: [Channel; 4] = [
    Channel::Angle,
    Channel::Percent,
    Channel::Percent,
    Channel::Percent,
];
/// The channels of `CSSHWB`.
const HWB: [Channel; 4] = [
    Channel::Hue,
    Channel::Percent,
    Channel::Percent,
    Channel::Percent,
];
/// The channels of `CSSLab` and `CSSOKLab`.
const LAB: [Channel; 4] = [
    Channel::Percent,
    Channel::Number,
    Channel::Number,
    Channel::Percent,
];
/// The channels of `CSSLCH` and `CSSOKLCH`.
const LCH: [Channel; 4] = [
    Channel::Percent,
    Channel::Percent,
    Channel::Angle,
    Channel::Percent,
];

/// Fails with a `SyntaxError`.
fn syntax_error(web: &Web, message: &str) -> js::value::Thrown {
    web.fail_dom("SyntaxError", message)
}

/// Returns the place of a base type among [`BASES`].
fn base(name: &str) -> usize {
    BASES.iter().position(|base| *base == name).unwrap_or(0)
}

/// Reports whether a numeric value fits a channel.
fn fits(wanted: Channel, tree: &Tree) -> bool {
    let Some(kind) = tree.kind() else {
        return false;
    };
    let percent = kind.is(base("percent"), false);
    match wanted {
        Channel::Rgb | Channel::Number => percent || kind.is_number(),
        Channel::Percent => percent,
        Channel::Angle | Channel::Hue => kind.is(base("angle"), false),
    }
}

/// Returns a value given for a channel as it is kept.
///
/// # Errors
///
/// Fails with a `SyntaxError` when it does not fit the channel, and with a
/// `TypeError` when a hue is no numeric value.
fn channel(web: &Web, wanted: Channel, value: Value) -> Result {
    let object = value.as_object();
    let is_numeric = object.is_some_and(|object| tree_of(object).is_some());
    if wanted == Channel::Hue && !is_numeric {
        return Err(type_error(web, "Expected a CSSNumericValue"));
    }
    if let Some(object) = object {
        if data::<KeywordData>(&object).is_some() {
            return keyword(web, wanted, Some(object), &text_of(web, object));
        }
        let tree = tree_of(object).filter(|tree| fits(wanted, tree));
        return tree
            .map(|_| value)
            .ok_or_else(|| syntax_error(web, "The value does not fit the channel"));
    }
    if let Some(text) = value.as_string() {
        return keyword(web, wanted, None, &text.to_string());
    }
    if value.is_undefined() {
        return match wanted {
            Channel::Angle => Ok(keyword_object(web, None, "undefined").into()),
            _ => Err(syntax_error(web, "The channel needs a value")),
        };
    }
    let number = web.to_number(value)?;
    if !number.is_finite() {
        return Err(type_error(web, "The value is not finite"));
    }
    let tree = match wanted {
        Channel::Rgb | Channel::Percent => Tree::Unit(number * 100.0, "percent"),
        Channel::Number => Tree::Unit(number, "number"),
        Channel::Angle | Channel::Hue => Tree::Unit(number, "deg"),
    };
    Ok(numeric_object(web, &tree).into())
}

/// Returns a keyword given for a channel, which must be `none`, or
/// `undefined` for an angle.
///
/// # Errors
///
/// Fails with a `SyntaxError` for any other keyword.
fn keyword(web: &Web, wanted: Channel, object: Option<Obj>, text: &str) -> Result {
    let is_undefined = wanted == Channel::Angle && text == "undefined";
    if !text.eq_ignore_ascii_case("none") && !is_undefined {
        return Err(syntax_error(web, "The keyword does not fit the channel"));
    }
    Ok(object
        .unwrap_or_else(|| keyword_object(web, None, text))
        .into())
}

/// Makes a colour of channels the caller keeps alive.
fn colour(web: &Web, proto: Option<Obj>, name: &str, parts: &[Value]) -> Obj {
    make(web, proto, name, ColorData(RefCell::new(parts.to_vec())))
}

/// Makes a colour of a constructor from its arguments.
///
/// # Errors
///
/// Fails when a channel does not fit.
fn construct(web: &Web, proto: Obj, name: &str, shape: &[Channel; 4], args: &[Value]) -> Result {
    let mut parts: List<'_, Value> = List::new(&web.heap);
    for (at, wanted) in shape.iter().enumerate() {
        let given = args.get(at).copied().unwrap_or(Value::UNDEFINED);
        if at == 3 && given.is_undefined() {
            parts.push(numeric_object(web, &Tree::Unit(100.0, "percent")).into());
            continue;
        }
        parts.push(channel(web, *wanted, given)?);
    }
    Ok(colour(web, Some(proto), name, &parts).into())
}

/// Returns a channel of a colour.
fn part(object: Obj, at: usize) -> Value {
    let found = data::<ColorData>(&object).and_then(|own| own.0.borrow().get(at).copied());
    found.unwrap_or(Value::UNDEFINED)
}

/// Changes a channel of a colour.
///
/// # Errors
///
/// Fails when the value does not fit the channel.
fn set_part(web: &Web, this: Obj, at: usize, shape: &[Channel; 4], value: Value) -> Result {
    let value = channel(web, shape[at], value)?;
    if let Some(own) = data::<ColorData>(&this)
        && let Some(place) = own.0.borrow_mut().get_mut(at)
    {
        *place = value;
    }
    Ok(Value::UNDEFINED)
}

/// Returns the function a colour is written as.
fn function_name(interface: &str) -> &'static str {
    match interface {
        "CSSRGB" => "rgb",
        "CSSHSL" => "hsl",
        "CSSHWB" => "hwb",
        "CSSLab" => "lab",
        "CSSLCH" => "lch",
        "CSSOKLab" => "oklab",
        "CSSOKLCH" => "oklch",
        _ => "color",
    }
}

/// Writes a colour, or nothing for an object that is none.
pub(super) fn colour_text(web: &Web, object: Obj) -> Option<String> {
    let own = data::<ColorData>(&object)?;
    let interface = interface_name(object);
    let mut out = String::from(function_name(interface));
    out.push('(');
    let parts = own.0.borrow().clone();
    let (channels, alpha) = if interface == "CSSColor" {
        let list = parts.get(1).and_then(|list| list.as_object());
        let list = list.map_or_else(Vec::new, |list| list.dense().to_vec());
        if let Some(space) = parts.first().and_then(|space| space.as_object()) {
            out.push_str(&text_of(web, space));
            out.push(' ');
        }
        (list, parts.get(2).copied())
    } else {
        (parts[..3].to_vec(), parts.get(3).copied())
    };
    let texts: Vec<String> = channels
        .iter()
        .filter_map(|part| part.as_object())
        .map(|part| text_of(web, part))
        .collect();
    out.push_str(&texts.join(" "));
    if let Some(alpha) = alpha.and_then(|alpha| alpha.as_object()) {
        out.push_str(" / ");
        out.push_str(&text_of(web, alpha));
    }
    out.push(')');
    Some(out)
}

/// Returns a value of a text as a number, with plain numbers made the way a
/// channel keeps them.
fn read_channel(web: &Web, wanted: Channel, at: usize, text: &str) -> Result {
    if text.eq_ignore_ascii_case("none") {
        return Ok(keyword_object(web, None, text).into());
    }
    let tree = parse_number(text).ok_or_else(|| syntax_error(web, "Invalid colour"))?;
    let tree = match (tree, wanted) {
        (Tree::Unit(number, "number"), Channel::Percent) if at == 3 => {
            Tree::Unit(number * 100.0, "percent")
        }
        (Tree::Unit(number, "number"), Channel::Percent) => Tree::Unit(number, "percent"),
        (Tree::Unit(number, "number"), Channel::Angle | Channel::Hue) => Tree::Unit(number, "deg"),
        (other, _) => other,
    };
    Ok(numeric_object(web, &tree).into())
}

/// Reads a colour written as a function.
///
/// # Errors
///
/// Fails with a `SyntaxError` when it is no colour.
fn read_function(web: &Web, name: &str, inner: &str) -> Result {
    let (interface, shape) = match name {
        "rgb" | "rgba" => ("CSSRGB", &RGB),
        "hsl" | "hsla" => ("CSSHSL", &HSL),
        "hwb" => ("CSSHWB", &HWB),
        "lab" => ("CSSLab", &LAB),
        "lch" => ("CSSLCH", &LCH),
        "oklab" => ("CSSOKLab", &LAB),
        "oklch" => ("CSSOKLCH", &LCH),
        _ => return Err(syntax_error(web, "Invalid colour")),
    };
    let words: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect();
    if words.len() < 3 || words.len() > 4 {
        return Err(syntax_error(web, "Invalid colour"));
    }
    let mut parts: List<'_, Value> = List::new(&web.heap);
    for (at, wanted) in shape.iter().enumerate() {
        match words.get(at) {
            Some(word) => parts.push(read_channel(web, *wanted, at, word)?),
            None => parts.push(numeric_object(web, &Tree::Unit(100.0, "percent")).into()),
        }
    }
    Ok(colour(web, None, interface, &parts).into())
}

/// Does `CSSColorValue.parse`.
///
/// # Errors
///
/// Fails with a `SyntaxError` when the text is no colour.
fn parse(web: &Web, args: &[Value]) -> Result {
    let text = css::preprocess(&web.string(args[0])).into_owned();
    let text = text.trim();
    let target = Target::find("color").expect("color is a property");
    if is_global(text) || !is_valid(target, text) {
        return Err(syntax_error(web, "Invalid colour"));
    }
    let lower = text.to_ascii_lowercase();
    if let Some(open) = lower.find('(')
        && lower.ends_with(')')
        && let Ok(found) = read_function(web, &lower[..open], &lower[open + 1..lower.len() - 1])
    {
        return Ok(found);
    }
    let mut block = Block::default();
    block.set(target, text, false, Context::default());
    let rgba = match block.value(target) {
        Some(Css::Rgba(rgba)) => Some(*rgba),
        Some(Css::Named(named)) => Some(named.rgba()),
        _ => None,
    };
    if let Some(rgba) = rgba {
        let [red, green, blue, alpha] = rgba.0;
        let mut parts: List<'_, Value> = List::new(&web.heap);
        for number in [red, green, blue] {
            let tree = Tree::Unit(f64::from(number), "number");
            parts.push(numeric_object(web, &tree).into());
        }
        let tree = Tree::Unit(f64::from(alpha) / 255.0 * 100.0, "percent");
        parts.push(numeric_object(web, &tree).into());
        return Ok(colour(web, None, "CSSRGB", &parts).into());
    }
    if lower
        .bytes()
        .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
    {
        return Ok(keyword_object(web, None, &lower).into());
    }
    Ok(opaque_object(web, Some(target), text, false).into())
}

/// Describes an attribute that is a channel of a colour.
macro_rules! attribute {
    ($name:literal, $at:literal, $shape:ident) => {
        both(
            $name,
            |_, this, _| Ok(part(this, $at)),
            |web, this, args| set_part(web, this, $at, &$shape, args[0]),
        )
    };
}

/// Describes a colour of four channels.
macro_rules! colour_class {
    ($interface:literal, $shape:ident, $one:literal, $two:literal, $three:literal) => {
        (
            $interface,
            &[
                call(NEW, |web, proto, args| {
                    construct(web, proto, $interface, &$shape, args)
                }),
                attribute!($one, 0, $shape),
                attribute!($two, 1, $shape),
                attribute!($three, 2, $shape),
                attribute!("alpha", 3, $shape),
            ],
        )
    };
}

/// Returns a value as a keyword object.
///
/// # Errors
///
/// Fails when it is neither a keyword nor a text.
fn keywordish(web: &Web, value: Value) -> Result {
    if let Some(object) = value.as_object()
        && data::<KeywordData>(&object).is_some()
    {
        return Ok(value);
    }
    let text = web.string(value);
    Ok(keyword_object(web, None, &text).into())
}

/// Makes a `CSSColor` from its arguments.
///
/// # Errors
///
/// Fails when a part does not fit.
fn construct_color(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let space = keywordish(web, args[0])?;
    let channels = args[1];
    if !channels.is_object() {
        return Err(type_error(web, "Expected a sequence of channels"));
    }
    let alpha = match args.get(2).copied() {
        Some(given) if !given.is_undefined() => rectify(web, given)?.into(),
        _ => numeric_object(web, &Tree::Unit(1.0, "number")).into(),
    };
    Ok(colour(web, Some(proto), "CSSColor", &[space, channels, alpha]).into())
}

/// Changes a part of a `CSSColor`.
fn set_color(this: Obj, at: usize, value: Value) -> Result {
    if let Some(own) = data::<ColorData>(&this)
        && let Some(place) = own.0.borrow_mut().get_mut(at)
    {
        *place = value;
    }
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "CSSColorValue",
        &[call("parse", |web, _, args| parse(web, args))],
    ),
    colour_class!("CSSRGB", RGB, "r", "g", "b"),
    colour_class!("CSSHSL", HSL, "h", "s", "l"),
    colour_class!("CSSHWB", HWB, "h", "w", "b"),
    colour_class!("CSSLab", LAB, "l", "a", "b"),
    colour_class!("CSSLCH", LCH, "l", "c", "h"),
    colour_class!("CSSOKLab", LAB, "l", "a", "b"),
    colour_class!("CSSOKLCH", LCH, "l", "c", "h"),
    (
        "CSSColor",
        &[
            call(NEW, |web, proto, args| construct_color(web, proto, args)),
            both(
                "colorSpace",
                |_, this, _| Ok(part(this, 0)),
                |web, this, args| {
                    let space = keywordish(web, args[0])?;
                    set_color(this, 0, space)
                },
            ),
            both(
                "channels",
                |_, this, _| Ok(part(this, 1)),
                |_, this, args| set_color(this, 1, args[0]),
            ),
            both(
                "alpha",
                |_, this, _| Ok(part(this, 2)),
                |web, this, args| {
                    let alpha = rectify(web, args[0])?;
                    set_color(this, 2, alpha.into())
                },
            ),
        ],
    ),
];
