//! Properties of the page that were registered with a syntax.

use crate::grammar::{Kind, Node, Range};
use crate::media::Device;
use crate::parse::{Context, Input, Reader, split};
use crate::property::Property;
use crate::style::{Basis, FontSizes, compute};
use crate::token::Token;
use crate::value::Value;
use crate::word::Word;
use dom::{Atom, FastMap};
use std::rc::Rc;

/// What is known about a registered property.
#[derive(Clone, Debug)]
pub struct Registration {
    /// What its values look like.
    pub syntax: String,
    /// Whether elements take the value of their parents.
    pub is_inherited: bool,
    /// The value without any declaration.
    pub initial: Option<Rc<str>>,
}

/// The registered properties by name.
pub type Registry = FastMap<Atom, Registration>;

/// A part of a syntax.
#[derive(Debug)]
struct Part {
    /// The name of a type in angle brackets, or a keyword without its escapes.
    name: String,
    /// Whether it is a type.
    is_type: bool,
    /// `+` or `#` for lists, or a space.
    list: char,
}

/// Returns what a type is read as.
fn kind_of(name: &str) -> Option<Kind> {
    Some(match name {
        "length" => Kind::Length,
        "number" => Kind::Number,
        "percentage" => Kind::Percentage,
        "length-percentage" => Kind::LengthPercentage,
        "string" => Kind::Text,
        "color" => Kind::Color,
        "url" => Kind::Url,
        "integer" => Kind::Integer,
        "angle" => Kind::Angle,
        "time" => Kind::Time,
        "resolution" => Kind::Resolution,
        "custom-ident" => Kind::CustomIdent,
        _ => return None,
    })
}

/// Splits a syntax into its alternatives.
fn parts(syntax: &str) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    for text in syntax.split('|') {
        let text = text.trim();
        let (text, list) = match text.chars().last()? {
            mark @ ('+' | '#') => (&text[..text.len() - 1], mark),
            _ => (text, ' '),
        };
        if let Some(inner) = text.strip_prefix('<') {
            let name = inner.strip_suffix('>')?;
            let is_known = kind_of(name).is_some()
                || matches!(name, "image" | "transform-function" | "transform-list");
            if !is_known || name == "transform-list" && list != ' ' {
                return None;
            }
            parts.push(Part {
                name: name.to_owned(),
                is_type: true,
                list,
            });
            continue;
        }
        let pieces = split(text);
        let [only] = &pieces[..] else {
            return None;
        };
        let Token::Ident(name) = &only.token else {
            return None;
        };
        let is_reserved =
            Word::find(name).is_some_and(|word| word.is_global() || word == Word::DEFAULT);
        if is_reserved {
            return None;
        }
        parts.push(Part {
            name: name.to_string(),
            is_type: false,
            list,
        });
    }
    Some(parts)
}

/// Reports whether a syntax is valid.
pub fn is_syntax(syntax: &str) -> bool {
    let syntax = syntax.trim();
    syntax == "*" || parts(syntax).is_some()
}

/// Reads one value of a part.
fn read_one(reader: &mut Reader, part: &Part, out: &mut Vec<Value>) -> bool {
    if !part.is_type {
        reader.input.skip_space();
        let mark = reader.input.mark();
        if matches!(reader.input.next(), Some(Token::Ident(name)) if *name == *part.name) {
            out.push(Value::Name(Atom::new(&part.name)));
            return true;
        }
        reader.input.back(mark);
        return false;
    }
    match kind_of(&part.name) {
        Some(kind) => reader.node(&Node::Value(kind, Range::ALL), out),
        None => {
            let name = part.name.as_str();
            let types = &crate::generated::TYPES;
            let place = types.binary_search_by(|(known, _)| (*known).cmp(name));
            place.is_ok_and(|place| reader.node(&Node::Type(place), out))
        }
    }
}

/// Reads a value by a syntax.
pub fn read(syntax: &str, text: &str, base: &str) -> Option<Value> {
    let pieces = split(text);
    for part in parts(syntax)? {
        let mut reader = Reader {
            input: Input::new(text, &pieces),
            property: Property::CONTAINER_NAME,
            context: Context {
                base,
                is_quirky: false,
            },
        };
        let mut items = Vec::new();
        let mut is_fine = read_one(&mut reader, &part, &mut items);
        while is_fine && part.list != ' ' {
            reader.input.skip_space();
            if reader.input.is_done() {
                break;
            }
            if part.list == '#' {
                if !reader.input.eat(&Token::Comma) {
                    is_fine = false;
                    break;
                }
                items.push(Value::Mark(','));
            }
            is_fine = read_one(&mut reader, &part, &mut items);
        }
        reader.input.skip_space();
        if is_fine && reader.input.is_done() {
            return Some(Value::list(items));
        }
    }
    None
}

/// Reports whether a text is a value of a syntax.
pub fn matches(syntax: &str, text: &str) -> bool {
    syntax == "*" || read(syntax, text, "").is_some()
}

/// Reports whether a value means the same for all elements: it has no length
/// that is relative to a font or a container.
pub fn is_independent(text: &str) -> bool {
    use crate::value::{Measure, Unit};
    split(text).iter().all(|piece| match &piece.token {
        Token::Dimension(_, _, unit) => {
            let lower = unit.to_ascii_lowercase();
            let is_viewport = ["vw", "vh", "vi", "vb", "vmin", "vmax"]
                .iter()
                .any(|end| lower.ends_with(end));
            Unit::find(unit).is_none_or(|unit| {
                unit.measure() != Measure::Length
                    || is_viewport
                    || matches!(
                        unit,
                        Unit::Px | Unit::Cm | Unit::Mm | Unit::Q | Unit::In | Unit::Pt | Unit::Pc
                    )
            })
        }
        _ => true,
    })
}

/// Returns the computed form of the initial value of a registered property
/// on a device, or the value as written if the syntax allows anything.
pub fn compute_initial(syntax: &str, text: &str, device: &Device) -> Rc<str> {
    let basis = Basis {
        font_size: 16.0,
        font: FontSizes::guess(16.0),
        line_height: 18.0,
        root_size: 16.0,
        root_font: FontSizes::guess(16.0),
        root_line: 18.0,
        container: (0.0, 0.0),
        device,
        is_dark: false,
        is_vertical: false,
        zoom: 1.0,
    };
    work_out(syntax, text, &basis).unwrap_or_else(|| text.into())
}

/// Works out the value of a registered property, or nothing if it is not
/// valid.
pub fn work_out(syntax: &str, text: &str, basis: &Basis) -> Option<Rc<str>> {
    if syntax.trim() == "*" {
        return Some(text.into());
    }
    let value = read(syntax, text, "")?;
    let mut made = compute(Property::CONTENT, &value, basis);
    if syntax.contains("<integer>") && !syntax.contains("<number>") {
        made = rounded(&made);
    }
    Some(made.to_string().into())
}

/// Rounds the numbers of the value of a syntax of whole numbers.
fn rounded(value: &Value) -> Value {
    match value {
        Value::Number(number) => Value::Number((number + 0.5).floor()),
        Value::List(items) => Value::list(items.iter().map(rounded).collect()),
        other => other.clone(),
    }
}
